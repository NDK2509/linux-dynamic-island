mod art;
mod config;
mod ipc;
mod launcher;
mod mpris;
mod notifications;
mod state;
mod ui;

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self as std_mpsc, Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser;
use thiserror::Error;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc as tokio_mpsc;
use tracing::{debug, error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::art::{rgba_to_premultiplied_argb32, ArtService, DecodedArt};
use crate::config::{AppConfig, CliArgs, DisplayBackendPref};
use crate::notifications::NotifyCommand;
use crate::state::{
    BackendEvent, NotificationPayload, PlaybackStatus, TrackInfo, UiCommand, Urgency,
};
use crate::ui::UiController;

#[derive(Debug, Error)]
enum AppError {
    #[error("failed to initialize GTK display: {0}")]
    GtkInit(#[from] glib::BoolError),
    #[error("failed to create runtime directory or lock file at {path}: {source}")]
    LockIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to start backend thread: {0}")]
    ThreadSpawn(#[from] std::io::Error),
    #[error("failed to detach background process: {0}")]
    DaemonSpawn(std::io::Error),
}

struct MainThreadBridge {
    controller: UiController,
    event_rx: Receiver<BackendEvent>,
    wakeup_pending: Arc<AtomicBool>,
}

thread_local! {
    static MAIN_BRIDGE: RefCell<Option<MainThreadBridge>> = const { RefCell::new(None) };
}

fn main() -> ExitCode {
    let cli = CliArgs::parse();
    init_tracing(&cli.log_level);

    match run_app(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!(error = %err, "kali-dynamic-island exited with error");
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing(level: &str) {
    let filter = EnvFilter::try_new(level).unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .try_init();
}

fn run_app(cli: CliArgs) -> Result<(), AppError> {
    let mut config = AppConfig::load(cli.config.as_deref());
    config.apply_cli_overrides(&cli);

    let is_systemd_service = is_direct_systemd_service(
        std::env::var_os("SYSTEMD_EXEC_PID").as_deref(),
        std::process::id(),
    );
    if should_daemonize(cli.foreground, cli.panel_dock, is_systemd_service) {
        let Some(lock) = acquire_instance_lock()? else {
            info!("another instance of kali-dynamic-island is already running; exiting");
            return Ok(());
        };
        drop(lock);
        let pid = spawn_detached_self()?;
        info!(pid, "started kali-dynamic-island in background");
        return Ok(());
    }

    // SAFETY: Setting SIGHUP disposition to SIG_IGN is a standard POSIX signal action
    // so closing any parent shell cannot terminate the background overlay.
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }

    let _instance_lock = match acquire_instance_lock()? {
        Some(lock) => lock,
        None => {
            info!("another instance of kali-dynamic-island is already running; exiting");
            return Ok(());
        }
    };

    configure_gdk_backend(cli.backend);
    gtk::init()?;

    let (event_tx, event_rx) = std_mpsc::sync_channel::<BackendEvent>(64);
    let (ui_cmd_tx, ui_cmd_rx) = tokio_mpsc::channel::<UiCommand>(64);
    let quit_tx = ui_cmd_tx.clone();
    let wakeup_pending = Arc::new(AtomicBool::new(false));

    let controller = UiController::new(&config, cli.config.clone(), ui_cmd_tx);
    MAIN_BRIDGE.with(|slot| {
        *slot.borrow_mut() = Some(MainThreadBridge {
            controller,
            event_rx,
            wakeup_pending: Arc::clone(&wakeup_pending),
        });
    });

    let backend_config = config.clone();
    let demo_mode = cli.demo;
    let backend_wakeup = Arc::clone(&wakeup_pending);

    let backend_handle = std::thread::Builder::new()
        .name("kdi-backend".to_string())
        .spawn(move || {
            run_backend_runtime(
                backend_config,
                demo_mode,
                event_tx,
                backend_wakeup,
                ui_cmd_rx,
            );
        })?;

    info!(
        notify_mode = ?config.notify_mode,
        placement = ?config.placement,
        demo = cli.demo,
        "starting GTK main loop"
    );
    gtk::main();

    let _ = quit_tx.try_send(UiCommand::Quit);
    MAIN_BRIDGE.with(|slot| {
        let taken = slot.borrow_mut().take();
        if let Some(bridge) = taken {
            bridge.controller.shutdown_ui();
        }
    });

    // Ensure backend exits cleanly if GTK quit first
    let _ = backend_handle.join();
    Ok(())
}

fn run_backend_runtime(
    config: AppConfig,
    demo_mode: bool,
    event_tx: SyncSender<BackendEvent>,
    wakeup_pending: Arc<AtomicBool>,
    mut ui_cmd_rx: tokio_mpsc::Receiver<UiCommand>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            error!(error = %err, "failed to build Tokio current_thread runtime");
            return;
        }
    };

    rt.block_on(async move {
        let emit = {
            let tx = event_tx.clone();
            let pending = Arc::clone(&wakeup_pending);
            move |event: BackendEvent| {
                if let Err(err) = tx.try_send(event) {
                    debug!(error = %err, "backend event channel full or disconnected");
                    return;
                }
                schedule_main_thread_drain(&pending);
            }
        };

        let art_handle = ArtService::spawn(config.enable_http_art, {
            let emit_art = emit.clone();
            move |loaded| {
                emit_art(BackendEvent::ArtLoaded {
                    url: loaded.url,
                    art: loaded.art,
                });
            }
        });

        let (mpris_cmd_tx, mpris_cmd_rx) = tokio_mpsc::channel::<UiCommand>(32);
        mpris::spawn_mpris_worker(mpris_cmd_rx, emit.clone());

        let notify_handle =
            notifications::spawn_notifications_worker(config.notify_mode, emit.clone());

        let _ipc_guard = ipc::spawn_ipc_listener(emit.clone());

        if demo_mode {
            spawn_demo_task(emit.clone());
        }

        let mut sigint = signal(SignalKind::interrupt()).ok();
        let mut sigterm = signal(SignalKind::terminate()).ok();

        loop {
            tokio::select! {
                cmd_opt = ui_cmd_rx.recv() => {
                    match cmd_opt {
                        None | Some(UiCommand::Quit) => {
                            info!("received quit request; shutting down");
                            break;
                        }
                        Some(UiCommand::RequestArt { url }) => art_handle.request(url),
                        Some(UiCommand::DismissNotification { id }) => {
                            notify_handle.send(NotifyCommand::Dismiss { id });
                        }
                        Some(UiCommand::InvokeNotificationAction { id, action_key }) => {
                            notify_handle.send(NotifyCommand::InvokeAction { id, action_key });
                        }
                        Some(UiCommand::ActivateApp {
                            desktop_entry,
                            app_name,
                            app_icon,
                            mpris_bus_name,
                        }) => {
                            launcher::spawn_activate_app(
                                desktop_entry,
                                app_name,
                                app_icon,
                                mpris_bus_name,
                            );
                        }
                        Some(other) => {
                            let _ = mpris_cmd_tx.try_send(other);
                        }
                    }
                }
                _ = wait_for_signal(&mut sigint) => {
                    info!("received SIGINT; shutting down");
                    break;
                }
                _ = wait_for_signal(&mut sigterm) => {
                    info!("received SIGTERM; shutting down");
                    break;
                }
            }
        }

        glib::MainContext::default().invoke(|| {
            MAIN_BRIDGE.with(|slot| {
                if let Some(bridge) = slot.borrow().as_ref() {
                    bridge.controller.shutdown_ui();
                } else if gtk::main_level() > 0 {
                    gtk::main_quit();
                }
            });
        });
    });

    rt.shutdown_timeout(Duration::from_millis(250));
}

async fn wait_for_signal(sig: &mut Option<tokio::signal::unix::Signal>) {
    match sig {
        Some(s) => {
            s.recv().await;
        }
        None => std::future::pending::<()>().await,
    }
}

fn schedule_main_thread_drain(wakeup_pending: &Arc<AtomicBool>) {
    if !wakeup_pending.swap(true, Ordering::AcqRel) {
        glib::MainContext::default().invoke(|| {
            MAIN_BRIDGE.with(|slot| {
                let borrow = slot.borrow();
                let Some(bridge) = borrow.as_ref() else {
                    return;
                };
                bridge.wakeup_pending.store(false, Ordering::Release);
                bridge.controller.process_backend_events(&bridge.event_rx);
                // Drain any event pushed right between process_backend_events and store(false)
                bridge.controller.process_backend_events(&bridge.event_rx);
            });
        });
    }
}

fn acquire_instance_lock() -> Result<Option<File>, AppError> {
    let lock_path = match dirs::runtime_dir() {
        Some(dir) => dir.join("kali-dynamic-island.lock"),
        None => {
            // SAFETY: `getuid()` has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            PathBuf::from(format!("/tmp/kali-dynamic-island-{uid}.lock"))
        }
    };

    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|source| AppError::LockIo {
            path: lock_path.clone(),
            source,
        })?;

    // SAFETY: `file.as_raw_fd()` returns a valid open file descriptor owned by `file`
    // for the duration of this syscall, and `flock` takes integer flags only.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            return Ok(None);
        }
        warn!(path = %lock_path.display(), error = %err, "flock failed unexpectedly");
        return Err(AppError::LockIo {
            path: lock_path,
            source: err,
        });
    }

    let _ = file.set_len(0);
    let _ = writeln!(file, "{}", std::process::id());
    Ok(Some(file))
}

