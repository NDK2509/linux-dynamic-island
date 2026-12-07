pub mod glass;
pub mod input;
pub mod layout;
pub mod window;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use tokio::sync::mpsc;
use tracing::{debug, info, warn, Level};

use crate::config::{AppConfig, PlacementMode};
use crate::state::{ActivityTarget, BackendEvent, IslandMode, IslandState, UiCommand};
use crate::ui::glass::RenderCaches;
use crate::ui::input::{
    attach_input_handlers, compute_seek_ratio, dispatch_hit_action, HitOutcome,
};
use crate::ui::layout::{
    compute_hyperos_layout, IslandLayoutMetrics, LayoutParams, PillLayout, Rect,
};
use crate::ui::window::OverlayWindow;

const XWAYLAND_DRAG_MOVE_INTERVAL: Duration = Duration::from_millis(20);

struct DragSession {
    start_root_x: f64,
    start_root_y: f64,
    start_anchor_x: i32,
    start_anchor_y: i32,
    moved: bool,
    alt_initiated: bool,
    last_move_at: Option<Instant>,
    last_modifiers: gdk::ModifierType,
}

struct ResizeSession {
    start_root_x: f64,
    start_root_y: f64,
    start_scale: f64,
    start_pill_w: f64,
    start_pill_h: f64,
    expanded: bool,
}

struct UiInner {
    config: AppConfig,
    config_path: Option<PathBuf>,
    state: IslandState,
    overlay: OverlayWindow,
    caches: RenderCaches,
    cmd_tx: mpsc::Sender<UiCommand>,
    anim_source: Option<glib::SourceId>,
    notif_timer_source: Option<glib::SourceId>,
    last_frame_at: Option<Instant>,
    last_event_at: Option<Instant>,
    last_seek_redraw: Option<(i64, i32)>,
    drag: Option<DragSession>,
    drag_settle_source: Option<glib::SourceId>,
    resize: Option<ResizeSession>,
    context_menu: Option<gtk::Menu>,
    shutting_down: bool,
}

#[derive(Clone)]
pub struct UiController {
    inner: Rc<RefCell<UiInner>>,
}

impl UiController {
    pub fn new(
        config: &AppConfig,
        config_path: Option<PathBuf>,
        cmd_tx: mpsc::Sender<UiCommand>,
    ) -> Self {
        let overlay = OverlayWindow::new(config);
        let mut state = IslandState::new(
            config.auto_hide_when_idle,
            config.notification_timeout_ms,
            config.opacity,
        );
        state.set_pinned(config.pinned);

        let controller = Self {
            inner: Rc::new(RefCell::new(UiInner {
                config: config.clone(),
                config_path,
                state,
                overlay: overlay.clone(),
                caches: RenderCaches::new(),
                cmd_tx,
                anim_source: None,
                notif_timer_source: None,
                last_frame_at: None,
                last_event_at: None,
                last_seek_redraw: None,
                drag: None,
                drag_settle_source: None,
                resize: None,
                context_menu: None,
                shutting_down: false,
            })),
        };

        // Cairo render callback (no duplicate sync_pill_regions here)
        {
            let ctrl = controller.clone();
            overlay.drawing_area.connect_draw(move |_, cr| {
                let debug_timing = tracing::enabled!(Level::DEBUG);
                let draw_start = debug_timing.then(Instant::now);

                let event_to_draw_us = {
                    let mut inner = ctrl.inner.borrow_mut();
                    let composited = inner.overlay.is_composited();
                    let scale = inner.overlay.scale();
                    let layout = current_layout(&inner.state);
                    let UiInner {
                        ref state,
                        ref mut caches,
                        ref mut last_event_at,
                        ..
                    } = *inner;
                    glass::render_island(cr, state, &layout, composited, scale, caches);
                    last_event_at.take().map(|t| {
                        draw_start
                            .unwrap_or_else(Instant::now)
                            .saturating_duration_since(t)
                            .as_micros() as u64
                    })
                };

                if let Some(start) = draw_start {
                    let draw_us = start.elapsed().as_micros() as u64;
                    if let Some(latency_us) = event_to_draw_us {
                        tracing::debug!(draw_us, event_to_draw_us = latency_us, "frame rendered");
                    } else {
                        tracing::debug!(draw_us, "frame rendered");
                    }
                }
                glib::Propagation::Stop
            });
        }

        attach_input_handlers(&overlay.drawing_area, &controller);
        overlay.show_all();
        controller.sync_regions();
        controller
    }

    pub fn process_backend_events(&self, rx: &Receiver<BackendEvent>) {
        let now = Instant::now();
        let mut commands_to_send = Vec::new();
        let mut received_any = false;
        let mut dock_anchor: Option<(i32, i32, f64)> = None;
        let mut should_reposition = false;

        {
            let mut inner = self.inner.borrow_mut();
            while let Ok(event) = rx.try_recv() {
                received_any = true;
                let was_docked = inner.state.panel_dock.is_some();
                if let Some(cmd) = inner.state.apply_backend_event(event, now) {
                    commands_to_send.push(cmd);
                }
                if let Some(dock) = inner.state.panel_dock {
                    dock_anchor = Some((dock.center_x, dock.top_y, inner.state.width.target));
                } else if was_docked {
                    should_reposition = true;
                }
            }
            if received_any {
                inner.last_event_at = Some(now);
                inner.last_seek_redraw = None;
            }
        }

        if !received_any {
            return;
        }

        if let Some((ax, ay, pw)) = dock_anchor {
            let inner = self.inner.borrow();
            inner.overlay.move_to_anchor(ax, ay, pw);
        } else if should_reposition {
            let inner = self.inner.borrow();
            inner.overlay.position_on_monitor(&inner.config);
        }

        for cmd in commands_to_send {
            self.send_command(cmd);
        }

        self.update_cursor();
        self.sync_regions();
        self.inner
            .borrow()
            .overlay
            .raise_to_top_throttled(Duration::from_millis(250));
        self.sync_timers_and_redraw();
    }

