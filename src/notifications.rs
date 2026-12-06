use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use futures_util::StreamExt;
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{interface, Connection, MessageStream, SignalContext};

use crate::config::NotifyMode;
use crate::state::{BackendEvent, NotificationPayload, Urgency};

const NOTIF_BUS_NAME: &str = "org.freedesktop.Notifications";
const NOTIF_PATH: &str = "/org/freedesktop/Notifications";
const NOTIF_IFACE: &str = "org.freedesktop.Notifications";

#[derive(Debug, Error)]
pub enum NotifyError {
    #[error("D-Bus error: {0}")]
    DBus(#[from] zbus::Error),
    #[error("D-Bus fdo error: {0}")]
    Fdo(#[from] zbus::fdo::Error),
    #[error("invalid D-Bus name: {0}")]
    Name(#[from] zbus::names::Error),
}

#[derive(Debug)]
pub struct NotifyHandle {
    cmd_tx: mpsc::Sender<NotifyCommand>,
}

#[derive(Debug, Clone)]
pub enum NotifyCommand {
    Dismiss { id: u32 },
    InvokeAction { id: u32, action_key: String },
}

impl NotifyHandle {
    pub fn send(&self, cmd: NotifyCommand) {
        let _ = self.cmd_tx.try_send(cmd);
    }
}

/// Parses Freedesktop `urgency` hint (`y` byte `0=Low, 1=Normal, 2=Critical`).
pub fn parse_urgency(hints: &HashMap<String, OwnedValue>) -> Urgency {
    let Some(ov) = hints.get("urgency") else {
        return Urgency::Normal;
    };
    let val: &Value<'_> = ov;
    let code = match val {
        Value::U8(v) => Some(*v),
        Value::I32(v) => u8::try_from(*v).ok(),
        Value::U32(v) => u8::try_from(*v).ok(),
        Value::I64(v) => u8::try_from(*v).ok(),
        Value::U64(v) => u8::try_from(*v).ok(),
        Value::Value(inner) => match &**inner {
            Value::U8(v) => Some(*v),
            Value::I32(v) => u8::try_from(*v).ok(),
            Value::U32(v) => u8::try_from(*v).ok(),
            _ => None,
        },
        _ => None,
    };
    match code {
        Some(0) => Urgency::Low,
        Some(2) => Urgency::Critical,
        _ => Urgency::Normal,
    }
}

/// Parses Freedesktop `desktop-entry` string hint if present.
pub fn parse_desktop_entry(hints: &HashMap<String, OwnedValue>) -> Option<String> {
    let ov = hints.get("desktop-entry")?;
    let val: &Value<'_> = ov;
    match val {
        Value::Str(s) if !s.is_empty() => Some(s.as_str().to_string()),
        Value::Value(inner) => match &**inner {
            Value::Str(s) if !s.is_empty() => Some(s.as_str().to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// Strips basic Freedesktop body markup tags (`<b>`, `<i>`, `<u>`, `<a ...>`) and decodes
/// XML entities in a single pass into one output `String`.
pub fn clean_notification_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.char_indices().peekable();
    let mut in_tag = false;
    let mut pending_space = false;

    while let Some((idx, ch)) = chars.next() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
            }
            continue;
        }
        if ch == '<' {
            in_tag = true;
            continue;
        }

        let decoded = if ch == '&' {
            let rest = &raw[idx..];
            if let Some((entity_len, replacement)) = decode_entity_prefix(rest) {
                // Advance iterator past the remaining bytes of the entity
                let end = idx + entity_len;
                while chars.peek().is_some_and(|&(next_i, _)| next_i < end) {
                    chars.next();
                }
                replacement
            } else {
                '&'
            }
        } else {
            ch
        };

        if decoded.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(decoded);
        }
    }

    out
}

fn decode_entity_prefix(rest: &str) -> Option<(usize, char)> {
    const ENTITIES: [(&str, char); 6] = [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&#39;", '\''),
        ("&apos;", '\''),
    ];
    for (pat, ch) in ENTITIES {
        if rest.starts_with(pat) {
            return Some((pat.len(), ch));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn build_payload(
    assigned_id: u32,
    replaces_id: u32,
    app_name: String,
    app_icon: String,
    summary: String,
    body: String,
    actions: &[String],
    hints: &HashMap<String, OwnedValue>,
    expire_timeout: i32,
) -> NotificationPayload {
    let has_default_action = actions
        .as_chunks::<2>()
        .0
        .iter()
        .any(|pair| pair[0] == "default");

    NotificationPayload {
        id: assigned_id,
        replaces_id,
        app_name: if app_name.trim().is_empty() {
            "System".to_string()
        } else {
            app_name
        },
        desktop_entry: parse_desktop_entry(hints),
        summary: clean_notification_text(&summary),
        body: clean_notification_text(&body),
        app_icon,
        urgency: parse_urgency(hints),
        raw_timeout_ms: expire_timeout,
        has_default_action,
    }
}

struct NotificationsServer<F> {
    next_id: Arc<AtomicU32>,
    emit_event: Arc<F>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl<F> NotificationsServer<F>
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["body", "body-markup", "actions", "persistence"]
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = if replaces_id > 0 {
            replaces_id
        } else {
            self.next_id.fetch_add(1, Ordering::Relaxed).max(1)
        };
        let payload = build_payload(
            id,
            replaces_id,
            app_name,
            app_icon,
            summary,
            body,
            &actions,
            &hints,
            expire_timeout,
        );
        (self.emit_event)(BackendEvent::NotificationReceived(payload));
        id
    }

    async fn close_notification(
        &self,
        id: u32,
        #[zbus(signal_context)] ctxt: SignalContext<'_>,
    ) -> zbus::fdo::Result<()> {
        (self.emit_event)(BackendEvent::NotificationClosed { id, reason: 3 });
        Self::notification_closed(&ctxt, id, 3).await?;
        Ok(())
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        (
            "kali-dynamic-island",
            "kali-dynamic-island",
            env!("CARGO_PKG_VERSION"),
            "1.2",
        )
    }

    #[zbus(signal)]
    async fn notification_closed(
        ctxt: &SignalContext<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        ctxt: &SignalContext<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// Spawns the notification backend in `Auto`, `Server`, or `Monitor` mode.
pub fn spawn_notifications_worker<F>(mode: NotifyMode, emit_event: F) -> NotifyHandle
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<NotifyCommand>(32);
    let emit_arc = Arc::new(emit_event);

    tokio::spawn(async move {
        let res = match mode {
            NotifyMode::Server => run_server_mode(emit_arc, &mut cmd_rx).await,
            NotifyMode::Monitor => run_monitor_mode(emit_arc, &mut cmd_rx).await,
            NotifyMode::Auto => run_auto_mode(emit_arc, &mut cmd_rx).await,
        };
        if let Err(err) = res {
            warn!(error = %err, "notification worker exited with error");
        }
    });

    NotifyHandle { cmd_tx }
}

async fn run_auto_mode<F>(
    emit_event: Arc<F>,
    cmd_rx: &mut mpsc::Receiver<NotifyCommand>,
) -> Result<(), NotifyError>
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    let probe_conn = Connection::session().await?;
    let dbus = DBusProxy::new(&probe_conn).await?;
    let bus_name: zbus::names::WellKnownName<'_> = NOTIF_BUS_NAME.try_into()?;
    let reply = dbus
        .request_name(bus_name, RequestNameFlags::DoNotQueue.into())
        .await?;

    match reply {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
            info!("acquired org.freedesktop.Notifications; running in Server mode");
            serve_on_connection(probe_conn, emit_event, cmd_rx).await
        }
        RequestNameReply::Exists | RequestNameReply::InQueue => {
            info!("org.freedesktop.Notifications already owned; switching cleanly to Monitor mode");
            drop(dbus);
            drop(probe_conn);
            run_monitor_mode(emit_event, cmd_rx).await
        }
    }
}

async fn run_server_mode<F>(
    emit_event: Arc<F>,
    cmd_rx: &mut mpsc::Receiver<NotifyCommand>,
) -> Result<(), NotifyError>
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    let conn = Connection::session().await?;
    let dbus = DBusProxy::new(&conn).await?;
    let bus_name: zbus::names::WellKnownName<'_> = NOTIF_BUS_NAME.try_into()?;
    let reply = dbus
        .request_name(bus_name, RequestNameFlags::DoNotQueue.into())
        .await?;

    if !matches!(
        reply,
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
    ) {
        warn!(
            ?reply,
            "Server mode requested but org.freedesktop.Notifications is already owned"
        );
        return Ok(());
    }

    info!("notifications running in Server mode");
    serve_on_connection(conn, emit_event, cmd_rx).await
}

async fn serve_on_connection<F>(
    conn: Connection,
    emit_event: Arc<F>,
    cmd_rx: &mut mpsc::Receiver<NotifyCommand>,
) -> Result<(), NotifyError>
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    let server = NotificationsServer {
        next_id: Arc::new(AtomicU32::new(1)),
        emit_event,
    };
    conn.object_server().at(NOTIF_PATH, server).await?;

    while let Some(cmd) = cmd_rx.recv().await {
        let Ok(iface_ref) = conn
            .object_server()
            .interface::<_, NotificationsServer<F>>(NOTIF_PATH)
            .await
        else {
            continue;
        };
        let ctxt = iface_ref.signal_context();
        match cmd {
            NotifyCommand::Dismiss { id } => {
                if let Err(err) = NotificationsServer::<F>::notification_closed(ctxt, id, 2).await {
                    debug!(id, error = %err, "failed to emit NotificationClosed");
                }
            }
            NotifyCommand::InvokeAction { id, action_key } => {
                if let Err(err) =
                    NotificationsServer::<F>::action_invoked(ctxt, id, &action_key).await
                {
                    debug!(id, error = %err, "failed to emit ActionInvoked");
                }
            }
        }
    }
    Ok(())
}

type NotifyArgs = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, OwnedValue>,
    i32,
);