fn spawn_demo_task<F>(emit: F)
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    tokio::spawn(async move {
        let demo_art_url = "demo://ocean-parallel".to_string();
        let demo_art = Arc::new(build_demo_artwork());

        tokio::time::sleep(Duration::from_millis(350)).await;
        emit(BackendEvent::MprisUpdated {
            track: Some(TrackInfo {
                player_bus_name: "org.mpris.MediaPlayer2.demo".to_string(),
                player_identity: "Spotify".to_string(),
                desktop_entry: Some("spotify".to_string()),
                track_id: Some("/org/mpris/Track/demo1".to_string()),
                title: "Ocean Parallel".to_string(),
                artist: "The MUFF".to_string(),
                album: "Liquid Glass".to_string(),
                art_url: Some(demo_art_url.clone()),
                length_us: 398_000_000,
                position_us: 44_000_000,
                position_updated_at: Some(Instant::now()),
                status: PlaybackStatus::Playing,
                can_go_next: true,
                can_go_previous: true,
                can_play: true,
                can_pause: true,
                can_seek: true,
            }),
            player_count: 2,
        });
        emit(BackendEvent::ArtLoaded {
            url: demo_art_url,
            art: Some(demo_art),
        });

        tokio::time::sleep(Duration::from_millis(900)).await;
        emit(BackendEvent::NotificationReceived(NotificationPayload {
            id: 9001,
            replaces_id: 0,
            app_name: "Security Monitor".to_string(),
            desktop_entry: Some("qterminal".to_string()),
            summary: "VPN Tunnel Active".to_string(),
            body: "wg0 connected (10.8.0.2) • 18 ms RTT".to_string(),
            app_icon: "network-vpn".to_string(),
            urgency: Urgency::Normal,
            raw_timeout_ms: 9000,
            has_default_action: false,
        }));

        tokio::time::sleep(Duration::from_millis(450)).await;
        emit(BackendEvent::NotificationReceived(NotificationPayload {
            id: 9002,
            replaces_id: 0,
            app_name: "Telegram".to_string(),
            desktop_entry: Some("org.telegram.desktop".to_string()),
            summary: "Alice sent a message".to_string(),
            body: "Ready for the Kali Dynamic Island release?".to_string(),
            app_icon: "mail-unread".to_string(),
            urgency: Urgency::Normal,
            raw_timeout_ms: 9000,
            has_default_action: true,
        }));

        tokio::time::sleep(Duration::from_millis(450)).await;
        emit(BackendEvent::NotificationReceived(NotificationPayload {
            id: 9003,
            replaces_id: 0,
            app_name: "Firewall".to_string(),
            desktop_entry: None,
            summary: "SSH Auth Attempt".to_string(),
            body: "Blocked login probe from 192.168.1.44 on port 22".to_string(),
            app_icon: "security-high".to_string(),
            urgency: Urgency::Critical,
            raw_timeout_ms: 9000,
            has_default_action: false,
        }));
    });
}