    pub fn on_pointer_enter(&self, px: f64, py: f64) {
        {
            let mut inner = self.inner.borrow_mut();
            let scale = inner.overlay.scale();
            inner.state.pointer_x = px / scale;
            inner.state.pointer_y = py / scale;
            inner.state.set_hovered(true, Instant::now());
        }
        self.inner
            .borrow()
            .overlay
            .raise_to_top_throttled(Duration::from_millis(250));
        self.update_cursor();
        self.reschedule_notification_timer();
        self.queue_draw();
    }

    pub fn on_pointer_leave(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.drag.is_none() {
                inner.state.set_hovered(false, Instant::now());
            }
        }
        self.update_cursor();
        self.reschedule_notification_timer();
        self.queue_draw();
    }

    pub fn on_pointer_motion(
        &self,
        px: f64,
        py: f64,
        root_x: f64,
        root_y: f64,
        modifiers: gdk::ModifierType,
    ) {
        let lost_button1 = {
            let inner = self.inner.borrow();
            (inner.drag.is_some() || inner.resize.is_some())
                && !modifiers.contains(gdk::ModifierType::BUTTON1_MASK)
        };
        if lost_button1 {
            self.on_left_release(px, root_x, root_y);
            return;
        }

        let mut resize_apply: Option<(f64, f64)> = None;
        let mut drag_move: Option<(i32, i32, f64)> = None;
        let mut schedule_settle: Option<Duration> = None;
        let should_redraw = {
            let mut inner = self.inner.borrow_mut();
            let scale = inner.overlay.scale();
            let lx = px / scale;
            let ly = py / scale;
            inner.state.pointer_x = lx;
            inner.state.pointer_y = ly;

            if let Some(ref resize) = inner.resize {
                let new_scale = compute_drag_scale(
                    resize.start_scale,
                    root_x - resize.start_root_x,
                    root_y - resize.start_root_y,
                    resize.start_pill_w,
                    resize.start_pill_h,
                    resize.expanded,
                );
                if (new_scale - scale).abs() >= 0.005 {
                    inner.config.scale = new_scale;
                    inner.last_seek_redraw = None;
                    resize_apply = Some((new_scale, inner.state.width.value));
                }
                false
            } else if inner.drag.is_some() {
                let snap_enabled = !modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                let monitor_rects = inner.overlay.monitor_rects(inner.config.monitor_index);
                let is_xwayland = inner.overlay.is_xwayland();
                let pill_w = inner.state.width.value;
                let UiInner {
                    ref mut drag,
                    ref mut drag_settle_source,
                    ..
                } = *inner;
                if let Some(ref mut drag) = *drag {
                    drag.last_modifiers = modifiers;
                    let (target_x, target_y, past_threshold) = compute_drag_target(
                        drag.start_anchor_x,
                        drag.start_anchor_y,
                        drag.start_root_x,
                        drag.start_root_y,
                        root_x,
                        root_y,
                        snap_enabled,
                        monitor_rects,
                    );
                    if past_threshold {
                        drag.moved = true;
                    }
                    if !is_xwayland {
                        drag_move = Some((target_x, target_y, pill_w));
                    } else {
                        let now = Instant::now();
                        let due = match drag.last_move_at {
                            None => true,
                            Some(prev) => {
                                now.saturating_duration_since(prev) >= XWAYLAND_DRAG_MOVE_INTERVAL
                            }
                        };
                        if due {
                            drag.last_move_at = Some(now);
                            if let Some(src) = drag_settle_source.take() {
                                src.remove();
                            }
                            drag_move = Some((target_x, target_y, pill_w));
                        } else if drag_settle_source.is_none() {
                            let elapsed = drag
                                .last_move_at
                                .map(|prev| now.saturating_duration_since(prev))
                                .unwrap_or_default();
                            let remaining = XWAYLAND_DRAG_MOVE_INTERVAL
                                .saturating_sub(elapsed)
                                .max(Duration::from_millis(4));
                            schedule_settle = Some(remaining);
                        }
                    }
                }
                false
            } else {
                let layout = current_layout(&inner.state);
                if inner.state.seek_drag_ratio.is_some() {
                    if let Some(seek_rect) = layout.seek_bar_rect {
                        inner.state.seek_drag_ratio = Some(compute_seek_ratio(lx, seek_rect));
                    }
                    true
                } else {
                    inner.state.hovered
                }
            }
        };

        if let Some((new_scale, pw)) = resize_apply {
            self.inner.borrow().overlay.set_scale(new_scale, pw);
            self.sync_regions();
            self.update_cursor();
            self.queue_draw();
        } else if let Some((ax, ay, pw)) = drag_move {
            self.inner.borrow().overlay.move_to_anchor(ax, ay, pw);
        } else if let Some(delay) = schedule_settle {
            self.schedule_xwayland_drag_settle(delay);
        } else if self.inner.borrow().resize.is_none() {
            self.update_cursor();
            if should_redraw {
                self.queue_draw();
            }
        }
    }

    fn schedule_xwayland_drag_settle(&self, delay: Duration) {
        let ctrl = self.clone();
        let source_id = glib::timeout_add_local_once(delay, move || {
            use gdk::prelude::{DeviceExt, SeatExt};

            let live_root = gdk::Display::default()
                .and_then(|d| d.default_seat())
                .and_then(|s| s.pointer())
                .map(|p| {
                    let (_, rx, ry) = p.position();
                    (rx as f64, ry as f64)
                });

            let pending_move = {
                let mut inner = ctrl.inner.borrow_mut();
                inner.drag_settle_source = None;
                let Some((rx, ry)) = live_root else {
                    return;
                };
                let monitor_rects = inner.overlay.monitor_rects(inner.config.monitor_index);
                let pill_w = inner.state.width.value;
                let drag = match inner.drag.as_mut() {
                    Some(d) => d,
                    None => return,
                };
                let snap_enabled = !drag.last_modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                let (tx, ty, past_threshold) = compute_drag_target(
                    drag.start_anchor_x,
                    drag.start_anchor_y,
                    drag.start_root_x,
                    drag.start_root_y,
                    rx,
                    ry,
                    snap_enabled,
                    monitor_rects,
                );
                if past_threshold {
                    drag.moved = true;
                }
                drag.last_move_at = Some(Instant::now());
                (tx, ty, pill_w)
            };

            ctrl.inner.borrow().overlay.move_to_anchor(
                pending_move.0,
                pending_move.1,
                pending_move.2,
            );
        });

        let mut inner = self.inner.borrow_mut();
        if let Some(old) = inner.drag_settle_source.replace(source_id) {
            old.remove();
        }
    }

    pub fn on_left_press(
        &self,
        px: f64,
        py: f64,
        root_x: f64,
        root_y: f64,
        modifiers: gdk::ModifierType,
        event_time: u32,
    ) {
        let alt_held = modifiers.contains(gdk::ModifierType::MOD1_MASK);
        let (lx, ly, hit_action) = {
            let inner = self.inner.borrow();
            let scale = inner.overlay.scale();
            let lx = px / scale;
            let ly = py / scale;
            let layout = current_layout(&inner.state);
            (lx, ly, layout.hit_test(lx, ly))
        };

        if hit_action == Some(crate::ui::layout::HitAction::PinPosition) {
            self.pin_current_position();
            return;
        }

        if hit_action == Some(crate::ui::layout::HitAction::ResizeHandle) {
            {
                let mut inner = self.inner.borrow_mut();
                if let Some(src) = inner.drag_settle_source.take() {
                    src.remove();
                }
                inner.drag = None;
                inner.state.dragging = false;
                inner.state.resizing = true;
                let expanded = inner.state.card_expanded && inner.state.height.value >= 72.0;
                inner.resize = Some(ResizeSession {
                    start_root_x: root_x,
                    start_root_y: root_y,
                    start_scale: inner.overlay.scale(),
                    start_pill_w: inner.state.width.value.max(40.0),
                    start_pill_h: inner.state.height.value.max(24.0),
                    expanded,
                });
            }
            self.update_cursor();
            self.queue_draw();
            return;
        }

        let start_drag = {
            let inner = self.inner.borrow();
            (!inner.state.pinned || alt_held) && inner.state.panel_dock.is_none()
        };

        if start_drag {
            let is_wayland = self.inner.borrow().overlay.is_wayland();
            if is_wayland {
                let overlay = {
                    let mut inner = self.inner.borrow_mut();
                    if inner.state.pinned {
                        inner.state.set_pinned(false);
                    }
                    inner.config.pinned = false;
                    inner.overlay.clone()
                };
                self.update_cursor();
                self.sync_regions();
                self.sync_timers_and_redraw();
                overlay.begin_native_move_drag(1, root_x, root_y, event_time);
                return;
            }

            {
                let mut inner = self.inner.borrow_mut();
                if let Some(src) = inner.drag_settle_source.take() {
                    src.remove();
                }
                if inner.state.pinned {
                    inner.state.set_pinned(false);
                }
                let (ax, ay) = inner.overlay.current_anchor();
                inner.state.dragging = true;
                inner.drag = Some(DragSession {
                    start_root_x: root_x,
                    start_root_y: root_y,
                    start_anchor_x: ax,
                    start_anchor_y: ay,
                    moved: false,
                    alt_initiated: alt_held,
                    last_move_at: None,
                    last_modifiers: modifiers,
                });
            }
            self.update_cursor();
            self.sync_regions();
            self.sync_timers_and_redraw();
            return;
        }

        self.handle_hit_click(lx, ly);
    }

    fn handle_hit_click(&self, px: f64, py: f64) {
        let outcome = {
            let inner = self.inner.borrow();
            let layout = current_layout(&inner.state);
            let active = inner.state.active_notification();
            match layout.hit_test(px, py) {
                Some(action) => dispatch_hit_action(
                    action,
                    px,
                    &layout,
                    active.map(|n| n.id),
                    active.is_some_and(|n| n.has_default_action),
                ),
                None => HitOutcome::None,
            }
        };

        match outcome {
            HitOutcome::None | HitOutcome::ResizeHandle => {}
            HitOutcome::PinPosition => self.pin_current_position(),
            HitOutcome::ToggleExpand => {
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.state.toggle_expand();
                    inner.last_seek_redraw = None;
                }
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            HitOutcome::CollapseCard => {
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.state.set_card_expanded(false);
                    inner.last_seek_redraw = None;
                }
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            HitOutcome::FocusSatellite(target) => {
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.state.focus_activity(target, true, Instant::now());
                    inner.last_seek_redraw = None;
                }
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            HitOutcome::CycleOverflowNotification => {
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.state.cycle_next_notification(Instant::now());
                }
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            HitOutcome::StartSeek(ratio) => {
                self.inner.borrow_mut().state.seek_drag_ratio = Some(ratio);
                self.queue_draw();
            }
            HitOutcome::Command(cmd) => {
                self.send_command(cmd);
            }
            HitOutcome::DismissNotification(id) => {
                self.inner
                    .borrow_mut()
                    .state
                    .dismiss_notification_by_id(id, Instant::now());
                self.send_command(UiCommand::DismissNotification { id });
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            HitOutcome::DismissAllNotifications => {
                let ids = self
                    .inner
                    .borrow_mut()
                    .state
                    .dismiss_all_notifications(Instant::now());
                for id in ids {
                    self.send_command(UiCommand::DismissNotification { id });
                }
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            HitOutcome::OpenNotification { id, invoke_default }
            | HitOutcome::OpenAppIcon { id, invoke_default } => {
                let app_cmd = {
                    let inner = self.inner.borrow();
                    inner
                        .state
                        .notification_by_id(id)
                        .map(|n| UiCommand::ActivateApp {
                            desktop_entry: n.desktop_entry.clone(),
                            app_name: n.app_name.clone(),
                            app_icon: n.app_icon.clone(),
                            mpris_bus_name: None,
                        })
                };
                if let Some(cmd) = app_cmd {
                    self.send_command(cmd);
                }
                if invoke_default {
                    self.send_command(UiCommand::InvokeNotificationAction {
                        id,
                        action_key: "default".to_string(),
                    });
                }
                self.inner
                    .borrow_mut()
                    .state
                    .dismiss_notification_by_id(id, Instant::now());
                self.send_command(UiCommand::DismissNotification { id });
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            HitOutcome::OpenMusicApp => {
                let app_cmd = {
                    let inner = self.inner.borrow();
                    inner.state.track.as_ref().map(|t| UiCommand::ActivateApp {
                        desktop_entry: t.desktop_entry.clone(),
                        app_name: t.player_identity.clone(),
                        app_icon: String::new(),
                        mpris_bus_name: Some(t.player_bus_name.clone()),
                    })
                };
                if let Some(cmd) = app_cmd {
                    self.send_command(cmd);
                }
            }
        }
    }

    pub fn on_left_release(&self, px: f64, _root_x: f64, _root_y: f64) {
        let finished_resize = {
            let mut inner = self.inner.borrow_mut();
            inner.state.resizing = false;
            inner.resize.take()
        };

        if finished_resize.is_some() {
            {
                let mut inner = self.inner.borrow_mut();
                let scale = inner.overlay.scale();
                inner.config.scale = scale;
                let path = inner.config_path.clone();
                match inner.config.save(path.as_deref()) {
                    Ok(saved_path) => {
                        debug!(scale, path = %saved_path.display(), "drag resize ended");
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to save resized scale to config.toml");
                    }
                }
            }
            self.update_cursor();
            self.sync_regions();
            self.inner.borrow().overlay.raise_to_top();
            self.queue_draw();
            return;
        }

        let finished_drag = {
            let mut inner = self.inner.borrow_mut();
            if let Some(src) = inner.drag_settle_source.take() {
                src.remove();
            }
            inner.state.dragging = false;
            inner.drag.take()
        };

        if let Some(drag) = finished_drag {
            self.update_cursor();
            self.inner.borrow().overlay.raise_to_top();
            if drag.moved || drag.alt_initiated {
                let (ax, ay) = self.inner.borrow().overlay.current_anchor();
                debug!(anchor_x = ax, anchor_y = ay, "drag reposition ended");
                let mut inner = self.inner.borrow_mut();
                inner.config.custom_x = Some(ax);
                inner.config.custom_y = Some(ay);
                inner.config.pinned = false;
                return;
            }
        }

        let seek_cmd = {
            let mut inner = self.inner.borrow_mut();
            let Some(prev_ratio) = inner.state.seek_drag_ratio.take() else {
                return;
            };
            let scale = inner.overlay.scale();
            let lx = px / scale;
            let layout = current_layout(&inner.state);
            let ratio = layout
                .seek_bar_rect
                .map(|r| compute_seek_ratio(lx, r))
                .unwrap_or(prev_ratio);

            inner.state.track.as_ref().and_then(|track| {
                if !track.can_seek || track.length_us <= 0 {
                    return None;
                }
                let target_us = ((track.length_us as f64) * ratio).round() as i64;
                if let Some(track_id) = &track.track_id {
                    Some(UiCommand::SetPosition {
                        track_id: track_id.clone(),
                        position_us: target_us,
                    })
                } else {
                    let current_us = track.effective_position_us(Instant::now());
                    Some(UiCommand::Seek {
                        offset_us: target_us - current_us,
                    })
                }
            })
        };

        if let Some(cmd) = seek_cmd {
            self.send_command(cmd);
        }
        self.queue_draw();
    }

    pub fn on_scroll(&self, delta_y: f64, modifiers: gdk::ModifierType) {
        let allow_scroll_resize = {
            let inner = self.inner.borrow();
            modifiers.contains(gdk::ModifierType::CONTROL_MASK) || !inner.state.pinned
        };
        if !allow_scroll_resize {
            return;
        }
        let next_scale = {
            let inner = self.inner.borrow();
            let step = if delta_y < 0.0 { 0.05 } else { -0.05 };
            inner.overlay.scale() + step
        };
        self.apply_scale(next_scale);
    }

    pub fn on_right_press(&self, px: f64, py: f64, ev: &gdk::EventButton) {
        let sat_target = {
            let inner = self.inner.borrow();
            let scale = inner.overlay.scale();
            let layout = current_layout(&inner.state);
            layout.satellite_at(px / scale, py / scale)
        };
        if let Some(ActivityTarget::Notification(id)) = sat_target {
            let removed = self
                .inner
                .borrow_mut()
                .state
                .dismiss_notification_by_id(id, Instant::now());
            if let Some(id) = removed {
                self.send_command(UiCommand::DismissNotification { id });
                self.sync_regions();
                self.sync_timers_and_redraw();
            }
            return;
        }
        self.show_context_menu(ev);
    }

    pub fn show_context_menu(&self, ev: &gdk::EventButton) {
        let menu = gtk::Menu::new();
        let (notif_count, pinned, is_docked, auto_hide, current_scale) = {
            let inner = self.inner.borrow();
            (
                inner.state.notifications.len(),
                inner.state.pinned,
                inner.state.panel_dock.is_some(),
                inner.state.auto_hide_when_idle,
                inner.overlay.scale(),
            )
        };

        if notif_count > 0 {
            let item = gtk::MenuItem::with_label("Dismiss Notification");
            let ctrl = self.clone();
            item.connect_activate(move |_| {
                let dismissed = ctrl
                    .inner
                    .borrow_mut()
                    .state
                    .dismiss_active_notification(Instant::now());
                if let Some(id) = dismissed {
                    ctrl.send_command(UiCommand::DismissNotification { id });
                    ctrl.sync_regions();
                    ctrl.sync_timers_and_redraw();
                }
            });
            menu.append(&item);

            if notif_count > 1 {
                let clear_all = gtk::MenuItem::with_label(&format!(
                    "Dismiss All Notifications ({notif_count})"
                ));
                let ctrl = self.clone();
                clear_all.connect_activate(move |_| {
                    let ids = ctrl
                        .inner
                        .borrow_mut()
                        .state
                        .dismiss_all_notifications(Instant::now());
                    for id in ids {
                        ctrl.send_command(UiCommand::DismissNotification { id });
                    }
                    ctrl.sync_regions();
                    ctrl.sync_timers_and_redraw();
                });
                menu.append(&clear_all);
            }
            menu.append(&gtk::SeparatorMenuItem::new());
        }

        if !is_docked {
            if pinned {
                let unlock_item = gtk::MenuItem::with_label("Unlock Move & Resize");
                let ctrl = self.clone();
                unlock_item.connect_activate(move |_| {
                    ctrl.unlock_for_reposition();
                });
                menu.append(&unlock_item);
            } else {
                let pin_item = gtk::MenuItem::with_label("Pin Position & Size");
                let ctrl = self.clone();
                pin_item.connect_activate(move |_| {
                    ctrl.pin_current_position();
                });
                menu.append(&pin_item);
            }

            let snap_top = gtk::MenuItem::with_label("Snap to Top Center (Panel)");
            {
                let ctrl = self.clone();
                snap_top.connect_activate(move |_| {
                    ctrl.snap_to_preset(PlacementMode::ScreenTop, 2);
                });
            }
            menu.append(&snap_top);

            let snap_below = gtk::MenuItem::with_label("Snap Below Panel");
            {
                let ctrl = self.clone();
                snap_below.connect_activate(move |_| {
                    ctrl.snap_to_preset(PlacementMode::BelowPanel, 6);
                });
            }
            menu.append(&snap_below);
            menu.append(&gtk::SeparatorMenuItem::new());
        }

        let size_menu = gtk::Menu::new();
        for (label, target_scale) in [
            ("Compact (80%)", 0.80),
            ("Small (90%)", 0.90),
            ("Normal (100%)", 1.00),
            ("Large (115%)", 1.15),
            ("Extra Large (130%)", 1.30),
            ("Huge (150%)", 1.50),
        ] {
            let item = gtk::CheckMenuItem::with_label(label);
            item.set_active((current_scale - target_scale).abs() < 0.025);
            let ctrl = self.clone();
            item.connect_activate(move |_| {
                ctrl.apply_scale(target_scale);
            });
            size_menu.append(&item);
        }
        size_menu.append(&gtk::SeparatorMenuItem::new());
        {
            let inc = gtk::MenuItem::with_label("Increase Size (+5%)");
            let ctrl = self.clone();
            inc.connect_activate(move |_| {
                let s = ctrl.inner.borrow().overlay.scale() + 0.05;
                ctrl.apply_scale(s);
            });
            size_menu.append(&inc);

            let dec = gtk::MenuItem::with_label("Decrease Size (-5%)");
            let ctrl = self.clone();
            dec.connect_activate(move |_| {
                let s = ctrl.inner.borrow().overlay.scale() - 0.05;
                ctrl.apply_scale(s);
            });
            size_menu.append(&dec);
        }
        let size_root = gtk::MenuItem::with_label(&format!("Size ({:.0}%)", current_scale * 100.0));
        size_root.set_submenu(Some(&size_menu));
        menu.append(&size_root);

        let auto_hide_item = gtk::CheckMenuItem::with_label("Auto-hide when idle");
        auto_hide_item.set_active(auto_hide);
        {
            let ctrl = self.clone();
            auto_hide_item.connect_toggled(move |mi| {
                let active = mi.is_active();
                {
                    let mut inner = ctrl.inner.borrow_mut();
                    inner.config.auto_hide_when_idle = active;
                    inner.state.set_auto_hide(active);
                    let path = inner.config_path.clone();
                    if let Err(err) = inner.config.save(path.as_deref()) {
                        warn!(error = %err, "failed to save config.toml");
                    }
                }
                ctrl.sync_regions();
                ctrl.sync_timers_and_redraw();
            });
        }
        menu.append(&auto_hide_item);

        menu.append(&gtk::SeparatorMenuItem::new());
        let quit_item = gtk::MenuItem::with_label("Quit");
        {
            let ctrl = self.clone();
            quit_item.connect_activate(move |_| {
                ctrl.quit();
            });
        }
        menu.append(&quit_item);

        {
            let ctrl = self.clone();
            menu.connect_hide(move |_| {
                ctrl.on_context_menu_closed();
            });
        }
        menu.show_all();
        self.inner.borrow().overlay.set_menu_open(true);
        menu.popup_at_pointer(Some(ev));
        self.inner.borrow_mut().context_menu = Some(menu);
    }

    fn on_context_menu_closed(&self) {
        let overlay = self.inner.borrow().overlay.clone();
        overlay.set_menu_open(false);
        overlay.raise_to_top();
    }

    /// Requests backend shutdown, destroys the GTK overlay window, and exits the GTK main loop.
    pub fn quit(&self) {
        self.send_command(UiCommand::Quit);
        self.shutdown_ui();
    }

    /// Immediately removes active GLib timers, hides & destroys the X11 overlay window, and quits GTK.
    pub fn shutdown_ui(&self) {
        let (menu, window) = {
            let mut inner = self.inner.borrow_mut();
            if inner.shutting_down {
                if gtk::main_level() > 0 {
                    gtk::main_quit();
                }
                return;
            }
            inner.shutting_down = true;
            if let Some(src) = inner.anim_source.take() {
                src.remove();
            }
            if let Some(src) = inner.notif_timer_source.take() {
                src.remove();
            }
            if let Some(src) = inner.drag_settle_source.take() {
                src.remove();
            }
            (inner.context_menu.take(), inner.overlay.window.clone())
        };

        if let Some(m) = menu {
            m.popdown();
        }
        window.hide();
        // SAFETY: Called on the GTK main thread at most once (guarded by `shutting_down`),
        // after removing all GLib timers and dropping our `RefCell` borrow.
        unsafe {
            window.destroy();
        }
        if let Some(display) = gdk::Display::default() {
            display.flush();
        }
        if gtk::main_level() > 0 {
            gtk::main_quit();
        }
    }

    pub fn apply_scale(&self, new_scale: f64) {
        {
            let mut inner = self.inner.borrow_mut();
            let clamped = (new_scale.clamp(0.70, 1.60) * 100.0).round() / 100.0;
            let pill_w = inner.state.width.value;
            inner.overlay.set_scale(clamped, pill_w);
            inner.config.scale = clamped;
            inner.last_seek_redraw = None;
            let path = inner.config_path.clone();
            if let Err(err) = inner.config.save(path.as_deref()) {
                warn!(error = %err, "failed to save scale to config.toml");
            }
        }
        self.sync_regions();
        self.queue_draw();
    }

    pub fn unlock_for_reposition(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.state.set_pinned(false);
            inner.config.pinned = false;
        }
        self.update_cursor();
        self.sync_regions();
        self.sync_timers_and_redraw();
    }

    pub fn pin_current_position(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            let (ax, ay) = inner.overlay.current_anchor();
            inner.state.set_pinned(true);
            inner.config.pinned = true;
            inner.config.custom_x = Some(ax);
            inner.config.custom_y = Some(ay);
            let path = inner.config_path.clone();
            match inner.config.save(path.as_deref()) {
                Ok(saved_path) => {
                    info!(
                        x = ax,
                        y = ay,
                        path = %saved_path.display(),
                        "pinned Dynamic Island position"
                    );
                }
                Err(err) => {
                    warn!(error = %err, "failed to save pinned position to config.toml");
                }
            }
        }
        self.update_cursor();
        self.sync_regions();
        self.sync_timers_and_redraw();
    }

    fn snap_to_preset(&self, placement: PlacementMode, top_margin: i32) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.config.placement = placement;
            inner.config.top_margin = top_margin;
            inner.config.custom_x = None;
            inner.config.custom_y = None;
            inner.config.pinned = true;
            inner.state.set_pinned(true);
            inner.overlay.position_on_monitor(&inner.config);
            let path = inner.config_path.clone();
            if let Err(err) = inner.config.save(path.as_deref()) {
                warn!(error = %err, "failed to save snapped position to config.toml");
            }
        }
        self.update_cursor();
        self.sync_regions();
        self.sync_timers_and_redraw();
    }

    fn update_cursor(&self) {
        let inner = self.inner.borrow();
        let Some(gdk_win) = inner.overlay.drawing_area.window() else {
            return;
        };
        let Some(display) = gdk::Display::default() else {
            return;
        };
        let hover_action = if inner.state.hovered {
            let layout = current_layout(&inner.state);
            layout.hit_test(inner.state.pointer_x, inner.state.pointer_y)
        } else {
            None
        };
        let expanded_card = inner.state.card_expanded && inner.state.height.value >= 72.0;
        let cursor_name = if inner.state.resizing {
            Some(if expanded_card {
                "nwse-resize"
            } else {
                "ew-resize"
            })
        } else if inner.state.dragging {
            Some("grabbing")
        } else if hover_action == Some(crate::ui::layout::HitAction::ResizeHandle) {
            Some(if expanded_card {
                "nwse-resize"
            } else {
                "ew-resize"
            })
        } else if hover_action == Some(crate::ui::layout::HitAction::PinPosition) {
            Some("pointer")
        } else if !inner.state.pinned && inner.state.hovered {
            Some("grab")
        } else if matches!(
            hover_action,
            Some(
                crate::ui::layout::HitAction::OpenAppIcon
                    | crate::ui::layout::HitAction::OpenMusicApp
                    | crate::ui::layout::HitAction::FocusSatellite(_)
                    | crate::ui::layout::HitAction::CycleOverflowNotification
                    | crate::ui::layout::HitAction::DismissNotification
                    | crate::ui::layout::HitAction::DismissAllNotifications
                    | crate::ui::layout::HitAction::PlayPause
                    | crate::ui::layout::HitAction::Prev
                    | crate::ui::layout::HitAction::Next
                    | crate::ui::layout::HitAction::CyclePlayer
            )
        ) {
            Some("pointer")
        } else {
            None
        };
        let cursor = cursor_name.and_then(|name| gdk::Cursor::from_name(&display, name));
        gdk_win.set_cursor(cursor.as_ref());
    }

    fn send_command(&self, cmd: UiCommand) {
        let tx = self.inner.borrow().cmd_tx.clone();
        let _ = tx.try_send(cmd);
    }

    fn queue_draw(&self) {
        self.inner.borrow().overlay.drawing_area.queue_draw();
    }

    fn sync_regions(&self) {
        let inner = self.inner.borrow();
        let layout = current_layout(&inner.state);
        let visible =
            !(inner.state.mode == IslandMode::Hidden && inner.state.opacity.value <= 0.02);
        let regions = layout.visible_regions();
        inner.overlay.sync_pill_regions(&regions, visible);
    }

    fn sync_timers_and_redraw(&self) {
        self.ensure_animation_timer();
        self.reschedule_notification_timer();
        self.queue_draw();
    }

    fn ensure_animation_timer(&self) {
        let should_run = {
            let inner = self.inner.borrow();
            inner.anim_source.is_none() && inner.state.needs_animation()
        };
        if !should_run {
            return;
        }

        self.inner.borrow_mut().last_frame_at = Some(Instant::now());
        let ctrl = self.clone();
        let source_id = glib::timeout_add_local(Duration::from_millis(16), move || {
            let now = Instant::now();
            let mut inner = ctrl.inner.borrow_mut();
            let dt = inner
                .last_frame_at
                .map(|prev| now.saturating_duration_since(prev))
                .unwrap_or_else(|| Duration::from_millis(16));
            inner.last_frame_at = Some(now);

            let was_settled = inner.state.springs_settled();
            let (springs_moving, step_keep_going) = inner.state.step_animation(dt);
            let keep_going = step_keep_going || inner.state.needs_animation();
            if !keep_going {
                inner.anim_source = None;
                inner.last_frame_at = None;
            }

            let layout = current_layout(&inner.state);
            let scale = inner.overlay.scale();
            if !was_settled || springs_moving {
                let visible =
                    !(inner.state.mode == IslandMode::Hidden && inner.state.opacity.value <= 0.02);
                let regions = layout.visible_regions();
                inner.overlay.sync_pill_regions(&regions, visible);
                inner.overlay.drawing_area.queue_draw();
            } else {
                // Springs are settled: invalidate only the animated sub-rects (EQ + changed seekbar).
                if let Some(eq_rect) = layout.eq_rect {
                    queue_rect_area(&inner.overlay.drawing_area, eq_rect, scale, 2);
                }
                if inner.state.resolved_focus() == Some(ActivityTarget::Music)
                    && inner.state.card_expanded
                    && inner.state.is_playing()
                {
                    if let Some(seek_rect) = layout.seek_bar_rect {
                        let seek_key = inner.state.track.as_ref().map(|t| {
                            let pos_us = t.effective_position_us(now);
                            let whole_sec = pos_us / 1_000_000;
                            let ratio = t.progress_ratio(now);
                            let fill_px = (seek_rect.width * ratio).round() as i32;
                            (whole_sec, fill_px)
                        });
                        if seek_key.is_some() && seek_key != inner.last_seek_redraw {
                            inner.last_seek_redraw = seek_key;
                            let padded = Rect::new(
                                seek_rect.x - 42.0,
                                seek_rect.y - 6.0,
                                seek_rect.width + 84.0,
                                seek_rect.height + 12.0,
                            );
                            queue_rect_area(&inner.overlay.drawing_area, padded, scale, 2);
                        }
                    }
                }
            }

            if keep_going {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });

        self.inner.borrow_mut().anim_source = Some(source_id);
    }

    fn reschedule_notification_timer(&self) {
        let remaining_ms = {
            let mut inner = self.inner.borrow_mut();
            if let Some(old) = inner.notif_timer_source.take() {
                old.remove();
            }
            inner.state.next_notification_timeout_remaining_ms()
        };

        let Some(ms) = remaining_ms else {
            return;
        };

        let ctrl = self.clone();
        let source_id =
            glib::timeout_add_local_once(Duration::from_millis(ms.max(16)), move || {
                let expired = {
                    let mut inner = ctrl.inner.borrow_mut();
                    inner.notif_timer_source = None;
                    inner.state.expire_notifications_at(Instant::now())
                };
                for id in expired {
                    ctrl.send_command(UiCommand::DismissNotification { id });
                }
                ctrl.sync_regions();
                ctrl.sync_timers_and_redraw();
            });

        self.inner.borrow_mut().notif_timer_source = Some(source_id);
    }
}

