use std::path::PathBuf;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tracing::{debug, info, warn};

use crate::state::{BackendEvent, PanelDockInfo};

const MAX_IPC_LINE_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcCommand {
    Ping,
    Dock(PanelDockInfo),
    Undock,
}

/// Resolves the Unix domain socket path for panel plugin <-> overlay IPC.
pub fn socket_path() -> PathBuf {
    match dirs::runtime_dir() {
        Some(dir) => dir.join("kali-dynamic-island.sock"),
        None => {
            // SAFETY: `getuid()` has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            PathBuf::from(format!("/tmp/kali-dynamic-island-{uid}.sock"))
        }
    }
}

/// Parses a single line command from the XFCE panel plugin or external tooling.
pub fn parse_ipc_command(line: &str) -> Option<IpcCommand> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    match parts.next()? {
        "PING" => Some(IpcCommand::Ping),
        "UNDOCK" => Some(IpcCommand::Undock),
        "DOCK" => {
            let center_x = parts.next()?.parse::<i32>().ok()?;
            let top_y = parts.next()?.parse::<i32>().ok()?;
            let slot_width = parts.next()?.parse::<i32>().ok()?;
            let slot_height = parts.next()?.parse::<i32>().ok()?;
            if slot_width <= 0 || slot_height <= 0 {
                return None;
            }
            Some(IpcCommand::Dock(PanelDockInfo {
                center_x,
                top_y,
                slot_width,
                slot_height,
            }))
        }
        _ => None,
    }
}

pub struct IpcGuard {
    path: PathBuf,
}

impl Drop for IpcGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Spawns the local Unix socket IPC listener for XFCE panel docking.
pub fn spawn_ipc_listener<F>(emit: F) -> Option<IpcGuard>
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    let path = socket_path();
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }

    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(err) => {
            warn!(path = %path.display(), error = %err, "failed to bind panel IPC socket");
            return None;
        }
    };

    info!(path = %path.display(), "panel IPC socket listening");
    let guard = IpcGuard { path };

    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let emit_conn = &emit;
                    handle_client(stream, emit_conn).await;
                }
                Err(err) => {
                    debug!(error = %err, "panel IPC accept error");
                    break;
                }
            }
        }
    });

    Some(guard)
}

async fn handle_client<F>(stream: UnixStream, emit: &F)
where
    F: Fn(BackendEvent),
{
    let (reader, mut writer) = stream.into_split();
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::with_capacity(128);

    loop {
        line.clear();
        let Ok(bytes) = buf_reader.read_line(&mut line).await else {
            break;
        };
        if bytes == 0 || line.len() > MAX_IPC_LINE_BYTES {
            break;
        }
        match parse_ipc_command(&line) {
            Some(IpcCommand::Ping) => {
                let _ = writer.write_all(b"PONG\n").await;
            }
            Some(IpcCommand::Dock(info)) => {
                debug!(?info, "received panel dock coordinates");
                emit(BackendEvent::PanelDock(info));
                let _ = writer.write_all(b"OK\n").await;
            }
            Some(IpcCommand::Undock) => {
                debug!("received panel undock");
                emit(BackendEvent::PanelUndock);
                let _ = writer.write_all(b"OK\n").await;
            }
            None => {
                let _ = writer.write_all(b"ERR\n").await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_ipc_commands() {
        assert_eq!(parse_ipc_command("PING\n"), Some(IpcCommand::Ping));
        assert_eq!(parse_ipc_command("UNDOCK"), Some(IpcCommand::Undock));
        assert_eq!(
            parse_ipc_command("DOCK 960 0 260 34\n"),
            Some(IpcCommand::Dock(PanelDockInfo {
                center_x: 960,
                top_y: 0,
                slot_width: 260,
                slot_height: 34,
            }))
        );
    }

    #[test]
    fn rejects_invalid_ipc_commands() {
        assert_eq!(parse_ipc_command(""), None);
        assert_eq!(parse_ipc_command("DOCK 960 0 0 34"), None);
        assert_eq!(parse_ipc_command("UNKNOWN 1 2"), None);
    }
}
