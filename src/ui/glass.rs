use std::collections::VecDeque;
use std::f64::consts::PI;
use std::time::Instant;

use cairo::{Context, Format, ImageSurface, LinearGradient, Operator, RadialGradient};
use gdk::prelude::GdkContextExt;
use gtk::prelude::IconThemeExt;
use pango::{EllipsizeMode, FontDescription, Layout as PangoLayout, WrapMode};
use pangocairo::functions::{create_layout, show_layout, update_layout};

use crate::art::DecodedArt;
use crate::state::{
    ActivityTarget, IslandMode, IslandState, NotificationItem, PanelDockInfo, PlaybackStatus,
    TrackInfo, Urgency,
};
use crate::ui::layout::{visualizer_bar_heights, PillLayout, Rect, SatelliteSlot};
use crate::ui::window::scaled_window_size;

const KALI_CYAN: (f64, f64, f64) = (0.20, 0.76, 0.98);
const CRITICAL_RED: (f64, f64, f64) = (0.98, 0.29, 0.35);
const LOW_SLATE: (f64, f64, f64) = (0.55, 0.65, 0.78);

const ICON_CACHE_CAPACITY: usize = 8;
const PANGO_CACHE_CAPACITY: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PangoLayoutKey {
    text: String,
    max_width_px: i32,
    size_tenth_pt: i32,
    bold: bool,
    align: u8,
    single_line: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackCacheKey {
    player_bus_name: String,
    player_identity: String,
    title: String,
    artist: String,
    album: String,
    art_url: Option<String>,
    has_decoded_art: bool,
    status: PlaybackStatus,
    can_go_next: bool,
    can_go_previous: bool,
    can_seek: bool,
}

impl TrackCacheKey {
    fn from_track(t: &TrackInfo, has_decoded_art: bool) -> Self {
        Self {
            player_bus_name: t.player_bus_name.clone(),
            player_identity: t.player_identity.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            art_url: t.art_url.clone(),
            has_decoded_art,
            status: t.status,
            can_go_next: t.can_go_next,
            can_go_previous: t.can_go_previous,
            can_seek: t.can_seek,
        }
    }

    fn matches(&self, t: &TrackInfo, has_decoded_art: bool) -> bool {
        self.player_bus_name == t.player_bus_name
            && self.player_identity == t.player_identity
            && self.title == t.title
            && self.artist == t.artist
            && self.album == t.album
            && self.art_url.as_deref() == t.art_url.as_deref()
            && self.has_decoded_art == has_decoded_art
            && self.status == t.status
            && self.can_go_next == t.can_go_next
            && self.can_go_previous == t.can_go_previous
            && self.can_seek == t.can_seek
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NotifCacheKey {
    id: u32,
    app_name: String,
    summary: String,
    body: String,
    app_icon: String,
    urgency: Urgency,
}

impl NotifCacheKey {
    fn from_notif(n: &NotificationItem) -> Self {
        Self {
            id: n.id,
            app_name: n.app_name.clone(),
            summary: n.summary.clone(),
            body: n.body.clone(),
            app_icon: n.app_icon.clone(),
            urgency: n.urgency,
        }
    }

    fn matches(&self, n: &NotificationItem) -> bool {
        self.id == n.id
            && self.app_name == n.app_name
            && self.summary == n.summary
            && self.body == n.body
            && self.app_icon == n.app_icon
            && self.urgency == n.urgency
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SettledPillKey {
    mode: IslandMode,
    focused_activity: Option<ActivityTarget>,
    card_expanded: bool,
    pill_x_bits: u64,
    pill_y_bits: u64,
    pill_w_bits: u64,
    pill_h_bits: u64,
    corner_radius_bits: u64,
    opacity_bits: u64,
    scale_bits: u64,
    composited: bool,
    hovered: bool,
    pinned: bool,
    resizing: bool,
    panel_dock: Option<PanelDockInfo>,
    pointer_pos: Option<(i32, i32)>,
    track: Option<TrackCacheKey>,
    player_count: usize,
    notif: Option<NotifCacheKey>,
    all_notif_summary: Vec<(u32, Urgency, String, String)>,
    accent_quantized: (u8, u8, u8),
}

impl SettledPillKey {
    fn from_state(
        state: &IslandState,
        layout: &PillLayout,
        composited: bool,
        scale: f64,
        accent: (f64, f64, f64),
    ) -> Self {
        let pointer_pos = state.hovered.then_some((
            state.pointer_x.round() as i32,
            state.pointer_y.round() as i32,
        ));
        let all_notif_summary = state
            .notifications
            .iter()
            .map(|n| (n.id, n.urgency, n.app_icon.clone(), n.app_name.clone()))
            .collect();
        Self {
            mode: state.mode,
            focused_activity: state.resolved_focus(),
            card_expanded: state.card_expanded,
            pill_x_bits: layout.pill_rect.x.to_bits(),
            pill_y_bits: layout.pill_rect.y.to_bits(),
            pill_w_bits: layout.pill_rect.width.to_bits(),
            pill_h_bits: layout.pill_rect.height.to_bits(),
            corner_radius_bits: layout.corner_radius.to_bits(),
            opacity_bits: state.opacity.value.clamp(0.0, 1.0).to_bits(),
            scale_bits: scale.to_bits(),
            composited,
            hovered: state.hovered,
            pinned: state.pinned,
            resizing: state.resizing,
            panel_dock: state.panel_dock,
            pointer_pos,
            track: state
                .track
                .as_ref()
                .map(|t| TrackCacheKey::from_track(t, state.art.is_some())),
            player_count: state.player_count,
            notif: state.active_notification().map(NotifCacheKey::from_notif),
            all_notif_summary,
            accent_quantized: quantize_rgb(accent),
        }
    }

    fn matches(
        &self,
        state: &IslandState,
        layout: &PillLayout,
        composited: bool,
        scale: f64,
        accent: (f64, f64, f64),
    ) -> bool {
        let pointer_pos = state.hovered.then_some((
            state.pointer_x.round() as i32,
            state.pointer_y.round() as i32,
        ));
        if self.mode != state.mode
            || self.focused_activity != state.resolved_focus()
            || self.card_expanded != state.card_expanded
            || self.pill_x_bits != layout.pill_rect.x.to_bits()
            || self.pill_y_bits != layout.pill_rect.y.to_bits()
            || self.pill_w_bits != layout.pill_rect.width.to_bits()
            || self.pill_h_bits != layout.pill_rect.height.to_bits()
            || self.corner_radius_bits != layout.corner_radius.to_bits()
            || self.opacity_bits != state.opacity.value.clamp(0.0, 1.0).to_bits()
            || self.scale_bits != scale.to_bits()
            || self.composited != composited
            || self.hovered != state.hovered
            || self.pinned != state.pinned
            || self.resizing != state.resizing
            || self.panel_dock != state.panel_dock
            || self.pointer_pos != pointer_pos
            || self.player_count != state.player_count
            || self.all_notif_summary.len() != state.notifications.len()
            || self.accent_quantized != quantize_rgb(accent)
        {
            return false;
        }

        let summary_matches = self
            .all_notif_summary
            .iter()
            .zip(state.notifications.iter())
            .all(|((id, urg, icon, app), n)| {
                *id == n.id && *urg == n.urgency && icon == &n.app_icon && app == &n.app_name
            });
        if !summary_matches {
            return false;
        }

        let track_matches = match (&self.track, &state.track) {
            (Some(k), Some(t)) => k.matches(t, state.art.is_some()),
            (None, None) => true,
            _ => false,
        };
        if !track_matches {
            return false;
        }

        match (&self.notif, state.active_notification()) {
            (Some(k), Some(n)) => k.matches(n),
            (None, None) => true,
            _ => false,
        }
    }
}

fn quantize_rgb(rgb: (f64, f64, f64)) -> (u8, u8, u8) {
    (
        (rgb.0.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb.1.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgb.2.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

pub struct RenderCaches {
    art_surface: Option<(String, ImageSurface)>,
    icon_surfaces: VecDeque<(String, Option<gdk_pixbuf::Pixbuf>)>,
    pango_layouts: VecDeque<(PangoLayoutKey, PangoLayout)>,
    settled_pill_surface: Option<(SettledPillKey, ImageSurface)>,
}

impl Default for RenderCaches {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderCaches {
    pub fn new() -> Self {
        Self {
            art_surface: None,
            icon_surfaces: VecDeque::with_capacity(ICON_CACHE_CAPACITY),
            pango_layouts: VecDeque::with_capacity(PANGO_CACHE_CAPACITY),
            settled_pill_surface: None,
        }
    }

    fn get_or_build_art_surface(&mut self, url: &str, art: &DecodedArt) -> Option<&ImageSurface> {
        let hit = self
            .art_surface
            .as_ref()
            .is_some_and(|(cached_url, _)| cached_url == url);
        if !hit {
            let surface = ImageSurface::create_for_data(
                art.argb32.clone(),
                Format::ARgb32,
                art.width,
                art.height,
                art.stride,
            )
            .ok()?;
            self.art_surface = Some((url.to_string(), surface));
        }
        self.art_surface.as_ref().map(|(_, s)| s)
    }

    fn get_or_load_icon(&mut self, icon_name: &str) -> Option<&gdk_pixbuf::Pixbuf> {
        if icon_name.is_empty() {
            return None;
        }
        if let Some(pos) = self
            .icon_surfaces
            .iter()
            .position(|(cached, _)| cached == icon_name)
        {
            if pos + 1 != self.icon_surfaces.len() {
                if let Some(item) = self.icon_surfaces.remove(pos) {
                    self.icon_surfaces.push_back(item);
                }
            }
            return self
                .icon_surfaces
                .back()
                .and_then(|(_, pixbuf)| pixbuf.as_ref());
        }

        if self.icon_surfaces.len() >= ICON_CACHE_CAPACITY {
            self.icon_surfaces.pop_front();
        }
        let pixbuf = load_icon_pixbuf(icon_name, 36);
        self.icon_surfaces
            .push_back((icon_name.to_string(), pixbuf));
        self.icon_surfaces
            .back()
            .and_then(|(_, pixbuf)| pixbuf.as_ref())
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_create_pango_layout(
        &mut self,
        cr: &Context,
        text: &str,
        max_width: f64,
        size_pt: f64,
        bold: bool,
        align: u8,
        single_line: bool,
    ) -> &PangoLayout {
        let max_width_px = max_width.max(10.0).round() as i32;
        let size_tenth_pt = (size_pt * 10.0).round() as i32;

        if let Some(pos) = self.pango_layouts.iter().position(|(k, _)| {
            k.text == text
                && k.max_width_px == max_width_px
                && k.size_tenth_pt == size_tenth_pt
                && k.bold == bold
                && k.align == align
                && k.single_line == single_line
        }) {
            if pos + 1 != self.pango_layouts.len() {
                if let Some(item) = self.pango_layouts.remove(pos) {
                    self.pango_layouts.push_back(item);
                }
            }
            let layout = &self.pango_layouts.back().expect("just pushed").1;
            update_layout(cr, layout);
            return layout;
        }

        let layout = create_layout(cr);
        let mut font = FontDescription::new();
        font.set_family("Sans");
        font.set_weight(if bold {
            pango::Weight::Semibold
        } else {
            pango::Weight::Normal
        });
        font.set_size((size_pt * pango::SCALE as f64) as i32);
        layout.set_font_description(Some(&font));
        layout.set_width(max_width_px * pango::SCALE);
        layout.set_ellipsize(EllipsizeMode::End);
        layout.set_wrap(WrapMode::WordChar);
        if single_line {
            layout.set_single_paragraph_mode(true);
        } else {
            layout.set_height(-2); // Up to 2 wrapped lines with ellipsis
        }
        layout.set_alignment(match align {
            1 => pango::Alignment::Center,
            2 => pango::Alignment::Right,
            _ => pango::Alignment::Left,
        });
        layout.set_text(text);

        if self.pango_layouts.len() >= PANGO_CACHE_CAPACITY {
            self.pango_layouts.pop_front();
        }
        self.pango_layouts.push_back((
            PangoLayoutKey {
                text: text.to_string(),
                max_width_px,
                size_tenth_pt,
                bold,
                align,
                single_line,
            },
            layout,
        ));
        &self.pango_layouts.back().expect("just pushed").1
    }
}

fn load_icon_pixbuf(icon_name: &str, size: i32) -> Option<gdk_pixbuf::Pixbuf> {
    if icon_name.starts_with('/') || icon_name.starts_with("file://") {
        let path = crate::art::parse_local_path(icon_name)?;
        return gdk_pixbuf::Pixbuf::from_file_at_scale(path, size, size, true).ok();
    }
    let theme = gtk::IconTheme::default()?;
    theme
        .load_icon(icon_name, size, gtk::IconLookupFlags::FORCE_SIZE)
        .ok()
        .flatten()
}

pub fn render_island(
    cr: &Context,
    state: &IslandState,
    layout: &PillLayout,
    composited: bool,
    scale: f64,
    caches: &mut RenderCaches,
) {
    let opacity = state.opacity.value.clamp(0.0, 1.0);
    if opacity <= 0.01 && state.mode == IslandMode::Hidden {
        return;
    }

    let accent = resolve_accent_color(state);
    let (surf_w, surf_h) = scaled_window_size(scale);

    if state.springs_settled() {
        let cache_hit = caches
            .settled_pill_surface
            .as_ref()
            .is_some_and(|(key, _)| key.matches(state, layout, composited, scale, accent));

        if !cache_hit {
            let new_key = SettledPillKey::from_state(state, layout, composited, scale, accent);
            let existing_surface = caches.settled_pill_surface.take().map(|(_, s)| s);
            let surface = match existing_surface {
                Some(s) if s.width() == surf_w && s.height() == surf_h => s,
                _ => match ImageSurface::create(Format::ARgb32, surf_w, surf_h) {
                    Ok(s) => s,
                    Err(_) => {
                        render_uncached(
                            cr, state, layout, composited, scale, accent, opacity, caches,
                        );
                        return;
                    }
                },
            };

            if let Ok(off_cr) = Context::new(&surface) {
                off_cr.set_operator(Operator::Clear);
                let _ = off_cr.paint();
                off_cr.set_operator(Operator::Over);
                off_cr.scale(scale, scale);
                render_static_layers(
                    &off_cr, state, layout, composited, scale, accent, opacity, caches,
                );
                caches.settled_pill_surface = Some((new_key, surface));
            } else {
                render_uncached(
                    cr, state, layout, composited, scale, accent, opacity, caches,
                );
                return;
            }
        }

        if let Some((_, ref cached_surface)) = caches.settled_pill_surface {
            let clip_extents = cr
                .clip_extents()
                .ok()
                .map(|(x1, y1, x2, y2)| (x1 / scale, y1 / scale, x2 / scale, y2 / scale));
            let _ = cr.save();
            cr.set_operator(Operator::Source);
            let _ = cr.set_source_surface(cached_surface, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();

            let _ = cr.save();
            cr.scale(scale, scale);
            render_dynamic_overlays(cr, state, layout, accent, opacity, caches, clip_extents);
            let _ = cr.restore();
            return;
        }
    }

    render_uncached(
        cr, state, layout, composited, scale, accent, opacity, caches,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_uncached(
    cr: &Context,
    state: &IslandState,
    layout: &PillLayout,
    composited: bool,
    scale: f64,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let _ = cr.save();
    cr.set_operator(Operator::Clear);
    let _ = cr.paint();
    let _ = cr.restore();
    cr.set_operator(Operator::Over);

    let _ = cr.save();
    cr.scale(scale, scale);
    render_static_layers(
        cr, state, layout, composited, scale, accent, opacity, caches,
    );
    render_dynamic_overlays(cr, state, layout, accent, opacity, caches, None);
    let _ = cr.restore();
}

#[allow(clippy::too_many_arguments)]
fn render_static_layers(
    cr: &Context,
    state: &IslandState,
    layout: &PillLayout,
    composited: bool,
    scale: f64,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let pill = layout.pill_rect;
    let r = layout.corner_radius;
    let is_expanded =
        state.card_expanded && !matches!(state.mode, IslandMode::Hidden | IslandMode::Idle);

    // 1. Single Morphing Liquid Glass Surface (compact pill OR expanded card)
    if composited {
        draw_ambient_shadow(cr, pill, r, opacity);
    }

    let _ = cr.save();
    rounded_rect_path(cr, pill, r);
    cr.clip();

    draw_smoked_glass_base(cr, pill, opacity, composited);
    if is_expanded && pill.height >= 72.0 {
        let glow_cx = pill.center_x();
        let glow_cy = pill.bottom() - pill.height * 0.12;
        let glow_r = pill.width * 0.68;
        let glow = RadialGradient::new(glow_cx, glow_cy, 8.0, glow_cx, glow_cy, glow_r);
        glow.add_color_stop_rgba(0.0, accent.0, accent.1, accent.2, 0.36 * opacity);
        glow.add_color_stop_rgba(
            0.55,
            accent.0 * 0.8,
            accent.1 * 0.8,
            accent.2 * 0.8,
            0.12 * opacity,
        );
        glow.add_color_stop_rgba(1.0, accent.0, accent.1, accent.2, 0.0);
        let _ = cr.set_source(&glow);
        let _ = cr.paint();
    } else {
        draw_ambient_bleed(cr, pill, Some(pill), accent, opacity);
    }

    if state.hovered && pill.contains(state.pointer_x, state.pointer_y) {
        draw_hover_sheen(cr, state.pointer_x, state.pointer_y, pill, opacity);
    }
    draw_fresnel_top_arc(cr, pill, opacity);
    draw_bottom_bounce(cr, pill, accent, opacity);

    if is_expanded && pill.height >= 72.0 {
        match state.resolved_focus() {
            Some(ActivityTarget::Music) if pill.height >= 100.0 => {
                draw_music_expanded_card_content(cr, pill, state, layout, accent, opacity, caches);
            }
            Some(ActivityTarget::Notification(id)) => {
                if let Some(notif) = state.notification_by_id(id) {
                    draw_notification_expanded_card_content(
                        cr, notif, pill, layout, state, accent, opacity, caches,
                    );
                }
            }
            _ => {}
        }
        if let Some(handle) = layout.handle_rect {
            rounded_rect_path(cr, handle, handle.height * 0.5);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.30 * opacity);
            let _ = cr.fill();
        }
    } else if !is_expanded {
        draw_top_pill_content(cr, state, layout, scale, accent, opacity, caches);
    }

    let _ = cr.restore();

    draw_inner_rim(cr, pill, r, state, accent, opacity);

    if !state.pinned {
        draw_unpinned_guide(cr, pill, r, opacity);
        if let Some(pin_rect) = layout.pin_rect {
            let hovered = state.hovered && pin_rect.contains(state.pointer_x, state.pointer_y);
            draw_pin_button(cr, pin_rect, hovered, opacity, caches);
        }
        if let Some(resize_rect) = layout.resize_rect {
            let expanded_card = is_expanded && pill.height >= 72.0;
            let active = state.resizing
                || (state.hovered && resize_rect.contains(state.pointer_x, state.pointer_y));
            draw_resize_handle(cr, resize_rect, expanded_card, active, opacity);
            if state.resizing && expanded_card {
                let badge = Rect::new(
                    resize_rect.x - 44.0,
                    resize_rect.center_y() - 9.0,
                    38.0,
                    18.0,
                );
                rounded_rect_path(cr, badge, 9.0);
                cr.set_source_rgba(0.16, 0.72, 0.98, 0.86 * opacity);
                let _ = cr.fill();
                let pct_text = format!("{:.0}%", scale * 100.0);
                draw_text_centered(
                    cr,
                    &pct_text,
                    badge,
                    7.6,
                    true,
                    (0.04, 0.07, 0.12, 0.98 * opacity),
                    caches,
                );
            }
        }
    }

    // 2. Detached Circular Satellite Orbs
    for sat in &layout.satellites {
        draw_satellite_orb(cr, sat, state, composited, opacity, caches);
    }
}

fn render_dynamic_overlays(
    cr: &Context,
    state: &IslandState,
    layout: &PillLayout,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
    clip_extents: Option<(f64, f64, f64, f64)>,
) {
    let pill = layout.pill_rect;
    let _ = cr.save();
    rounded_rect_path(cr, pill, layout.corner_radius);
    cr.clip();

    if let Some(eq_rect) = layout.eq_rect {
        if state.resolved_focus() == Some(ActivityTarget::Music)
            && state.track.is_some()
            && rect_intersects_clip(eq_rect, 2.0, clip_extents)
        {
            draw_equalizer_bars(
                cr,
                eq_rect,
                state.eq_phase,
                state.is_playing(),
                accent,
                opacity,
            );
        }
    }

    if state.resolved_focus() == Some(ActivityTarget::Music)
        && state.card_expanded
        && pill.height >= 100.0
    {
        if let (Some(track), Some(seek_rect)) = (&state.track, layout.seek_bar_rect) {
            let seek_paint_rect = Rect::new(
                pill.x + 8.0,
                seek_rect.y - 6.0,
                pill.width - 16.0,
                seek_rect.height + 12.0,
            );
            if rect_intersects_clip(seek_paint_rect, 2.0, clip_extents) {
                draw_seek_bar(cr, state, track, seek_rect, pill, accent, opacity, caches);
            }
        }
    }

    let _ = cr.restore();
}

fn rect_intersects_clip(rect: Rect, pad: f64, clip_extents: Option<(f64, f64, f64, f64)>) -> bool {
    let Some((cx1, cy1, cx2, cy2)) = clip_extents else {
        return true;
    };
    rect.x - pad <= cx2
        && rect.right() + pad >= cx1
        && rect.y - pad <= cy2
        && rect.bottom() + pad >= cy1
}

fn resolve_accent_color(state: &IslandState) -> (f64, f64, f64) {
    if matches!(state.mode, IslandMode::Notification) {
        if let Some(notif) = state.active_notification() {
            return match notif.urgency {
                Urgency::Critical => CRITICAL_RED,
                Urgency::Low => LOW_SLATE,
                Urgency::Normal => KALI_CYAN,
            };
        }
    }
    if let Some(art) = &state.art {
        return art.accent_rgb;
    }
    if let Some(notif) = state.active_notification() {
        if notif.urgency == Urgency::Critical {
            return CRITICAL_RED;
        }
    }
    KALI_CYAN
}

fn draw_ambient_shadow(cr: &Context, pill: Rect, r: f64, opacity: f64) {
    let passes = [(1.0, 2.5, 0.14), (3.0, 4.5, 0.08), (5.5, 7.0, 0.04)];
    for (expand, y_off, alpha) in passes {
        let shadow_rect = Rect::new(
            pill.x - expand,
            pill.y + y_off - expand * 0.25,
            pill.width + expand * 2.0,
            pill.height + expand * 1.25,
        );
        rounded_rect_path(cr, shadow_rect, r + expand * 0.55);
        cr.set_source_rgba(0.0, 0.0, 0.0, alpha * opacity);
        let _ = cr.fill();
    }
}

fn draw_smoked_glass_base(cr: &Context, pill: Rect, opacity: f64, composited: bool) {
    let base_alpha = if composited { opacity } else { 1.0 };
    let grad = LinearGradient::new(pill.x, pill.y, pill.x + pill.width * 0.15, pill.bottom());
    grad.add_color_stop_rgba(0.0, 0.10, 0.13, 0.19, 0.72 * base_alpha);
    grad.add_color_stop_rgba(0.45, 0.06, 0.08, 0.12, 0.78 * base_alpha);
    grad.add_color_stop_rgba(1.0, 0.04, 0.05, 0.08, 0.84 * base_alpha);
    let _ = cr.set_source(&grad);
    let _ = cr.paint();
}

fn draw_ambient_bleed(
    cr: &Context,
    pill: Rect,
    artwork_rect: Option<Rect>,
    accent: (f64, f64, f64),
    opacity: f64,
) {
    let (cx, cy) = artwork_rect
        .map(|r| (r.center_x() + 18.0, r.center_y()))
        .unwrap_or((pill.center_x(), pill.center_y()));
    let radius = (pill.width * 0.56).max(pill.height * 1.4);

    let grad = RadialGradient::new(cx, cy, 4.0, cx, cy, radius);
    grad.add_color_stop_rgba(0.0, accent.0, accent.1, accent.2, 0.28 * opacity);
    grad.add_color_stop_rgba(0.55, accent.0, accent.1, accent.2, 0.10 * opacity);
    grad.add_color_stop_rgba(1.0, accent.0, accent.1, accent.2, 0.0);
    let _ = cr.set_source(&grad);
    let _ = cr.paint();
}

fn draw_hover_sheen(cr: &Context, px: f64, py: f64, pill: Rect, opacity: f64) {
    let radius = (pill.width * 0.34).clamp(60.0, 140.0);
    let grad = RadialGradient::new(px, py, 2.0, px, py, radius);
    grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.16 * opacity);
    grad.add_color_stop_rgba(0.5, 0.85, 0.94, 1.0, 0.06 * opacity);
    grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    let _ = cr.set_source(&grad);
    let _ = cr.paint();
}

fn draw_fresnel_top_arc(cr: &Context, pill: Rect, opacity: f64) {
    let arc_h = (pill.height * 0.34).clamp(8.0, 24.0);
    let grad = LinearGradient::new(pill.x, pill.y, pill.x, pill.y + arc_h);
    grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.26 * opacity);
    grad.add_color_stop_rgba(0.45, 0.88, 0.95, 1.0, 0.07 * opacity);
    grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    cr.rectangle(pill.x, pill.y, pill.width, arc_h);
    let _ = cr.set_source(&grad);
    let _ = cr.fill();
}

fn draw_bottom_bounce(cr: &Context, pill: Rect, accent: (f64, f64, f64), opacity: f64) {
    let bounce_h = 10.0;
    let y0 = pill.bottom() - bounce_h;
    let grad = LinearGradient::new(pill.x, y0, pill.x, pill.bottom());
    grad.add_color_stop_rgba(0.0, accent.0, accent.1, accent.2, 0.0);
    grad.add_color_stop_rgba(
        1.0,
        accent.0 * 0.6 + 0.4,
        accent.1 * 0.6 + 0.4,
        accent.2 * 0.6 + 0.4,
        0.10 * opacity,
    );
    cr.rectangle(pill.x, y0, pill.width, bounce_h);
    let _ = cr.set_source(&grad);
    let _ = cr.fill();
}

fn draw_inner_rim(
    cr: &Context,
    pill: Rect,
    r: f64,
    state: &IslandState,
    accent: (f64, f64, f64),
    opacity: f64,
) {
    let rim_rect = pill.inset(0.5, 0.5);
    let rim_r = (r - 0.5).max(1.0);
    rounded_rect_path(cr, rim_rect, rim_r);

    let is_critical = state
        .active_notification()
        .is_some_and(|n| n.urgency == Urgency::Critical);

    let grad = LinearGradient::new(rim_rect.x, rim_rect.y, rim_rect.right(), rim_rect.bottom());
    if is_critical {
        grad.add_color_stop_rgba(0.0, 1.0, 0.45, 0.48, 0.72 * opacity);
        grad.add_color_stop_rgba(0.5, 0.98, 0.29, 0.35, 0.48 * opacity);
        grad.add_color_stop_rgba(1.0, 1.0, 0.60, 0.50, 0.62 * opacity);
    } else {
        grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.48 * opacity);
        grad.add_color_stop_rgba(0.45, accent.0, accent.1, accent.2, 0.36 * opacity);
        grad.add_color_stop_rgba(1.0, 0.72, 0.86, 1.0, 0.30 * opacity);
    }

    let _ = cr.set_source(&grad);
    cr.set_line_width(1.1);
    let _ = cr.stroke();
}

fn draw_unpinned_guide(cr: &Context, pill: Rect, r: f64, opacity: f64) {
    let guide_rect = pill.inset(-2.0, -2.0);
    rounded_rect_path(cr, guide_rect, r + 2.0);
    cr.set_source_rgba(0.28, 0.84, 1.0, 0.78 * opacity);
    cr.set_line_width(1.3);
    cr.set_dash(&[5.0, 3.5], 0.0);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
}

fn draw_pin_button(
    cr: &Context,
    rect: Rect,
    hovered: bool,
    opacity: f64,
    caches: &mut RenderCaches,
) {
    rounded_rect_path(cr, rect, rect.height * 0.5);
    cr.set_source_rgba(
        0.16,
        0.72,
        0.98,
        (if hovered { 0.92 } else { 0.76 }) * opacity,
    );
    let _ = cr.fill();

    rounded_rect_path(cr, rect.inset(0.5, 0.5), (rect.height - 1.0) * 0.5);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.42 * opacity);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    draw_text_centered(
        cr,
        "Pin",
        rect,
        7.8,
        true,
        (0.04, 0.07, 0.12, 0.98 * opacity),
        caches,
    );
}

fn draw_resize_handle(cr: &Context, rect: Rect, expanded: bool, active: bool, opacity: f64) {
    let _ = cr.save();
    cr.set_line_cap(cairo::LineCap::Round);

    if active {
        let r = if expanded {
            7.0
        } else {
            rect.width.min(rect.height) * 0.45
        };
        rounded_rect_path(cr, rect.inset(1.0, 1.0), r);
        cr.set_source_rgba(0.22, 0.80, 1.0, 0.24 * opacity);
        let _ = cr.fill();
    }

    if active {
        cr.set_source_rgba(0.45, 0.90, 1.0, 0.98 * opacity);
    } else {
        cr.set_source_rgba(0.86, 0.94, 1.0, 0.78 * opacity);
    }

    if expanded {
        // Two diagonal grip ticks in the bottom-right corner
        let rx = rect.right() - 4.5;
        let by = rect.bottom() - 4.5;
        cr.set_line_width(1.7);
        cr.move_to(rx - 9.5, by);
        cr.line_to(rx, by - 9.5);
        let _ = cr.stroke();

        cr.move_to(rx - 4.5, by);
        cr.line_to(rx, by - 4.5);
        let _ = cr.stroke();
    } else {
        // Compact pill edge resize arrows (< >) inside a subtle pill
        if !active {
            rounded_rect_path(cr, rect.inset(1.0, 2.0), (rect.height - 4.0) * 0.5);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.12 * opacity);
            let _ = cr.fill();
            cr.set_source_rgba(0.88, 0.94, 1.0, 0.82 * opacity);
        }
        let cx = rect.center_x();
        let cy = rect.center_y();
        cr.set_line_width(1.5);
        // Left chevron
        cr.move_to(cx - 2.2, cy - 3.0);
        cr.line_to(cx - 4.8, cy);
        cr.line_to(cx - 2.2, cy + 3.0);
        let _ = cr.stroke();
        // Right chevron
        cr.move_to(cx + 2.2, cy - 3.0);
        cr.line_to(cx + 4.8, cy);
        cr.line_to(cx + 2.2, cy + 3.0);
        let _ = cr.stroke();
    }

    let _ = cr.restore();
}

fn draw_top_pill_content(
    cr: &Context,
    state: &IslandState,
    layout: &PillLayout,
    scale: f64,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    match state.resolved_focus() {
        None => {
            if state.mode != IslandMode::Hidden {
                draw_idle_content(cr, state, layout, scale, accent, opacity, caches);
            }
        }
        Some(ActivityTarget::Music) => {
            draw_music_top_pill(cr, state, layout, accent, opacity, caches);
        }
        Some(ActivityTarget::Notification(id)) => {
            if let Some(notif) = state.notification_by_id(id) {
                draw_notification_top_pill(cr, notif, layout, state, accent, opacity, caches);
            }
        }
    }
}

fn draw_idle_content(
    cr: &Context,
    state: &IslandState,
    layout: &PillLayout,
    scale: f64,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let pill = layout.pill_rect;
    let dot_x = pill.x + 17.0;
    let dot_y = pill.center_y();
    cr.arc(dot_x, dot_y, 3.6, 0.0, PI * 2.0);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.92 * opacity);
    let _ = cr.fill();

    cr.arc(dot_x, dot_y, 7.2, 0.0, PI * 2.0);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.22 * opacity);
    let _ = cr.fill();

    let right_bound = layout
        .pin_rect
        .map(|p| p.x - 6.0)
        .unwrap_or(pill.right() - 12.0);
    let text_x = dot_x + 11.0;
    let text_w = (right_bound - text_x).max(30.0);
    let dynamic_label;
    let label = if !state.pinned {
        dynamic_label = format!("Drag • {:.0}%", scale * 100.0);
        dynamic_label.as_str()
    } else {
        "Kali Island"
    };

    let title_h = {
        let p_layout = caches.get_or_create_pango_layout(cr, label, text_w, 9.6, true, 0, true);
        p_layout.pixel_size().1 as f64
    };
    draw_text_line(
        cr,
        label,
        text_x,
        pill.center_y() - title_h * 0.5,
        text_w,
        9.6,
        true,
        (0.94, 0.96, 1.0, 0.90 * opacity),
        caches,
    );
}

fn draw_music_top_pill(
    cr: &Context,
    state: &IslandState,
    layout: &PillLayout,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let Some(track) = &state.track else { return };
    let pill = layout.pill_rect;
    let pad = if pill.height <= 32.0 { 4.5 } else { 6.0 };
    let art_size = (pill.height - pad * 2.0).clamp(18.0, 26.0);
    let art_rect = Rect::new(
        pill.x + pad + 2.0,
        pill.center_y() - art_size * 0.5,
        art_size,
        art_size,
    );
    let r = if art_size <= 22.0 { 5.5 } else { 7.0 };
    draw_artwork_box(cr, art_rect, r, state, accent, opacity, caches);

    let text_x = art_rect.right() + 9.0;
    let right_limit = [
        layout.eq_rect.map(|e| e.x - 8.0),
        layout.pin_rect.map(|p| p.x - 6.0),
        layout.resize_rect.map(|r| r.x - 6.0),
    ]
    .into_iter()
    .flatten()
    .fold(pill.right() - 12.0, f64::min);
    let text_w = (right_limit - text_x).max(20.0);

    let title = if track.title.is_empty() {
        track.player_identity.as_str()
    } else {
        track.title.as_str()
    };

    let compact_panel = pill.height <= 33.0;
    let title_pt = if compact_panel { 8.6 } else { 9.2 };
    let artist_pt = if compact_panel { 7.2 } else { 7.6 };

    let title_h = {
        let p_layout =
            caches.get_or_create_pango_layout(cr, title, text_w, title_pt, true, 0, true);
        p_layout.pixel_size().1 as f64
    };

    if track.artist.is_empty() || state.card_expanded {
        draw_text_line(
            cr,
            title,
            text_x,
            pill.center_y() - title_h * 0.5,
            text_w,
            title_pt,
            true,
            (0.96, 0.98, 1.0, 0.96 * opacity),
            caches,
        );
    } else {
        let artist_h = {
            let p_layout = caches.get_or_create_pango_layout(
                cr,
                &track.artist,
                text_w,
                artist_pt,
                false,
                0,
                true,
            );
            p_layout.pixel_size().1 as f64
        };
        let gap = if compact_panel { 0.5 } else { 1.0 };
        let total_h = title_h + gap + artist_h;
        let top_y = pill.center_y() - total_h * 0.5 - 0.5;
        draw_text_line(
            cr,
            title,
            text_x,
            top_y,
            text_w,
            title_pt,
            true,
            (0.96, 0.98, 1.0, 0.96 * opacity),
            caches,
        );
        draw_text_line(
            cr,
            &track.artist,
            text_x,
            top_y + title_h + gap,
            text_w,
            artist_pt,
            false,
            (0.76, 0.82, 0.90, 0.80 * opacity),
            caches,
        );
    }
}

fn draw_notification_top_pill(
    cr: &Context,
    notif: &NotificationItem,
    layout: &PillLayout,
    state: &IslandState,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let pill = layout.pill_rect;
    let pad = if pill.height <= 32.0 { 4.5 } else { 6.0 };
    let icon_size = (pill.height - pad * 2.0).clamp(18.0, 26.0);
    let icon_rect = Rect::new(
        pill.x + pad + 2.0,
        pill.center_y() - icon_size * 0.5,
        icon_size,
        icon_size,
    );
    draw_notification_icon(cr, icon_rect, notif, accent, opacity, caches);

    let right_limit = layout
        .pin_rect
        .map(|p| p.x - 6.0)
        .unwrap_or(pill.right() - 22.0);
    let text_x = icon_rect.right() + 9.0;
    let text_w = (right_limit - text_x).max(20.0);

    let title = if notif.summary.is_empty() {
        notif.app_name.as_str()
    } else {
        notif.summary.as_str()
    };
    let title_pt = if pill.height <= 33.0 { 8.6 } else { 9.2 };
    let title_h = {
        let p_layout =
            caches.get_or_create_pango_layout(cr, title, text_w, title_pt, true, 0, true);
        p_layout.pixel_size().1 as f64
    };
    draw_text_line(
        cr,
        title,
        text_x,
        pill.center_y() - title_h * 0.5,
        text_w,
        title_pt,
        true,
        (0.97, 0.98, 1.0, 0.96 * opacity),
        caches,
    );

    if state.pinned {
        let dot_x = pill.right() - 13.0;
        let dot_y = pill.center_y();
        cr.arc(dot_x, dot_y, 3.2, 0.0, PI * 2.0);
        cr.set_source_rgba(accent.0, accent.1, accent.2, 0.92 * opacity);
        let _ = cr.fill();
    }
}

fn draw_satellite_orb(
    cr: &Context,
    sat: &SatelliteSlot,
    state: &IslandState,
    composited: bool,
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let rect = sat.rect;
    let r = rect.height * 0.5;
    let hovered = state.hovered && rect.contains(state.pointer_x, state.pointer_y);

    if composited {
        draw_ambient_shadow(cr, rect, r, opacity * 0.9);
    }

    let orb_accent = match sat.target {
        Some(ActivityTarget::Music) => state
            .art
            .as_ref()
            .map(|a| a.accent_rgb)
            .unwrap_or(KALI_CYAN),
        Some(ActivityTarget::Notification(id)) => match state.notification_by_id(id) {
            Some(n) => match n.urgency {
                Urgency::Critical => CRITICAL_RED,
                Urgency::Low => LOW_SLATE,
                Urgency::Normal => KALI_CYAN,
            },
            None => KALI_CYAN,
        },
        None => KALI_CYAN,
    };

    let _ = cr.save();
    rounded_rect_path(cr, rect, r);
    cr.clip();

    draw_smoked_glass_base(cr, rect, opacity, composited);
    draw_ambient_bleed(cr, rect, Some(rect), orb_accent, opacity * 0.95);
    draw_fresnel_top_arc(cr, rect, opacity);

    if hovered {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.14 * opacity);
        let _ = cr.paint();
    }

    match sat.target {
        Some(ActivityTarget::Music) => {
            let inset = rect.inset(5.0, 5.0);
            draw_artwork_box(
                cr,
                inset,
                inset.height * 0.5,
                state,
                orb_accent,
                opacity,
                caches,
            );
        }
        Some(ActivityTarget::Notification(id)) => {
            if let Some(notif) = state.notification_by_id(id) {
                let icon_rect = rect.inset(4.5, 4.5);
                draw_satellite_notif_icon(cr, icon_rect, notif, orb_accent, opacity, caches);
            }
        }
        None => {
            let mut label_buf = [0_u8; 8];
            let label = format_plus_count(sat.overflow_count, &mut label_buf);
            draw_text_centered(
                cr,
                label,
                rect,
                9.2,
                true,
                (0.96, 0.98, 1.0, 0.96 * opacity),
                caches,
            );
        }
    }

    let _ = cr.restore();

    // Rim ring
    let rim_rect = rect.inset(0.5, 0.5);
    rounded_rect_path(cr, rim_rect, (r - 0.5).max(1.0));
    cr.set_source_rgba(
        orb_accent.0 * 0.5 + 0.5,
        orb_accent.1 * 0.5 + 0.5,
        orb_accent.2 * 0.5 + 0.5,
        (if hovered { 0.72 } else { 0.36 }) * opacity,
    );
    cr.set_line_width(1.1);
    let _ = cr.stroke();
}

fn draw_satellite_notif_icon(
    cr: &Context,
    rect: Rect,
    notif: &NotificationItem,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    if let Some(pixbuf) = caches.get_or_load_icon(&notif.app_icon) {
        let _ = cr.save();
        rounded_rect_path(cr, rect, rect.height * 0.5);
        cr.clip();
        let iw = pixbuf.width().max(1) as f64;
        let ih = pixbuf.height().max(1) as f64;
        let scale = (rect.width / iw).min(rect.height / ih);
        let dx = rect.center_x() - (iw * scale) * 0.5;
        let dy = rect.center_y() - (ih * scale) * 0.5;
        cr.translate(dx, dy);
        cr.scale(scale, scale);
        cr.set_source_pixbuf(pixbuf, 0.0, 0.0);
        let _ = cr.paint_with_alpha(opacity);
        let _ = cr.restore();
        return;
    }

    let initial = notif
        .app_name
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| notif.summary.chars().find(|c| c.is_alphanumeric()))
        .unwrap_or('N')
        .to_ascii_uppercase();
    let mut buf = [0_u8; 4];
    let ch_str = initial.encode_utf8(&mut buf);
    draw_text_centered(
        cr,
        ch_str,
        rect,
        9.6,
        true,
        (
            accent.0 * 0.4 + 0.6,
            accent.1 * 0.4 + 0.6,
            accent.2 * 0.4 + 0.6,
            0.96 * opacity,
        ),
        caches,
    );
}

fn draw_music_expanded_card_content(
    cr: &Context,
    card: Rect,
    state: &IslandState,
    layout: &PillLayout,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let Some(track) = &state.track else { return };
    if let Some(art_rect) = layout.artwork_rect {
        draw_artwork_box(cr, art_rect, 12.0, state, accent, opacity, caches);
        if state.hovered && art_rect.contains(state.pointer_x, state.pointer_y) {
            rounded_rect_path(cr, art_rect.inset(-1.0, -1.0), 13.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.55 * opacity);
            cr.set_line_width(1.4);
            let _ = cr.stroke();
        }
        // Tiny music badge in bottom-right corner of album art (HyperOS detail)
        let b_r = 7.5;
        let bx = art_rect.right() - 4.0;
        let by = art_rect.bottom() - 4.0;
        cr.arc(bx, by, b_r, 0.0, PI * 2.0);
        cr.set_source_rgba(0.12, 0.14, 0.20, 0.92 * opacity);
        let _ = cr.fill();
        draw_text_centered(
            cr,
            "♪",
            Rect::new(bx - b_r, by - b_r, b_r * 2.0, b_r * 2.0),
            7.2,
            true,
            (1.0, 1.0, 1.0, 0.95 * opacity),
            caches,
        );
    }

    let info_x = layout
        .artwork_rect
        .map(|r| r.right() + 14.0)
        .unwrap_or(card.x + 16.0);
    let badge_left = layout
        .eq_rect
        .or(layout.player_badge_rect)
        .map(|r| r.x - 10.0)
        .unwrap_or(card.right() - 16.0);
    let title_w = (badge_left - info_x).max(40.0);
    let top_y = card.y + 17.0;

    let title = if track.title.is_empty() {
        "Unknown Track"
    } else {
        track.title.as_str()
    };
    draw_text_line(
        cr,
        title,
        info_x,
        top_y,
        title_w,
        11.5,
        true,
        (0.98, 0.99, 1.0, 0.98 * opacity),
        caches,
    );

    if !track.artist.is_empty() {
        draw_text_line(
            cr,
            &track.artist,
            info_x,
            top_y + 21.0,
            title_w,
            9.2,
            false,
            (0.80, 0.85, 0.93, 0.82 * opacity),
            caches,
        );
    }

    if let Some(badge) = layout.player_badge_rect {
        let hovered = state.hovered && badge.contains(state.pointer_x, state.pointer_y);
        let cx = badge.center_x();
        let cy = badge.center_y();
        cr.arc(cx, cy, badge.width * 0.5, 0.0, PI * 2.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, (if hovered { 0.22 } else { 0.10 }) * opacity);
        let _ = cr.fill();
        draw_text_centered(
            cr,
            if state.player_count > 1 { "⇄" } else { "♫" },
            badge,
            10.0,
            true,
            (0.92, 0.96, 1.0, 0.92 * opacity),
            caches,
        );
    }

    if let Some(prev) = layout.prev_rect {
        let hovered = state.hovered && prev.contains(state.pointer_x, state.pointer_y);
        draw_control_button_bg(cr, prev, hovered, false, accent, opacity);
        draw_prev_glyph(cr, prev, opacity, track.can_go_previous);
    }
    if let Some(play) = layout.play_pause_rect {
        let hovered = state.hovered && play.contains(state.pointer_x, state.pointer_y);
        draw_control_button_bg(cr, play, hovered, true, accent, opacity);
        draw_play_pause_glyph(cr, play, track.status == PlaybackStatus::Playing, opacity);
    }
    if let Some(next) = layout.next_rect {
        let hovered = state.hovered && next.contains(state.pointer_x, state.pointer_y);
        draw_control_button_bg(cr, next, hovered, false, accent, opacity);
        draw_next_glyph(cr, next, opacity, track.can_go_next);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_notification_expanded_card_content(
    cr: &Context,
    notif: &NotificationItem,
    card: Rect,
    layout: &PillLayout,
    state: &IslandState,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    if let Some(icon_rect) = layout.artwork_rect {
        draw_notification_icon(cr, icon_rect, notif, accent, opacity, caches);
    }

    let text_x = layout
        .artwork_rect
        .map(|r| r.right() + 12.0)
        .unwrap_or(card.x + 16.0);
    let text_right = layout
        .dismiss_rect
        .map(|r| r.x - 10.0)
        .unwrap_or(card.right() - 16.0);
    let text_w = (text_right - text_x).max(40.0);

    let header = if notif.summary.is_empty() {
        notif.app_name.as_str()
    } else {
        notif.summary.as_str()
    };

    draw_text_line(
        cr,
        &notif.app_name_upper,
        text_x,
        card.y + 14.0,
        text_w,
        7.5,
        true,
        (
            accent.0 * 0.55 + 0.45,
            accent.1 * 0.55 + 0.45,
            accent.2 * 0.55 + 0.45,
            0.94 * opacity,
        ),
        caches,
    );
    draw_text_line(
        cr,
        header,
        text_x,
        card.y + 27.0,
        text_w,
        10.6,
        true,
        (0.98, 0.99, 1.0, 0.98 * opacity),
        caches,
    );
    if !notif.body.is_empty() {
        let body_w = (card.right() - 16.0 - text_x).max(40.0);
        draw_text_wrapped(
            cr,
            &notif.body,
            text_x,
            card.y + 47.0,
            body_w,
            8.7,
            (0.80, 0.86, 0.94, 0.86 * opacity),
            caches,
        );
    }

    if state.notifications.len() > 1 {
        let count_text = format!("{} active", state.notifications.len());
        draw_text_line(
            cr,
            &count_text,
            card.x + 16.0,
            card.bottom() - 25.0,
            90.0,
            7.6,
            false,
            (0.70, 0.78, 0.88, 0.78 * opacity),
            caches,
        );
    }

    if let Some(clear_rect) = layout.clear_all_rect {
        let hovered = state.hovered && clear_rect.contains(state.pointer_x, state.pointer_y);
        rounded_rect_path(cr, clear_rect, clear_rect.height * 0.5);
        cr.set_source_rgba(1.0, 1.0, 1.0, (if hovered { 0.22 } else { 0.10 }) * opacity);
        let _ = cr.fill();
        draw_text_centered(
            cr,
            "Clear all",
            clear_rect,
            7.6,
            true,
            (0.94, 0.97, 1.0, 0.90 * opacity),
            caches,
        );
    }

    if let Some(dismiss) = layout.dismiss_rect {
        let hovered = state.hovered && dismiss.contains(state.pointer_x, state.pointer_y);
        draw_dismiss_button(cr, dismiss, hovered, opacity);
    }
}

fn format_plus_count(count: usize, buf: &mut [u8; 8]) -> &str {
    let clamped = count.min(99);
    buf[0] = b'+';
    if clamped < 10 {
        buf[1] = b'0' + clamped as u8;
        std::str::from_utf8(&buf[..2]).unwrap_or("+1")
    } else {
        buf[1] = b'0' + (clamped / 10) as u8;
        buf[2] = b'0' + (clamped % 10) as u8;
        std::str::from_utf8(&buf[..3]).unwrap_or("+9")
    }
}

fn draw_artwork_box(
    cr: &Context,
    rect: Rect,
    radius: f64,
    state: &IslandState,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let _ = cr.save();
    rounded_rect_path(cr, rect, radius);
    cr.clip();

    let mut drew_image = false;
    if let (Some(url), Some(art)) = (&state.art_url, &state.art) {
        if let Some(surface) = caches.get_or_build_art_surface(url, art) {
            let sx = rect.width / art.width.max(1) as f64;
            let sy = rect.height / art.height.max(1) as f64;
            let _ = cr.save();
            cr.translate(rect.x, rect.y);
            cr.scale(sx, sy);
            let _ = cr.set_source_surface(surface, 0.0, 0.0);
            let _ = cr.paint_with_alpha(opacity);
            let _ = cr.restore();
            drew_image = true;
        }
    }

    if !drew_image {
        let grad = LinearGradient::new(rect.x, rect.y, rect.right(), rect.bottom());
        grad.add_color_stop_rgba(
            0.0,
            accent.0 * 0.65,
            accent.1 * 0.65,
            accent.2 * 0.65,
            0.85 * opacity,
        );
        grad.add_color_stop_rgba(1.0, 0.10, 0.14, 0.22, 0.95 * opacity);
        let _ = cr.set_source(&grad);
        let _ = cr.paint();

        draw_text_centered(
            cr,
            "♪",
            rect,
            rect.height * 0.42,
            true,
            (1.0, 1.0, 1.0, 0.9 * opacity),
            caches,
        );
    }

    let _ = cr.restore();

    rounded_rect_path(cr, rect.inset(0.5, 0.5), (radius - 0.5).max(1.0));
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.20 * opacity);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

fn draw_notification_icon(
    cr: &Context,
    rect: Rect,
    notif: &NotificationItem,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    rounded_rect_path(cr, rect, 11.0);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.22 * opacity);
    let _ = cr.fill();

    let drawn = if let Some(pixbuf) = caches.get_or_load_icon(&notif.app_icon) {
        let _ = cr.save();
        rounded_rect_path(cr, rect, 11.0);
        cr.clip();
        let pad = 4.0;
        let iw = pixbuf.width().max(1) as f64;
        let ih = pixbuf.height().max(1) as f64;
        let target = (rect.width - pad * 2.0).max(8.0);
        let scale = (target / iw).min(target / ih);
        let dx = rect.center_x() - (iw * scale) * 0.5;
        let dy = rect.center_y() - (ih * scale) * 0.5;
        cr.translate(dx, dy);
        cr.scale(scale, scale);
        cr.set_source_pixbuf(pixbuf, 0.0, 0.0);
        let _ = cr.paint_with_alpha(opacity);
        let _ = cr.restore();
        true
    } else {
        false
    };

    if !drawn {
        let symbol = if notif.urgency == Urgency::Critical {
            "!"
        } else {
            "●"
        };
        draw_text_centered(
            cr,
            symbol,
            rect,
            13.0,
            true,
            (
                accent.0 * 0.5 + 0.5,
                accent.1 * 0.5 + 0.5,
                accent.2 * 0.5 + 0.5,
                0.95 * opacity,
            ),
            caches,
        );
    }

    rounded_rect_path(cr, rect.inset(0.5, 0.5), 10.5);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.45 * opacity);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

fn draw_equalizer_bars(
    cr: &Context,
    rect: Rect,
    phase: f64,
    playing: bool,
    accent: (f64, f64, f64),
    opacity: f64,
) {
    let heights = visualizer_bar_heights(phase, playing);
    let bar_w = ((rect.width - 8.0) / 5.0).max(2.0);
    let gap = ((rect.width - bar_w * 5.0) / 4.0).max(1.5);

    cr.set_source_rgba(
        accent.0 * 0.65 + 0.35,
        accent.1 * 0.65 + 0.35,
        accent.2 * 0.65 + 0.35,
        (if playing { 0.95 } else { 0.55 }) * opacity,
    );
    for (i, &h_norm) in heights.iter().enumerate() {
        let bh = (rect.height * h_norm).max(3.0);
        let bx = rect.x + i as f64 * (bar_w + gap);
        let by = rect.center_y() - bh * 0.5;
        rounded_rect_path(cr, Rect::new(bx, by, bar_w, bh), bar_w * 0.5);
    }
    let _ = cr.fill();
}

#[allow(clippy::too_many_arguments)]
fn draw_seek_bar(
    cr: &Context,
    state: &IslandState,
    track: &TrackInfo,
    seek_rect: Rect,
    card: Rect,
    accent: (f64, f64, f64),
    opacity: f64,
    caches: &mut RenderCaches,
) {
    let now = Instant::now();
    let ratio = state
        .seek_drag_ratio
        .unwrap_or_else(|| track.progress_ratio(now));
    let pos_us = if let Some(drag) = state.seek_drag_ratio {
        ((track.length_us.max(0) as f64) * drag) as i64
    } else {
        track.effective_position_us(now)
    };

    let bar_y = seek_rect.center_y() - 2.0;
    let bar_h = 4.0;
    let track_rect = Rect::new(seek_rect.x, bar_y, seek_rect.width, bar_h);

    rounded_rect_path(cr, track_rect, 2.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.18 * opacity);
    let _ = cr.fill();

    let fill_w = (track_rect.width * ratio).max(if ratio > 0.0 { 4.0 } else { 0.0 });
    if fill_w > 0.5 {
        rounded_rect_path(cr, Rect::new(track_rect.x, bar_y, fill_w, bar_h), 2.0);
        cr.set_source_rgba(
            accent.0 * 0.45 + 0.55,
            accent.1 * 0.45 + 0.55,
            accent.2 * 0.45 + 0.55,
            0.96 * opacity,
        );
        let _ = cr.fill();
    }

    let knob_x = track_rect.x + fill_w;
    cr.arc(knob_x, bar_y + bar_h * 0.5, 4.5, 0.0, PI * 2.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.98 * opacity);
    let _ = cr.fill();

    let mut left_buf = [0_u8; 16];
    let left_label = format_duration_us_buf(pos_us, &mut left_buf);
    draw_text_line(
        cr,
        left_label,
        card.x + 16.0,
        bar_y - 4.5,
        34.0,
        7.5,
        false,
        (0.76, 0.82, 0.90, 0.82 * opacity),
        caches,
    );

    let mut right_buf = [0_u8; 16];
    let right_label = format_duration_us_buf(track.length_us, &mut right_buf);
    draw_text_right(
        cr,
        right_label,
        card.right() - 50.0,
        bar_y - 4.5,
        34.0,
        7.5,
        (0.76, 0.82, 0.90, 0.82 * opacity),
        caches,
    );
}

fn draw_control_button_bg(
    cr: &Context,
    rect: Rect,
    hovered: bool,
    primary: bool,
    accent: (f64, f64, f64),
    opacity: f64,
) {
    let cx = rect.center_x();
    let cy = rect.center_y();
    let radius = rect.width.min(rect.height) * 0.5;
    cr.arc(cx, cy, radius, 0.0, PI * 2.0);

    if primary {
        cr.set_source_rgba(
            accent.0 * 0.55 + 0.45,
            accent.1 * 0.55 + 0.45,
            accent.2 * 0.55 + 0.45,
            (if hovered { 0.34 } else { 0.22 }) * opacity,
        );
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, (if hovered { 0.16 } else { 0.06 }) * opacity);
    }
    let _ = cr.fill();
}

fn draw_play_pause_glyph(cr: &Context, rect: Rect, playing: bool, opacity: f64) {
    let cx = rect.center_x();
    let cy = rect.center_y();
    cr.set_source_rgba(0.98, 0.99, 1.0, 0.96 * opacity);

    if playing {
        let bar_w = 3.2;
        let bar_h = 11.0;
        rounded_rect_path(cr, Rect::new(cx - 4.5, cy - bar_h * 0.5, bar_w, bar_h), 1.2);
        let _ = cr.fill();
        rounded_rect_path(cr, Rect::new(cx + 1.3, cy - bar_h * 0.5, bar_w, bar_h), 1.2);
        let _ = cr.fill();
    } else {
        cr.move_to(cx - 3.5, cy - 5.5);
        cr.line_to(cx + 6.0, cy);
        cr.line_to(cx - 3.5, cy + 5.5);
        cr.close_path();
        let _ = cr.fill();
    }
}

fn draw_prev_glyph(cr: &Context, rect: Rect, opacity: f64, enabled: bool) {
    let cx = rect.center_x();
    let cy = rect.center_y();
    let alpha = if enabled { 0.92 } else { 0.35 } * opacity;
    cr.set_source_rgba(0.95, 0.97, 1.0, alpha);

    rounded_rect_path(cr, Rect::new(cx - 5.5, cy - 4.5, 2.0, 9.0), 1.0);
    let _ = cr.fill();

    cr.move_to(cx + 4.5, cy - 4.8);
    cr.line_to(cx - 3.0, cy);
    cr.line_to(cx + 4.5, cy + 4.8);
    cr.close_path();
    let _ = cr.fill();
}

fn draw_next_glyph(cr: &Context, rect: Rect, opacity: f64, enabled: bool) {
    let cx = rect.center_x();
    let cy = rect.center_y();
    let alpha = if enabled { 0.92 } else { 0.35 } * opacity;
    cr.set_source_rgba(0.95, 0.97, 1.0, alpha);

    rounded_rect_path(cr, Rect::new(cx + 3.5, cy - 4.5, 2.0, 9.0), 1.0);
    let _ = cr.fill();

    cr.move_to(cx - 4.5, cy - 4.8);
    cr.line_to(cx + 3.0, cy);
    cr.line_to(cx - 4.5, cy + 4.8);
    cr.close_path();
    let _ = cr.fill();
}

fn draw_dismiss_button(cr: &Context, rect: Rect, hovered: bool, opacity: f64) {
    let cx = rect.center_x();
    let cy = rect.center_y();
    cr.arc(cx, cy, rect.width * 0.5, 0.0, PI * 2.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, (if hovered { 0.22 } else { 0.10 }) * opacity);
    let _ = cr.fill();

    let arm = 3.8;
    cr.set_source_rgba(0.95, 0.97, 1.0, 0.88 * opacity);
    cr.set_line_width(1.6);
    cr.move_to(cx - arm, cy - arm);
    cr.line_to(cx + arm, cy + arm);
    cr.move_to(cx + arm, cy - arm);
    cr.line_to(cx - arm, cy + arm);
    let _ = cr.stroke();
}

fn rounded_rect_path(cr: &Context, rect: Rect, radius: f64) {
    let r = radius.clamp(0.0, rect.width.min(rect.height) * 0.5);
    let x = rect.x;
    let y = rect.y;
    let w = rect.width;
    let h = rect.height;

    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
}

#[allow(clippy::too_many_arguments)]
fn draw_text_line(
    cr: &Context,
    text: &str,
    x: f64,
    y: f64,
    max_width: f64,
    size_pt: f64,
    bold: bool,
    rgba: (f64, f64, f64, f64),
    caches: &mut RenderCaches,
) {
    let layout = caches.get_or_create_pango_layout(cr, text, max_width, size_pt, bold, 0, true);
    cr.move_to(x, y);
    cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
    show_layout(cr, layout);
}

#[allow(clippy::too_many_arguments)]
fn draw_text_wrapped(
    cr: &Context,
    text: &str,
    x: f64,
    y: f64,
    max_width: f64,
    size_pt: f64,
    rgba: (f64, f64, f64, f64),
    caches: &mut RenderCaches,
) {
    let layout = caches.get_or_create_pango_layout(cr, text, max_width, size_pt, false, 0, false);
    cr.move_to(x, y);
    cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
    show_layout(cr, layout);
}

fn draw_text_centered(
    cr: &Context,
    text: &str,
    rect: Rect,
    size_pt: f64,
    bold: bool,
    rgba: (f64, f64, f64, f64),
    caches: &mut RenderCaches,
) {
    let layout =
        caches.get_or_create_pango_layout(cr, text, rect.width - 4.0, size_pt, bold, 1, true);
    let (_, ink_h) = layout.pixel_size();
    let y = rect.center_y() - (ink_h as f64) * 0.5;
    cr.move_to(rect.x + 2.0, y);
    cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
    show_layout(cr, layout);
}

#[allow(clippy::too_many_arguments)]
fn draw_text_right(
    cr: &Context,
    text: &str,
    x: f64,
    y: f64,
    max_width: f64,
    size_pt: f64,
    rgba: (f64, f64, f64, f64),
    caches: &mut RenderCaches,
) {
    let layout = caches.get_or_create_pango_layout(cr, text, max_width, size_pt, false, 2, true);
    cr.move_to(x, y);
    cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
    show_layout(cr, layout);
}

/// Formats a microsecond duration as `M:SS` into a caller-owned stack buffer with zero heap allocation.
pub fn format_duration_us_buf(us: i64, buf: &mut [u8; 16]) -> &str {
    if us <= 0 {
        buf[..4].copy_from_slice(b"0:00");
        return "0:00";
    }
    let total_secs = (us / 1_000_000) as u64;
    let mins = total_secs / 60;
    let secs = total_secs % 60;

    // Format mins into temporary stack digits in reverse
    let mut rev = [0_u8; 12];
    let mut n = mins;
    let mut rlen = 0;
    if n == 0 {
        rev[0] = b'0';
        rlen = 1;
    } else {
        while n > 0 && rlen < rev.len() {
            rev[rlen] = b'0' + (n % 10) as u8;
            rlen += 1;
            n /= 10;
        }
    }

    let mut pos = 0;
    for i in (0..rlen).rev() {
        buf[pos] = rev[i];
        pos += 1;
    }
    buf[pos] = b':';
    pos += 1;
    buf[pos] = b'0' + (secs / 10) as u8;
    pos += 1;
    buf[pos] = b'0' + (secs % 10) as u8;
    pos += 1;

    std::str::from_utf8(&buf[..pos]).unwrap_or("0:00")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_durations_without_allocating() {
        let mut buf = [0_u8; 16];
        assert_eq!(format_duration_us_buf(-5, &mut buf), "0:00");
        assert_eq!(format_duration_us_buf(0, &mut buf), "0:00");
        assert_eq!(format_duration_us_buf(9_000_000, &mut buf), "0:09");
        assert_eq!(format_duration_us_buf(65_000_000, &mut buf), "1:05");
        assert_eq!(format_duration_us_buf(3_661_000_000, &mut buf), "61:01");
    }
}