fn queue_rect_area(area: &gtk::DrawingArea, rect: Rect, scale: f64, pad: i32) {
    let x = ((rect.x * scale).floor() as i32 - pad).max(0);
    let y = ((rect.y * scale).floor() as i32 - pad).max(0);
    let w = ((rect.width * scale).ceil() as i32 + pad * 2).max(1);
    let h = ((rect.height * scale).ceil() as i32 + pad * 2).max(1);
    area.queue_draw_area(x, y, w, h);
}

fn current_layout(state: &IslandState) -> PillLayout {
    let activities = state.ordered_activities();
    compute_hyperos_layout(LayoutParams {
        window_w: IslandLayoutMetrics::WINDOW_WIDTH,
        window_h: IslandLayoutMetrics::WINDOW_HEIGHT,
        pill_w: state.width.value,
        pill_h: state.height.value,
        card_expanded: state.card_expanded,
        mode: state.mode,
        activities: &activities,
        notif_count: state.notifications.len(),
        pinned: state.pinned,
    })
}

/// Computes the target `(anchor_x, anchor_y, moved_past_threshold)` for a pointer drag,
/// applying magnetic center and panel-edge snapping unless disabled (e.g., Shift held).
#[allow(clippy::too_many_arguments)]
fn compute_drag_target(
    start_anchor_x: i32,
    start_anchor_y: i32,
    start_root_x: f64,
    start_root_y: f64,
    root_x: f64,
    root_y: f64,
    snap_enabled: bool,
    monitor_rects: Option<(gdk::Rectangle, gdk::Rectangle)>,
) -> (i32, i32, bool) {
    let dx = (root_x - start_root_x).round() as i32;
    let dy = (root_y - start_root_y).round() as i32;
    let moved_past_threshold = dx.abs() >= 3 || dy.abs() >= 3;
    let mut target_x = start_anchor_x + dx;
    let mut target_y = start_anchor_y + dy;

    if snap_enabled {
        if let Some((geom, workarea)) = monitor_rects {
            let mon_cx = geom.x() + geom.width() / 2;
            if (target_x - mon_cx).abs() <= 14 {
                target_x = mon_cx;
            }
            let panel_top_y = geom.y() + 2;
            let below_panel_y = workarea.y() + 6;
            if (target_y - panel_top_y).abs() <= 10 {
                target_y = panel_top_y;
            } else if (target_y - below_panel_y).abs() <= 10 {
                target_y = below_panel_y;
            }
        }
    }

    (target_x, target_y, moved_past_threshold)
}