async fn run_monitor_mode<F>(
    emit_event: Arc<F>,
    cmd_rx: &mut mpsc::Receiver<NotifyCommand>,
) -> Result<(), NotifyError>
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    // Dedicated session connection because BecomeMonitor transitions the bus connection
    // into a passive monitor stream that cannot issue normal method calls afterward.
    let mon_conn = Connection::session().await?;
    let rules = vec![
        "type='method_call',interface='org.freedesktop.Notifications',member='Notify'",
        "type='method_call',interface='org.freedesktop.Notifications',member='CloseNotification'",
    ];

    mon_conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus.Monitoring"),
            "BecomeMonitor",
            &(rules, 0_u32),
        )
        .await?;

    info!("notifications running in passive D-Bus Monitor mode");

    let mut stream = MessageStream::from(&mon_conn);
    let next_id = AtomicU32::new(1);

    loop {
        tokio::select! {
            Some(msg_res) = stream.next() => {
                let Ok(msg) = msg_res else { continue };
                let header = msg.header();
                if header.message_type() != MessageType::MethodCall {
                    continue;
                }
                if header.interface().map(|i| i.as_str()) != Some(NOTIF_IFACE) {
                    continue;
                }
                match header.member().map(|m| m.as_str()) {
                    Some("Notify") => {
                        match msg.body().deserialize::<NotifyArgs>() {
                            Ok((
                                app_name,
                                replaces_id,
                                app_icon,
                                summary,
                                body,
                                actions,
                                hints,
                                expire_timeout,
                            )) => {
                                let id = if replaces_id > 0 {
                                    replaces_id
                                } else {
                                    next_id.fetch_add(1, Ordering::Relaxed).max(1)
                                };
                                let payload = build_payload(
                                    id,
                                    replaces_id,
                                    app_name,
                                    app_icon,
                                    summary,
                                    body,
                                    &actions,
                                    &hints,
                                    expire_timeout,
                                );
                                emit_event(BackendEvent::NotificationReceived(payload));
                            }
                            Err(err) => {
                                debug!(error = %err, "failed to deserialize monitored Notify call");
                            }
                        }
                    }
                    Some("CloseNotification") => {
                        if let Ok(id) = msg.body().deserialize::<u32>() {
                            emit_event(BackendEvent::NotificationClosed { id, reason: 3 });
                        }
                    }
                    _ => {}
                }
            }

            // Drain UI commands in monitor mode without sending on the monitor connection
            Some(_cmd) = cmd_rx.recv() => {}

            else => break,
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urgency_hints() {
        let mut hints = HashMap::new();
        assert_eq!(parse_urgency(&hints), Urgency::Normal);

        hints.insert(
            "urgency".into(),
            Value::U8(0).try_to_owned().expect("owned"),
        );
        assert_eq!(parse_urgency(&hints), Urgency::Low);

        hints.insert(
            "urgency".into(),
            Value::U8(2).try_to_owned().expect("owned"),
        );
        assert_eq!(parse_urgency(&hints), Urgency::Critical);
    }

    #[test]
    fn cleans_notification_markup_and_entities() {
        let raw = "<b>Download &amp; Verify</b>\n<i>kali-linux.iso</i> &lt;done&gt;";
        assert_eq!(
            clean_notification_text(raw),
            "Download & Verify kali-linux.iso <done>"
        );
    }

    #[test]
    fn builds_notification_payload_with_default_action_and_fallback_app() {
        let mut hints = HashMap::new();
        hints.insert(
            "urgency".into(),
            Value::U8(2).try_to_owned().expect("owned"),
        );
        let actions = vec!["default".into(), "Open".into()];

        let payload = build_payload(
            42,
            0,
            "   ".into(),
            "dialog-warning".into(),
            "<b>Firewall Alert</b>".into(),
            "Blocked connection".into(),
            &actions,
            &hints,
            -1,
        );

        assert_eq!(payload.id, 42);
        assert_eq!(payload.app_name, "System");
        assert_eq!(payload.summary, "Firewall Alert");
        assert_eq!(payload.body, "Blocked connection");
        assert_eq!(payload.urgency, Urgency::Critical);
        assert!(payload.has_default_action);
        assert_eq!(payload.raw_timeout_ms, -1);
    }
}
