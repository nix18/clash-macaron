//! Pure-native AppKit `NSPanel` + CoreGraphics/CoreText Desktop Widget for macOS.
//!
//! Mirrors the Windows zero-OpenGL layered Desktop Widget architecture so closing the main window
//! enters `FullHibernation` immediately on macOS (releasing the OpenGL context and CJK font atlas)
//! while keeping Small (170x170), Medium (364x170), and Large (364x364) widgets interactive,
//! scrollable, draggable, and crisp on 2x Retina displays.

use crate::desktop_widget::WidgetSurfaceTokens;
use crate::desktop_widget::{
    compact_widget_render_snapshot, cycle_outbound_mode, format_delay_label, is_proxy_protected,
    is_valid_saved_position, load_saved_widget_state, mode_triad, resolve_active_node_summary,
    resolve_primary_group, resolve_small_status_badge, save_widget_state, select_all_visible_nodes,
    CARD_CORNER_RADIUS, SINGLE_NODE_TEST_TIMEOUT, TRAFFIC_CHART_SLOTS,
};
use crate::i18n::{I18n, TextKey};
use crate::macos_objc::{
    appkit_to_top_left_y, autorelease_obj, class_addMethod, cls, create_overlay_panel,
    dispatch_main_async, init_view_layer, msg_send_rect0, ns_string, objc_allocateClassPair,
    objc_lookUpClass, objc_msgSend, objc_registerClassPair, panel_backing_scale,
    primary_screen_bounds_and_scale, release_obj, resolve_macos_system_dark, retain_obj,
    run_on_main_thread, sel, set_view_layer_cg_image, top_left_to_appkit_y, AutoreleasePool,
    CGWindowLevelForKey, CgCanvas, MsgSend0, MsgSend0Bool, MsgSend0F64, MsgSend0Isize,
    MsgSend0Point, MsgSend0Void, MsgSend1Bool, MsgSend1Isize, MsgSend1Point, MsgSend1Ptr,
    MsgSend1PtrRetPtr, MsgSend1Rect, MsgSend1RectRetPtr, MsgSend2PointPtrRetPoint,
    MsgSend2RectBool, NSPoint, NSRect, ObjcBool, TextAlign, K_CG_DESKTOP_ICON_WINDOW_LEVEL_KEY,
    K_CG_FLOATING_WINDOW_LEVEL_KEY, OBJC_NO, OBJC_YES,
};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{is_manual_selectable_group, prefs_command_from_config};
use crate::win32_desktop_widget::{
    compute_max_scroll, compute_widget_hit_regions, estimate_text_width, format_exit_ip_label,
    hit_test_regions, large_node_list_frect, FRect, HitAction, WidgetRenderKey,
};
use cp_types::{
    format_speed, CoreCommand, DesktopWidgetSavedState, DesktopWidgetSize, OutboundMode, ThemeMode,
    TrafficSample, UiSnapshot, WidgetAction, WindowController,
};
use egui::Color32;
use parking_lot::{Mutex, RwLock};
use std::cell::RefCell;
use std::f32::consts::PI;
use std::ffi::{c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

static WIDGET_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

const MENU_CMD_OPEN_MAIN: isize = 201;
const MENU_CMD_TOGGLE_PIN: isize = 202;
const MENU_CMD_TOGGLE_LOCK: isize = 203;
const MENU_CMD_SIZE_SMALL: isize = 204;
const MENU_CMD_SIZE_MEDIUM: isize = 205;
const MENU_CMD_SIZE_LARGE: isize = 206;
const MENU_CMD_HIDE: isize = 207;

const LARGE_NODE_ROW_H: f32 = 26.0;
const LARGE_NODE_ROW_GAP: f32 = 3.0;
const LARGE_NODE_ROW_PITCH: f32 = LARGE_NODE_ROW_H + LARGE_NODE_ROW_GAP;

#[inline]
fn rgb(c: Color32) -> (u8, u8, u8) {
    (c.r(), c.g(), c.b())
}

#[inline]
fn rgba(c: Color32) -> ((u8, u8, u8), u8) {
    ((c.r(), c.g(), c.b()), c.a())
}

const FONT_BODY_BOLD: f32 = 13.0;
const FONT_CAPTION: f32 = 12.0;
const FONT_CAPTION_BOLD: f32 = 12.0;
const FONT_MICRO: f32 = 10.6;
const FONT_MICRO_BOLD: f32 = 10.6;
const FONT_MONO_SM: f32 = 10.6;
const FONT_MONO_XS: f32 = 9.5;

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix =
        |x: u8, y: u8| -> u8 { (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

#[allow(clippy::too_many_arguments)]
fn fill_box(c: &CgCanvas, rect: FRect, radius: f32, fill: Color32, border: Option<(f32, Color32)>) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    if fill.a() > 0 {
        c.fill_rounded_rect(
            rect.x0,
            rect.y0,
            rect.width(),
            rect.height(),
            radius,
            rgb(fill),
            fill.a(),
        );
    }
    if let Some((w, col)) = border {
        if col.a() > 0 && w > 0.0 {
            let inset = (w * 0.5).max(0.35);
            c.stroke_rounded_rect(
                rect.x0 + inset,
                rect.y0 + inset,
                (rect.width() - inset * 2.0).max(0.1),
                (rect.height() - inset * 2.0).max(0.1),
                (radius - inset).max(0.1),
                w,
                rgb(col),
                col.a(),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_box(
    c: &CgCanvas,
    text: &str,
    rect: FRect,
    size: f32,
    bold: bool,
    mono: bool,
    align: TextAlign,
    color: Color32,
) {
    c.draw_text(
        text,
        rect.x0,
        rect.cy(),
        rect.width(),
        size,
        bold,
        mono,
        align,
        rgb(color),
        color.a(),
    );
}

fn draw_radial_glow(c: &CgCanvas, cx: f32, cy: f32, radius: f32, color: Color32, peak_alpha: f32) {
    if radius <= 0.0 || peak_alpha <= 0.0 {
        return;
    }
    const STEPS: u32 = 20;
    let per_step = ((peak_alpha * 255.0) / STEPS as f32).round().max(1.0) as u8;
    for i in (1..=STEPS).rev() {
        let r = radius * (i as f32 / STEPS as f32);
        c.fill_circle(cx, cy, r, rgb(color), per_step);
    }
}

fn draw_card_shell(
    c: &CgCanvas,
    card: FRect,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
) {
    let lw = card.width();
    let lh = card.height();
    let radius = f32::from(CARD_CORNER_RADIUS);
    c.save();
    c.clip_rounded_rect(0.75, 0.75, lw - 1.5, lh - 1.5, radius);
    c.fill_rounded_rect(
        0.0,
        0.0,
        lw,
        lh,
        radius,
        rgb(tokens.card_bg),
        tokens.card_bg.a(),
    );

    let glow_r = (lw.max(lh) * 0.52).clamp(72.0, 180.0);
    let g1_peak = if palette.is_dark { 0.085 } else { 0.075 };
    draw_radial_glow(c, lw * 0.14, lh * 0.14, glow_r, tokens.glow_top, g1_peak);
    let g2_peak = if palette.is_dark { 0.08 } else { 0.07 };
    draw_radial_glow(
        c,
        lw * 0.86,
        lh * 0.86,
        glow_r * 0.92,
        tokens.glow_bottom,
        g2_peak,
    );

    let sheen_a = (tokens.inner_sheen.a() / 2).max(1);
    c.stroke_rounded_rect(
        2.0,
        2.0,
        lw - 4.0,
        lh - 4.0,
        (radius - 1.25).max(0.5),
        1.0,
        rgb(tokens.inner_sheen),
        sheen_a,
    );
    c.restore();
    c.stroke_rounded_rect(
        0.75,
        0.75,
        lw - 1.5,
        lh - 1.5,
        radius,
        1.2,
        rgb(tokens.card_border),
        tokens.card_border.a(),
    );
}

fn draw_power_symbol(c: &CgCanvas, cx: f32, cy: f32, r: f32, col: Color32, stroke_w: f32) {
    const STEPS: usize = 22;
    let start = -0.29 * PI;
    let end = 1.29 * PI;
    let mut pts = [(0.0_f32, 0.0_f32); STEPS + 1];
    for (i, pt) in pts.iter_mut().enumerate() {
        let t = i as f32 / STEPS as f32;
        let a = start + (end - start) * t;
        *pt = (cx + r * a.cos(), cy + r * a.sin());
    }
    c.stroke_polyline(&pts, stroke_w, rgb(col), col.a());
    c.draw_line(
        cx,
        cy - r * 1.12,
        cx,
        cy - r * 0.14,
        stroke_w,
        rgb(col),
        col.a(),
    );
}

fn draw_speed_arrow(c: &CgCanvas, cx: f32, cy: f32, pointing_down: bool, col: Color32) {
    let half_h = 3.2_f32;
    let wing = 2.1_f32;
    let (tip_y, tail_y, wing_y) = if pointing_down {
        (cy + half_h, cy - half_h, cy + half_h - wing)
    } else {
        (cy - half_h, cy + half_h, cy - half_h + wing)
    };
    c.draw_line(cx, tail_y, cx, tip_y, 1.3, rgb(col), col.a());
    c.draw_line(cx - wing, wing_y, cx, tip_y, 1.3, rgb(col), col.a());
    c.draw_line(cx + wing, wing_y, cx, tip_y, 1.3, rgb(col), col.a());
}

fn draw_pin_icon(c: &CgCanvas, rect: FRect, always_on_top: bool, color: Color32) {
    let side = rect.width().min(rect.height()).max(8.0);
    let left = rect.cx() - side * 0.5;
    let top = rect.cy() - side * 0.5;
    let k = side / 16.0;
    let sw = (1.35 * k).clamp(1.05, 1.8);
    let pt = |x: f32, y: f32| (left + x * k, top + y * k);
    if always_on_top {
        let (x0, y0) = pt(4.2, 3.0);
        let (x1, y1) = pt(11.8, 3.0);
        c.draw_line(x0, y0, x1, y1, sw, rgb(color), color.a());
        c.fill_rounded_rect(
            left + 4.8 * k,
            top + 3.0 * k,
            6.4 * k,
            6.2 * k,
            1.5 * k,
            rgb(color),
            color.a(),
        );
        let (nx0, ny0) = pt(8.0, 9.2);
        let (nx1, ny1) = pt(8.0, 14.2);
        c.draw_line(nx0, ny0, nx1, ny1, sw, rgb(color), color.a());
    } else {
        let pts = [
            pt(5.6, 3.0),
            pt(10.4, 3.0),
            pt(11.6, 9.0),
            pt(4.4, 9.0),
            pt(5.6, 3.0),
        ];
        c.stroke_polyline(&pts, sw, rgb(color), color.a());
        let (x0, y0) = pt(4.6, 3.0);
        let (x1, y1) = pt(11.4, 3.0);
        c.draw_line(x0, y0, x1, y1, sw, rgb(color), color.a());
        let (nx0, ny0) = pt(8.0, 9.0);
        let (nx1, ny1) = pt(8.0, 14.0);
        c.draw_line(nx0, ny0, nx1, ny1, sw, rgb(color), color.a());
    }
}

fn draw_lock_icon(c: &CgCanvas, rect: FRect, locked: bool, color: Color32) {
    let side = rect.width().min(rect.height()).max(8.0);
    let left = rect.cx() - side * 0.5;
    let top = rect.cy() - side * 0.5;
    let k = side / 16.0;
    let sw = (1.35 * k).clamp(1.05, 1.8);
    c.stroke_rounded_rect(
        left + 3.0 * k,
        top + 7.6 * k,
        10.0 * k,
        6.6 * k,
        (2.0 * k).max(1.0),
        sw,
        rgb(color),
        color.a(),
    );
    let y_lift = if locked { 0.0 } else { -1.2 };
    let mut arch = [(0.0_f32, 0.0_f32); 11];
    for (i, pt) in arch.iter_mut().enumerate() {
        let a = PI + PI * (i as f32 / 10.0);
        *pt = (
            left + (8.0 + 2.8 * a.cos()) * k,
            top + (5.2 + y_lift + 2.8 * a.sin()) * k,
        );
    }
    c.stroke_polyline(&arch, sw, rgb(color), color.a());
    c.draw_line(
        left + 5.2 * k,
        top + 5.2 * k,
        left + 5.2 * k,
        top + 7.6 * k,
        sw,
        rgb(color),
        color.a(),
    );
    if locked {
        c.draw_line(
            left + 10.8 * k,
            top + 5.2 * k,
            left + 10.8 * k,
            top + 7.6 * k,
            sw,
            rgb(color),
            color.a(),
        );
        c.fill_circle(
            left + 8.0 * k,
            top + 10.9 * k,
            (1.05 * k).max(0.9),
            rgb(color),
            color.a(),
        );
    }
}

fn draw_zap_icon(c: &CgCanvas, cx: f32, cy: f32, size: f32, color: Color32) {
    let k = size / 16.0;
    let left = cx - size * 0.5;
    let top = cy - size * 0.5;
    let pts = [
        (left + 9.5 * k, top + 1.5 * k),
        (left + 3.2 * k, top + 9.2 * k),
        (left + 8.2 * k, top + 9.2 * k),
        (left + 6.5 * k, top + 14.5 * k),
        (left + 12.8 * k, top + 6.8 * k),
        (left + 7.8 * k, top + 6.8 * k),
        (left + 9.5 * k, top + 1.5 * k),
    ];
    c.stroke_polyline(&pts, (1.3 * k).max(1.0), rgb(color), color.a());
}

fn draw_external_link_icon(c: &CgCanvas, cx: f32, cy: f32, size: f32, color: Color32) {
    let k = size / 16.0;
    let left = cx - size * 0.5;
    let top = cy - size * 0.5;
    let sw = (1.4 * k).max(1.05);
    let box_pts = [
        (left + 8.0 * k, top + 3.2 * k),
        (left + 3.0 * k, top + 3.2 * k),
        (left + 3.0 * k, top + 13.0 * k),
        (left + 12.8 * k, top + 13.0 * k),
        (left + 12.8 * k, top + 8.0 * k),
    ];
    c.stroke_polyline(&box_pts, sw, rgb(color), color.a());
    c.draw_line(
        left + 7.5 * k,
        top + 8.5 * k,
        left + 13.2 * k,
        top + 2.8 * k,
        sw,
        rgb(color),
        color.a(),
    );
    c.stroke_polyline(
        &[
            (left + 9.2 * k, top + 2.8 * k),
            (left + 13.2 * k, top + 2.8 * k),
            (left + 13.2 * k, top + 6.8 * k),
        ],
        sw,
        rgb(color),
        color.a(),
    );
}

fn draw_layers_icon(c: &CgCanvas, cx: f32, cy: f32, size: f32, color: Color32) {
    let k = size / 16.0;
    let left = cx - size * 0.5;
    let top = cy - size * 0.5;
    let sw = (1.3 * k).max(1.0);
    c.stroke_polyline(
        &[
            (left + 8.0 * k, top + 2.2 * k),
            (left + 14.0 * k, top + 5.6 * k),
            (left + 8.0 * k, top + 9.0 * k),
            (left + 2.0 * k, top + 5.6 * k),
            (left + 8.0 * k, top + 2.2 * k),
        ],
        sw,
        rgb(color),
        color.a(),
    );
    c.stroke_polyline(
        &[
            (left + 2.0 * k, top + 8.6 * k),
            (left + 8.0 * k, top + 12.0 * k),
            (left + 14.0 * k, top + 8.6 * k),
        ],
        sw,
        rgb(color),
        color.a(),
    );
    c.stroke_polyline(
        &[
            (left + 2.0 * k, top + 11.4 * k),
            (left + 8.0 * k, top + 14.6 * k),
            (left + 14.0 * k, top + 11.4 * k),
        ],
        sw,
        rgb(color),
        color.a(),
    );
}

fn draw_globe_icon(c: &CgCanvas, cx: f32, cy: f32, size: f32, color: Color32) {
    let r = size * 0.42;
    let sw = (size * 0.10).max(1.0);
    c.stroke_circle(cx, cy, r, sw, rgb(color), color.a());
    c.draw_line(cx - r, cy, cx + r, cy, sw * 0.9, rgb(color), color.a());
    c.draw_line(cx, cy - r, cx, cy + r, sw * 0.9, rgb(color), color.a());
}

fn draw_activity_icon(c: &CgCanvas, cx: f32, cy: f32, size: f32, color: Color32) {
    let k = size / 16.0;
    let left = cx - size * 0.5;
    let top = cy - size * 0.5;
    let sw = (1.35 * k).max(1.0);
    c.stroke_polyline(
        &[
            (left + 1.5 * k, top + 8.2 * k),
            (left + 4.8 * k, top + 8.2 * k),
            (left + 6.6 * k, top + 3.0 * k),
            (left + 9.4 * k, top + 13.0 * k),
            (left + 11.2 * k, top + 8.2 * k),
            (left + 14.5 * k, top + 8.2 * k),
        ],
        sw,
        rgb(color),
        color.a(),
    );
}

fn draw_mascot_badge(c: &CgCanvas, cx: f32, cy: f32, r: f32, palette: &ThemePalette) {
    let k = r / 11.0;
    let bg = if palette.is_dark {
        Color32::from_rgb(0x36, 0x30, 0x42)
    } else {
        Color32::from_rgb(0xF7, 0xF3, 0xEC)
    };
    let cat = if palette.is_dark {
        Color32::from_rgb(0xB5, 0xA7, 0xE3)
    } else {
        Color32::from_rgb(0xA6, 0x97, 0xD6)
    };
    let ear = Color32::from_rgb(0x8A, 0x7B, 0xBE);
    let cream = Color32::from_rgb(0xF7, 0xF0, 0xE0);
    let mint = Color32::from_rgb(0x74, 0xB9, 0x9F);
    let eye = Color32::from_rgb(0x35, 0x2F, 0x42);
    let bolt = Color32::from_rgb(0x37, 0xC7, 0x99);

    c.fill_circle(cx, cy, r, rgb(bg), 255);
    c.stroke_circle(
        cx,
        cy,
        (r - 0.5).max(1.0),
        1.0,
        rgb(palette.border_subtle),
        255,
    );
    c.fill_ellipse(cx, cy + 3.9 * k, 6.2 * k, 3.1 * k, rgb(mint), 255);
    c.fill_rounded_rect(
        cx - 6.3 * k,
        cy + 0.85 * k,
        12.6 * k,
        2.7 * k,
        1.1 * k,
        rgb(cream),
        255,
    );
    c.fill_polygon(
        &[
            (cx - 6.1 * k, cy - 0.5 * k),
            (cx - 5.8 * k, cy - 6.6 * k),
            (cx - 1.0 * k, cy - 3.3 * k),
        ],
        rgb(cat),
        255,
    );
    c.fill_polygon(
        &[
            (cx + 6.1 * k, cy - 0.5 * k),
            (cx + 5.8 * k, cy - 6.6 * k),
            (cx + 1.0 * k, cy - 3.3 * k),
        ],
        rgb(cat),
        255,
    );
    c.fill_ellipse(cx, cy - 0.6 * k, 6.6 * k, 3.8 * k, rgb(cat), 255);
    c.fill_polygon(
        &[
            (cx - 5.0 * k, cy - 1.5 * k),
            (cx - 4.8 * k, cy - 5.1 * k),
            (cx - 2.2 * k, cy - 3.2 * k),
        ],
        rgb(ear),
        240,
    );
    c.fill_polygon(
        &[
            (cx + 5.0 * k, cy - 1.5 * k),
            (cx + 4.8 * k, cy - 5.1 * k),
            (cx + 2.2 * k, cy - 3.2 * k),
        ],
        rgb(ear),
        240,
    );
    c.fill_circle(cx - 2.5 * k, cy - 0.5 * k, 1.0 * k, rgb(eye), 255);
    c.fill_circle(cx + 2.5 * k, cy - 0.5 * k, 1.0 * k, rgb(eye), 255);
    c.fill_polygon(
        &[
            (cx + 1.2 * k, cy - 0.4 * k),
            (cx - 2.0 * k, cy + 2.7 * k),
            (cx + 0.4 * k, cy + 2.7 * k),
        ],
        rgb(bolt),
        255,
    );
    c.fill_polygon(
        &[
            (cx + 2.0 * k, cy + 2.2 * k),
            (cx - 0.4 * k, cy + 2.2 * k),
            (cx - 1.2 * k, cy + 5.6 * k),
        ],
        rgb(bolt),
        255,
    );
}

fn draw_pin_button(
    c: &CgCanvas,
    rect: FRect,
    pin_desktop: bool,
    hovered: bool,
    palette: &ThemePalette,
) {
    let always_on_top = !pin_desktop;
    let (fill, border, fg) = if always_on_top {
        (
            palette.lavender.wash,
            if hovered {
                palette.lavender.ink
            } else {
                palette.lavender.border
            },
            palette.lavender.ink,
        )
    } else if hovered {
        (
            palette.bg_card_hover,
            palette.border_strong,
            palette.text_primary,
        )
    } else {
        (palette.bg_panel, palette.border_subtle, palette.text_muted)
    };
    fill_box(c, rect, 9.0, fill, Some((1.0, border)));
    draw_pin_icon(c, rect.shrink(3.2, 3.2), always_on_top, fg);
}

fn draw_lock_button(
    c: &CgCanvas,
    rect: FRect,
    locked: bool,
    hovered: bool,
    palette: &ThemePalette,
) {
    let (fill, border, fg) = if locked {
        (palette.peach.wash, palette.peach.border, palette.peach.ink)
    } else if hovered {
        (
            palette.bg_card_hover,
            palette.border_strong,
            palette.text_primary,
        )
    } else {
        (palette.bg_panel, palette.border_subtle, palette.text_muted)
    };
    fill_box(c, rect, 9.0, fill, Some((1.0, border)));
    draw_lock_icon(c, rect.shrink(3.5, 3.5), locked, fg);
}

fn draw_size_tag_button(
    c: &CgCanvas,
    rect: FRect,
    tag: &str,
    hovered: bool,
    palette: &ThemePalette,
) {
    let (fill, border, fg) = if hovered {
        (
            palette.lavender.wash,
            palette.lavender.border,
            palette.lavender.ink,
        )
    } else {
        (
            palette.bg_panel,
            palette.border_subtle,
            palette.text_secondary,
        )
    };
    fill_box(c, rect, 9.0, fill, Some((1.0, border)));
    draw_text_box(
        c,
        tag,
        rect,
        FONT_MONO_SM,
        false,
        true,
        TextAlign::Center,
        fg,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_status_dot_pill(
    c: &CgCanvas,
    left: f32,
    top: f32,
    w: f32,
    h: f32,
    text: &str,
    dot_col: Color32,
    triad: crate::theme::MacaronTriad,
) {
    let rect = FRect::from_xywh(left, top, w, h);
    fill_box(c, rect, h * 0.5, triad.wash, Some((1.0, triad.border)));
    c.fill_circle(rect.x0 + 8.0, rect.cy(), 2.6, rgb(dot_col), dot_col.a());
    let txt_rect = FRect::new(
        rect.x0 + 13.5,
        rect.y0,
        (rect.x1 - 4.0).max(rect.x0 + 16.0),
        rect.y1,
    );
    draw_text_box(
        c,
        text,
        txt_rect,
        FONT_MICRO_BOLD,
        true,
        false,
        TextAlign::Left,
        triad.ink,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_power_button(
    c: &CgCanvas,
    cx: f32,
    cy: f32,
    radius: f32,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    hovered: bool,
) {
    let protected = is_proxy_protected(snap);
    let active_accent = if snap.effective_tun_active() {
        tokens.matcha_solid
    } else {
        tokens.lavender_solid
    };
    if protected {
        let boost = if hovered { 1.18 } else { 1.0 };
        let (g1_rgb, g1_a) = rgba(tint_fill(active_accent, 0.10 * boost));
        c.fill_circle(cx, cy, radius + 6.5, g1_rgb, g1_a);
        let (g2_rgb, g2_a) = rgba(tint_fill(active_accent, 0.18 * boost));
        c.fill_circle(cx, cy, radius + 3.0, g2_rgb, g2_a);
    }
    let base_fill = if protected {
        active_accent
    } else {
        tokens.recessed_bg
    };
    let fill = if hovered {
        lerp_color(
            base_fill,
            if protected {
                Color32::from_rgb(0xFF, 0xFD, 0xF9)
            } else {
                palette.accent_primary
            },
            0.10,
        )
    } else {
        base_fill
    };
    let rim_col = if protected {
        tint_fill(tokens.power_icon_on, 0.28)
    } else if hovered {
        palette.border_strong
    } else {
        tokens.recessed_border
    };
    c.fill_circle(cx, cy, radius, rgb(fill), fill.a());
    c.stroke_circle(cx, cy, radius - 0.65, 1.3, rgb(rim_col), rim_col.a());
    if !protected {
        let inner = tint_fill(tokens.inner_sheen, 0.7);
        c.stroke_circle(cx, cy, radius - 2.4, 1.0, rgb(inner), inner.a());
    }
    let glyph_col = if protected {
        tokens.power_icon_on
    } else if hovered {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    let gr = radius * 0.44;
    let sw = (gr * 0.21).clamp(1.7, 2.5);
    draw_power_symbol(c, cx, cy, gr, glyph_col, sw);
}

fn draw_quick_toggle_chip(
    c: &CgCanvas,
    rect: FRect,
    label: &str,
    active: bool,
    hovered: bool,
    triad: crate::theme::MacaronTriad,
    palette: &ThemePalette,
) {
    let (fill, border_col, fg, dot_col) = if active {
        (triad.wash, triad.border, triad.ink, triad.ink)
    } else if hovered {
        (
            palette.bg_card_hover,
            palette.border_strong,
            palette.text_primary,
            palette.text_muted,
        )
    } else {
        (
            palette.bg_panel,
            palette.border_subtle,
            palette.text_secondary,
            palette.border_strong,
        )
    };
    fill_box(c, rect, 12.0, fill, Some((1.0, border_col)));
    let txt_w = estimate_text_width(label, 10.6, false).min((rect.width() - 20.0).max(16.0));
    let cluster_w = 5.5 + 4.5 + txt_w;
    let start_x = rect.cx() - cluster_w * 0.5;
    c.fill_circle(start_x + 2.75, rect.cy(), 2.75, rgb(dot_col), dot_col.a());
    let txt_rc = FRect::new(start_x + 10.0, rect.y0, rect.x1 - 4.0, rect.y1);
    draw_text_box(
        c,
        label,
        txt_rc,
        if active { FONT_MICRO_BOLD } else { FONT_MICRO },
        active,
        false,
        TextAlign::Left,
        fg,
    );
}

fn draw_speed_row(
    c: &CgCanvas,
    rect: FRect,
    is_down: bool,
    speed: &str,
    accent: Color32,
    value_col: Color32,
) {
    draw_speed_arrow(c, rect.x0 + 4.5, rect.cy(), is_down, accent);
    let tag = if is_down { "DL" } else { "UL" };
    draw_text_box(
        c,
        tag,
        FRect::from_xywh(rect.x0 + 11.0, rect.y0, 22.0, rect.height()),
        FONT_MICRO_BOLD,
        true,
        false,
        TextAlign::Left,
        accent,
    );
    draw_text_box(
        c,
        speed,
        FRect::new(rect.x0 + 34.0, rect.y0, rect.x1, rect.y1),
        FONT_MONO_SM,
        false,
        true,
        TextAlign::Right,
        value_col,
    );
}

fn smooth_curve_tuples(pts: &[(f32, f32)], min_y: f32, max_y: f32) -> Vec<(f32, f32)> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    const SUBS: usize = 2;
    let mut out = Vec::with_capacity((pts.len() - 1) * SUBS + 1);
    for i in 0..pts.len() - 1 {
        let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = if i + 2 < pts.len() {
            pts[i + 2]
        } else {
            pts[pts.len() - 1]
        };
        for s in 0..SUBS {
            let t = s as f32 / SUBS as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let x = p1.0 + (p2.0 - p1.0) * t;
            let y = 0.5
                * ((2.0 * p1.1)
                    + (-p0.1 + p2.1) * t
                    + (2.0 * p0.1 - 5.0 * p1.1 + 4.0 * p2.1 - p3.1) * t2
                    + (-p0.1 + 3.0 * p1.1 - 3.0 * p2.1 + p3.1) * t3);
            out.push((x, y.clamp(min_y, max_y)));
        }
    }
    if let Some(&last) = pts.last() {
        out.push(last);
    }
    out
}

fn draw_sparkline(c: &CgCanvas, chart_rect: FRect, snap: &UiSnapshot, palette: &ThemePalette) {
    fill_box(
        c,
        chart_rect,
        10.0,
        palette.bg_input,
        Some((1.0, palette.border_subtle)),
    );
    let plot = chart_rect.shrink(4.0, 5.0);
    if plot.width() <= 8.0 || plot.height() <= 8.0 {
        return;
    }
    c.save();
    c.clip_rounded_rect(
        chart_rect.x0 + 1.0,
        chart_rect.y0 + 1.0,
        (chart_rect.width() - 2.0).max(0.1),
        (chart_rect.height() - 2.0).max(0.1),
        9.0,
    );
    let mid_y = plot.y1 - plot.height() * 0.5;
    let mid_col = tint_fill(palette.border_subtle, 0.7);
    c.draw_line(
        plot.x0,
        mid_y,
        plot.x1,
        mid_y,
        0.75,
        rgb(mid_col),
        mid_col.a(),
    );

    let mut padded = [TrafficSample::default(); TRAFFIC_CHART_SLOTS];
    let len = snap.traffic_history.len();
    let take = len.min(TRAFFIC_CHART_SLOTS);
    let skip = len.saturating_sub(take);
    let offset = TRAFFIC_CHART_SLOTS - take;
    for (i, sample) in snap.traffic_history.iter().skip(skip).enumerate() {
        padded[offset + i] = *sample;
    }
    if take == 0 && (snap.traffic_current.down > 0 || snap.traffic_current.up > 0) {
        padded[TRAFFIC_CHART_SLOTS - 1] = snap.traffic_current;
    }

    let max_observed = padded.iter().map(|s| s.down.max(s.up)).max().unwrap_or(0);
    if max_observed == 0 {
        let base_y = plot.y1 - 0.5;
        let base_col = tint_fill(palette.border_strong, 0.6);
        c.draw_line(
            plot.x0,
            base_y,
            plot.x1,
            base_y,
            1.0,
            rgb(base_col),
            base_col.a(),
        );
        c.restore();
        return;
    }

    let peak = max_observed.max(1024);
    let peak_f = (peak as f32) * 1.12;
    let step_x = plot.width() / ((TRAFFIC_CHART_SLOTS - 1) as f32);
    let build_pts = |extract: fn(&TrafficSample) -> u64| -> Vec<(f32, f32)> {
        padded
            .iter()
            .enumerate()
            .map(|(slot, s)| {
                let x = plot.x0 + (slot as f32) * step_x;
                let ratio = (extract(s) as f32 / peak_f).clamp(0.0, 1.0);
                let y = plot.y1 - ratio * plot.height();
                (x, y)
            })
            .collect()
    };
    let down_pts = smooth_curve_tuples(&build_pts(|s| s.down), plot.y0, plot.y1);
    let up_pts = smooth_curve_tuples(&build_pts(|s| s.up), plot.y0, plot.y1);

    let fill_under = |pts: &[(f32, f32)], color: Color32| {
        if pts.len() < 2 {
            return;
        }
        let mut poly = Vec::with_capacity(pts.len() + 2);
        poly.push((pts[0].0, plot.y1));
        poly.extend_from_slice(pts);
        poly.push((pts[pts.len() - 1].0, plot.y1));
        c.fill_polygon(&poly, rgb(color), color.a());
    };
    fill_under(
        &down_pts,
        tint_fill(palette.mint.ink, if palette.is_dark { 0.24 } else { 0.22 }),
    );
    fill_under(
        &up_pts,
        tint_fill(
            palette.lavender.ink,
            if palette.is_dark { 0.20 } else { 0.18 },
        ),
    );
    c.stroke_polyline(&down_pts, 1.55, rgb(palette.mint.ink), 255);
    c.stroke_polyline(&up_pts, 1.25, rgb(palette.lavender.ink), 255);

    let peak_rc = FRect::new(
        chart_rect.x0 + 4.0,
        chart_rect.y0 + 1.5,
        chart_rect.x1 - 4.5,
        chart_rect.y0 + 14.5,
    );
    draw_text_box(
        c,
        &format_speed(peak),
        peak_rc,
        FONT_MONO_XS,
        true,
        true,
        TextAlign::Right,
        palette.text_muted,
    );
    c.restore();
}

#[allow(clippy::too_many_arguments)]
fn draw_dual_console(
    c: &CgCanvas,
    area: FRect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    i18n: I18n,
    testing_single_node: Option<&str>,
    show_utility_footer: bool,
) {
    let left_w = 172.0_f32;
    let div_x = area.x0 + left_w + 8.0;
    let right_left = div_x + 8.0;
    let right_w = (area.x1 - right_left).max(120.0);
    let left_col = FRect::from_xywh(area.x0, area.y0, left_w, area.height());
    let right_col = FRect::from_xywh(right_left, area.y0, right_w, area.height());

    let div_col = palette.border_subtle;
    c.draw_line(
        div_x,
        area.y0 + 4.0,
        div_x,
        area.y1 - 4.0,
        1.0,
        rgb(div_col),
        div_col.a(),
    );

    // LEFT COLUMN Row 1: Mascot + Macaron + protection pill
    let hdr_cy = left_col.y0 + 10.0;
    draw_mascot_badge(c, left_col.x0 + 8.5, hdr_cy, 8.5, palette);
    draw_text_box(
        c,
        "Macaron",
        FRect::from_xywh(left_col.x0 + 21.0, left_col.y0, 74.0, 20.0),
        FONT_CAPTION_BOLD,
        true,
        false,
        TextAlign::Left,
        palette.text_primary,
    );

    let protected = is_proxy_protected(snap);
    let (prot_txt, prot_triad, prot_dot) = if !snap.core_running {
        (
            i18n.tr(TextKey::CoreStopped),
            palette.sakura,
            palette.sakura.ink,
        )
    } else if protected {
        (
            i18n.tr(TextKey::DesktopWidgetProtected),
            palette.mint,
            palette.mint.ink,
        )
    } else {
        (
            i18n.tr(TextKey::DesktopWidgetStandby),
            crate::theme::MacaronTriad {
                ink: palette.text_muted,
                border: palette.border_subtle,
                wash: palette.bg_panel,
            },
            palette.text_muted,
        )
    };
    let prot_pill_w = (estimate_text_width(prot_txt, 10.6, false) + 22.0).clamp(48.0, 78.0);
    draw_status_dot_pill(
        c,
        left_col.x1 - prot_pill_w,
        left_col.y0 + 1.0,
        prot_pill_w,
        18.0,
        prot_txt,
        prot_dot,
        prot_triad,
    );

    // LEFT COLUMN Row 2: 3-segment mode pill
    let seg_rect = FRect::from_xywh(left_col.x0, left_col.y0 + 28.0, left_col.width(), 26.0);
    fill_box(
        c,
        seg_rect,
        13.0,
        palette.bg_panel,
        Some((1.0, palette.border_subtle)),
    );
    let pad = 3.0_f32;
    let gap = 2.0_f32;
    let seg_w = (seg_rect.width() - pad * 2.0 - gap * 2.0) / 3.0;
    let seg_h = seg_rect.height() - pad * 2.0;
    for (idx, mode) in [
        OutboundMode::Rule,
        OutboundMode::Global,
        OutboundMode::Direct,
    ]
    .into_iter()
    .enumerate()
    {
        let r = FRect::from_xywh(
            seg_rect.x0 + pad + (idx as f32) * (seg_w + gap),
            seg_rect.y0 + pad,
            seg_w,
            seg_h,
        );
        let active = snap.mihomo_config.mode == mode;
        let triad = mode_triad(mode, palette);
        if active {
            fill_box(c, r, 10.0, triad.wash, Some((1.0, triad.border)));
        }
        draw_text_box(
            c,
            i18n.mode_label(mode),
            r,
            if active { FONT_MICRO_BOLD } else { FONT_MICRO },
            active,
            false,
            TextAlign::Center,
            if active {
                triad.ink
            } else {
                palette.text_secondary
            },
        );
    }

    // LEFT COLUMN Row 3: Power circle + group + node + latency pill
    let row3_top = seg_rect.y1 + 12.0;
    let row3_cy = (row3_top + left_col.y1) * 0.5;
    draw_power_button(
        c,
        left_col.x0 + 26.0,
        row3_cy,
        24.0,
        snap,
        palette,
        tokens,
        false,
    );

    let info_left = left_col.x0 + 58.0;
    let info_w = (left_col.x1 - info_left).max(48.0);
    let active_node = resolve_active_node_summary(snap, i18n, testing_single_node);
    let group_caption = active_node
        .group_name
        .as_deref()
        .unwrap_or_else(|| i18n.mode_label(snap.mihomo_config.mode));
    draw_text_box(
        c,
        group_caption,
        FRect::from_xywh(info_left, row3_top + 2.0, info_w, 15.0),
        FONT_MICRO,
        false,
        false,
        TextAlign::Left,
        palette.text_muted,
    );
    draw_text_box(
        c,
        &active_node.display_name,
        FRect::from_xywh(info_left, row3_top + 18.0, info_w, 19.0),
        FONT_BODY_BOLD,
        true,
        false,
        TextAlign::Left,
        palette.text_primary,
    );

    let delay_text = format_delay_label(
        active_node.alive,
        active_node.delay_ms,
        active_node.testing,
        i18n,
    );
    let (delay_fg, delay_bg) = palette.delay_badge_colors(active_node.alive, active_node.delay_ms);
    let delay_w = (estimate_text_width(&delay_text, 10.5, true) + 24.0).clamp(54.0, info_w);
    let delay_rect = FRect::from_xywh(info_left, row3_top + 43.0, delay_w, 20.0);
    let delay_clickable = snap.core_running
        && active_node.group_name.is_some()
        && active_node.test_node_name.is_some()
        && !active_node.testing;
    let delay_stroke = tint_fill(delay_fg, 0.35);
    fill_box(c, delay_rect, 10.0, delay_bg, Some((1.0, delay_stroke)));
    draw_zap_icon(c, delay_rect.x0 + 10.0, delay_rect.cy(), 9.5, delay_fg);
    draw_text_box(
        c,
        &delay_text,
        FRect::new(
            delay_rect.x0 + 17.5,
            delay_rect.y0,
            delay_rect.x1 - 4.0,
            delay_rect.y1,
        ),
        FONT_MONO_SM,
        false,
        true,
        TextAlign::Left,
        if delay_clickable {
            delay_fg
        } else {
            palette.text_muted
        },
    );

    // RIGHT COLUMN Row 1: SysProxy & TUN chips
    let chip_gap = 6.0_f32;
    let chip_w = ((right_col.width() - chip_gap) * 0.5).floor();
    let sys_rect = FRect::from_xywh(right_col.x0, right_col.y0, chip_w, 24.0);
    let tun_rect = FRect::from_xywh(sys_rect.x1 + chip_gap, right_col.y0, chip_w, 24.0);
    let sys_lbl = if i18n.is_zh() {
        "系统代理"
    } else {
        "Proxy"
    };
    draw_quick_toggle_chip(
        c,
        sys_rect,
        sys_lbl,
        snap.app_config.sys_proxy.enable,
        false,
        palette.lavender,
        palette,
    );
    draw_quick_toggle_chip(
        c,
        tun_rect,
        "TUN",
        snap.effective_tun_active(),
        false,
        palette.mint,
        palette,
    );

    // RIGHT COLUMN Row 2: Sparkline
    let chart_h = if show_utility_footer { 46.0 } else { 62.0 };
    let chart_rect = FRect::from_xywh(right_col.x0, sys_rect.y1 + 8.0, right_col.width(), chart_h);
    draw_sparkline(c, chart_rect, snap, palette);

    // RIGHT COLUMN Row 3: DL & UL speed rows
    let speeds_top = chart_rect.y1 + 7.0;
    let dl_rect = FRect::from_xywh(right_col.x0, speeds_top, right_col.width(), 15.0);
    let ul_rect = FRect::from_xywh(right_col.x0, speeds_top + 16.0, right_col.width(), 15.0);
    draw_speed_row(
        c,
        dl_rect,
        true,
        &format_speed(snap.traffic_current.down),
        palette.mint.ink,
        palette.text_primary,
    );
    draw_speed_row(
        c,
        ul_rect,
        false,
        &format_speed(snap.traffic_current.up),
        palette.lavender.ink,
        palette.text_secondary,
    );

    // RIGHT COLUMN Row 4 (Medium only): Utility footer
    if show_utility_footer {
        let foot_h = 20.0;
        let foot_top = right_col.y1 - foot_h;
        let open_rect = FRect::from_xywh(right_col.x1 - 20.0, foot_top, 20.0, foot_h);
        let size_rect = FRect::from_xywh(open_rect.x0 - 25.0, foot_top, 22.0, foot_h);
        let lock_rect = FRect::from_xywh(size_rect.x0 - 23.0, foot_top, 20.0, foot_h);
        let pin_rect = FRect::from_xywh(lock_rect.x0 - 23.0, foot_top, 20.0, foot_h);
        let conn_rect = FRect::new(
            right_col.x0,
            foot_top,
            (pin_rect.x0 - 4.0).max(right_col.x0 + 20.0),
            right_col.y1,
        );
        let conn_txt = format!(
            "{} {}",
            snap.connections.connections.len(),
            i18n.tr(TextKey::DesktopWidgetConnections)
        );
        draw_text_box(
            c,
            &conn_txt,
            conn_rect,
            FONT_MICRO,
            false,
            false,
            TextAlign::Left,
            palette.text_muted,
        );
        draw_pin_button(
            c,
            pin_rect,
            snap.app_config.desktop_widget_pin_desktop,
            false,
            palette,
        );
        draw_lock_button(
            c,
            lock_rect,
            snap.app_config.desktop_widget_locked,
            false,
            palette,
        );
        draw_size_tag_button(c, size_rect, "M", false, palette);
        fill_box(
            c,
            open_rect,
            9.0,
            palette.bg_panel,
            Some((1.0, palette.border_subtle)),
        );
        draw_external_link_icon(
            c,
            open_rect.cx(),
            open_rect.cy(),
            11.0,
            palette.text_secondary,
        );
    }
}

fn render_small(
    c: &CgCanvas,
    card: FRect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    i18n: I18n,
) {
    let inner = card.shrink(12.0, 12.0);
    let locked = snap.app_config.desktop_widget_locked;
    let pin_desktop = snap.app_config.desktop_widget_pin_desktop;

    // Top bar: mascot badge + status pill + pin/size buttons
    draw_mascot_badge(c, inner.x0 + 9.5, inner.y0 + 10.0, 9.5, palette);

    let size_btn = FRect::from_xywh(inner.x1 - 22.0, inner.y0 + 1.0, 22.0, 18.0);
    fill_box(
        c,
        size_btn,
        9.0,
        palette.bg_panel,
        Some((1.0, palette.border_subtle)),
    );
    for dx in [-4.5_f32, 0.0, 4.5] {
        c.fill_circle(
            size_btn.cx() + dx,
            size_btn.cy(),
            1.45,
            rgb(palette.text_muted),
            255,
        );
    }

    let pin_btn = FRect::from_xywh(size_btn.x0 - 21.0, inner.y0 + 1.0, 18.0, 18.0);
    draw_pin_button(c, pin_btn, pin_desktop, false, palette);

    let mut status_right_limit = pin_btn.x0 - 3.0;
    if locked {
        let lock_rect = FRect::from_xywh(pin_btn.x0 - 14.0, inner.y0 + 2.0, 12.0, 16.0);
        draw_lock_icon(c, lock_rect.shrink(1.5, 1.5), true, palette.text_muted);
        status_right_limit = lock_rect.x0 - 2.0;
    }

    let (status_text, status_triad, status_dot) = resolve_small_status_badge(snap, palette, i18n);
    let status_left = inner.x0 + 23.0;
    let max_pill_w = (status_right_limit - status_left).max(34.0);
    let pill_w = (estimate_text_width(status_text, 10.6, false) + 20.0).clamp(38.0, max_pill_w);
    draw_status_dot_pill(
        c,
        status_left,
        inner.y0 + 1.0,
        pill_w,
        18.0,
        status_text,
        status_dot,
        status_triad,
    );

    // Center Power Button
    draw_power_button(
        c,
        card.cx(),
        inner.y0 + 60.0,
        27.0,
        snap,
        palette,
        tokens,
        false,
    );

    // Bottom Row A: Mode pill + active node
    let row_a_top = inner.y1 - 45.0;
    let mode = snap.mihomo_config.mode;
    let mode_lbl = i18n.mode_label(mode);
    let mode_w = (estimate_text_width(mode_lbl, 10.5, false) + 14.0).clamp(32.0, 48.0);
    let mode_rect = FRect::from_xywh(inner.x0, row_a_top, mode_w, 18.0);
    let m_triad = mode_triad(mode, palette);
    fill_box(c, mode_rect, 9.0, m_triad.wash, Some((1.0, m_triad.border)));
    draw_text_box(
        c,
        mode_lbl,
        mode_rect,
        FONT_MICRO_BOLD,
        true,
        false,
        TextAlign::Center,
        m_triad.ink,
    );

    let active_node = resolve_active_node_summary(snap, i18n, None);
    let node_rect = FRect::new(mode_rect.x1 + 5.0, row_a_top, inner.x1, row_a_top + 18.0);
    draw_text_box(
        c,
        &active_node.display_name,
        node_rect,
        FONT_CAPTION_BOLD,
        true,
        false,
        TextAlign::Left,
        palette.text_primary,
    );

    // Bottom Row B: Frosted speed strip
    let speed_rect = FRect::new(inner.x0, inner.y1 - 21.0, inner.x1, inner.y1);
    fill_box(
        c,
        speed_rect,
        10.0,
        palette.bg_panel,
        Some((1.0, palette.border_subtle)),
    );
    let mid_x = speed_rect.cx();
    let cy = speed_rect.cy();
    draw_speed_arrow(c, speed_rect.x0 + 10.0, cy, true, palette.mint.ink);
    draw_text_box(
        c,
        &format_speed(snap.traffic_current.down),
        FRect::new(
            speed_rect.x0 + 16.0,
            speed_rect.y0,
            mid_x - 2.0,
            speed_rect.y1,
        ),
        FONT_MONO_XS,
        true,
        true,
        TextAlign::Left,
        palette.mint.ink,
    );
    draw_speed_arrow(c, mid_x + 6.0, cy, false, palette.lavender.ink);
    draw_text_box(
        c,
        &format_speed(snap.traffic_current.up),
        FRect::new(
            mid_x + 12.0,
            speed_rect.y0,
            speed_rect.x1 - 5.0,
            speed_rect.y1,
        ),
        FONT_MONO_XS,
        true,
        true,
        TextAlign::Left,
        palette.lavender.ink,
    );
}

fn render_large_node_switcher(
    c: &CgCanvas,
    card: FRect,
    area: FRect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    scroll_offset: f32,
) {
    let primary_group = resolve_primary_group(snap);
    let hdr_rect = FRect::from_xywh(area.x0, area.y0, area.width(), 22.0);
    let hdr_cy = hdr_rect.cy();
    draw_layers_icon(c, hdr_rect.x0 + 7.0, hdr_cy, 12.0, palette.accent_primary);

    let test_btn_w = if i18n.is_zh() { 54.0 } else { 56.0 };
    let test_btn = FRect::from_xywh(
        hdr_rect.x1 - test_btn_w,
        hdr_rect.y0 + 1.0,
        test_btn_w,
        20.0,
    );
    let title_text = match primary_group {
        Some(g) => g.name.as_str(),
        None => i18n.mode_label(snap.mihomo_config.mode),
    };
    let count_text = primary_group.map(|g| g.all.len().to_string());
    let count_w = count_text
        .as_deref()
        .map(|c| (estimate_text_width(c, 10.0, true) + 12.0).max(20.0))
        .unwrap_or(0.0);
    let title_left = hdr_rect.x0 + 18.0;
    let title_max_w = (test_btn.x0 - title_left - count_w - 10.0).max(40.0);
    let title_w = estimate_text_width(title_text, 12.0, false).min(title_max_w);
    draw_text_box(
        c,
        title_text,
        FRect::from_xywh(title_left, hdr_rect.y0, title_max_w, hdr_rect.height()),
        FONT_CAPTION_BOLD,
        true,
        false,
        TextAlign::Left,
        palette.text_primary,
    );
    if let Some(cnt) = count_text {
        let badge_rect = FRect::from_xywh(title_left + title_w + 6.0, hdr_cy - 8.5, count_w, 17.0);
        fill_box(
            c,
            badge_rect,
            8.0,
            palette.bg_panel,
            Some((1.0, palette.border_subtle)),
        );
        draw_text_box(
            c,
            &cnt,
            badge_rect,
            FONT_MONO_XS,
            true,
            true,
            TextAlign::Center,
            palette.text_muted,
        );
    }

    if let Some(group) = primary_group {
        let enabled = !group.testing;
        let test_lbl = if group.testing {
            "..."
        } else if i18n.is_zh() {
            "测速"
        } else {
            "Test"
        };
        let (fill, border, fg) = if !enabled {
            (
                palette.btn_disabled_bg,
                palette.btn_disabled_border,
                palette.btn_disabled_fg,
            )
        } else {
            (
                palette.lavender.wash,
                palette.lavender.border,
                palette.lavender.ink,
            )
        };
        fill_box(c, test_btn, 10.0, fill, Some((1.0, border)));
        draw_zap_icon(c, test_btn.x0 + 11.0, test_btn.cy(), 10.0, fg);
        draw_text_box(
            c,
            test_lbl,
            FRect::new(
                test_btn.x0 + 18.0,
                test_btn.y0,
                test_btn.x1 - 4.0,
                test_btn.y1,
            ),
            FONT_MICRO_BOLD,
            true,
            false,
            TextAlign::Center,
            fg,
        );
    }

    let list_rect = large_node_list_frect(card);
    if snap.mihomo_config.mode == OutboundMode::Direct {
        draw_text_box(
            c,
            i18n.tr(TextKey::DesktopWidgetDirectNotice),
            list_rect,
            FONT_MICRO,
            false,
            false,
            TextAlign::Center,
            palette.text_muted,
        );
        return;
    }
    let Some(group) = primary_group else {
        draw_text_box(
            c,
            i18n.tr(TextKey::DesktopWidgetNoNodes),
            list_rect,
            FONT_MICRO,
            false,
            false,
            TextAlign::Center,
            palette.text_muted,
        );
        return;
    };
    let visible = select_all_visible_nodes(group, snap.app_config.hide_unavailable_proxies);
    if visible.is_empty() {
        draw_text_box(
            c,
            i18n.tr(TextKey::DesktopWidgetNoNodes),
            list_rect,
            FONT_MICRO,
            false,
            false,
            TextAlign::Center,
            palette.text_muted,
        );
        return;
    }

    let selectable = is_manual_selectable_group(&group.group_type);
    let max_scroll = compute_max_scroll(visible.len(), list_rect.height());
    let clamped = scroll_offset.clamp(0.0, max_scroll);
    let need_bar = max_scroll > 0.5;
    let right_pad = if need_bar { 7.0 } else { 0.0 };
    let row_w = (list_rect.width() - right_pad).max(120.0);

    c.save();
    c.clip_rounded_rect(
        list_rect.x0,
        list_rect.y0,
        list_rect.width(),
        list_rect.height(),
        6.0,
    );
    let first_idx = (clamped / LARGE_NODE_ROW_PITCH).floor().max(0.0) as usize;
    for (idx, node) in visible.iter().enumerate().skip(first_idx) {
        let ry = list_rect.y0 + (idx as f32) * LARGE_NODE_ROW_PITCH - clamped;
        if ry >= list_rect.y1 {
            break;
        }
        let row_rect = FRect::from_xywh(list_rect.x0, ry, row_w, LARGE_NODE_ROW_H);
        let is_active = node.name == group.now;
        let (fill, border) = if is_active {
            (palette.lavender.wash, Some((1.0, palette.lavender.border)))
        } else {
            (
                tint_fill(palette.bg_panel, if palette.is_dark { 0.55 } else { 0.65 }),
                None,
            )
        };
        fill_box(c, row_rect, 9.0, fill, border);
        let cy = row_rect.cy();
        if is_active {
            let accent_bar = FRect::new(row_rect.x0 + 3.0, cy - 6.5, row_rect.x0 + 5.5, cy + 6.5);
            fill_box(c, accent_bar, 2.0, palette.accent_primary, None);
            c.fill_circle(
                row_rect.x0 + 13.5,
                cy,
                3.0,
                rgb(palette.accent_primary),
                palette.accent_primary.a(),
            );
        } else if selectable {
            c.stroke_circle(
                row_rect.x0 + 13.5,
                cy,
                2.8,
                1.1,
                rgb(palette.border_strong),
                palette.border_strong.a(),
            );
        } else {
            c.stroke_circle(
                row_rect.x0 + 13.5,
                cy,
                2.8,
                1.1,
                rgb(palette.border_subtle),
                palette.border_subtle.a(),
            );
        }

        let delay_txt = format_delay_label(node.alive, node.delay_ms, false, i18n);
        let (delay_fg, delay_bg) = palette.delay_badge_colors(node.alive, node.delay_ms);
        let badge_w = 50.0_f32;
        let badge_h = 18.0_f32;
        let badge_rect = FRect::from_xywh(
            row_rect.x1 - badge_w - 5.0,
            cy - badge_h * 0.5,
            badge_w,
            badge_h,
        );
        fill_box(c, badge_rect, 9.0, delay_bg, None);
        draw_text_box(
            c,
            &delay_txt,
            badge_rect,
            FONT_MONO_XS,
            true,
            true,
            TextAlign::Center,
            delay_fg,
        );
        let name_rect = FRect::new(
            row_rect.x0 + 23.0,
            row_rect.y0,
            (badge_rect.x0 - 6.0).max(row_rect.x0 + 40.0),
            row_rect.y1,
        );
        draw_text_box(
            c,
            &node.name,
            name_rect,
            if is_active {
                FONT_CAPTION_BOLD
            } else {
                FONT_CAPTION
            },
            is_active,
            false,
            TextAlign::Left,
            if is_active {
                palette.lavender.ink
            } else {
                palette.text_primary
            },
        );
    }
    c.restore();

    if need_bar {
        let total_h = max_scroll + list_rect.height();
        let track_x = list_rect.x1 - 4.0;
        let thumb_h =
            ((list_rect.height() / total_h) * list_rect.height()).clamp(18.0, list_rect.height());
        let travel = (list_rect.height() - thumb_h).max(1.0);
        let thumb_y = list_rect.y0 + (clamped / max_scroll) * travel;
        let thumb_col = tint_fill(palette.border_strong, 0.78);
        c.fill_rounded_rect(
            track_x,
            thumb_y,
            3.5,
            thumb_h,
            1.75,
            rgb(thumb_col),
            thumb_col.a(),
        );
    }
}

fn render_large_footer(
    c: &CgCanvas,
    foot_rect: FRect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
) {
    let cy = foot_rect.cy();
    let btn_h = 22.0;
    let btn_top = cy - btn_h * 0.5;
    let open_lbl = i18n.tr(TextKey::DesktopWidgetOpenMain);
    let open_w = (estimate_text_width(open_lbl, 10.5, false) + 26.0).clamp(74.0, 104.0);
    let open_rect = FRect::from_xywh(foot_rect.x1 - open_w, btn_top, open_w, btn_h);
    let size_rect = FRect::from_xywh(open_rect.x0 - 4.0 - 24.0, btn_top, 24.0, btn_h);
    let lock_rect = FRect::from_xywh(size_rect.x0 - 4.0 - 22.0, btn_top, 22.0, btn_h);
    let pin_rect = FRect::from_xywh(lock_rect.x0 - 4.0 - 22.0, btn_top, 22.0, btn_h);

    let left_limit = (pin_rect.x0 - 6.0).max(foot_rect.x0 + 48.0);
    let (is_ip, left_col, left_text) = match format_exit_ip_label(snap) {
        Some(label) => (true, palette.sky.ink, label),
        None => (
            false,
            palette.mint.ink,
            format!(
                "{} {}",
                snap.connections.connections.len(),
                i18n.tr(TextKey::DesktopWidgetConnections)
            ),
        ),
    };
    if is_ip {
        draw_globe_icon(c, foot_rect.x0 + 6.5, cy, 12.0, left_col);
    } else {
        draw_activity_icon(c, foot_rect.x0 + 6.5, cy, 12.0, left_col);
    }
    let info_rect = FRect::new(foot_rect.x0 + 17.0, foot_rect.y0, left_limit, foot_rect.y1);
    draw_text_box(
        c,
        &left_text,
        info_rect,
        if is_ip { FONT_MONO_XS } else { FONT_MICRO },
        is_ip,
        is_ip,
        TextAlign::Left,
        palette.text_secondary,
    );

    draw_pin_button(
        c,
        pin_rect,
        snap.app_config.desktop_widget_pin_desktop,
        false,
        palette,
    );
    draw_lock_button(
        c,
        lock_rect,
        snap.app_config.desktop_widget_locked,
        false,
        palette,
    );
    draw_size_tag_button(c, size_rect, "L", false, palette);

    fill_box(
        c,
        open_rect,
        10.0,
        palette.lavender.wash,
        Some((1.0, palette.lavender.border)),
    );
    draw_external_link_icon(
        c,
        open_rect.x0 + 12.0,
        open_rect.cy(),
        10.0,
        palette.lavender.ink,
    );
    draw_text_box(
        c,
        open_lbl,
        FRect::new(
            open_rect.x0 + 19.0,
            open_rect.y0,
            open_rect.x1 - 5.0,
            open_rect.y1,
        ),
        FONT_MICRO_BOLD,
        true,
        false,
        TextAlign::Center,
        palette.lavender.ink,
    );
}

fn render_widget_canvas(
    canvas_slot: &mut Option<CgCanvas>,
    snap: &UiSnapshot,
    is_dark: bool,
    testing_single_node: Option<&str>,
    scroll_offset: f32,
    scale: f64,
) -> Option<crate::macos_objc::CgImageOwned> {
    let size = snap.app_config.desktop_widget_size;
    let (lw, lh) = size.dimensions();
    let palette = ThemePalette::for_dark_flag(is_dark);
    let tokens = WidgetSurfaceTokens::from_palette(&palette);
    let i18n = I18n::new(snap.app_config.language);
    let c = CgCanvas::begin_frame(canvas_slot, lw, lh, scale)?;
    let card = FRect::from_xywh(0.0, 0.0, lw, lh);

    draw_card_shell(c, card, &palette, &tokens);

    match size {
        DesktopWidgetSize::Small => {
            render_small(c, card, snap, &palette, &tokens, i18n);
        }
        DesktopWidgetSize::Medium => {
            let inner = card.shrink(14.0, 12.0);
            draw_dual_console(
                c,
                inner,
                snap,
                &palette,
                &tokens,
                i18n,
                testing_single_node,
                true,
            );
        }
        DesktopWidgetSize::Large => {
            let inner = card.shrink(14.0, 12.0);
            let upper = FRect::from_xywh(inner.x0, inner.y0, inner.width(), 144.0);
            draw_dual_console(
                c,
                upper,
                snap,
                &palette,
                &tokens,
                i18n,
                testing_single_node,
                false,
            );
            let div1_y = upper.y1 + 7.0;
            let footer_h = 24.0;
            let div2_y = inner.y1 - footer_h - 8.0;
            let div_col = palette.border_subtle;
            c.draw_line(
                inner.x0 + 2.0,
                div1_y,
                inner.x1 - 2.0,
                div1_y,
                1.0,
                rgb(div_col),
                div_col.a(),
            );
            c.draw_line(
                inner.x0 + 2.0,
                div2_y,
                inner.x1 - 2.0,
                div2_y,
                1.0,
                rgb(div_col),
                div_col.a(),
            );
            let mid_rect = FRect::new(inner.x0, div1_y + 7.0, inner.x1, div2_y - 6.0);
            render_large_node_switcher(c, card, mid_rect, snap, &palette, i18n, scroll_offset);
            let foot_rect = FRect::new(inner.x0, inner.y1 - footer_h, inner.x1, inner.y1);
            render_large_footer(c, foot_rect, snap, &palette, i18n);
        }
    }

    c.finish_cg_image()
}

struct MacosWidgetState {
    panel: *mut c_void,
    view: *mut c_void,
    menu_target: *mut c_void,
    canvas: Option<CgCanvas>,
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    data_dir: PathBuf,
    win_ctrl: Arc<dyn WindowController>,
    saved_state: DesktopWidgetSavedState,
    visible: bool,
    is_dark: bool,
    last_size: Option<DesktopWidgetSize>,
    last_pin: Option<bool>,
    last_scale_x100: u16,
    scroll_offset: f32,
    testing_single_node: Option<(String, u64, Instant)>,
    last_key: Option<WidgetRenderKey>,
    drag_start_mouse: Option<NSPoint>,
    drag_start_origin: NSPoint,
    drag_moved: bool,
}

fn active_single_node_testing(
    slot: &mut Option<(String, u64, Instant)>,
    delay_update_seq: u64,
) -> Option<String> {
    let (node, start_seq, started_at) = slot.as_ref()?;
    if delay_update_seq != *start_seq
        || Instant::now().saturating_duration_since(*started_at) >= SINGLE_NODE_TEST_TIMEOUT
    {
        *slot = None;
        return None;
    }
    Some(node.clone())
}

impl MacosWidgetState {
    unsafe fn ensure_panel(&mut self, size: DesktopWidgetSize, pin_desktop: bool) {
        let (lw, lh) = size.dimensions();
        let level = if pin_desktop {
            (CGWindowLevelForKey(K_CG_DESKTOP_ICON_WINDOW_LEVEL_KEY) + 1) as isize
        } else {
            CGWindowLevelForKey(K_CG_FLOATING_WINDOW_LEVEL_KEY) as isize
        };

        if !self.panel.is_null() {
            if self.last_pin != Some(pin_desktop) {
                let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
                let set_isize: MsgSend1Isize = std::mem::transmute(objc_msgSend as *const ());
                set_bool(
                    self.panel,
                    sel(c"setFloatingPanel:"),
                    if pin_desktop { OBJC_NO } else { OBJC_YES },
                );
                set_isize(self.panel, sel(c"setLevel:"), level);
                self.last_pin = Some(pin_desktop);
            }
            if self.last_size != Some(size) {
                let frame = msg_send_rect0(self.panel, sel(c"frame"));
                let new_y = frame.origin.y + frame.size.height - f64::from(lh);
                let set_frame: MsgSend2RectBool = std::mem::transmute(objc_msgSend as *const ());
                set_frame(
                    self.panel,
                    sel(c"setFrame:display:"),
                    NSRect::new(frame.origin.x, new_y, f64::from(lw), f64::from(lh)),
                    OBJC_YES,
                );
                let set_vf: MsgSend1Rect = std::mem::transmute(objc_msgSend as *const ());
                set_vf(
                    self.view,
                    sel(c"setFrame:"),
                    NSRect::new(0.0, 0.0, f64::from(lw), f64::from(lh)),
                );
                self.last_size = Some(size);
                self.scroll_offset = 0.0;
                self.last_key = None;
            }
            return;
        }

        let (screen_w, screen_h, _) = primary_screen_bounds_and_scale();
        let saved_pos = self
            .saved_state
            .x
            .zip(self.saved_state.y)
            .filter(|&(x, y)| is_valid_saved_position(x, y));
        let top_x = saved_pos
            .map(|(x, _)| f64::from(x))
            .unwrap_or((screen_w - f64::from(lw) - 36.0).max(24.0));
        let top_y = saved_pos.map(|(_, y)| f64::from(y)).unwrap_or(140.0);
        let appkit_y = top_left_to_appkit_y(top_y, f64::from(lh), screen_h);

        let panel = create_overlay_panel(
            NSRect::new(top_x, appkit_y, f64::from(lw), f64::from(lh)),
            level,
        );
        if panel.is_null() {
            return;
        }
        let view_cls = ensure_widget_view_class();
        let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
        let init_frame: MsgSend1RectRetPtr = std::mem::transmute(objc_msgSend as *const ());
        let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
        let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
        set_bool(
            panel,
            sel(c"setFloatingPanel:"),
            if pin_desktop { OBJC_NO } else { OBJC_YES },
        );
        // AppKit resets window level when `setFloatingPanel:NO` runs; re-apply `setLevel:`.
        let set_isize: MsgSend1Isize = std::mem::transmute(objc_msgSend as *const ());
        set_isize(panel, sel(c"setLevel:"), level);
        let view = init_frame(
            alloc(view_cls, sel(c"alloc")),
            sel(c"initWithFrame:"),
            NSRect::new(0.0, 0.0, f64::from(lw), f64::from(lh)),
        );
        if view.is_null() {
            release_obj(panel);
            return;
        }
        init_view_layer(view);
        set_ptr(panel, sel(c"setContentView:"), view);
        self.panel = panel;
        self.view = view;
        self.last_size = Some(size);
        self.last_pin = Some(pin_desktop);
    }

    unsafe fn redraw_if_dirty(&mut self) {
        if !self.visible || self.panel.is_null() || self.view.is_null() {
            return;
        }
        let _pool = AutoreleasePool::new();
        let scale = panel_backing_scale(self.panel);
        let scale_x100 = (scale * 100.0).round() as u16;
        // Extract a compact render snapshot under the read lock so CoreText shaping and
        // `CATransaction` commit never block concurrent `snapshot.write()` callers.
        let render_payload = {
            let snap = self.snapshot.read();
            if snap.app_config.desktop_widget_size == DesktopWidgetSize::Large {
                let (lw, lh) = DesktopWidgetSize::Large.dimensions();
                let card = FRect::from_xywh(0.0, 0.0, lw, lh);
                let list_rect = large_node_list_frect(card);
                let visible_len = resolve_primary_group(&snap)
                    .map(|g| {
                        select_all_visible_nodes(g, snap.app_config.hide_unavailable_proxies).len()
                    })
                    .unwrap_or(0);
                let max_scroll = compute_max_scroll(visible_len, list_rect.height());
                self.scroll_offset = self.scroll_offset.clamp(0.0, max_scroll);
            }
            let testing =
                active_single_node_testing(&mut self.testing_single_node, snap.delay_update_seq);
            let next_key = WidgetRenderKey::from_state(
                &snap,
                self.is_dark,
                testing.as_deref(),
                self.scroll_offset,
                None,
            );
            if self.last_scale_x100 == scale_x100 && self.last_key.as_ref() == Some(&next_key) {
                None
            } else {
                Some((next_key, testing, compact_widget_render_snapshot(&snap)))
            }
        };
        if let Some((next_key, testing, compact)) = render_payload {
            if let Some(img) = render_widget_canvas(
                &mut self.canvas,
                &compact,
                self.is_dark,
                testing.as_deref(),
                self.scroll_offset,
                scale,
            ) {
                set_view_layer_cg_image(self.view, img.0, scale);
                self.last_scale_x100 = scale_x100;
                self.last_key = Some(next_key);
            }
        }
    }

    unsafe fn apply_sync(&mut self, visible: bool, is_dark: Option<bool>) {
        let _pool = AutoreleasePool::new();
        let dark_changed = if let Some(d) = is_dark {
            let changed = self.is_dark != d;
            self.is_dark = d;
            changed
        } else {
            false
        };
        if visible {
            let (size, pin) = {
                let s = self.snapshot.read();
                (
                    s.app_config.desktop_widget_size,
                    s.app_config.desktop_widget_pin_desktop,
                )
            };
            self.ensure_panel(size, pin);
            let was_visible = self.visible;
            self.visible = true;
            if !was_visible || dark_changed {
                self.last_key = None;
            }
            self.redraw_if_dirty();
            if !was_visible && !self.panel.is_null() {
                let order_front: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
                order_front(self.panel, sel(c"orderFrontRegardless"));
            }
        } else {
            self.visible = false;
            self.drag_start_mouse = None;
            self.drag_moved = false;
            if !self.view.is_null() {
                set_view_layer_cg_image(self.view, ptr::null_mut(), 1.0);
            }
            self.canvas = None;
            if !self.panel.is_null() {
                let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
                set_ptr(self.panel, sel(c"orderOut:"), ptr::null_mut());
            }
            self.last_key = None;
        }
    }

    fn execute_hit_action(&mut self, action: HitAction) {
        let mut wake_main_if_visible = false;
        match action {
            HitAction::TogglePrimaryProxy => {
                if !self.snapshot.read().core_running {
                    return;
                }
                let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                    WidgetAction::TogglePrimaryProxy,
                ));
            }
            HitAction::SetMode(mode) => {
                let _ = self
                    .cmd_tx
                    .send(CoreCommand::ExecuteWidgetAction(WidgetAction::SetMode {
                        mode,
                    }));
            }
            HitAction::CycleMode => {
                let mode = cycle_outbound_mode(self.snapshot.read().mihomo_config.mode);
                let _ = self
                    .cmd_tx
                    .send(CoreCommand::ExecuteWidgetAction(WidgetAction::SetMode {
                        mode,
                    }));
            }
            HitAction::ToggleSysProxy => {
                let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                    WidgetAction::ToggleSysProxy,
                ));
            }
            HitAction::ToggleTun => {
                let _ = self
                    .cmd_tx
                    .send(CoreCommand::ExecuteWidgetAction(WidgetAction::ToggleTun));
            }
            HitAction::TestNodeDelay { group, node } => {
                let seq = self.snapshot.read().delay_update_seq;
                self.testing_single_node = Some((node.clone(), seq, Instant::now()));
                let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                    WidgetAction::TestNodeDelay { group, node },
                ));
                self.last_key = None;
                unsafe { self.redraw_if_dirty() };
            }
            HitAction::TestGroupDelay { group } => {
                let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                    WidgetAction::TestGroupDelay { group },
                ));
            }
            HitAction::SelectProxy { group, proxy } => {
                let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                    WidgetAction::SelectProxy { group, proxy },
                ));
            }
            HitAction::TogglePinToDesktop => {
                let (cfg, next_pin) = {
                    let mut w = self.snapshot.write();
                    w.app_config.desktop_widget_pin_desktop =
                        !w.app_config.desktop_widget_pin_desktop;
                    (
                        w.app_config.clone(),
                        w.app_config.desktop_widget_pin_desktop,
                    )
                };
                let _ = self.cmd_tx.send(prefs_command_from_config(&cfg));
                wake_main_if_visible = true;
                unsafe {
                    self.ensure_panel(cfg.desktop_widget_size, next_pin);
                    self.last_key = None;
                    self.redraw_if_dirty();
                }
            }
            HitAction::ToggleLocked => {
                let cfg = {
                    let mut w = self.snapshot.write();
                    w.app_config.desktop_widget_locked = !w.app_config.desktop_widget_locked;
                    w.app_config.clone()
                };
                let _ = self.cmd_tx.send(prefs_command_from_config(&cfg));
                wake_main_if_visible = true;
                self.last_key = None;
                unsafe { self.redraw_if_dirty() };
            }
            HitAction::CycleSize => {
                let (cfg, next_size, pin) = {
                    let mut w = self.snapshot.write();
                    let next = match w.app_config.desktop_widget_size {
                        DesktopWidgetSize::Small => DesktopWidgetSize::Medium,
                        DesktopWidgetSize::Medium => DesktopWidgetSize::Large,
                        DesktopWidgetSize::Large => DesktopWidgetSize::Small,
                    };
                    w.app_config.desktop_widget_size = next;
                    (
                        w.app_config.clone(),
                        next,
                        w.app_config.desktop_widget_pin_desktop,
                    )
                };
                let _ = self.cmd_tx.send(prefs_command_from_config(&cfg));
                wake_main_if_visible = true;
                unsafe {
                    self.ensure_panel(next_size, pin);
                    self.last_key = None;
                    self.redraw_if_dirty();
                }
            }
            HitAction::OpenMainWindow => {
                debug_assert!(
                    false,
                    "OpenMainWindow must be dispatched outside ACTIVE_MACOS_WIDGET borrow"
                );
            }
        }
        if wake_main_if_visible && self.win_ctrl.is_visible() {
            self.win_ctrl.request_repaint();
        }
    }
}