/// Computes the clamped and 0.01-quantized scale factor during a pointer drag
/// on the resize handle using root-screen pointer deltas.
pub fn compute_drag_scale(
    start_scale: f64,
    dx: f64,
    dy: f64,
    start_pill_w: f64,
    start_pill_h: f64,
    expanded: bool,
) -> f64 {
    let w = start_pill_w.max(1.0);
    let h = start_pill_h.max(1.0);
    let delta_scale = if expanded {
        0.5 * ((2.0 * dx) / w + dy / h)
    } else {
        (2.0 * dx) / w
    };
    (((start_scale + delta_scale).clamp(0.70, 1.60)) * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::{compute_drag_scale, compute_drag_target};

    #[test]
    fn drag_target_snaps_to_center_and_panel_edges_when_enabled() {
        let geom = gdk::Rectangle::new(0, 0, 1920, 1080);
        let workarea = gdk::Rectangle::new(0, 32, 1920, 1048);

        // Near horizontal center (960) and panel_top_y (2): snaps when snap_enabled=true
        let (x, y, moved) = compute_drag_target(
            950,
            10,
            100.0,
            10.0,
            104.0,
            8.0,
            true,
            Some((geom, workarea)),
        );
        assert_eq!((x, y, moved), (960, 2, true));

        // Near below_panel_y (38): snaps to 38
        let (x2, y2, moved2) = compute_drag_target(
            500,
            30,
            100.0,
            10.0,
            100.0,
            12.0,
            true,
            Some((geom, workarea)),
        );
        assert_eq!((x2, y2, moved2), (500, 38, false));

        // Shift disables snapping
        let (x3, y3, moved3) = compute_drag_target(
            950,
            10,
            100.0,
            10.0,
            104.0,
            8.0,
            false,
            Some((geom, workarea)),
        );
        assert_eq!((x3, y3, moved3), (954, 8, true));
    }

    #[test]
    fn drag_scale_compact_tracks_right_edge_and_clamps() {
        let up = compute_drag_scale(1.0, 20.4, 0.0, 204.0, 34.0, false);
        assert!((up - 1.20).abs() < 1e-6);

        let down = compute_drag_scale(1.0, -25.5, 0.0, 204.0, 34.0, false);
        assert!((down - 0.75).abs() < 1e-6);

        assert!((compute_drag_scale(1.0, 500.0, 0.0, 204.0, 34.0, false) - 1.60).abs() < 1e-6);
        assert!((compute_drag_scale(1.0, -500.0, 0.0, 204.0, 34.0, false) - 0.70).abs() < 1e-6);
    }

    #[test]
    fn drag_scale_expanded_combines_horizontal_and_vertical_motion() {
        let diag = compute_drag_scale(1.0, 40.0, 36.0, 400.0, 180.0, true);
        assert!((diag - 1.20).abs() < 1e-6);
    }
}