fn build_demo_artwork() -> DecodedArt {
    let size = 128_u32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let fx = x as f64 / size as f64;
            let fy = y as f64 / size as f64;
            let r = (225.0 - 55.0 * fx + 25.0 * fy).clamp(0.0, 255.0) as u8;
            let g = (145.0 - 45.0 * fy + 35.0 * (1.0 - fx)).clamp(0.0, 255.0) as u8;
            let b = (82.0 + 75.0 * fx * (1.0 - fy)).clamp(0.0, 255.0) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    DecodedArt {
        width: size as i32,
        height: size as i32,
        stride: (size * 4) as i32,
        argb32: rgba_to_premultiplied_argb32(&rgba, size, size),
        accent_rgb: (0.86, 0.46, 0.22),
    }
}

fn is_direct_systemd_service(systemd_exec_pid: Option<&OsStr>, current_pid: u32) -> bool {
    systemd_exec_pid
        .and_then(|v| v.to_str())
        .and_then(|s| s.parse::<u32>().ok())
        == Some(current_pid)
}

fn should_daemonize(foreground: bool, panel_dock: bool, has_systemd_invocation: bool) -> bool {
    !foreground && !panel_dock && !has_systemd_invocation
}

fn spawn_detached_self() -> Result<u32, AppError> {
    let exe = std::env::current_exe().map_err(AppError::DaemonSpawn)?;
    let mut cmd = Command::new(exe);
    cmd.args(std::env::args_os().skip(1))
        .arg("--foreground")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // SAFETY: `pre_exec` runs between `fork` and `exec` in the child process;
    // `libc::setsid()` is async-signal-safe and detaches the child from the parent TTY.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let child = cmd.spawn().map_err(AppError::DaemonSpawn)?;
    Ok(child.id())
}