impl Drop for MacosWidgetState {
    fn drop(&mut self) {
        let _pool = AutoreleasePool::new();
        unsafe {
            if !self.panel.is_null() {
                let msg0_void: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
                msg0_void(self.panel, sel(c"close"));
                release_obj(self.panel);
                self.panel = ptr::null_mut();
            }
            release_obj(self.view);
            release_obj(self.menu_target);
        }
    }
}

thread_local! {
    static ACTIVE_MACOS_WIDGET: RefCell<Option<MacosWidgetState>> = const { RefCell::new(None) };
}

extern "C" fn accepts_first_mouse(
    _self: *mut c_void,
    _cmd: *const c_void,
    _event: *mut c_void,
) -> ObjcBool {
    OBJC_YES
}

extern "C" fn on_mouse_down(_self: *mut c_void, _cmd: *const c_void, _event: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        ACTIVE_MACOS_WIDGET.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                if let Some(state) = guard.as_mut() {
                    if !state.panel.is_null() {
                        unsafe {
                            let msg0_pt: MsgSend0Point =
                                std::mem::transmute(objc_msgSend as *const ());
                            let mouse = msg0_pt(cls(c"NSEvent"), sel(c"mouseLocation"));
                            let frame = msg_send_rect0(state.panel, sel(c"frame"));
                            state.drag_start_mouse = Some(mouse);
                            state.drag_start_origin = frame.origin;
                            state.drag_moved = false;
                        }
                    }
                }
            }
        });
    }));
}

