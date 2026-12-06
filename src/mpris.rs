use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use futures_util::StreamExt;
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use zbus::fdo::DBusProxy;
use zbus::message::Type as MessageType;
use zbus::zvariant::{Dict, ObjectPath, Optional, OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream};

use crate::state::{BackendEvent, PlaybackStatus, TrackInfo, UiCommand};

const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_ROOT_IFACE: &str = "org.mpris.MediaPlayer2";
const MPRIS_PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";

#[derive(Debug, Error)]
pub enum MprisError {
    #[error("D-Bus error: {0}")]
    DBus(#[from] zbus::Error),
    #[error("D-Bus fdo error: {0}")]
    Fdo(#[from] zbus::fdo::Error),
    #[error("invalid D-Bus name: {0}")]
    Name(#[from] zbus::names::Error),
    #[error("invalid MPRIS track object path '{0}': {1}")]
    InvalidTrackPath(String, #[source] zbus::zvariant::Error),
}

#[derive(Debug, Clone)]
struct PlayerEntry {
    bus_name: String,
    owner: String,
    track: TrackInfo,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedMetadata {
    pub track_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: Option<String>,
    pub length_us: i64,
}

/// Parses MPRIS `Metadata` (`a{sv}`) directly from a `zvariant::Dict` without intermediate cloning.
pub fn parse_metadata_dict(dict: &Dict<'_, '_>) -> ParsedMetadata {
    let mut parsed = ParsedMetadata::default();
    let mut album_artist: Option<String> = None;

    for (k, v) in dict.iter() {
        let Some(key) = value_ref_as_str(k) else {
            continue;
        };
        match key {
            "mpris:trackid" => parsed.track_id = value_ref_to_string(v),
            "xesam:title" => {
                if let Some(s) = value_ref_to_string(v) {
                    parsed.title = s;
                }
            }
            "xesam:artist" => {
                if let Some(s) = value_ref_to_string_list(v) {
                    parsed.artist = s;
                }
            }
            "xesam:albumArtist" => album_artist = value_ref_to_string_list(v),
            "xesam:album" => {
                if let Some(s) = value_ref_to_string(v) {
                    parsed.album = s;
                }
            }
            "mpris:artUrl" => {
                parsed.art_url = value_ref_to_string(v).filter(|s| !s.is_empty());
            }
            "mpris:length" => {
                if let Some(len) = value_ref_to_i64(v) {
                    parsed.length_us = len.max(0);
                }
            }
            _ => {}
        }
    }

    if parsed.artist.is_empty() {
        if let Some(aa) = album_artist {
            parsed.artist = aa;
        }
    }
    parsed
}

/// Parses MPRIS `Metadata` (`a{sv}`) from an owned map (used in unit tests).
#[cfg(test)]
pub fn parse_metadata_map(map: &HashMap<String, OwnedValue>) -> ParsedMetadata {
    let track_id = map.get("mpris:trackid").and_then(value_to_string);
    let title = map
        .get("xesam:title")
        .and_then(value_to_string)
        .unwrap_or_default();

    let artist = map
        .get("xesam:artist")
        .and_then(|ov| value_ref_to_string_list(ov))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            map.get("xesam:albumArtist")
                .and_then(|ov| value_ref_to_string_list(ov))
        })
        .unwrap_or_default();

    let album = map
        .get("xesam:album")
        .and_then(value_to_string)
        .unwrap_or_default();

    let art_url = map
        .get("mpris:artUrl")
        .and_then(value_to_string)
        .filter(|s| !s.is_empty());

    let length_us = map
        .get("mpris:length")
        .and_then(|ov| value_ref_to_i64(ov))
        .unwrap_or(0)
        .max(0);

    ParsedMetadata {
        track_id,
        title,
        artist,
        album,
        art_url,
        length_us,
    }
}

pub fn parse_playback_status(raw: &str) -> PlaybackStatus {
    match raw {
        "Playing" => PlaybackStatus::Playing,
        "Paused" => PlaybackStatus::Paused,
        _ => PlaybackStatus::Stopped,
    }
}

fn value_to_string(ov: &OwnedValue) -> Option<String> {
    value_ref_to_string(ov)
}

fn value_ref_as_str<'a>(val: &'a Value<'_>) -> Option<&'a str> {
    match val {
        Value::Str(s) => Some(s.as_str()),
        Value::ObjectPath(p) => Some(p.as_str()),
        Value::Value(inner) => value_ref_as_str(inner),
        _ => None,
    }
}

fn value_ref_to_string(val: &Value<'_>) -> Option<String> {
    value_ref_as_str(val).map(str::to_owned)
}

fn value_ref_to_string_list(val: &Value<'_>) -> Option<String> {
    match val {
        Value::Array(arr) => {
            let mut joined = String::new();
            for item in arr.iter() {
                if let Some(s) = value_ref_as_str(item) {
                    if !s.is_empty() {
                        if !joined.is_empty() {
                            joined.push_str(", ");
                        }
                        joined.push_str(s);
                    }
                }
            }
            if joined.is_empty() {
                None
            } else {
                Some(joined)
            }
        }
        Value::Str(s) => Some(s.as_str().to_owned()),
        Value::Value(inner) => value_ref_to_string_list(inner),
        _ => None,
    }
}

fn value_ref_to_i64(val: &Value<'_>) -> Option<i64> {
    match val {
        Value::I64(n) => Some(*n),
        Value::U64(n) => i64::try_from(*n).ok(),
        Value::I32(n) => Some(i64::from(*n)),
        Value::U32(n) => Some(i64::from(*n)),
        Value::F64(f) if f.is_finite() => Some(*f as i64),
        Value::Value(inner) => value_ref_to_i64(inner),
        _ => None,
    }
}

fn value_to_i64(ov: &OwnedValue) -> Option<i64> {
    value_ref_to_i64(ov)
}

fn value_to_bool(ov: &OwnedValue) -> Option<bool> {
    let val: &Value<'_> = ov;
    match val {
        Value::Bool(b) => Some(*b),
        Value::Value(inner) => match &**inner {
            Value::Bool(b) => Some(*b),
            _ => None,
        },
        _ => None,
    }
}

fn priority_rank(status: PlaybackStatus) -> u8 {
    match status {
        PlaybackStatus::Playing => 3,
        PlaybackStatus::Paused => 2,
        PlaybackStatus::Stopped => 1,
    }
}

/// Selects the highest-priority active player (`Playing` > `Paused` > `Stopped`),
/// breaking ties in favor of `preferred_bus`.
pub fn select_active_player<'a>(
    players: &[&'a TrackInfo],
    preferred_bus: Option<&str>,
) -> Option<&'a TrackInfo> {
    players
        .iter()
        .copied()
        .filter(|t| t.status != PlaybackStatus::Stopped || !t.title.is_empty())
        .max_by(|a, b| {
            let key_a = (
                priority_rank(a.status),
                u8::from(preferred_bus == Some(a.player_bus_name.as_str())),
            );
            let key_b = (
                priority_rank(b.status),
                u8::from(preferred_bus == Some(b.player_bus_name.as_str())),
            );
            key_a
                .cmp(&key_b)
                .then_with(|| b.player_bus_name.cmp(&a.player_bus_name))
        })
}

/// Derives a human-readable fallback player identity from a bus name like
/// `org.mpris.MediaPlayer2.spotify.instance123`.
pub fn fallback_identity_from_bus(bus_name: &str) -> String {
    let suffix = bus_name.strip_prefix(MPRIS_PREFIX).unwrap_or(bus_name);
    let base = suffix.split('.').next().unwrap_or(suffix);
    let mut chars = base.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Player".to_string(),
    }
}

/// Spawns the event-driven MPRIS2 D-Bus monitor task.
pub fn spawn_mpris_worker<F>(mut cmd_rx: mpsc::Receiver<UiCommand>, emit_event: F)
where
    F: Fn(BackendEvent) + Send + Sync + 'static,
{
    tokio::spawn(async move {
        let conn = match Connection::session().await {
            Ok(c) => c,
            Err(err) => {
                warn!(error = %err, "MPRIS worker failed to connect to session D-Bus");
                return;
            }
        };

        if let Err(err) = run_mpris_loop(&conn, &mut cmd_rx, &emit_event).await {
            warn!(error = %err, "MPRIS event loop exited with error");
        }
    });
}

async fn run_mpris_loop<F>(
    conn: &Connection,
    cmd_rx: &mut mpsc::Receiver<UiCommand>,
    emit_event: &F,
) -> Result<(), MprisError>
where
    F: Fn(BackendEvent) + Send + Sync,
{
    let dbus = DBusProxy::new(conn).await?;
    let mut name_changes = dbus.receive_name_owner_changed().await?;

    let prop_rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .path(MPRIS_PATH)?
        .build();
    let mut prop_stream = MessageStream::for_match_rule(prop_rule, conn, Some(64)).await?;

    let seek_rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(MPRIS_PLAYER_IFACE)?
        .member("Seeked")?
        .path(MPRIS_PATH)?
        .build();
    let mut seek_stream = MessageStream::for_match_rule(seek_rule, conn, Some(32)).await?;

    let mut players: BTreeMap<String, PlayerEntry> = BTreeMap::new();
    let mut owner_to_bus: HashMap<String, String> = HashMap::new();
    let mut preferred_bus: Option<String> = None;

    // Initial discovery
    let names = dbus.list_names().await?;
    for name in names {
        let s = name.as_str();
        if s.starts_with(MPRIS_PREFIX) {
            if let Ok(entry) = fetch_player_entry(conn, &dbus, s).await {
                owner_to_bus.insert(entry.owner.clone(), entry.bus_name.clone());
                players.insert(entry.bus_name.clone(), entry);
            }
        }
    }
    publish_active(&players, preferred_bus.as_deref(), emit_event);
    info!(player_count = players.len(), "MPRIS monitor initialized");

    loop {
        tokio::select! {
            Some(sig) = name_changes.next() => {
                if let Ok(args) = sig.args() {
                    let name = args.name().as_str();
                    if !name.starts_with(MPRIS_PREFIX) {
                        continue;
                    }
                    let new_owner = args.new_owner().as_deref().unwrap_or("");
                    if new_owner.is_empty() {
                        if let Some(removed) = players.remove(name) {
                            owner_to_bus.remove(&removed.owner);
                            if preferred_bus.as_deref() == Some(name) {
                                preferred_bus = None;
                            }
                            debug!(bus = name, "MPRIS player departed");
                            publish_active(&players, preferred_bus.as_deref(), emit_event);
                        }
                    } else {
                        match fetch_player_entry(conn, &dbus, name).await {
                            Ok(entry) => {
                                owner_to_bus.insert(entry.owner.clone(), entry.bus_name.clone());
                                players.insert(entry.bus_name.clone(), entry);
                                debug!(bus = name, "MPRIS player joined");
                                publish_active(&players, preferred_bus.as_deref(), emit_event);
                            }
                            Err(err) => {
                                debug!(bus = name, error = %err, "failed to inspect new MPRIS player");
                            }
                        }
                    }
                }
            }

            Some(msg_res) = prop_stream.next() => {
                let Ok(msg) = msg_res else { continue };
                let header = msg.header();
                let Some(sender) = header.sender() else { continue };
                let Some(bus_name) = owner_to_bus.get(sender.as_str()).cloned() else { continue };

                let body = msg.body();
                let Ok((iface_name, changed_props, _invalidated)) =
                    body.deserialize::<(&str, HashMap<&str, Value<'_>>, Vec<&str>)>()
                else {
                    continue;
                };
                if iface_name != MPRIS_PLAYER_IFACE {
                    continue;
                }

                let mut needs_position_refresh = false;
                let mut changed = false;
                if let Some(entry) = players.get_mut(&bus_name) {
                    changed = apply_property_updates(
                        &mut entry.track,
                        &changed_props,
                        &mut needs_position_refresh,
                    );
                }
                if needs_position_refresh {
                    if let Ok(pos) = fetch_player_position(conn, &bus_name).await {
                        if let Some(entry) = players.get_mut(&bus_name) {
                            if entry.track.position_us != pos {
                                entry.track.position_us = pos;
                                entry.track.position_updated_at = Some(Instant::now());
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    publish_active(&players, preferred_bus.as_deref(), emit_event);
                }
            }

            Some(msg_res) = seek_stream.next() => {
                let Ok(msg) = msg_res else { continue };
                let header = msg.header();
                let Some(sender) = header.sender() else { continue };
                let Some(bus_name) = owner_to_bus.get(sender.as_str()) else { continue };
                if let Ok(pos_us) = msg.body().deserialize::<i64>() {
                    if let Some(entry) = players.get_mut(bus_name) {
                        entry.track.position_us = pos_us.max(0);
                        entry.track.position_updated_at = Some(Instant::now());
                        publish_active(&players, preferred_bus.as_deref(), emit_event);
                    }
                }
            }

            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    UiCommand::CyclePlayer => {
                        if !players.is_empty() {
                            let keys: Vec<String> = players.keys().cloned().collect();
                            let next_idx = preferred_bus
                                .as_ref()
                                .and_then(|cur| keys.iter().position(|k| k == cur))
                                .map(|i| (i + 1) % keys.len())
                                .unwrap_or(0);
                            preferred_bus = Some(keys[next_idx].clone());
                            publish_active(&players, preferred_bus.as_deref(), emit_event);
                        }
                    }
                    other => {
                        let active_bus = {
                            let refs: Vec<&TrackInfo> = players.values().map(|e| &e.track).collect();
                            select_active_player(&refs, preferred_bus.as_deref())
                                .map(|t| t.player_bus_name.clone())
                        };
                        if let Some(bus_name) = active_bus {
                            if let Err(err) = execute_player_command(conn, &bus_name, &other).await {
                                debug!(bus = %bus_name, error = %err, "MPRIS command failed");
                            }
                        }
                    }
                }
            }

            else => break,
        }
    }

    Ok(())
}

fn publish_active<F>(
    players: &BTreeMap<String, PlayerEntry>,
    preferred_bus: Option<&str>,
    emit_event: &F,
) where
    F: Fn(BackendEvent),
{
    let refs: Vec<&TrackInfo> = players.values().map(|e| &e.track).collect();
    let active = select_active_player(&refs, preferred_bus).cloned();
    emit_event(BackendEvent::MprisUpdated {
        track: active,
        player_count: players.len(),
    });
}

fn apply_property_updates(
    track: &mut TrackInfo,
    changed: &HashMap<&str, Value<'_>>,
    needs_position_refresh: &mut bool,
) -> bool {
    let mut dirty = false;

    if let Some(val) = changed.get("PlaybackStatus") {
        if let Some(s) = value_ref_as_str(val) {
            let next_status = parse_playback_status(s);
            if track.status != next_status {
                track.status = next_status;
                *needs_position_refresh = true;
                dirty = true;
            }
        }
    }
    if let Some(Value::Dict(dict)) = changed.get("Metadata") {
        let parsed = parse_metadata_dict(dict);
        let track_changed = parsed.track_id != track.track_id || parsed.title != track.title;
        if parsed.track_id != track.track_id
            || parsed.title != track.title
            || parsed.artist != track.artist
            || parsed.album != track.album
            || parsed.art_url != track.art_url
            || parsed.length_us != track.length_us
        {
            track.track_id = parsed.track_id;
            track.title = parsed.title;
            track.artist = parsed.artist;
            track.album = parsed.album;
            track.art_url = parsed.art_url;
            track.length_us = parsed.length_us;
            dirty = true;
        }
        if track_changed {
            track.position_us = 0;
            *needs_position_refresh = true;
        }
    }
    if let Some(Value::Bool(b)) = changed.get("CanGoNext") {
        if track.can_go_next != *b {
            track.can_go_next = *b;
            dirty = true;
        }
    }
    if let Some(Value::Bool(b)) = changed.get("CanGoPrevious") {
        if track.can_go_previous != *b {
            track.can_go_previous = *b;
            dirty = true;
        }
    }
    if let Some(Value::Bool(b)) = changed.get("CanPlay") {
        if track.can_play != *b {
            track.can_play = *b;
            dirty = true;
        }
    }
    if let Some(Value::Bool(b)) = changed.get("CanPause") {
        if track.can_pause != *b {
            track.can_pause = *b;
            dirty = true;
        }
    }
    if let Some(Value::Bool(b)) = changed.get("CanSeek") {
        if track.can_seek != *b {
            track.can_seek = *b;
            dirty = true;
        }
    }
    if let Some(val) = changed.get("Position") {
        if let Some(pos) = value_ref_to_i64(val) {
            let clamped = pos.max(0);
            if track.position_us != clamped {
                track.position_us = clamped;
                track.position_updated_at = Some(Instant::now());
                dirty = true;
            }
        }
    }

    dirty
}

async fn fetch_player_entry(
    conn: &Connection,
    dbus: &DBusProxy<'_>,
    bus_name: &str,
) -> Result<PlayerEntry, MprisError> {
    let bus_ident: zbus::names::BusName<'_> = bus_name.try_into()?;
    let owner = dbus.get_name_owner(bus_ident).await?.to_string();

    let props_proxy = zbus::fdo::PropertiesProxy::builder(conn)
        .destination(bus_name)?
        .path(MPRIS_PATH)?
        .build()
        .await?;

    let root_iface: zbus::names::InterfaceName<'_> = MPRIS_ROOT_IFACE.try_into()?;
    let player_iface: zbus::names::InterfaceName<'_> = MPRIS_PLAYER_IFACE.try_into()?;

    let root_props = props_proxy
        .get_all(Optional::from(Some(root_iface)))
        .await
        .unwrap_or_default();
    let player_props = props_proxy
        .get_all(Optional::from(Some(player_iface)))
        .await?;

    let identity = root_props
        .get("Identity")
        .and_then(value_to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_identity_from_bus(bus_name));

    let desktop_entry = root_props
        .get("DesktopEntry")
        .and_then(value_to_string)
        .filter(|s| !s.is_empty());

    let status = player_props
        .get("PlaybackStatus")
        .and_then(value_to_string)
        .map(|s| parse_playback_status(&s))
        .unwrap_or(PlaybackStatus::Stopped);

    let parsed_meta = match player_props.get("Metadata") {
        Some(ov) => match <&Value<'_>>::from(ov) {
            Value::Dict(dict) => parse_metadata_dict(dict),
            _ => ParsedMetadata::default(),
        },
        None => ParsedMetadata::default(),
    };

    let position_us = player_props
        .get("Position")
        .and_then(value_to_i64)
        .unwrap_or(0)
        .max(0);

    let track = TrackInfo {
        player_bus_name: bus_name.to_string(),
        player_identity: identity,
        desktop_entry,
        track_id: parsed_meta.track_id,
        title: parsed_meta.title,
        artist: parsed_meta.artist,
        album: parsed_meta.album,
        art_url: parsed_meta.art_url,
        length_us: parsed_meta.length_us,
        position_us,
        position_updated_at: Some(Instant::now()),
        status,
        can_go_next: player_props
            .get("CanGoNext")
            .and_then(value_to_bool)
            .unwrap_or(true),
        can_go_previous: player_props
            .get("CanGoPrevious")
            .and_then(value_to_bool)
            .unwrap_or(true),
        can_play: player_props
            .get("CanPlay")
            .and_then(value_to_bool)
            .unwrap_or(true),
        can_pause: player_props
            .get("CanPause")
            .and_then(value_to_bool)
            .unwrap_or(true),
        can_seek: player_props
            .get("CanSeek")
            .and_then(value_to_bool)
            .unwrap_or(false),
    };

    Ok(PlayerEntry {
        bus_name: bus_name.to_string(),
        owner,
        track,
    })
}

async fn fetch_player_position(conn: &Connection, bus_name: &str) -> Result<i64, MprisError> {
    let reply = conn
        .call_method(
            Some(bus_name),
            MPRIS_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(MPRIS_PLAYER_IFACE, "Position"),
        )
        .await?;
    let val: OwnedValue = reply.body().deserialize()?;
    Ok(value_to_i64(&val).unwrap_or(0).max(0))
}

async fn execute_player_command(
    conn: &Connection,
    bus_name: &str,
    cmd: &UiCommand,
) -> Result<(), MprisError> {
    match cmd {
        UiCommand::PlayPause => {
            conn.call_method(
                Some(bus_name),
                MPRIS_PATH,
                Some(MPRIS_PLAYER_IFACE),
                "PlayPause",
                &(),
            )
            .await?;
        }
        UiCommand::Next => {
            conn.call_method(
                Some(bus_name),
                MPRIS_PATH,
                Some(MPRIS_PLAYER_IFACE),
                "Next",
                &(),
            )
            .await?;
        }
        UiCommand::Previous => {
            conn.call_method(
                Some(bus_name),
                MPRIS_PATH,
                Some(MPRIS_PLAYER_IFACE),
                "Previous",
                &(),
            )
            .await?;
        }
        UiCommand::Seek { offset_us } => {
            conn.call_method(
                Some(bus_name),
                MPRIS_PATH,
                Some(MPRIS_PLAYER_IFACE),
                "Seek",
                &(offset_us,),
            )
            .await?;
        }
        UiCommand::SetPosition {
            track_id,
            position_us,
        } => {
            let path = ObjectPath::try_from(track_id.as_str())
                .map_err(|e| MprisError::InvalidTrackPath(track_id.clone(), e))?;
            conn.call_method(
                Some(bus_name),
                MPRIS_PATH,
                Some(MPRIS_PLAYER_IFACE),
                "SetPosition",
                &(&path, *position_us),
            )
            .await?;
        }
        UiCommand::CyclePlayer
        | UiCommand::DismissNotification { .. }
        | UiCommand::InvokeNotificationAction { .. }
        | UiCommand::ActivateApp { .. }
        | UiCommand::RequestArt { .. }
        | UiCommand::Quit => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Str;

    fn make_track(bus: &str, status: PlaybackStatus, title: &str) -> TrackInfo {
        TrackInfo {
            player_bus_name: bus.into(),
            player_identity: fallback_identity_from_bus(bus),
            desktop_entry: None,
            track_id: Some("/org/mpris/Track/1".into()),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            art_url: None,
            length_us: 120_000_000,
            position_us: 0,
            position_updated_at: None,
            status,
            can_go_next: true,
            can_go_previous: true,
            can_play: true,
            can_pause: true,
            can_seek: true,
        }
    }

    #[test]
    fn parses_mpris_metadata_fields() {
        let mut map: HashMap<String, OwnedValue> = HashMap::new();
        map.insert(
            "xesam:title".into(),
            Value::from("Hack the Planet")
                .try_to_owned()
                .expect("owned"),
        );
        map.insert(
            "xesam:artist".into(),
            Value::from(vec![Str::from("Orbital"), Str::from("Underworld")])
                .try_to_owned()
                .expect("owned"),
        );
        map.insert(
            "xesam:album".into(),
            Value::from("Soundtrack").try_to_owned().expect("owned"),
        );
        map.insert(
            "mpris:artUrl".into(),
            Value::from("file:///tmp/cover.png")
                .try_to_owned()
                .expect("owned"),
        );
        map.insert(
            "mpris:length".into(),
            Value::U64(185_000_000).try_to_owned().expect("owned"),
        );
        let obj_path = ObjectPath::try_from("/org/mpris/Track/42").expect("obj path");
        map.insert(
            "mpris:trackid".into(),
            Value::ObjectPath(obj_path).try_to_owned().expect("owned"),
        );

        let parsed = parse_metadata_map(&map);
        assert_eq!(parsed.title, "Hack the Planet");
        assert_eq!(parsed.artist, "Orbital, Underworld");
        assert_eq!(parsed.album, "Soundtrack");
        assert_eq!(parsed.art_url.as_deref(), Some("file:///tmp/cover.png"));
        assert_eq!(parsed.length_us, 185_000_000);
        assert_eq!(parsed.track_id.as_deref(), Some("/org/mpris/Track/42"));
    }

    #[test]
    fn prioritizes_playing_over_paused_and_respects_preferred_tiebreak() {
        let paused = make_track("org.mpris.MediaPlayer2.vlc", PlaybackStatus::Paused, "A");
        let playing = make_track(
            "org.mpris.MediaPlayer2.spotify",
            PlaybackStatus::Playing,
            "B",
        );
        let playing2 = make_track(
            "org.mpris.MediaPlayer2.firefox",
            PlaybackStatus::Playing,
            "C",
        );

        let list = [&paused, &playing, &playing2];
        let chosen = select_active_player(&list, Some("org.mpris.MediaPlayer2.vlc"));
        assert_eq!(
            chosen.map(|t| t.player_bus_name.as_str()),
            Some("org.mpris.MediaPlayer2.firefox")
        );

        let chosen_pref = select_active_player(&list, Some("org.mpris.MediaPlayer2.spotify"));
        assert_eq!(
            chosen_pref.map(|t| t.player_bus_name.as_str()),
            Some("org.mpris.MediaPlayer2.spotify")
        );
    }

    #[test]
    fn fallback_identity_formats_bus_name() {
        assert_eq!(
            fallback_identity_from_bus("org.mpris.MediaPlayer2.spotify.instance1"),
            "Spotify"
        );
    }

    #[test]
    fn filters_noop_property_updates() {
        let mut track = make_track(
            "org.mpris.MediaPlayer2.spotify",
            PlaybackStatus::Playing,
            "A",
        );
        let mut changed = HashMap::new();
        changed.insert("Volume", Value::F64(0.8));
        changed.insert("Shuffle", Value::Bool(true));
        changed.insert("PlaybackStatus", Value::from("Playing"));
        let mut needs_pos = false;
        assert!(!apply_property_updates(
            &mut track,
            &changed,
            &mut needs_pos
        ));
        assert!(!needs_pos);

        changed.insert("PlaybackStatus", Value::from("Paused"));
        assert!(apply_property_updates(&mut track, &changed, &mut needs_pos));
        assert!(needs_pos);
        assert_eq!(track.status, PlaybackStatus::Paused);
    }
}
