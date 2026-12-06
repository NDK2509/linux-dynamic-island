use crate::state::{ActivityTarget, IslandMode};

pub struct IslandLayoutMetrics;

impl IslandLayoutMetrics {
    pub const WINDOW_WIDTH: f64 = 560.0;
    pub const WINDOW_HEIGHT: f64 = 188.0;
    pub const PILL_TOP_INSET: f64 = 6.0;
    pub const CARD_CORNER_RADIUS: f64 = 26.0;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn center_x(&self) -> f64 {
        self.x + self.width * 0.5
    }

    pub fn center_y(&self) -> f64 {
        self.y + self.height * 0.5
    }

    pub fn inset(&self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: (self.width - 2.0 * dx).max(0.0),
            height: (self.height - 2.0 * dy).max(0.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitAction {
    ToggleExpand,
    CollapseCard,
    Prev,
    PlayPause,
    Next,
    SeekBar,
    CyclePlayer,
    DismissNotification,
    DismissAllNotifications,
    OpenNotification,
    OpenAppIcon,
    OpenMusicApp,
    FocusSatellite(ActivityTarget),
    CycleOverflowNotification,
    PinPosition,
    ResizeHandle,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitTarget {
    pub rect: Rect,
    pub action: HitAction,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SatelliteSlot {
    pub rect: Rect,
    pub target: Option<ActivityTarget>,
    pub overflow_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PillLayout {
    pub window_width: f64,
    pub window_height: f64,
    pub pill_rect: Rect,
    pub corner_radius: f64,
    pub satellites: Vec<SatelliteSlot>,
    pub artwork_rect: Option<Rect>,
    pub seek_bar_rect: Option<Rect>,
    pub eq_rect: Option<Rect>,
    pub player_badge_rect: Option<Rect>,
    pub prev_rect: Option<Rect>,
    pub play_pause_rect: Option<Rect>,
    pub next_rect: Option<Rect>,
    pub dismiss_rect: Option<Rect>,
    pub clear_all_rect: Option<Rect>,
    pub open_notif_rect: Option<Rect>,
    pub handle_rect: Option<Rect>,
    pub pin_rect: Option<Rect>,
    pub resize_rect: Option<Rect>,
    pub hit_targets: Vec<HitTarget>,
}

impl PillLayout {
    /// Returns the highest-priority interactive action at `(px, py)`, if any.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<HitAction> {
        self.hit_targets
            .iter()
            .find(|t| t.rect.contains(px, py))
            .map(|t| t.action)
    }

    /// Returns the satellite `ActivityTarget` at `(px, py)`, if any.
    pub fn satellite_at(&self, px: f64, py: f64) -> Option<ActivityTarget> {
        self.satellites
            .iter()
            .find(|sat| sat.rect.contains(px, py))
            .and_then(|sat| sat.target)
    }

    /// Returns all detached `(Rect, corner_radius)` shapes that should accept pointer input.
    pub fn visible_regions(&self) -> Vec<(Rect, f64)> {
        let mut regions = Vec::with_capacity(1 + self.satellites.len());
        regions.push((self.pill_rect, self.corner_radius));
        for sat in &self.satellites {
            regions.push((sat.rect, sat.rect.height * 0.5));
        }
        regions
    }
}

/// Returns target `(width, height)` in logical pixels for the morphing island.
pub fn target_dimensions(mode: IslandMode) -> (f64, f64) {
    match mode {
        IslandMode::Hidden => (124.0, 32.0),
        IslandMode::Idle => (156.0, 34.0),
        IslandMode::MusicCompact => (248.0, 36.0),
        IslandMode::MusicExpanded => (396.0, 150.0),
        IslandMode::Notification => (252.0, 36.0),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LayoutParams<'a> {
    pub window_w: f64,
    pub window_h: f64,
    pub pill_w: f64,
    pub pill_h: f64,
    pub card_expanded: bool,
    pub mode: IslandMode,
    pub activities: &'a [ActivityTarget],
    pub notif_count: usize,
    pub pinned: bool,
}

/// Computes single-surface morphing layout + detached circular satellite orbs.
pub fn compute_hyperos_layout(params: LayoutParams<'_>) -> PillLayout {
    let clamped_w = params
        .pill_w
        .clamp(64.0, (params.window_w - 24.0).max(64.0));
    let clamped_h = params
        .pill_h
        .clamp(24.0, (params.window_h - 12.0).max(24.0));

    let secondary = if params.activities.len() > 1 {
        &params.activities[1..]
    } else {
        &[]
    };
    let sat_count = secondary.len().min(3);
    let sat_gap = 8.0;

    let is_expanded_card =
        params.card_expanded && !matches!(params.mode, IslandMode::Hidden | IslandMode::Idle);

    let (pill_x, pill_y) = if is_expanded_card {
        // Center the expanded card cleanly; satellites stack beside its right edge
        let x = ((params.window_w - clamped_w) * 0.5).max(8.0);
        let y = IslandLayoutMetrics::PILL_TOP_INSET.min((params.window_h - clamped_h).max(0.0));
        (x, y)
    } else {
        let orb_size = clamped_h.clamp(26.0, 38.0);
        let total_sat_w = if sat_count > 0 {
            sat_count as f64 * (orb_size + sat_gap)
        } else {
            0.0
        };
        let row_w = clamped_w + total_sat_w;
        let x = ((params.window_w - row_w) * 0.5).max(8.0);
        let y = IslandLayoutMetrics::PILL_TOP_INSET.min((params.window_h - clamped_h).max(0.0));
        (x, y)
    };

    let pill_rect = Rect::new(pill_x, pill_y, clamped_w, clamped_h);
    let corner_radius = if is_expanded_card || clamped_h >= 64.0 {
        IslandLayoutMetrics::CARD_CORNER_RADIUS
    } else {
        clamped_h * 0.5
    }
    .min(clamped_h * 0.5)
    .min(clamped_w * 0.5);

    let mut satellites = Vec::with_capacity(sat_count);
    for idx in 0..sat_count {
        let rect = if is_expanded_card {
            let orb_size = 34.0;
            let sx = pill_rect.right() + sat_gap;
            let sy = pill_rect.y + 8.0 + idx as f64 * (orb_size + 6.0);
            Rect::new(sx, sy, orb_size, orb_size)
        } else {
            let orb_size = clamped_h.clamp(26.0, 38.0);
            let sx = pill_rect.right() + sat_gap + idx as f64 * (orb_size + sat_gap);
            Rect::new(sx, pill_y, orb_size, orb_size)
        };
        if rect.right() <= params.window_w - 2.0 && rect.bottom() <= params.window_h - 2.0 {
            let is_overflow_slot = idx == 2 && secondary.len() > 3;
            if is_overflow_slot {
                satellites.push(SatelliteSlot {
                    rect,
                    target: None,
                    overflow_count: secondary.len() - 2,
                });
            } else {
                satellites.push(SatelliteSlot {
                    rect,
                    target: Some(secondary[idx]),
                    overflow_count: 0,
                });
            }
        }
    }

    let mut layout = PillLayout {
        window_width: params.window_w,
        window_height: params.window_h,
        pill_rect,
        corner_radius,
        satellites,
        artwork_rect: None,
        seek_bar_rect: None,
        eq_rect: None,
        player_badge_rect: None,
        prev_rect: None,
        play_pause_rect: None,
        next_rect: None,
        dismiss_rect: None,
        clear_all_rect: None,
        open_notif_rect: None,
        handle_rect: None,
        pin_rect: None,
        resize_rect: None,
        hit_targets: Vec::with_capacity(15),
    };

    for sat in &layout.satellites {
        let action = match sat.target {
            Some(target) => HitAction::FocusSatellite(target),
            None => HitAction::CycleOverflowNotification,
        };
        layout.hit_targets.push(HitTarget {
            rect: sat.rect,
            action,
        });
    }

    let focused = params.activities.first().copied();

    if is_expanded_card && pill_rect.height >= 72.0 {
        let handle_w = 34.0;
        let handle_h = 4.0;
        let handle_rect = Rect::new(
            pill_rect.center_x() - handle_w * 0.5,
            pill_rect.bottom() - 9.0,
            handle_w,
            handle_h,
        );
        layout.handle_rect = Some(handle_rect);

        match focused {
            Some(ActivityTarget::Music) if pill_rect.height >= 100.0 => {
                let pad_x = 16.0;
                let art_size = 52.0;
                let art_rect =
                    Rect::new(pill_rect.x + pad_x, pill_rect.y + 14.0, art_size, art_size);

                let badge_size = 28.0;
                let badge_rect = Rect::new(
                    pill_rect.right() - pad_x - badge_size,
                    pill_rect.y + 16.0,
                    badge_size,
                    badge_size,
                );

                let eq_w = 22.0;
                let eq_h = 14.0;
                let eq_rect = Rect::new(
                    badge_rect.x - eq_w - 8.0,
                    badge_rect.center_y() - eq_h * 0.5,
                    eq_w,
                    eq_h,
                );

                let btn_y = pill_rect.y + 76.0;
                let btn_size = 28.0;
                let play_size = 34.0;
                let cx = pill_rect.center_x();
                let play_rect = Rect::new(cx - play_size * 0.5, btn_y - 3.0, play_size, play_size);
                let prev_rect = Rect::new(play_rect.x - 24.0 - btn_size, btn_y, btn_size, btn_size);
                let next_rect = Rect::new(play_rect.right() + 24.0, btn_y, btn_size, btn_size);

                let seek_y = pill_rect.bottom() - 32.0;
                let seek_rect = Rect::new(
                    pill_rect.x + pad_x + 38.0,
                    seek_y - 6.0,
                    (pill_rect.width - (pad_x + 38.0) * 2.0).max(60.0),
                    16.0,
                );

                layout.artwork_rect = Some(art_rect);
                layout.player_badge_rect = Some(badge_rect);
                layout.eq_rect = Some(eq_rect);
                layout.prev_rect = Some(prev_rect);
                layout.play_pause_rect = Some(play_rect);
                layout.next_rect = Some(next_rect);
                layout.seek_bar_rect = Some(seek_rect);

                layout.hit_targets.push(HitTarget {
                    rect: art_rect,
                    action: HitAction::OpenMusicApp,
                });
                layout.hit_targets.push(HitTarget {
                    rect: badge_rect,
                    action: HitAction::CyclePlayer,
                });
                layout.hit_targets.push(HitTarget {
                    rect: seek_rect,
                    action: HitAction::SeekBar,
                });
                layout.hit_targets.push(HitTarget {
                    rect: prev_rect,
                    action: HitAction::Prev,
                });
                layout.hit_targets.push(HitTarget {
                    rect: play_rect,
                    action: HitAction::PlayPause,
                });
                layout.hit_targets.push(HitTarget {
                    rect: next_rect,
                    action: HitAction::Next,
                });
                layout.hit_targets.push(HitTarget {
                    rect: handle_rect.inset(-12.0, -6.0),
                    action: HitAction::CollapseCard,
                });
                layout.hit_targets.push(HitTarget {
                    rect: pill_rect,
                    action: HitAction::CollapseCard,
                });
            }
            Some(ActivityTarget::Notification(_)) => {
                let pad_x = 16.0;
                let icon_size = 42.0;
                let art_rect = Rect::new(
                    pill_rect.x + pad_x,
                    pill_rect.y + 15.0,
                    icon_size,
                    icon_size,
                );

                let dismiss_size = 24.0;
                let dismiss_rect = Rect::new(
                    pill_rect.right() - pad_x - dismiss_size,
                    pill_rect.y + 14.0,
                    dismiss_size,
                    dismiss_size,
                );

                let clear_all_rect = if params.notif_count > 1 && pill_rect.height >= 104.0 {
                    let cw = 64.0;
                    let ch = 20.0;
                    Some(Rect::new(
                        pill_rect.right() - pad_x - cw,
                        pill_rect.bottom() - 28.0,
                        cw,
                        ch,
                    ))
                } else {
                    None
                };

                let open_rect = Rect::new(
                    pill_rect.x,
                    pill_rect.y,
                    (dismiss_rect.x - pill_rect.x - 4.0).max(40.0),
                    pill_rect.height - 22.0,
                );

                layout.artwork_rect = Some(art_rect);
                layout.dismiss_rect = Some(dismiss_rect);
                layout.clear_all_rect = clear_all_rect;
                layout.open_notif_rect = Some(open_rect);

                layout.hit_targets.push(HitTarget {
                    rect: art_rect,
                    action: HitAction::OpenAppIcon,
                });
                layout.hit_targets.push(HitTarget {
                    rect: dismiss_rect,
                    action: HitAction::DismissNotification,
                });
                if let Some(ca_rect) = clear_all_rect {
                    layout.hit_targets.push(HitTarget {
                        rect: ca_rect,
                        action: HitAction::DismissAllNotifications,
                    });
                }
                layout.hit_targets.push(HitTarget {
                    rect: handle_rect.inset(-16.0, -6.0),
                    action: HitAction::CollapseCard,
                });
                layout.hit_targets.push(HitTarget {
                    rect: open_rect,
                    action: HitAction::OpenNotification,
                });
                layout.hit_targets.push(HitTarget {
                    rect: pill_rect,
                    action: HitAction::CollapseCard,
                });
            }
            _ => {}
        }
    } else {
        // Compact pill internals
        if matches!(focused, Some(ActivityTarget::Music)) {
            let pad = if pill_rect.height <= 32.0 { 4.5 } else { 6.0 };
            let art_size = (pill_rect.height - pad * 2.0).clamp(18.0, 26.0);
            layout.artwork_rect = Some(Rect::new(
                pill_rect.x + pad + 2.0,
                pill_rect.center_y() - art_size * 0.5,
                art_size,
                art_size,
            ));

            let eq_w = 24.0;
            let eq_h = 15.0;
            let eq_right = if params.pinned {
                pill_rect.right() - 10.0
            } else {
                pill_rect.right() - 72.0
            };
            layout.eq_rect = Some(Rect::new(
                eq_right - eq_w,
                pill_rect.center_y() - eq_h * 0.5,
                eq_w,
                eq_h,
            ));
        } else if matches!(focused, Some(ActivityTarget::Notification(_))) {
            let pad = if pill_rect.height <= 32.0 { 4.5 } else { 6.0 };
            let icon_size = (pill_rect.height - pad * 2.0).clamp(18.0, 26.0);
            let icon_rect = Rect::new(
                pill_rect.x + pad + 2.0,
                pill_rect.center_y() - icon_size * 0.5,
                icon_size,
                icon_size,
            );
            layout.artwork_rect = Some(icon_rect);
            layout.hit_targets.push(HitTarget {
                rect: icon_rect,
                action: HitAction::OpenAppIcon,
            });
        }

        if params.mode != IslandMode::Hidden {
            layout.hit_targets.push(HitTarget {
                rect: pill_rect,
                action: HitAction::ToggleExpand,
            });
        }
    }

    if !params.pinned && params.mode != IslandMode::Hidden {
        let resize_rect = if is_expanded_card {
            Rect::new(
                pill_rect.right() - 26.0,
                pill_rect.bottom() - 26.0,
                22.0,
                22.0,
            )
        } else {
            Rect::new(
                pill_rect.right() - 24.0,
                pill_rect.center_y() - 11.0,
                18.0,
                22.0,
            )
        };
        layout.resize_rect = Some(resize_rect);
        layout.hit_targets.insert(
            0,
            HitTarget {
                rect: resize_rect,
                action: HitAction::ResizeHandle,
            },
        );

        let pin_w = if is_expanded_card { 42.0 } else { 40.0 };
        let pin_h = 20.0;
        let pin_rect = if is_expanded_card {
            Rect::new(pill_rect.x + 14.0, pill_rect.bottom() - 28.0, pin_w, pin_h)
        } else {
            Rect::new(
                resize_rect.x - 4.0 - pin_w,
                pill_rect.center_y() - pin_h * 0.5,
                pin_w,
                pin_h,
            )
        };
        layout.pin_rect = Some(pin_rect);
        layout.hit_targets.insert(
            0,
            HitTarget {
                rect: pin_rect,
                action: HitAction::PinPosition,
            },
        );
    }

    layout
}

/// Computes normalized `[0.18..=1.0]` heights for the 5 harmonic equalizer bars.
pub fn visualizer_bar_heights(phase: f64, playing: bool) -> [f64; 5] {
    if !playing {
        return [0.22, 0.30, 0.24, 0.32, 0.22];
    }

    const FREQS: [f64; 5] = [1.0, 1.45, 0.85, 1.75, 1.2];
    const OFFSETS: [f64; 5] = [0.0, 1.1, 2.3, 3.6, 4.9];

    let mut out = [0.2; 5];
    for i in 0..5 {
        let wave_a = (phase * FREQS[i] + OFFSETS[i]).sin();
        let wave_b = (phase * (FREQS[i] * 1.7) + OFFSETS[i] * 0.5).cos();
        let norm = (0.5 + 0.32 * wave_a + 0.18 * wave_b).clamp(0.0, 1.0);
        out[i] = 0.18 + 0.82 * norm;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_expanded_card_replaces_top_pill_and_keeps_buttons_clickable() {
        let (w, h) = target_dimensions(IslandMode::MusicExpanded);
        let acts = [ActivityTarget::Music];
        let layout = compute_hyperos_layout(LayoutParams {
            window_w: IslandLayoutMetrics::WINDOW_WIDTH,
            window_h: IslandLayoutMetrics::WINDOW_HEIGHT,
            pill_w: w,
            pill_h: h,
            card_expanded: true,
            mode: IslandMode::MusicExpanded,
            activities: &acts,
            notif_count: 0,
            pinned: true,
        });

        assert!((layout.pill_rect.y - IslandLayoutMetrics::PILL_TOP_INSET).abs() < f64::EPSILON);

        let art = layout.artwork_rect.expect("artwork_rect");
        assert_eq!(
            layout.hit_test(art.center_x(), art.center_y()),
            Some(HitAction::OpenMusicApp)
        );

        let play = layout.play_pause_rect.expect("play_pause_rect");
        assert_eq!(
            layout.hit_test(play.center_x(), play.center_y()),
            Some(HitAction::PlayPause)
        );

        let seek = layout.seek_bar_rect.expect("seek_bar_rect");
        assert_eq!(
            layout.hit_test(seek.center_x(), seek.center_y()),
            Some(HitAction::SeekBar)
        );

        let badge = layout.player_badge_rect.expect("player_badge_rect");
        assert_eq!(
            layout.hit_test(badge.center_x(), badge.center_y()),
            Some(HitAction::CyclePlayer)
        );

        assert_eq!(
            layout.hit_test(layout.pill_rect.x + 8.0, layout.pill_rect.y + 8.0),
            Some(HitAction::CollapseCard)
        );
    }

    #[test]
    fn expanded_notification_card_stacks_satellites_on_right_without_top_pill() {
        let acts = [
            ActivityTarget::Notification(5),
            ActivityTarget::Notification(4),
            ActivityTarget::Notification(3),
            ActivityTarget::Notification(2),
            ActivityTarget::Music,
        ];
        let layout = compute_hyperos_layout(LayoutParams {
            window_w: IslandLayoutMetrics::WINDOW_WIDTH,
            window_h: IslandLayoutMetrics::WINDOW_HEIGHT,
            pill_w: 396.0,
            pill_h: 126.0,
            card_expanded: true,
            mode: IslandMode::Notification,
            activities: &acts,
            notif_count: 4,
            pinned: true,
        });

        assert_eq!(layout.satellites.len(), 3);
        assert!(layout.satellites[0].rect.x > layout.pill_rect.right());
        assert!(layout.satellites[1].rect.y > layout.satellites[0].rect.y);
        assert_eq!(
            layout.satellites[0].target,
            Some(ActivityTarget::Notification(4))
        );
        assert_eq!(
            layout.satellites[1].target,
            Some(ActivityTarget::Notification(3))
        );
        assert_eq!(layout.satellites[2].target, None);
        assert_eq!(layout.satellites[2].overflow_count, 2);

        // 1 expanded card + 3 vertical satellite orbs = 4 detached input regions
        assert_eq!(layout.visible_regions().len(), 4);
    }

    #[test]
    fn visualizer_bars_stay_in_bounds() {
        let paused = visualizer_bar_heights(1.23, false);
        assert!(paused.iter().all(|&h| (0.15..=0.4).contains(&h)));

        for step in 0..50 {
            let bars = visualizer_bar_heights(step as f64 * 0.25, true);
            assert!(bars.iter().all(|&h| (0.18..=1.0).contains(&h)));
        }
    }

    #[test]
    fn unpinned_compact_and_expanded_expose_non_overlapping_pin_and_resize_handles() {
        let acts = [ActivityTarget::Music];
        let compact = compute_hyperos_layout(LayoutParams {
            window_w: IslandLayoutMetrics::WINDOW_WIDTH,
            window_h: IslandLayoutMetrics::WINDOW_HEIGHT,
            pill_w: 264.0,
            pill_h: 36.0,
            card_expanded: false,
            mode: IslandMode::MusicCompact,
            activities: &acts,
            notif_count: 0,
            pinned: false,
        });
        let pin_c = compact.pin_rect.expect("compact pin_rect");
        let res_c = compact.resize_rect.expect("compact resize_rect");
        let eq_c = compact.eq_rect.expect("compact eq_rect");
        assert!(eq_c.right() < pin_c.x);
        assert!(pin_c.right() < res_c.x);
        assert_eq!(
            compact.hit_test(pin_c.center_x(), pin_c.center_y()),
            Some(HitAction::PinPosition)
        );
        assert_eq!(
            compact.hit_test(res_c.center_x(), res_c.center_y()),
            Some(HitAction::ResizeHandle)
        );

        let (ew, eh) = target_dimensions(IslandMode::MusicExpanded);
        let expanded = compute_hyperos_layout(LayoutParams {
            window_w: IslandLayoutMetrics::WINDOW_WIDTH,
            window_h: IslandLayoutMetrics::WINDOW_HEIGHT,
            pill_w: ew,
            pill_h: eh,
            card_expanded: true,
            mode: IslandMode::MusicExpanded,
            activities: &acts,
            notif_count: 0,
            pinned: false,
        });
        let pin_e = expanded.pin_rect.expect("expanded pin_rect");
        let res_e = expanded.resize_rect.expect("expanded resize_rect");
        assert!(pin_e.right() < res_e.x);
        assert_eq!(
            expanded.hit_test(pin_e.center_x(), pin_e.center_y()),
            Some(HitAction::PinPosition)
        );
        assert_eq!(
            expanded.hit_test(res_e.center_x(), res_e.center_y()),
            Some(HitAction::ResizeHandle)
        );
    }
}