extern "C" fn on_mouse_dragged(_self: *mut c_void, _cmd: *const c_void, _event: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        ACTIVE_MACOS_WIDGET.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                if let Some(state) = guard.as_mut() {
                    if state.snapshot.read().app_config.desktop_widget_locked {
                        return;
                    }
                    if let (false, Some(start_mouse)) =
                        (state.panel.is_null(), state.drag_start_mouse)
                    {
                        unsafe {
                            let msg0_pt: MsgSend0Point =
                                std::mem::transmute(objc_msgSend as *const ());
                            let cur = msg0_pt(cls(c"NSEvent"), sel(c"mouseLocation"));
                            let dx = cur.x - start_mouse.x;
                            let dy = cur.y - start_mouse.y;
                            if dx.hypot(dy) >= 3.0 {
                                state.drag_moved = true;
                            }
                            if state.drag_moved {
                                let set_origin: MsgSend1Point =
                                    std::mem::transmute(objc_msgSend as *const ());
                                set_origin(
                                    state.panel,
                                    sel(c"setFrameOrigin:"),
                                    NSPoint {
                                        x: state.drag_start_origin.x + dx,
                                        y: state.drag_start_origin.y + dy,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        });
    }));
}

extern "C" fn on_mouse_up(view: *mut c_void, _cmd: *const c_void, event: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let wake_main = ACTIVE_MACOS_WIDGET.with(
            |slot| -> Option<(Arc<dyn WindowController>, UnboundedSender<CoreCommand>)> {
                let Ok(mut guard) = slot.try_borrow_mut() else {
                    return None;
                };
                let state = guard.as_mut()?;
                let was_drag = state.drag_moved;
                state.drag_start_mouse = None;
                state.drag_moved = false;

                if state.panel.is_null() {
                    return None;
                }
                if was_drag {
                    unsafe {
                        let frame = msg_send_rect0(state.panel, sel(c"frame"));
                        let (_, screen_h, _) = primary_screen_bounds_and_scale();
                        let top_x = frame.origin.x.round() as i32;
                        let top_y =
                            appkit_to_top_left_y(frame.origin.y, frame.size.height, screen_h)
                                .round() as i32;
                        if is_valid_saved_position(top_x, top_y) {
                            state.saved_state.x = Some(top_x);
                            state.saved_state.y = Some(top_y);
                            save_widget_state(&state.data_dir, &state.saved_state);
                        }
                    }
                    return None;
                }
                if view.is_null() || event.is_null() {
                    return None;
                }

                let (lx, ly) = unsafe {
                    let frame = msg_send_rect0(state.panel, sel(c"frame"));
                    let lh = frame.size.height as f32;
                    let loc_fn: MsgSend0Point = std::mem::transmute(objc_msgSend as *const ());
                    let conv_fn: MsgSend2PointPtrRetPoint =
                        std::mem::transmute(objc_msgSend as *const ());
                    let win_pt = loc_fn(event, sel(c"locationInWindow"));
                    let view_pt = conv_fn(
                        view,
                        sel(c"convertPoint:fromView:"),
                        win_pt,
                        ptr::null_mut(),
                    );
                    (view_pt.x as f32, lh - (view_pt.y as f32))
                };
                let action = {
                    let snap = state.snapshot.read();
                    let testing = active_single_node_testing(
                        &mut state.testing_single_node,
                        snap.delay_update_seq,
                    );
                    let i18n = I18n::new(snap.app_config.language);
                    let hits = compute_widget_hit_regions(
                        &snap,
                        i18n,
                        testing.as_deref(),
                        state.scroll_offset,
                    );
                    hit_test_regions(&hits.regions, lx, ly)
                        .map(|idx| hits.regions[idx].action.clone())
                };
                if let Some(action) = action {
                    if matches!(action, HitAction::OpenMainWindow) {
                        return Some((Arc::clone(&state.win_ctrl), state.cmd_tx.clone()));
                    }
                    state.execute_hit_action(action);
                }
                None
            },
        );
        if let Some((win_ctrl, cmd_tx)) = wake_main {
            win_ctrl.show_and_focus();
            let _ = cmd_tx.send(CoreCommand::RefreshAll);
        }
    }));
}