fn preferred_gdk_backend(
    pref: DisplayBackendPref,
    display: Option<&OsStr>,
) -> Option<&'static str> {
    match pref {
        DisplayBackendPref::X11 => Some("x11"),
        DisplayBackendPref::Wayland => Some("wayland"),
        DisplayBackendPref::Auto => {
            if display.is_some_and(|d| !d.is_empty()) {
                Some("x11,wayland")
            } else {
                None
            }
        }
    }
}

fn configure_gdk_backend(pref: DisplayBackendPref) {
    let display = std::env::var_os("DISPLAY");
    if let Some(backends) = preferred_gdk_backend(pref, display.as_deref()) {
        std::env::set_var("GDK_BACKEND", backends);
    }
}

#[cfg(test)]
mod tests {
    use super::{is_direct_systemd_service, preferred_gdk_backend, should_daemonize};
    use crate::config::DisplayBackendPref;
    use std::ffi::OsStr;

    #[test]
    fn auto_backend_prefers_x11_then_wayland_when_display_is_available() {
        assert_eq!(
            preferred_gdk_backend(DisplayBackendPref::Auto, Some(OsStr::new(":0"))),
            Some("x11,wayland")
        );
        assert_eq!(preferred_gdk_backend(DisplayBackendPref::Auto, None), None);
        assert_eq!(
            preferred_gdk_backend(DisplayBackendPref::Auto, Some(OsStr::new(""))),
            None
        );
    }

    #[test]
    fn explicit_backend_flag_overrides_auto_detection() {
        assert_eq!(
            preferred_gdk_backend(DisplayBackendPref::X11, None),
            Some("x11")
        );
        assert_eq!(
            preferred_gdk_backend(DisplayBackendPref::Wayland, Some(OsStr::new(":0"))),
            Some("wayland")
        );
    }

    #[test]
    fn daemonizes_only_for_standalone_default_launches() {
        assert!(should_daemonize(false, false, false));
        assert!(!should_daemonize(true, false, false));
        assert!(!should_daemonize(false, true, false));
        assert!(!should_daemonize(false, false, true));
    }

    #[test]
    fn detects_direct_systemd_service_only_on_matching_pid() {
        assert!(is_direct_systemd_service(Some(OsStr::new("12345")), 12345));
        assert!(!is_direct_systemd_service(Some(OsStr::new("6560")), 56415));
        assert!(!is_direct_systemd_service(None, 56415));
        assert!(!is_direct_systemd_service(Some(OsStr::new("")), 56415));
    }
}
