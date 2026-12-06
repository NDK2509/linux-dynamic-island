use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::art::DecodedArt;
use crate::ui::layout::{target_dimensions, IslandLayoutMetrics};

pub const MAX_NOTIFICATION_QUEUE: usize = 8;
pub const SPRING_STIFFNESS: f64 = 280.0;
pub const SPRING_DAMPING: f64 = 26.0;
pub const MAX_FRAME_DT_SECS: f64 = 0.032;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IslandMode {
    Hidden,
    #[default]
    Idle,
    MusicCompact,
    MusicExpanded,
    Notification,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityTarget {
    Music,
    Notification(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    #[default]
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackInfo {
    pub player_bus_name: String,
    pub player_identity: String,
    pub desktop_entry: Option<String>,
    pub track_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: Option<String>,
    pub length_us: i64,
    pub position_us: i64,
    pub position_updated_at: Option<Instant>,
    pub status: PlaybackStatus,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_seek: bool,
}

impl TrackInfo {
    /// Returns the estimated playback position in microseconds at `now`.
    pub fn effective_position_us(&self, now: Instant) -> i64 {
        let base = self.position_us.max(0);
        let pos = if self.status == PlaybackStatus::Playing {
            if let Some(updated_at) = self.position_updated_at {
                let elapsed_us = now.saturating_duration_since(updated_at).as_micros() as i64;
                base.saturating_add(elapsed_us)
            } else {
                base
            }
        } else {
            base
        };

        if self.length_us > 0 {
            pos.clamp(0, self.length_us)
        } else {
            pos.max(0)
        }
    }

    /// Returns normalized playback progress in `0.0..=1.0`.
    pub fn progress_ratio(&self, now: Instant) -> f64 {
        if self.length_us <= 0 {
            return 0.0;
        }
        (self.effective_position_us(now) as f64 / self.length_us as f64).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPayload {
    pub id: u32,
    pub replaces_id: u32,
    pub app_name: String,
    pub desktop_entry: Option<String>,
    pub summary: String,
    pub body: String,
    pub app_icon: String,
    pub urgency: Urgency,
    /// Raw timeout from Freedesktop spec: -1 = server default, 0 = never expire, >0 = ms.
    pub raw_timeout_ms: i32,
    pub has_default_action: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationItem {
    pub id: u32,
    pub replaces_id: u32,
    pub app_name: String,
    pub app_name_upper: String,
    pub desktop_entry: Option<String>,
    pub summary: String,
    pub body: String,
    pub app_icon: String,
    pub urgency: Urgency,
    /// `None` means persistent (no auto-dismiss). `Some(ms)` auto-dismisses after `ms`.
    pub expire_timeout_ms: Option<u64>,
    pub elapsed_ms: u64,
    pub has_default_action: bool,
}

impl NotificationItem {
    pub fn from_payload(payload: NotificationPayload, default_timeout_ms: u64) -> Self {
        let expire_timeout_ms = match payload.raw_timeout_ms {
            t if t < 0 => Some(default_timeout_ms),
            0 => None,
            t => Some(t as u64),
        };
        let app_name_upper = payload.app_name.to_uppercase();

        Self {
            id: payload.id,
            replaces_id: payload.replaces_id,
            app_name: payload.app_name,
            app_name_upper,
            desktop_entry: payload.desktop_entry,
            summary: payload.summary,
            body: payload.body,
            app_icon: payload.app_icon,
            urgency: payload.urgency,
            expire_timeout_ms,
            elapsed_ms: 0,
            has_default_action: payload.has_default_action,
        }
    }

    pub fn remaining_ms(&self) -> Option<u64> {
        self.expire_timeout_ms
            .map(|total| total.saturating_sub(self.elapsed_ms))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpringScalar {
    pub value: f64,
    pub target: f64,
    pub velocity: f64,
    pub stiffness: f64,
    pub damping: f64,
    pub epsilon: f64,
}

impl SpringScalar {
    pub fn new(initial: f64, epsilon: f64) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            stiffness: SPRING_STIFFNESS,
            damping: SPRING_DAMPING,
            epsilon,
        }
    }

    pub fn set_target(&mut self, target: f64) {
        self.target = target;
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() <= self.epsilon
            && self.velocity.abs() <= self.epsilon * 4.0
    }

    /// Advances the 2nd-order damped spring with clamped `dt <= 32 ms`.
    /// Returns `true` if still animating, `false` once snapped cleanly to target.
    pub fn step(&mut self, dt_secs: f64) -> bool {
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let dt = dt_secs.clamp(0.0, MAX_FRAME_DT_SECS);
        if dt <= 0.0 {
            return true;
        }

        let force = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
        self.velocity += force * dt;
        self.value += self.velocity * dt;

        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelDockInfo {
    pub center_x: i32,
    pub top_y: i32,
    pub slot_width: i32,
    pub slot_height: i32,
}

#[derive(Debug, Clone)]
pub enum BackendEvent {
    MprisUpdated {
        track: Option<TrackInfo>,
        player_count: usize,
    },
    NotificationReceived(NotificationPayload),
    NotificationClosed {
        id: u32,
        reason: u32,
    },
    ArtLoaded {
        url: String,
        art: Option<Arc<DecodedArt>>,
    },
    PanelDock(PanelDockInfo),
    PanelUndock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCommand {
    PlayPause,
    Next,
    Previous,
    Seek {
        offset_us: i64,
    },
    SetPosition {
        track_id: String,
        position_us: i64,
    },
    CyclePlayer,
    DismissNotification {
        id: u32,
    },
    InvokeNotificationAction {
        id: u32,
        action_key: String,
    },
    ActivateApp {
        desktop_entry: Option<String>,
        app_name: String,
        app_icon: String,
        mpris_bus_name: Option<String>,
    },
    RequestArt {
        url: String,
    },
    Quit,
}

#[derive(Debug)]
pub struct IslandState {
    pub mode: IslandMode,
    pub card_expanded: bool,
    pub focused_activity: Option<ActivityTarget>,
    pub user_pinned_card: bool,
    pub hovered: bool,
    pub pointer_x: f64,
    pub pointer_y: f64,
    pub track: Option<TrackInfo>,
    pub player_count: usize,
    pub art: Option<Arc<DecodedArt>>,
    pub art_url: Option<String>,
    pub notifications: VecDeque<NotificationItem>,
    pub auto_hide_when_idle: bool,
    pub default_notification_timeout_ms: u64,
    pub base_opacity: f64,
    pub pinned: bool,
    pub dragging: bool,
    pub resizing: bool,
    pub panel_dock: Option<PanelDockInfo>,

    pub width: SpringScalar,
    pub height: SpringScalar,
    pub opacity: SpringScalar,
    pub expand_progress: SpringScalar,
    pub notif_progress: SpringScalar,

    pub eq_phase: f64,
    pub seek_drag_ratio: Option<f64>,
    last_notif_tick_at: Option<Instant>,
}

impl IslandState {
    pub fn new(
        auto_hide_when_idle: bool,
        default_notification_timeout_ms: u64,
        base_opacity: f64,
    ) -> Self {
        let initial_mode = if auto_hide_when_idle {
            IslandMode::Hidden
        } else {
            IslandMode::Idle
        };
        let (init_w, init_h) = target_dimensions(initial_mode);
        let init_alpha = if initial_mode == IslandMode::Hidden {
            0.0
        } else {
            base_opacity
        };

        Self {
            mode: initial_mode,
            card_expanded: false,
            focused_activity: None,
            user_pinned_card: false,
            hovered: false,
            pointer_x: IslandLayoutMetrics::WINDOW_WIDTH * 0.5,
            pointer_y: 20.0,
            track: None,
            player_count: 0,
            art: None,
            art_url: None,
            notifications: VecDeque::with_capacity(MAX_NOTIFICATION_QUEUE),
            auto_hide_when_idle,
            default_notification_timeout_ms,
            base_opacity: base_opacity.clamp(0.4, 1.0),
            pinned: true,
            dragging: false,
            resizing: false,
            panel_dock: None,

            width: SpringScalar::new(init_w, 0.15),
            height: SpringScalar::new(init_h, 0.15),
            opacity: SpringScalar::new(init_alpha, 0.004),
            expand_progress: SpringScalar::new(0.0, 0.004),
            notif_progress: SpringScalar::new(0.0, 0.004),

            eq_phase: 0.0,
            seek_drag_ratio: None,
            last_notif_tick_at: None,
        }
    }

    /// Returns the currently focused notification, falling back to the newest queued notification.
    pub fn active_notification(&self) -> Option<&NotificationItem> {
        if let Some(ActivityTarget::Notification(id)) = self.focused_activity {
            if let Some(item) = self.notifications.iter().find(|n| n.id == id) {
                return Some(item);
            }
        }
        self.notifications.back()
    }

    pub fn notification_by_id(&self, id: u32) -> Option<&NotificationItem> {
        self.notifications.iter().find(|n| n.id == id)
    }

    pub fn has_active_music(&self) -> bool {
        self.track
            .as_ref()
            .is_some_and(|t| t.status != PlaybackStatus::Stopped)
    }

    pub fn is_playing(&self) -> bool {
        self.track
            .as_ref()
            .is_some_and(|t| t.status == PlaybackStatus::Playing)
    }

    /// Returns the active focused target (validated against live music/notifications).
    pub fn resolved_focus(&self) -> Option<ActivityTarget> {
        match self.focused_activity {
            Some(ActivityTarget::Notification(id))
                if self.notifications.iter().any(|n| n.id == id) =>
            {
                Some(ActivityTarget::Notification(id))
            }
            Some(ActivityTarget::Music) if self.has_active_music() => Some(ActivityTarget::Music),
            _ => {
                if let Some(newest) = self.notifications.back() {
                    Some(ActivityTarget::Notification(newest.id))
                } else if self.has_active_music() {
                    Some(ActivityTarget::Music)
                } else {
                    None
                }
            }
        }
    }

    /// Returns all active activities in display order: `[primary_pill, sat_1, sat_2, ...]`.
    /// Notifications are ordered newest-first so recent apps sit prominently beside the pill.
    pub fn ordered_activities(&self) -> Vec<ActivityTarget> {
        let mut out = Vec::with_capacity(self.notifications.len() + 1);
        let Some(focus) = self.resolved_focus() else {
            return out;
        };
        out.push(focus);

        for notif in self.notifications.iter().rev() {
            let target = ActivityTarget::Notification(notif.id);
            if target != focus {
                out.push(target);
            }
        }

        if self.has_active_music() && focus != ActivityTarget::Music {
            out.push(ActivityTarget::Music);
        }
        out
    }

    pub fn effective_mode(&self) -> IslandMode {
        match self.resolved_focus() {
            Some(ActivityTarget::Notification(_)) => IslandMode::Notification,
            Some(ActivityTarget::Music) => {
                if self.card_expanded {
                    IslandMode::MusicExpanded
                } else {
                    IslandMode::MusicCompact
                }
            }
            None => {
                if self.auto_hide_when_idle && self.pinned && self.panel_dock.is_none() {
                    IslandMode::Hidden
                } else {
                    IslandMode::Idle
                }
            }
        }
    }

    pub fn target_dimensions_for(&self, mode: IslandMode) -> (f64, f64) {
        let (mut w, mut h) = match mode {
            IslandMode::Notification if self.card_expanded => (396.0, 126.0),
            _ => target_dimensions(mode),
        };
        if !self.card_expanded {
            if let Some(dock) = self.panel_dock {
                let panel_h = (dock.slot_height as f64 - 4.0).clamp(26.0, 34.0);
                match mode {
                    IslandMode::Idle => {
                        w = w.min((dock.slot_width as f64).max(120.0));
                        h = panel_h;
                    }
                    IslandMode::MusicCompact | IslandMode::Notification => {
                        if dock.slot_width >= 180 {
                            w = w.min(dock.slot_width as f64);
                        }
                        h = panel_h.clamp(28.0, 36.0);
                    }
                    _ => {}
                }
            }
        }
        if !self.pinned && matches!(mode, IslandMode::Idle) {
            w = w.max(204.0);
        }
        (w, h)
    }

    /// Recomputes `mode` and updates all spring targets accordingly.
    pub fn recompute_targets(&mut self) {
        self.focused_activity = self.resolved_focus();
        if self.focused_activity.is_none() {
            self.card_expanded = false;
            self.user_pinned_card = false;
        }

        let next_mode = self.effective_mode();
        self.mode = next_mode;

        let (tw, th) = self.target_dimensions_for(next_mode);
        self.width.set_target(tw);
        self.height.set_target(th);

        let target_alpha = if next_mode == IslandMode::Hidden {
            0.0
        } else {
            self.base_opacity
        };
        self.opacity.set_target(target_alpha);

        self.expand_progress
            .set_target(if self.card_expanded { 1.0 } else { 0.0 });
        self.notif_progress
            .set_target(if next_mode == IslandMode::Notification {
                1.0
            } else {
                0.0
            });
    }

    /// Applies a `BackendEvent` and optionally returns a `UiCommand` (e.g., to request album art).
    pub fn apply_backend_event(&mut self, event: BackendEvent, now: Instant) -> Option<UiCommand> {
        let mut outgoing = None;

        match event {
            BackendEvent::MprisUpdated {
                track,
                player_count,
            } => {
                self.player_count = player_count;
                let new_art_url = track.as_ref().and_then(|t| t.art_url.clone());
                if new_art_url != self.art_url {
                    self.art_url = new_art_url.clone();
                    if let Some(url) = new_art_url {
                        outgoing = Some(UiCommand::RequestArt { url });
                    } else {
                        self.art = None;
                    }
                }
                let has_music = track
                    .as_ref()
                    .is_some_and(|t| t.status != PlaybackStatus::Stopped);
                if !has_music {
                    if self.focused_activity == Some(ActivityTarget::Music) {
                        self.card_expanded = false;
                        self.focused_activity = None;
                    }
                    self.seek_drag_ratio = None;
                } else if self.focused_activity.is_none() && self.notifications.is_empty() {
                    self.focused_activity = Some(ActivityTarget::Music);
                }
                self.track = track;
            }
            BackendEvent::NotificationReceived(payload) => {
                self.flush_notification_elapsed(now);
                let new_id = payload.id;
                let item =
                    NotificationItem::from_payload(payload, self.default_notification_timeout_ms);
                self.push_notification(item);
                self.focused_activity = Some(ActivityTarget::Notification(new_id));
                self.card_expanded = true;
                self.user_pinned_card = false;
                self.last_notif_tick_at = if !self.hovered { Some(now) } else { None };
            }
            BackendEvent::NotificationClosed { id, reason } => {
                tracing::debug!(id, reason, "removing closed notification");
                self.flush_notification_elapsed(now);
                self.remove_notification_by_id(id);
                if self.focused_activity == Some(ActivityTarget::Notification(id)) {
                    self.focused_activity = None;
                    if self.notifications.is_empty() {
                        self.card_expanded = false;
                        self.user_pinned_card = false;
                    }
                }
            }
            BackendEvent::ArtLoaded { url, art } => {
                if self.art_url.as_deref() == Some(url.as_str()) {
                    self.art = art;
                }
            }
            BackendEvent::PanelDock(info) => {
                self.panel_dock = Some(info);
                self.pinned = true;
            }
            BackendEvent::PanelUndock => {
                self.panel_dock = None;
            }
        }

        self.recompute_targets();
        outgoing
    }

    pub fn focus_activity(&mut self, target: ActivityTarget, expand: bool, now: Instant) {
        self.flush_notification_elapsed(now);
        match target {
            ActivityTarget::Music if self.has_active_music() => {
                self.focused_activity = Some(ActivityTarget::Music);
                self.card_expanded = expand;
                self.user_pinned_card = false;
            }
            ActivityTarget::Notification(id) if self.notifications.iter().any(|n| n.id == id) => {
                self.focused_activity = Some(ActivityTarget::Notification(id));
                self.card_expanded = expand;
                self.user_pinned_card = expand;
            }
            _ => return,
        }
        self.recompute_targets();
    }

    pub fn cycle_next_notification(&mut self, now: Instant) {
        if self.notifications.is_empty() {
            return;
        }
        let next_id = match self.focused_activity {
            Some(ActivityTarget::Notification(curr)) => {
                if let Some(pos) = self.notifications.iter().position(|n| n.id == curr) {
                    let prev_idx = if pos == 0 {
                        self.notifications.len() - 1
                    } else {
                        pos - 1
                    };
                    self.notifications[prev_idx].id
                } else {
                    self.notifications.back().map(|n| n.id).unwrap_or(0)
                }
            }
            _ => self.notifications.back().map(|n| n.id).unwrap_or(0),
        };
        self.focus_activity(ActivityTarget::Notification(next_id), true, now);
    }

    pub fn set_card_expanded(&mut self, expanded: bool) {
        if self.resolved_focus().is_some() {
            self.card_expanded = expanded;
            if !expanded {
                self.user_pinned_card = false;
            }
            self.recompute_targets();
        }
    }

    pub fn toggle_expand(&mut self) {
        if self.resolved_focus().is_some() {
            let next = !self.card_expanded;
            self.set_card_expanded(next);
        }
    }

    pub fn set_pinned(&mut self, pinned: bool) {
        if self.pinned != pinned {
            self.pinned = pinned;
            if pinned {
                self.dragging = false;
                self.resizing = false;
            }
            self.recompute_targets();
        }
    }

    pub fn set_auto_hide(&mut self, auto_hide: bool) {
        if self.auto_hide_when_idle != auto_hide {
            self.auto_hide_when_idle = auto_hide;
            self.recompute_targets();
        }
    }

    pub fn set_hovered(&mut self, hovered: bool, now: Instant) {
        if self.hovered == hovered {
            return;
        }
        self.flush_notification_elapsed(now);
        self.hovered = hovered;
        self.last_notif_tick_at =
            if !hovered && !self.user_pinned_card && !self.notifications.is_empty() {
                Some(now)
            } else {
                None
            };
    }

    pub fn dismiss_notification_by_id(&mut self, id: u32, now: Instant) -> Option<u32> {
        self.flush_notification_elapsed(now);
        let removed = self.remove_notification_by_id(id).then_some(id);
        if self.focused_activity == Some(ActivityTarget::Notification(id)) {
            self.focused_activity = self
                .notifications
                .back()
                .map(|n| ActivityTarget::Notification(n.id));
            if self.focused_activity.is_none() {
                self.card_expanded = false;
                self.user_pinned_card = false;
            }
        }
        self.last_notif_tick_at =
            if !self.hovered && !self.user_pinned_card && !self.notifications.is_empty() {
                Some(now)
            } else {
                None
            };
        self.recompute_targets();
        removed
    }

    pub fn dismiss_active_notification(&mut self, now: Instant) -> Option<u32> {
        let id = self.active_notification().map(|n| n.id)?;
        self.dismiss_notification_by_id(id, now)
    }

    pub fn dismiss_all_notifications(&mut self, now: Instant) -> Vec<u32> {
        self.flush_notification_elapsed(now);
        let ids: Vec<u32> = self.notifications.iter().map(|n| n.id).collect();
        self.notifications.clear();
        self.last_notif_tick_at = None;
        if matches!(self.focused_activity, Some(ActivityTarget::Notification(_))) {
            self.focused_activity = None;
            self.card_expanded = false;
            self.user_pinned_card = false;
        }
        self.recompute_targets();
        ids
    }

    /// Accumulates elapsed display time for notifications (paused while hovered or
    /// user-pinned) and pops expired items. Returns IDs of expired notifications.
    pub fn expire_notifications_at(&mut self, now: Instant) -> Vec<u32> {
        self.flush_notification_elapsed(now);
        if self.hovered || self.user_pinned_card {
            return Vec::new();
        }
        let mut expired_ids = Vec::new();

        let mut idx = 0;
        while idx < self.notifications.len() {
            if let Some(limit) = self.notifications[idx].expire_timeout_ms {
                if self.notifications[idx].elapsed_ms >= limit {
                    if let Some(popped) = self.notifications.remove(idx) {
                        expired_ids.push(popped.id);
                        continue;
                    }
                }
            }
            idx += 1;
        }

        if !expired_ids.is_empty() {
            if let Some(ActivityTarget::Notification(fid)) = self.focused_activity {
                if !self.notifications.iter().any(|n| n.id == fid) {
                    self.focused_activity = None;
                    if self.notifications.is_empty() {
                        self.card_expanded = false;
                    }
                }
            }
            self.last_notif_tick_at =
                if !self.hovered && !self.user_pinned_card && !self.notifications.is_empty() {
                    Some(now)
                } else {
                    None
                };
            self.recompute_targets();
        }
        expired_ids
    }

    /// Returns milliseconds remaining before the next notification auto-dismisses,
    /// or `None` if hovered, user-pinned, empty, or persistent.
    pub fn next_notification_timeout_remaining_ms(&self) -> Option<u64> {
        if self.hovered || self.user_pinned_card {
            return None;
        }
        self.notifications
            .iter()
            .filter_map(|n| n.remaining_ms())
            .min()
    }

    fn flush_notification_elapsed(&mut self, now: Instant) {
        if self.hovered || self.user_pinned_card {
            self.last_notif_tick_at = None;
            return;
        }
        if let Some(prev) = self.last_notif_tick_at {
            let delta_ms = now.saturating_duration_since(prev).as_millis() as u64;
            for item in &mut self.notifications {
                item.elapsed_ms = item.elapsed_ms.saturating_add(delta_ms);
            }
        }
        self.last_notif_tick_at = if !self.notifications.is_empty() {
            Some(now)
        } else {
            None
        };
    }

    fn push_notification(&mut self, item: NotificationItem) {
        if item.replaces_id > 0 {
            if let Some(existing) = self
                .notifications
                .iter_mut()
                .find(|n| n.id == item.replaces_id)
            {
                *existing = item;
                return;
            }
        }
        if item.id > 0 {
            if let Some(existing) = self.notifications.iter_mut().find(|n| n.id == item.id) {
                *existing = item;
                return;
            }
        }

        while self.notifications.len() >= MAX_NOTIFICATION_QUEUE {
            self.notifications.pop_front();
        }
        self.notifications.push_back(item);
    }

    fn remove_notification_by_id(&mut self, id: u32) -> bool {
        let before = self.notifications.len();
        self.notifications.retain(|n| n.id != id);
        if self.notifications.is_empty() {
            self.last_notif_tick_at = None;
        }
        self.notifications.len() != before
    }

    /// Returns `true` when all geometric/opacity springs have settled.
    pub fn springs_settled(&self) -> bool {
        self.width.is_settled()
            && self.height.is_settled()
            && self.opacity.is_settled()
            && self.expand_progress.is_settled()
            && self.notif_progress.is_settled()
    }

    /// Steps physics springs and equalizer phase by `dt`.
    /// Returns `(springs_moving, keep_going)`.
    pub fn step_animation(&mut self, dt: Duration) -> (bool, bool) {
        let dt_secs = dt.as_secs_f64().clamp(0.0, MAX_FRAME_DT_SECS);
        let mut springs_moving = false;
        springs_moving |= self.width.step(dt_secs);
        springs_moving |= self.height.step(dt_secs);
        springs_moving |= self.opacity.step(dt_secs);
        springs_moving |= self.expand_progress.step(dt_secs);
        springs_moving |= self.notif_progress.step(dt_secs);

        let mut keep_going = springs_moving;
        let eq_visible = self.is_playing() && self.resolved_focus() == Some(ActivityTarget::Music);
        if eq_visible {
            self.eq_phase = (self.eq_phase + dt_secs * 5.2) % (std::f64::consts::TAU * 16.0);
            keep_going = true;
        }

        (springs_moving, keep_going)
    }

    /// Returns `true` whenever springs are moving or the equalizer is actively playing.
    /// When `false`, the 60 Hz render timer can stop cleanly with zero idle wakeups.
    pub fn needs_animation(&self) -> bool {
        let playing_visible =
            self.is_playing() && self.resolved_focus() == Some(ActivityTarget::Music);

        !self.springs_settled() || playing_visible
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(status: PlaybackStatus) -> TrackInfo {
        TrackInfo {
            player_bus_name: "org.mpris.MediaPlayer2.spotify".into(),
            player_identity: "Spotify".into(),
            desktop_entry: Some("spotify".into()),
            track_id: Some("/org/mpris/Track/1".into()),
            title: "Midnight City".into(),
            artist: "M83".into(),
            album: "Hurry Up, We're Dreaming".into(),
            art_url: None,
            length_us: 243_000_000,
            position_us: 60_000_000,
            position_updated_at: None,
            status,
            can_go_next: true,
            can_go_previous: true,
            can_play: true,
            can_pause: true,
            can_seek: true,
        }
    }

    fn sample_notif(id: u32, replaces_id: u32, summary: &str) -> NotificationPayload {
        NotificationPayload {
            id,
            replaces_id,
            app_name: "notify-send".into(),
            desktop_entry: None,
            summary: summary.into(),
            body: "Test body".into(),
            app_icon: String::new(),
            urgency: Urgency::Normal,
            raw_timeout_ms: -1,
            has_default_action: false,
        }
    }

    #[test]
    fn spring_settles_and_stops_animating() {
        let mut spring = SpringScalar::new(100.0, 0.15);
        spring.set_target(300.0);
        assert!(!spring.is_settled());

        let mut steps = 0;
        while spring.step(0.016) && steps < 500 {
            steps += 1;
        }
        assert!(steps < 200, "spring took too many steps: {steps}");
        assert!(spring.is_settled());
        assert!((spring.value - 300.0).abs() < f64::EPSILON);
        assert!((spring.velocity - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn spring_clamps_large_dt_without_exploding() {
        let mut spring = SpringScalar::new(100.0, 0.15);
        spring.set_target(250.0);
        let still_going = spring.step(5.0); // huge stall should clamp to 32ms
        assert!(still_going);
        assert!(spring.value.is_finite());
        assert!(spring.value < 260.0);
    }

    #[test]
    fn priority_rules_and_music_expand_toggle() {
        let now = Instant::now();
        let mut state = IslandState::new(false, 5000, 0.92);
        assert_eq!(state.mode, IslandMode::Idle);

        state.apply_backend_event(
            BackendEvent::MprisUpdated {
                track: Some(sample_track(PlaybackStatus::Playing)),
                player_count: 1,
            },
            now,
        );
        assert_eq!(state.mode, IslandMode::MusicCompact);

        state.toggle_expand();
        assert_eq!(state.mode, IslandMode::MusicExpanded);

        // Notification arrives while music is active -> focuses Notification & keeps Music as satellite
        state.apply_backend_event(
            BackendEvent::NotificationReceived(sample_notif(1, 0, "Build done")),
            now,
        );
        assert_eq!(state.mode, IslandMode::Notification);
        assert!(state.card_expanded);
        assert_eq!(
            state.ordered_activities(),
            vec![ActivityTarget::Notification(1), ActivityTarget::Music]
        );

        // Clicking satellite focuses Music again
        state.focus_activity(ActivityTarget::Music, true, now);
        assert_eq!(state.mode, IslandMode::MusicExpanded);
        assert_eq!(
            state.ordered_activities(),
            vec![ActivityTarget::Music, ActivityTarget::Notification(1)]
        );

        // Dismiss notification -> returns to Music
        assert_eq!(state.dismiss_notification_by_id(1, now), Some(1));
        assert_eq!(state.mode, IslandMode::MusicExpanded);
    }

    #[test]
    fn multiple_notifications_order_newest_first_and_cycle() {
        let now = Instant::now();
        let mut state = IslandState::new(false, 5000, 0.92);
        state.apply_backend_event(
            BackendEvent::MprisUpdated {
                track: Some(sample_track(PlaybackStatus::Playing)),
                player_count: 1,
            },
            now,
        );
        state.apply_backend_event(
            BackendEvent::NotificationReceived(sample_notif(10, 0, "Telegram")),
            now,
        );
        state.apply_backend_event(
            BackendEvent::NotificationReceived(sample_notif(11, 0, "GitHub")),
            now,
        );
        state.apply_backend_event(
            BackendEvent::NotificationReceived(sample_notif(12, 0, "VPN")),
            now,
        );

        assert_eq!(
            state.ordered_activities(),
            vec![
                ActivityTarget::Notification(12),
                ActivityTarget::Notification(11),
                ActivityTarget::Notification(10),
                ActivityTarget::Music,
            ]
        );

        state.cycle_next_notification(now);
        assert_eq!(
            state.focused_activity,
            Some(ActivityTarget::Notification(11))
        );
    }

    #[test]
    fn auto_hide_when_idle_transitions_to_hidden() {
        let now = Instant::now();
        let mut state = IslandState::new(true, 5000, 0.92);
        assert_eq!(state.mode, IslandMode::Hidden);
        assert!((state.opacity.target - 0.0).abs() < f64::EPSILON);

        state.apply_backend_event(
            BackendEvent::NotificationReceived(sample_notif(10, 0, "Alert")),
            now,
        );
        assert_eq!(state.mode, IslandMode::Notification);
        assert!((state.opacity.target - 0.92).abs() < f64::EPSILON);

        state.dismiss_active_notification(now);
        assert_eq!(state.mode, IslandMode::Hidden);
    }

    #[test]
    fn notification_queue_fifo_cap_and_replaces_id() {
        let now = Instant::now();
        let mut state = IslandState::new(false, 5000, 0.92);

        for i in 1..=10 {
            state.apply_backend_event(
                BackendEvent::NotificationReceived(sample_notif(i, 0, &format!("Msg {i}"))),
                now,
            );
        }
        assert_eq!(state.notifications.len(), MAX_NOTIFICATION_QUEUE);
        // Oldest 1 & 2 evicted; oldest remaining in queue is 3, newest focused is 10
        assert_eq!(state.notifications.front().map(|n| n.id), Some(3));
        assert_eq!(state.active_notification().map(|n| n.id), Some(10));

        // replaces_id updates item 5 in place without growing queue
        state.apply_backend_event(
            BackendEvent::NotificationReceived(sample_notif(5, 5, "Updated 5")),
            now,
        );
        assert_eq!(state.notifications.len(), MAX_NOTIFICATION_QUEUE);
        assert_eq!(
            state
                .notifications
                .iter()
                .find(|n| n.id == 5)
                .map(|n| n.summary.as_str()),
            Some("Updated 5")
        );
    }

    #[test]
    fn hover_pauses_notification_auto_dismiss() {
        let t0 = Instant::now();
        let mut state = IslandState::new(false, 3000, 0.92);
        state.apply_backend_event(
            BackendEvent::NotificationReceived(sample_notif(1, 0, "Hello")),
            t0,
        );

        let t1 = t0 + Duration::from_millis(1500);
        assert!(state.expire_notifications_at(t1).is_empty());
        assert_eq!(state.next_notification_timeout_remaining_ms(), Some(1500));

        // Hover pauses timer
        state.set_hovered(true, t1);
        assert_eq!(state.next_notification_timeout_remaining_ms(), None);

        let t2 = t1 + Duration::from_secs(10);
        assert!(state.expire_notifications_at(t2).is_empty());
        assert_eq!(state.notifications.len(), 1);

        // Unhover resumes with remaining 1500ms
        state.set_hovered(false, t2);
        assert_eq!(state.next_notification_timeout_remaining_ms(), Some(1500));

        let t3 = t2 + Duration::from_millis(1600);
        assert_eq!(state.expire_notifications_at(t3), vec![1]);
        assert!(state.notifications.is_empty());
        assert_eq!(state.mode, IslandMode::Idle);
    }
}