extern "C" fn on_scroll_wheel(view: *mut c_void, _cmd: *const c_void, event: *mut c_void) {
    if view.is_null() || event.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        ACTIVE_MACOS_WIDGET.with(|slot| {
            let Ok(mut guard) = slot.try_borrow_mut() else {
                return;
            };
            let Some(state) = guard.as_mut() else {
                return;
            };
            if state.panel.is_null() {
                return;
            }
            let (lw, lh) = DesktopWidgetSize::Large.dimensions();
            let card = FRect::from_xywh(0.0, 0.0, lw, lh);
            let list_rect = large_node_list_frect(card);
            let inside_list = unsafe {
                let frame = msg_send_rect0(state.panel, sel(c"frame"));
                let loc_fn: MsgSend0Point = std::mem::transmute(objc_msgSend as *const ());
                let conv_fn: MsgSend2PointPtrRetPoint =
                    std::mem::transmute(objc_msgSend as *const ());
                let win_pt = loc_fn(event, sel(c"locationInWindow"));
                let view_pt = conv_fn(
                    view,
                    sel(c"convertPoint:fromView:"),
                    win_pt,
                    ptr::null_mut(),
                );
                let lx = view_pt.x as f32;
                let ly = (frame.size.height as f32) - (view_pt.y as f32);
                list_rect.contains(lx, ly)
            };
            if !inside_list {
                return;
            }
            let max_scroll = {
                let snap = state.snapshot.read();
                if snap.app_config.desktop_widget_size != DesktopWidgetSize::Large {
                    return;
                }
                let visible_len = resolve_primary_group(&snap)
                    .map(|g| {
                        select_all_visible_nodes(g, snap.app_config.hide_unavailable_proxies).len()
                    })
                    .unwrap_or(0);
                compute_max_scroll(visible_len, list_rect.height())
            };
            let (delta_y, precise) = unsafe {
                let f: MsgSend0F64 = std::mem::transmute(objc_msgSend as *const ());
                let b: MsgSend0Bool = std::mem::transmute(objc_msgSend as *const ());
                (
                    f(event, sel(c"scrollingDeltaY")),
                    b(event, sel(c"hasPreciseScrollingDeltas")) == OBJC_YES,
                )
            };
            let scale_mul = if precise { 1.0 } else { LARGE_NODE_ROW_PITCH };
            let next = (state.scroll_offset - (delta_y as f32) * scale_mul).clamp(0.0, max_scroll);
            if (next - state.scroll_offset).abs() > 0.05 {
                state.scroll_offset = next;
                unsafe { state.redraw_if_dirty() };
            }
        });
    }));
}

