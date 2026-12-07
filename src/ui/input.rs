use gtk::prelude::*;

use crate::state::{ActivityTarget, UiCommand};
use crate::ui::layout::{HitAction, PillLayout, Rect};
use crate::ui::UiController;

/// Maps a horizontal pointer coordinate to `[0.0, 1.0]` along `seek_rect`.
pub fn compute_seek_ratio(px: f64, seek_rect: Rect) -> f64 {
    if seek_rect.width <= 1.0 {
        return 0.0;
    }
    ((px - seek_rect.x) / seek_rect.width).clamp(0.0, 1.0)
}

/// Attaches hover, motion sheen, click hit-testing, and seekbar drag handlers to the overlay.
pub fn attach_input_handlers(drawing_area: &gtk::DrawingArea, controller: &UiController) {
    // Enter hover
    {
        let ctrl = controller.clone();
        drawing_area.connect_enter_notify_event(move |_, ev| {
            let (px, py) = ev.position();
            ctrl.on_pointer_enter(px, py);
            glib::Propagation::Proceed
        });
    }

    // Leave hover
    {
        let ctrl = controller.clone();
        drawing_area.connect_leave_notify_event(move |_, ev| {
            if ev.detail() != gdk::NotifyType::Inferior {
                ctrl.on_pointer_leave();
            }
            glib::Propagation::Proceed
        });
    }

    // Pointer motion (specular sheen, drag reposition, & seek drag)
    {
        let ctrl = controller.clone();
        drawing_area.connect_motion_notify_event(move |_, ev| {
            let (px, py) = ev.position();
            let (rx, ry) = ev.root();
            ctrl.on_pointer_motion(px, py, rx, ry, ev.state());
            glib::Propagation::Proceed
        });
    }

    // Button press (left click hit-test / drag start, right click orb-dismiss or context menu)
    {
        let ctrl = controller.clone();
        drawing_area.connect_button_press_event(move |_, ev| {
            let (px, py) = ev.position();
            let (rx, ry) = ev.root();
            match ev.button() {
                1 => ctrl.on_left_press(px, py, rx, ry, ev.state(), ev.time()),
                3 => ctrl.on_right_press(px, py, ev),
                _ => {}
            }
            glib::Propagation::Stop
        });
    }

    // Button release (commit drag or seekbar drag)
    {
        let ctrl = controller.clone();
        drawing_area.connect_button_release_event(move |_, ev| {
            if ev.button() == 1 {
                let (px, _py) = ev.position();
                let (rx, ry) = ev.root();
                ctrl.on_left_release(px, rx, ry);
            }
            glib::Propagation::Stop
        });
    }

    // Scroll wheel (Ctrl + Scroll or unpinned scroll adjusts UI size)
    {
        let ctrl = controller.clone();
        drawing_area.connect_scroll_event(move |_, ev| {
            let delta_y = match ev.direction() {
                gdk::ScrollDirection::Up => -1.0,
                gdk::ScrollDirection::Down => 1.0,
                gdk::ScrollDirection::Smooth => ev.delta().1,
                _ => 0.0,
            };
            if delta_y.abs() > f64::EPSILON {
                ctrl.on_scroll(delta_y, ev.state());
            }
            glib::Propagation::Proceed
        });
    }
}

/// Dispatches a hit-tested `HitAction` into an optional `UiCommand` or local state mutation.
pub fn dispatch_hit_action(
    action: HitAction,
    px: f64,
    layout: &PillLayout,
    active_notif_id: Option<u32>,
    active_notif_has_default: bool,
) -> HitOutcome {
    match action {
        HitAction::ToggleExpand => HitOutcome::ToggleExpand,
        HitAction::CollapseCard => HitOutcome::CollapseCard,
        HitAction::Prev => HitOutcome::Command(UiCommand::Previous),
        HitAction::PlayPause => HitOutcome::Command(UiCommand::PlayPause),
        HitAction::Next => HitOutcome::Command(UiCommand::Next),
        HitAction::CyclePlayer => HitOutcome::Command(UiCommand::CyclePlayer),
        HitAction::SeekBar => {
            if let Some(seek_rect) = layout.seek_bar_rect {
                HitOutcome::StartSeek(compute_seek_ratio(px, seek_rect))
            } else {
                HitOutcome::None
            }
        }
        HitAction::DismissNotification => {
            if let Some(id) = active_notif_id {
                HitOutcome::DismissNotification(id)
            } else {
                HitOutcome::None
            }
        }
        HitAction::DismissAllNotifications => HitOutcome::DismissAllNotifications,
        HitAction::OpenNotification => {
            if let Some(id) = active_notif_id {
                HitOutcome::OpenNotification {
                    id,
                    invoke_default: active_notif_has_default,
                }
            } else {
                HitOutcome::None
            }
        }
        HitAction::OpenAppIcon => {
            if let Some(id) = active_notif_id {
                HitOutcome::OpenAppIcon {
                    id,
                    invoke_default: active_notif_has_default,
                }
            } else {
                HitOutcome::None
            }
        }
        HitAction::OpenMusicApp => HitOutcome::OpenMusicApp,
        HitAction::FocusSatellite(target) => HitOutcome::FocusSatellite(target),
        HitAction::CycleOverflowNotification => HitOutcome::CycleOverflowNotification,
        HitAction::PinPosition => HitOutcome::PinPosition,
        HitAction::ResizeHandle => HitOutcome::ResizeHandle,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum HitOutcome {
    None,
    ToggleExpand,
    CollapseCard,
    StartSeek(f64),
    Command(UiCommand),
    DismissNotification(u32),
    DismissAllNotifications,
    OpenNotification { id: u32, invoke_default: bool },
    OpenAppIcon { id: u32, invoke_default: bool },
    OpenMusicApp,
    FocusSatellite(ActivityTarget),
    CycleOverflowNotification,
    PinPosition,
    ResizeHandle,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_ratio_clamps_within_bar_bounds() {
        let rect = Rect::new(20.0, 80.0, 200.0, 16.0);
        assert!((compute_seek_ratio(0.0, rect) - 0.0).abs() < f64::EPSILON);
        assert!((compute_seek_ratio(120.0, rect) - 0.5).abs() < f64::EPSILON);
        assert!((compute_seek_ratio(300.0, rect) - 1.0).abs() < f64::EPSILON);
    }
}
