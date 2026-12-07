use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gdk::prelude::*;
use gtk::prelude::*;
use tracing::{debug, info, warn};

use crate::config::{AppConfig, PlacementMode};
use crate::ui::layout::{IslandLayoutMetrics, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayBackend {
    X11,
    Wayland,
    Other,
}

pub fn classify_display_type_name(type_name: &str) -> DisplayBackend {
    if type_name.contains("X11") {
        DisplayBackend::X11
    } else if type_name.contains("Wayland") {
        DisplayBackend::Wayland
    } else {
        DisplayBackend::Other
    }
}

pub fn detect_display_backend() -> DisplayBackend {
    gdk::Display::default()
        .map(|d| classify_display_type_name(glib::object::ObjectExt::type_(&d).name()))
        .unwrap_or(DisplayBackend::Other)
}

pub fn is_xwayland_session(backend: DisplayBackend, wayland_display: Option<&OsStr>) -> bool {
    backend == DisplayBackend::X11 && wayland_display.is_some_and(|v| !v.is_empty())
}

#[derive(Debug, Clone)]
pub struct OverlayWindow {
    pub window: gtk::Window,
    pub drawing_area: gtk::DrawingArea,
    backend: DisplayBackend,
    xwayland: bool,
    composited: Rc<RefCell<bool>>,
    last_input_shapes: Rc<RefCell<Vec<Rect>>>,
    last_shape_shapes: Rc<RefCell<Vec<Rect>>>,
    last_win_pos: Rc<RefCell<Option<(i32, i32)>>>,
    visible: Rc<Cell<bool>>,
    menu_open: Rc<Cell<bool>>,
    last_raise_at: Rc<RefCell<Option<Instant>>>,
    anchor: Rc<RefCell<(i32, i32)>>,
    scale: Rc<RefCell<f64>>,
}

pub fn scaled_window_size(scale: f64) -> (i32, i32) {
    let s = scale.clamp(0.70, 1.60);
    (
        (IslandLayoutMetrics::WINDOW_WIDTH * s).ceil() as i32,
        (IslandLayoutMetrics::WINDOW_HEIGHT * s).ceil() as i32,
    )
}

impl OverlayWindow {
    pub fn new(config: &AppConfig) -> Self {
        let init_scale = config.scale.clamp(0.70, 1.60);
        let (win_w, win_h) = scaled_window_size(init_scale);

        let backend = detect_display_backend();
        let xwayland = is_xwayland_session(backend, std::env::var_os("WAYLAND_DISPLAY").as_deref());
        info!(?backend, xwayland, "initialized overlay window backend");

        let window_type = match backend {
            DisplayBackend::Wayland => gtk::WindowType::Toplevel,
            DisplayBackend::X11 | DisplayBackend::Other => gtk::WindowType::Popup,
        };
        let window = gtk::Window::new(window_type);
        window.set_title("Kali Dynamic Island");
        window.set_type_hint(gdk::WindowTypeHint::Notification);
        window.set_decorated(false);
        window.set_accept_focus(false);
        window.set_focus_on_map(false);
        window.set_skip_taskbar_hint(true);
        window.set_skip_pager_hint(true);
        window.set_keep_above(true);
        window.stick();
        window.set_app_paintable(true);
        window.set_resizable(false);
        window.set_default_size(win_w, win_h);
        window.add_events(gdk::EventMask::VISIBILITY_NOTIFY_MASK);

        let drawing_area = gtk::DrawingArea::new();
        drawing_area.set_size_request(win_w, win_h);
        drawing_area.add_events(
            gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK
                | gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::SCROLL_MASK
                | gdk::EventMask::SMOOTH_SCROLL_MASK,
        );
        window.add(&drawing_area);

        let is_composited = configure_visual(&window);
        install_transparent_css(&window);
        window.connect_draw(|_, cr| {
            cr.set_operator(cairo::Operator::Clear);
            let _ = cr.paint();
            glib::Propagation::Proceed
        });

        let composited = Rc::new(RefCell::new(is_composited));

        let overlay = Self {
            window,
            drawing_area,
            backend,
            xwayland,
            composited,
            last_input_shapes: Rc::new(RefCell::new(Vec::new())),
            last_shape_shapes: Rc::new(RefCell::new(Vec::new())),
            last_win_pos: Rc::new(RefCell::new(None)),
            visible: Rc::new(Cell::new(true)),
            menu_open: Rc::new(Cell::new(false)),
            last_raise_at: Rc::new(RefCell::new(None)),
            anchor: Rc::new(RefCell::new((0, 0))),
            scale: Rc::new(RefCell::new(init_scale)),
        };

        overlay.position_on_monitor(config);
        overlay.connect_display_signals(config.clone());
        overlay.connect_stacking_signals();
        overlay
    }

    pub fn set_menu_open(&self, open: bool) {
        self.menu_open.set(open);
    }

    fn can_raise(&self) -> bool {
        self.visible.get() && !self.menu_open.get()
    }

    pub fn raise_to_top(&self) {
        if !self.can_raise() {
            return;
        }
        self.window.set_keep_above(true);
        self.window.stick();
        if self.backend == DisplayBackend::X11 {
            if let Some(gdk_win) = self.window.window() {
                gdk_win.raise();
            }
        }
        *self.last_raise_at.borrow_mut() = Some(Instant::now());
    }

    pub fn raise_to_top_throttled(&self, min_interval: Duration) {
        if !self.can_raise() {
            return;
        }
        if let Some(prev) = *self.last_raise_at.borrow() {
            if Instant::now().saturating_duration_since(prev) < min_interval {
                return;
            }
        }
        self.raise_to_top();
    }

    pub fn is_wayland(&self) -> bool {
        self.backend == DisplayBackend::Wayland
    }

    pub fn is_xwayland(&self) -> bool {
        self.xwayland
    }

    pub fn begin_native_move_drag(&self, button: i32, root_x: f64, root_y: f64, timestamp: u32) {
        self.window.begin_move_drag(
            button,
            root_x.round() as i32,
            root_y.round() as i32,
            timestamp,
        );
    }

    pub fn scale(&self) -> f64 {
        *self.scale.borrow()
    }

    pub fn set_scale(&self, new_scale: f64, pill_w: f64) {
        let clamped = (new_scale.clamp(0.70, 1.60) * 100.0).round() / 100.0;
        if (clamped - *self.scale.borrow()).abs() < 0.001 {
            return;
        }
        *self.scale.borrow_mut() = clamped;
        let (win_w, win_h) = scaled_window_size(clamped);
        self.drawing_area.set_size_request(win_w, win_h);
        self.window.resize(win_w, win_h);
        self.last_input_shapes.borrow_mut().clear();
        self.last_shape_shapes.borrow_mut().clear();
        *self.last_win_pos.borrow_mut() = None;
        let (ax, ay) = self.current_anchor();
        self.move_to_anchor(ax, ay, pill_w);
    }

    pub fn is_composited(&self) -> bool {
        *self.composited.borrow()
    }

    pub fn show_all(&self) {
        self.window.show_all();
        self.raise_to_top();
    }

    pub fn current_anchor(&self) -> (i32, i32) {
        *self.anchor.borrow()
    }

    /// Returns `(geometry, workarea)` for the configured monitor (or primary/first monitor).
    pub fn monitor_rects(&self, monitor_index: usize) -> Option<(gdk::Rectangle, gdk::Rectangle)> {
        let display = gdk::Display::default()?;
        let n_monitors = display.n_monitors();
        if n_monitors <= 0 {
            return None;
        }
        let target_idx = (monitor_index as i32).min(n_monitors - 1).max(0);
        let monitor = display
            .monitor(target_idx)
            .or_else(|| display.primary_monitor())
            .or_else(|| display.monitor(0))?;
        Some((monitor.geometry(), monitor.workarea()))
    }

    /// Moves the overlay so the pill's horizontal center is `anchor_x` and top edge is `anchor_y`,
    /// clamped within virtual screen / active monitor bounds.
    pub fn move_to_anchor(&self, anchor_x: i32, anchor_y: i32, pill_w: f64) {
        let scale = self.scale();
        let (win_w, _) = scaled_window_size(scale);
        let top_inset = (IslandLayoutMetrics::PILL_TOP_INSET * scale).round() as i32;
        let half_pill = (pill_w * scale * 0.5).round() as i32;

        let (mut cx, mut cy) = (anchor_x, anchor_y);
        if let Some(display) = gdk::Display::default() {
            let mut min_x = i32::MAX;
            let mut max_x = i32::MIN;
            let mut min_y = i32::MAX;
            let mut max_y = i32::MIN;
            for i in 0..display.n_monitors() {
                if let Some(mon) = display.monitor(i) {
                    let g = mon.geometry();
                    min_x = min_x.min(g.x());
                    max_x = max_x.max(g.x() + g.width());
                    min_y = min_y.min(g.y());
                    max_y = max_y.max(g.y() + g.height());
                }
            }
            if min_x < max_x && min_y < max_y {
                cx = cx.clamp(
                    min_x + half_pill + 4,
                    (max_x - half_pill - 4).max(min_x + half_pill + 4),
                );
                cy = cy.clamp(min_y, (max_y - 44).max(min_y));
            }
        }

        let win_x = cx - win_w / 2;
        let win_y = cy - top_inset;
        *self.anchor.borrow_mut() = (cx, cy);
        if self.backend != DisplayBackend::Wayland {
            let mut last_pos = self.last_win_pos.borrow_mut();
            if *last_pos != Some((win_x, win_y)) {
                *last_pos = Some((win_x, win_y));
                drop(last_pos);
                self.window.move_(win_x, win_y);
            }
        }
    }

    /// Positions the overlay window from custom coordinates or centered on the target monitor.
    pub fn position_on_monitor(&self, config: &AppConfig) {
        let Some((geom, workarea)) = self.monitor_rects(config.monitor_index) else {
            warn!("no monitor geometry available; skipping window positioning");
            return;
        };

        let (anchor_x, anchor_y) = match (config.custom_x, config.custom_y) {
            (Some(cx), Some(cy)) => (cx, cy),
            (cx_opt, cy_opt) => {
                let base_rect = match config.placement {
                    PlacementMode::BelowPanel => workarea,
                    PlacementMode::ScreenTop => geom,
                };
                let default_cx = base_rect.x() + base_rect.width() / 2;
                let default_cy = (base_rect.y() + config.top_margin).max(geom.y());
                (cx_opt.unwrap_or(default_cx), cy_opt.unwrap_or(default_cy))
            }
        };

        debug!(
            monitor = config.monitor_index,
            anchor_x,
            anchor_y,
            workarea_y = workarea.y(),
            geom_y = geom.y(),
            "positioned overlay window"
        );
        self.move_to_anchor(anchor_x, anchor_y, 156.0);
    }

    /// Updates X11 input shape (and window shape fallback when uncomposited) across all
    /// detached surfaces (main pill, satellite orbs, and floating card) whenever any rect shifts >= 0.5 px.
    pub fn sync_pill_regions(&self, shapes: &[(Rect, f64)], visible: bool) {
        self.visible.set(visible);
        if !visible || shapes.is_empty() {
            let empty = cairo::Region::create();
            if !self.last_input_shapes.borrow().is_empty() {
                self.window.input_shape_combine_region(Some(&empty));
                self.last_input_shapes.borrow_mut().clear();
            }
            if !self.is_composited() && !self.last_shape_shapes.borrow().is_empty() {
                self.window.shape_combine_region(Some(&empty));
                self.last_shape_shapes.borrow_mut().clear();
            }
            return;
        }

        let scale = self.scale();
        let scaled_shapes: Vec<(Rect, f64)> = shapes
            .iter()
            .map(|(r, rad)| {
                (
                    Rect::new(r.x * scale, r.y * scale, r.width * scale, r.height * scale),
                    rad * scale,
                )
            })
            .collect();

        let changed = {
            let prev = self.last_input_shapes.borrow();
            prev.len() != scaled_shapes.len()
                || prev
                    .iter()
                    .zip(scaled_shapes.iter())
                    .any(|(a, (b, _))| rect_diff_exceeds(a, b, 0.5))
        };

        if !changed {
            return;
        }

        let region = cairo::Region::create();
        for &(rect, radius) in &scaled_shapes {
            let sub = build_rounded_region(rect, radius);
            let _ = region.union(&sub);
        }

        self.window.input_shape_combine_region(Some(&region));
        {
            let mut prev = self.last_input_shapes.borrow_mut();
            prev.clear();
            prev.extend(scaled_shapes.iter().map(|(r, _)| *r));
        }

        if self.is_composited() {
            if !self.last_shape_shapes.borrow().is_empty() {
                self.window.shape_combine_region(None);
                self.last_shape_shapes.borrow_mut().clear();
            }
            if self.backend == DisplayBackend::X11 {
                update_kde_blur_hint(&self.window, scaled_shapes[0].0);
            }
        } else {
            self.window.shape_combine_region(Some(&region));
            let mut prev_shape = self.last_shape_shapes.borrow_mut();
            prev_shape.clear();
            prev_shape.extend(scaled_shapes.iter().map(|(r, _)| *r));
        }
    }

    fn connect_stacking_signals(&self) {
        let win_map = self.clone();
        self.window.connect_map_event(move |_, _| {
            win_map.raise_to_top();
            glib::Propagation::Proceed
        });

        if self.backend == DisplayBackend::X11 {
            let win_vis = self.clone();
            self.window.connect_event(move |_, ev| {
                if let Some(vis) = ev.downcast_ref::<gdk::EventVisibility>() {
                    if vis.state() != gdk::VisibilityState::Unobscured {
                        win_vis.raise_to_top_throttled(Duration::from_millis(250));
                    }
                }
                glib::Propagation::Proceed
            });
        }
    }

    fn connect_display_signals(&self, config: AppConfig) {
        if let Some(display) = gdk::Display::default() {
            let win_add = self.clone();
            let cfg_add = config.clone();
            display.connect_monitor_added(move |_, _| {
                win_add.position_on_monitor(&cfg_add);
                win_add.raise_to_top();
            });

            let win_rem = self.clone();
            let cfg_rem = config.clone();
            display.connect_monitor_removed(move |_, _| {
                win_rem.position_on_monitor(&cfg_rem);
                win_rem.raise_to_top();
            });
        }

        if let Some(screen) = WidgetExt::screen(&self.window) {
            let win_mon = self.clone();
            let cfg_mon = config;
            screen.connect_monitors_changed(move |_| {
                win_mon.position_on_monitor(&cfg_mon);
                win_mon.raise_to_top();
            });

            let win_comp = self.clone();
            screen.connect_composited_changed(move |s| {
                let comp = s.is_composited() && s.rgba_visual().is_some();
                *win_comp.composited.borrow_mut() = comp;
                win_comp.last_input_shapes.borrow_mut().clear();
                win_comp.last_shape_shapes.borrow_mut().clear();
                info!(composited = comp, "screen compositing state changed");
                win_comp.drawing_area.queue_draw();
            });
        }
    }
}

fn configure_visual(window: &gtk::Window) -> bool {
    let Some(screen) = WidgetExt::screen(window) else {
        return false;
    };
    let has_rgba = screen.is_composited() && screen.rgba_visual().is_some();
    if has_rgba {
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    } else {
        warn!("compositor unavailable; falling back to X11 shape mask");
    }
    has_rgba
}

fn install_transparent_css(window: &gtk::Window) {
    let provider = gtk::CssProvider::new();
    let css = b"window, window.background, drawingarea {
        background-color: transparent;
        background-image: none;
        border: none;
        box-shadow: none;
    }";
    if provider.load_from_data(css).is_ok() {
        if let Some(screen) = WidgetExt::screen(window) {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    }
}

fn rect_diff_exceeds(a: &Rect, b: &Rect, threshold: f64) -> bool {
    (a.x - b.x).abs() >= threshold
        || (a.y - b.y).abs() >= threshold
        || (a.width - b.width).abs() >= threshold
        || (a.height - b.height).abs() >= threshold
}

/// Builds a `cairo::Region` approximating a rounded rectangle for accurate X11 input
/// and non-composited window shaping.
fn build_rounded_region(rect: Rect, radius: f64) -> cairo::Region {
    let region = cairo::Region::create();
    let x0 = rect.x.floor() as i32;
    let y0 = rect.y.floor() as i32;
    let w = rect.width.ceil().max(1.0) as i32;
    let h = rect.height.ceil().max(1.0) as i32;
    let r = radius.floor().clamp(0.0, (w.min(h) as f64) * 0.5) as i32;

    if r <= 1 {
        let _ = region.union_rectangle(&cairo::RectangleInt::new(x0, y0, w, h));
        return region;
    }

    // Middle rectangular band
    let mid_h = (h - 2 * r).max(0);
    if mid_h > 0 {
        let _ = region.union_rectangle(&cairo::RectangleInt::new(x0, y0 + r, w, mid_h));
    }

    // Scanline rows for top and bottom rounded caps
    let rf = r as f64;
    for dy in 0..r {
        let dist = rf - (dy as f64 + 0.5);
        let inset = (rf - (rf * rf - dist * dist).max(0.0).sqrt()).floor() as i32;
        let row_w = (w - 2 * inset).max(1);
        let _ = region.union_rectangle(&cairo::RectangleInt::new(x0 + inset, y0 + dy, row_w, 1));
        let _ = region.union_rectangle(&cairo::RectangleInt::new(
            x0 + inset,
            y0 + h - 1 - dy,
            row_w,
            1,
        ));
    }

    region
}

fn update_kde_blur_hint(window: &gtk::Window, pill_rect: Rect) {
    let Some(gdk_win) = window.window() else {
        return;
    };
    let x = pill_rect.x.max(0.0).round() as libc::c_ulong;
    let y = pill_rect.y.max(0.0).round() as libc::c_ulong;
    let w = pill_rect.width.max(1.0).round() as libc::c_ulong;
    let h = pill_rect.height.max(1.0).round() as libc::c_ulong;

    let prop = gdk::Atom::intern("_KDE_NET_WM_BLUR_BEHIND_REGION");
    let type_cardinal = gdk::Atom::intern("CARDINAL");
    let data = [x, y, w, h];
    gdk::property_change(
        &gdk_win,
        &prop,
        &type_cardinal,
        32,
        gdk::PropMode::Replace,
        gdk::ChangeData::ULongs(&data),
    );
}

#[cfg(test)]
mod tests {
    use super::{classify_display_type_name, is_xwayland_session, DisplayBackend};
    use std::ffi::OsStr;

    #[test]
    fn classifies_gdk_display_type_names() {
        assert_eq!(
            classify_display_type_name("GdkX11Display"),
            DisplayBackend::X11
        );
        assert_eq!(
            classify_display_type_name("GdkWaylandDisplay"),
            DisplayBackend::Wayland
        );
        assert_eq!(
            classify_display_type_name("GdkBroadwayDisplay"),
            DisplayBackend::Other
        );
    }

    #[test]
    fn detects_xwayland_only_when_x11_and_wayland_display_present() {
        assert!(is_xwayland_session(
            DisplayBackend::X11,
            Some(OsStr::new("wayland-0"))
        ));
        assert!(!is_xwayland_session(DisplayBackend::X11, None));
        assert!(!is_xwayland_session(
            DisplayBackend::X11,
            Some(OsStr::new(""))
        ));
        assert!(!is_xwayland_session(
            DisplayBackend::Wayland,
            Some(OsStr::new("wayland-0"))
        ));
    }
}