extern "C" fn on_right_mouse_down(view: *mut c_void, _cmd: *const c_void, event: *mut c_void) {
    if view.is_null() || event.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _pool = AutoreleasePool::new();
        // Copy state and retain `menu_target` + `view`, then DROP the RefCell borrow BEFORE
        // running modal `popUpContextMenu:withEvent:forView:` so menu actions, syncs, and teardown
        // cannot hit BorrowMutError or dangle `view`.
        let menu_ctx = ACTIVE_MACOS_WIDGET.with(|slot| {
            let guard = slot.try_borrow().ok()?;
            let state = guard.as_ref()?;
            if state.menu_target.is_null() {
                return None;
            }
            let (zh, size, pin, locked) = {
                let s = state.snapshot.read();
                (
                    I18n::new(s.app_config.language).is_zh(),
                    s.app_config.desktop_widget_size,
                    s.app_config.desktop_widget_pin_desktop,
                    s.app_config.desktop_widget_locked,
                )
            };
            let (target, retained_view) =
                unsafe { (retain_obj(state.menu_target), retain_obj(view)) };
            Some((zh, size, pin, locked, target, retained_view))
        });
        let Some((zh, size, pin, locked, menu_target, retained_view)) = menu_ctx else {
            return;
        };
        unsafe {
            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let init_menu: MsgSend1PtrRetPtr = std::mem::transmute(objc_msgSend as *const ());
            let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
            let set_isize: MsgSend1Isize = std::mem::transmute(objc_msgSend as *const ());
            let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
            let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            type InitItemFn = unsafe extern "C" fn(
                *mut c_void,
                *const c_void,
                *mut c_void,
                *const c_void,
                *mut c_void,
            ) -> *mut c_void;
            let init_item: InitItemFn = std::mem::transmute(objc_msgSend as *const ());
            type PopMenuFn = unsafe extern "C" fn(
                *mut c_void,
                *const c_void,
                *mut c_void,
                *mut c_void,
                *mut c_void,
            );
            let pop_menu: PopMenuFn = std::mem::transmute(objc_msgSend as *const ());

            let menu = init_menu(
                alloc(cls(c"NSMenu"), sel(c"alloc")),
                sel(c"initWithTitle:"),
                ns_string(""),
            );
            if menu.is_null() {
                release_obj(menu_target);
                release_obj(retained_view);
                return;
            }
            set_bool(menu, sel(c"setAutoenablesItems:"), OBJC_NO);
            let add = |title: &str, tag: isize, checked: Option<bool>| {
                let item = init_item(
                    alloc(cls(c"NSMenuItem"), sel(c"alloc")),
                    sel(c"initWithTitle:action:keyEquivalent:"),
                    ns_string(title),
                    sel(c"fireWidgetMenuAction:"),
                    ns_string(""),
                );
                if item.is_null() {
                    return;
                }
                set_ptr(item, sel(c"setTarget:"), menu_target);
                set_isize(item, sel(c"setTag:"), tag);
                if let Some(c) = checked {
                    set_isize(item, sel(c"setState:"), if c { 1 } else { 0 });
                }
                set_ptr(menu, sel(c"addItem:"), autorelease_obj(item));
            };
            let sep = || {
                let s = msg0(cls(c"NSMenuItem"), sel(c"separatorItem"));
                if !s.is_null() {
                    set_ptr(menu, sel(c"addItem:"), s);
                }
            };

            add(
                if zh {
                    "打开主窗口"
                } else {
                    "Open Main Window"
                },
                MENU_CMD_OPEN_MAIN,
                None,
            );
            sep();
            add(
                if zh { "置底桌面" } else { "Pin to Desktop" },
                MENU_CMD_TOGGLE_PIN,
                Some(pin),
            );
            add(
                if zh { "锁定位置" } else { "Lock Position" },
                MENU_CMD_TOGGLE_LOCK,
                Some(locked),
            );
            sep();
            add(
                if zh { "小号 (S)" } else { "Small (S)" },
                MENU_CMD_SIZE_SMALL,
                Some(size == DesktopWidgetSize::Small),
            );
            add(
                if zh { "中号 (M)" } else { "Medium (M)" },
                MENU_CMD_SIZE_MEDIUM,
                Some(size == DesktopWidgetSize::Medium),
            );
            add(
                if zh { "大号 (L)" } else { "Large (L)" },
                MENU_CMD_SIZE_LARGE,
                Some(size == DesktopWidgetSize::Large),
            );
            sep();
            add(
                if zh { "隐藏小组件" } else { "Hide Widget" },
                MENU_CMD_HIDE,
                None,
            );

            pop_menu(
                cls(c"NSMenu"),
                sel(c"popUpContextMenu:withEvent:forView:"),
                menu,
                event,
                retained_view,
            );
            release_obj(menu);
            release_obj(menu_target);
            release_obj(retained_view);
        }
    }));
}

extern "C" fn on_widget_menu_action(_self: *mut c_void, _cmd: *const c_void, sender: *mut c_void) {
    if sender.is_null() {
        return;
    }
    enum PostAction {
        WakeMain(Arc<dyn WindowController>, UnboundedSender<CoreCommand>),
        HideWidget(ThemeMode),
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let tag: isize = unsafe {
            let f: MsgSend0Isize = std::mem::transmute(objc_msgSend as *const ());
            f(sender, sel(c"tag"))
        };
        let post = ACTIVE_MACOS_WIDGET.with(|slot| -> Option<PostAction> {
            let Ok(mut guard) = slot.try_borrow_mut() else {
                return None;
            };
            let state = guard.as_mut()?;
            match tag {
                MENU_CMD_OPEN_MAIN => {
                    return Some(PostAction::WakeMain(
                        Arc::clone(&state.win_ctrl),
                        state.cmd_tx.clone(),
                    ));
                }
                MENU_CMD_TOGGLE_PIN => state.execute_hit_action(HitAction::TogglePinToDesktop),
                MENU_CMD_TOGGLE_LOCK => state.execute_hit_action(HitAction::ToggleLocked),
                MENU_CMD_SIZE_SMALL | MENU_CMD_SIZE_MEDIUM | MENU_CMD_SIZE_LARGE => {
                    let target = match tag {
                        MENU_CMD_SIZE_SMALL => DesktopWidgetSize::Small,
                        MENU_CMD_SIZE_MEDIUM => DesktopWidgetSize::Medium,
                        _ => DesktopWidgetSize::Large,
                    };
                    let (cfg, pin) = {
                        let mut w = state.snapshot.write();
                        w.app_config.desktop_widget_size = target;
                        (
                            w.app_config.clone(),
                            w.app_config.desktop_widget_pin_desktop,
                        )
                    };
                    let _ = state.cmd_tx.send(prefs_command_from_config(&cfg));
                    unsafe {
                        state.ensure_panel(target, pin);
                        state.last_key = None;
                        state.redraw_if_dirty();
                    }
                }
                MENU_CMD_HIDE => {
                    let cfg = {
                        let mut w = state.snapshot.write();
                        w.app_config.show_desktop_widget = false;
                        w.app_config.clone()
                    };
                    let _ = state.cmd_tx.send(prefs_command_from_config(&cfg));
                    return Some(PostAction::HideWidget(cfg.app_theme));
                }
                _ => {}
            }
            None
        });
        match post {
            Some(PostAction::WakeMain(win_ctrl, cmd_tx)) => {
                win_ctrl.show_and_focus();
                let _ = cmd_tx.send(CoreCommand::RefreshAll);
            }
            Some(PostAction::HideWidget(theme)) => {
                crate::win32_desktop_widget::notify_desktop_widget_visibility_changed(false, theme);
            }
            None => {}
        }
    }));
}

unsafe fn ensure_widget_view_class() -> *mut c_void {
    const NAME: &CStr = c"CPMacaronDesktopWidgetView";
    let existing = objc_lookUpClass(NAME.as_ptr());
    if !existing.is_null() {
        return existing;
    }
    let new_cls = objc_allocateClassPair(cls(c"NSView"), NAME.as_ptr(), 0);
    if new_cls.is_null() {
        return cls(c"NSView");
    }
    #[cfg(target_arch = "aarch64")]
    const ACCEPT_TYPES: &CStr = c"B@:@";
    #[cfg(not(target_arch = "aarch64"))]
    const ACCEPT_TYPES: &CStr = c"c@:@";

    class_addMethod(
        new_cls,
        sel(c"acceptsFirstMouse:"),
        accepts_first_mouse as *const () as *mut c_void,
        ACCEPT_TYPES.as_ptr(),
    );
    class_addMethod(
        new_cls,
        sel(c"mouseDown:"),
        on_mouse_down as *const () as *mut c_void,
        c"v@:@".as_ptr(),
    );
    class_addMethod(
        new_cls,
        sel(c"mouseDragged:"),
        on_mouse_dragged as *const () as *mut c_void,
        c"v@:@".as_ptr(),
    );
    class_addMethod(
        new_cls,
        sel(c"mouseUp:"),
        on_mouse_up as *const () as *mut c_void,
        c"v@:@".as_ptr(),
    );
    class_addMethod(
        new_cls,
        sel(c"scrollWheel:"),
        on_scroll_wheel as *const () as *mut c_void,
        c"v@:@".as_ptr(),
    );
    class_addMethod(
        new_cls,
        sel(c"rightMouseDown:"),
        on_right_mouse_down as *const () as *mut c_void,
        c"v@:@".as_ptr(),
    );
    objc_registerClassPair(new_cls);
    new_cls
}

unsafe fn ensure_menu_target_class() -> *mut c_void {
    const NAME: &CStr = c"CPMacaronWidgetMenuTarget";
    let existing = objc_lookUpClass(NAME.as_ptr());
    if !existing.is_null() {
        return existing;
    }
    let new_cls = objc_allocateClassPair(cls(c"NSObject"), NAME.as_ptr(), 0);
    if new_cls.is_null() {
        return cls(c"NSObject");
    }
    class_addMethod(
        new_cls,
        sel(c"fireWidgetMenuAction:"),
        on_widget_menu_action as *const () as *mut c_void,
        c"v@:@".as_ptr(),
    );
    objc_registerClassPair(new_cls);
    new_cls
}

fn resolve_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => resolve_macos_system_dark(),
    }
}

struct BridgeSyncState {
    last_visible: bool,
    sync_queued: bool,
    pending: Option<(bool, bool)>,
}

pub(crate) struct MacosWidgetBridge {
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    data_dir: PathBuf,
    win_ctrl: Arc<dyn WindowController>,
    sync_state: Arc<Mutex<BridgeSyncState>>,
}

impl MacosWidgetBridge {
    pub(crate) fn new(
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
    ) -> Self {
        WIDGET_SHUTTING_DOWN.store(false, Ordering::Release);
        Self {
            snapshot,
            cmd_tx,
            data_dir,
            win_ctrl,
            sync_state: Arc::new(Mutex::new(BridgeSyncState {
                last_visible: false,
                sync_queued: false,
                pending: None,
            })),
        }
    }

    pub(crate) fn resolve_dark_for_mode(&self, mode: ThemeMode) -> bool {
        resolve_dark(mode)
    }

    pub(crate) fn sync(&mut self, visible: bool, is_dark: bool) {
        if WIDGET_SHUTTING_DOWN.load(Ordering::Acquire) {
            return;
        }
        {
            let mut st = self.sync_state.lock();
            if !visible && !st.last_visible && !st.sync_queued {
                return;
            }
            st.last_visible = visible;
            st.pending = Some((visible, is_dark));
            if st.sync_queued {
                return;
            }
            st.sync_queued = true;
        }
        let snap_ref = Arc::clone(&self.snapshot);
        let cmd_tx = self.cmd_tx.clone();
        let data_dir = self.data_dir.clone();
        let win_ctrl = Arc::clone(&self.win_ctrl);
        let sync_state = Arc::clone(&self.sync_state);
        Self::dispatch_drain(snap_ref, cmd_tx, data_dir, win_ctrl, sync_state, false);
    }

    fn dispatch_drain(
        snap_ref: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
        sync_state: Arc<Mutex<BridgeSyncState>>,
        always_async: bool,
    ) {
        let task = move || {
            if WIDGET_SHUTTING_DOWN.load(Ordering::Acquire) {
                let mut st = sync_state.lock();
                st.pending = None;
                st.sync_queued = false;
                return;
            }
            let next = {
                let mut st = sync_state.lock();
                let next = st.pending.take();
                st.sync_queued = false;
                next
            };
            let Some((vis, dark)) = next else {
                return;
            };
            let (effective_vis, effective_dark) = {
                let s = snap_ref.read();
                (
                    vis && s.app_config.show_desktop_widget,
                    resolve_dark(s.app_config.app_theme),
                )
            };
            if vis && !effective_vis {
                let mut st = sync_state.lock();
                if st.pending.is_none() {
                    st.last_visible = false;
                }
            }
            let busy = ACTIVE_MACOS_WIDGET.with(|slot| {
                let Ok(mut guard) = slot.try_borrow_mut() else {
                    return true;
                };
                if WIDGET_SHUTTING_DOWN.load(Ordering::Acquire) {
                    return false;
                }
                if guard.is_none() {
                    if !effective_vis {
                        return false;
                    }
                    let menu_target = unsafe {
                        let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
                        let init: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
                        let m_cls = ensure_menu_target_class();
                        init(alloc(m_cls, sel(c"alloc")), sel(c"init"))
                    };
                    let saved_state = load_saved_widget_state(&data_dir);
                    *guard = Some(MacosWidgetState {
                        panel: ptr::null_mut(),
                        view: ptr::null_mut(),
                        menu_target,
                        canvas: None,
                        snapshot: Arc::clone(&snap_ref),
                        cmd_tx: cmd_tx.clone(),
                        data_dir: data_dir.clone(),
                        win_ctrl: Arc::clone(&win_ctrl),
                        saved_state,
                        visible: false,
                        is_dark: effective_dark,
                        last_size: None,
                        last_pin: None,
                        last_scale_x100: 0,
                        scroll_offset: 0.0,
                        testing_single_node: None,
                        last_key: None,
                        drag_start_mouse: None,
                        drag_start_origin: NSPoint::default(),
                        drag_moved: false,
                    });
                }
                if let Some(state) = guard.as_mut() {
                    unsafe { state.apply_sync(effective_vis, Some(effective_dark)) };
                }
                false
            });
            if busy && !WIDGET_SHUTTING_DOWN.load(Ordering::Acquire) {
                let retry = {
                    let mut st = sync_state.lock();
                    if st.pending.is_none() {
                        st.pending = Some((vis, dark));
                    }
                    if st.sync_queued {
                        false
                    } else {
                        st.sync_queued = true;
                        true
                    }
                };
                if retry {
                    Self::dispatch_drain(snap_ref, cmd_tx, data_dir, win_ctrl, sync_state, true);
                }
            }
        };
        if always_async {
            dispatch_main_async(task);
        } else {
            run_on_main_thread(task);
        }
    }
}

pub(crate) fn teardown() {
    WIDGET_SHUTTING_DOWN.store(true, Ordering::Release);
    run_on_main_thread(|| {
        let took =
            ACTIVE_MACOS_WIDGET.with(|slot| slot.try_borrow_mut().ok().map(|mut g| g.take()));
        if took.is_none() {
            dispatch_main_async(|| {
                ACTIVE_MACOS_WIDGET.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut() {
                        let _ = guard.take();
                    }
                });
            });
        }
    });
}
