//! Pure-native AppKit `NSPanel` + CoreGraphics/CoreText Desktop Widget for macOS.
//!
//! Mirrors the Windows zero-OpenGL layered Desktop Widget architecture so closing the main window
//! enters `FullHibernation` immediately on macOS (releasing the OpenGL context and CJK font atlas)
//! while keeping Small (170x170), Medium (364x170), and Large (364x364) widgets interactive,
//! scrollable, draggable, and crisp on 2x Retina displays.

use crate::desktop_widget::WidgetSurfaceTokens;
use crate::desktop_widget::{
    cycle_outbound_mode, format_delay_label, is_proxy_protected, is_valid_saved_position,
    load_saved_widget_state, mode_triad, resolve_active_node_summary, resolve_primary_group,
    resolve_small_status_badge, save_widget_state, select_all_visible_nodes, CARD_CORNER_RADIUS,
    SINGLE_NODE_TEST_TIMEOUT, TRAFFIC_CHART_SLOTS,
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
use crate::views::prefs_command_from_config;
use crate::win32_desktop_widget::{
    compute_max_scroll, compute_widget_hit_regions, estimate_text_width, format_exit_ip_label,
    hit_test_regions, large_node_list_frect, FRect, HitAction, WidgetRenderKey,
};
use cp_types::{
    format_speed, CoreCommand, DesktopWidgetSavedState, DesktopWidgetSize, OutboundMode, ThemeMode,
    UiSnapshot, WidgetAction, WindowController,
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

fn draw_power_symbol(c: &CgCanvas, cx: f32, cy: f32, r: f32, col: (u8, u8, u8), stroke_w: f32) {
    let mut pts = [(0.0_f32, 0.0_f32); 20];
    let start = -PI * 0.30;
    let end = PI * 1.30;
    for (i, pt) in pts.iter_mut().enumerate() {
        let t = (i as f32) / 19.0;
        let a = start + t * (end - start);
        *pt = (cx + r * a.cos(), cy + r * a.sin());
    }
    c.stroke_polyline(&pts, stroke_w, col, 255);
    c.draw_line(cx, cy - r * 1.15, cx, cy - r * 0.15, stroke_w, col, 255);
}

fn draw_pin_glyph(c: &CgCanvas, cx: f32, cy: f32, col: (u8, u8, u8), active: bool) {
    if active {
        c.fill_circle(cx, cy - 2.0, 3.0, col, 255);
    } else {
        c.stroke_circle(cx, cy - 2.0, 3.0, 1.25, col, 255);
    }
    c.draw_line(cx, cy + 1.0, cx, cy + 5.0, 1.3, col, 255);
}

fn draw_lock_glyph(c: &CgCanvas, cx: f32, cy: f32, col: (u8, u8, u8), locked: bool) {
    c.fill_rounded_rect(cx - 3.6, cy - 0.8, 7.2, 5.4, 1.2, col, 255);
    let shackle_shift = if locked { 0.0 } else { 1.4 };
    c.stroke_circle(cx - shackle_shift, cy - 2.2, 2.2, 1.2, col, 255);
}

#[allow(clippy::too_many_arguments)]
fn draw_chip_button(
    c: &CgCanvas,
    rect: FRect,
    label: &str,
    fill: Color32,
    border: Color32,
    ink: Color32,
    radius: f32,
    font_px: f32,
    bold: bool,
) {
    let (f_rgb, f_a) = rgba(fill);
    let (b_rgb, b_a) = rgba(border);
    c.fill_rounded_rect(
        rect.x0,
        rect.y0,
        rect.width(),
        rect.height(),
        radius,
        f_rgb,
        f_a,
    );
    c.stroke_rounded_rect(
        rect.x0 + 0.5,
        rect.y0 + 0.5,
        (rect.width() - 1.0).max(1.0),
        (rect.height() - 1.0).max(1.0),
        (radius - 0.5).max(0.5),
        1.0,
        b_rgb,
        b_a,
    );
    c.draw_text(
        label,
        rect.x0 + 3.0,
        rect.cy(),
        (rect.width() - 6.0).max(4.0),
        font_px,
        bold,
        false,
        TextAlign::Center,
        rgb(ink),
        ink.a(),
    );
}

fn draw_speed_sparkline(
    c: &CgCanvas,
    area: FRect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
) {
    let (bg_rgb, bg_a) = rgba(tokens.recessed_bg);
    let (br_rgb, br_a) = rgba(tokens.recessed_border);
    c.fill_rounded_rect(
        area.x0,
        area.y0,
        area.width(),
        area.height(),
        8.0,
        bg_rgb,
        bg_a,
    );
    c.stroke_rounded_rect(
        area.x0 + 0.5,
        area.y0 + 0.5,
        area.width() - 1.0,
        area.height() - 1.0,
        7.5,
        0.9,
        br_rgb,
        br_a,
    );

    let take = snap.traffic_history.len().min(TRAFFIC_CHART_SLOTS);
    if take == 0 {
        return;
    }
    let skip = snap.traffic_history.len().saturating_sub(take);
    let mut max_bps = 1024_u64;
    for s in snap.traffic_history.iter().skip(skip) {
        max_bps = max_bps.max(s.down).max(s.up);
    }
    let inner = area.shrink(6.0, 6.0);
    if inner.width() <= 4.0 || inner.height() <= 4.0 {
        return;
    }

    let step_x = inner.width() / ((TRAFFIC_CHART_SLOTS.saturating_sub(1)).max(1) as f32);
    let start_slot = TRAFFIC_CHART_SLOTS.saturating_sub(take);

    let mut down_pts = [(0.0_f32, 0.0_f32); TRAFFIC_CHART_SLOTS];
    let mut up_pts = [(0.0_f32, 0.0_f32); TRAFFIC_CHART_SLOTS];
    let mut count = 0usize;
    for (i, s) in snap.traffic_history.iter().skip(skip).enumerate() {
        if i >= TRAFFIC_CHART_SLOTS {
            break;
        }
        let px = inner.x0 + ((start_slot + i) as f32) * step_x;
        let dn_frac = (s.down as f32 / max_bps as f32).clamp(0.0, 1.0);
        let up_frac = (s.up as f32 / max_bps as f32).clamp(0.0, 1.0);
        down_pts[i] = (px, inner.y1 - dn_frac * inner.height());
        up_pts[i] = (px, inner.y1 - up_frac * inner.height());
        count = i + 1;
    }

    if count >= 2 {
        let mut poly = [(0.0_f32, 0.0_f32); TRAFFIC_CHART_SLOTS + 2];
        poly[0] = (down_pts[0].0, inner.y1);
        poly[1..=count].copy_from_slice(&down_pts[..count]);
        poly[count + 1] = (down_pts[count - 1].0, inner.y1);
        c.fill_polygon(&poly[..count + 2], rgb(palette.mint.ink), 38);
        c.stroke_polyline(&down_pts[..count], 1.5, rgb(palette.mint.ink), 220);
        c.stroke_polyline(&up_pts[..count], 1.2, rgb(palette.sky.ink), 190);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_utility_footer(
    c: &CgCanvas,
    area: FRect,
    pin: bool,
    locked: bool,
    size_tag: &str,
    open_label: Option<&str>,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
) {
    let foot_h = if open_label.is_some() { 22.0 } else { 20.0 };
    let foot_top = if open_label.is_some() {
        area.cy() - foot_h * 0.5
    } else {
        area.y1 - foot_h
    };
    let cy = foot_top + foot_h * 0.5;

    if let Some(open_lbl) = open_label {
        let open_w = (estimate_text_width(open_lbl, 10.5, false) + 26.0).clamp(74.0, 104.0);
        let open_rect = FRect::from_xywh(area.x1 - open_w, foot_top, open_w, foot_h);
        let size_rect = FRect::from_xywh(open_rect.x0 - 28.0, foot_top, 24.0, foot_h);
        let lock_rect = FRect::from_xywh(size_rect.x0 - 26.0, foot_top, 22.0, foot_h);
        let pin_rect = FRect::from_xywh(lock_rect.x0 - 26.0, foot_top, 22.0, foot_h);

        let pin_col = if pin {
            palette.lavender.ink
        } else {
            palette.text_muted
        };
        let lock_col = if locked {
            palette.peach.ink
        } else {
            palette.text_muted
        };
        c.fill_rounded_rect(
            pin_rect.x0,
            pin_rect.y0,
            pin_rect.width(),
            pin_rect.height(),
            6.0,
            rgb(tokens.recessed_bg),
            tokens.recessed_bg.a(),
        );
        draw_pin_glyph(c, pin_rect.cx(), cy, rgb(pin_col), pin);
        c.fill_rounded_rect(
            lock_rect.x0,
            lock_rect.y0,
            lock_rect.width(),
            lock_rect.height(),
            6.0,
            rgb(tokens.recessed_bg),
            tokens.recessed_bg.a(),
        );
        draw_lock_glyph(c, lock_rect.cx(), cy, rgb(lock_col), locked);
        draw_chip_button(
            c,
            size_rect,
            size_tag,
            tokens.recessed_bg,
            tokens.recessed_border,
            palette.text_secondary,
            6.0,
            9.5,
            true,
        );
        draw_chip_button(
            c,
            open_rect,
            open_lbl,
            palette.lavender.wash,
            palette.lavender.border,
            palette.lavender.ink,
            7.0,
            10.0,
            true,
        );
    } else {
        let open_rect = FRect::from_xywh(area.x1 - 20.0, foot_top, 20.0, foot_h);
        let size_rect = FRect::from_xywh(open_rect.x0 - 25.0, foot_top, 22.0, foot_h);
        let lock_rect = FRect::from_xywh(size_rect.x0 - 23.0, foot_top, 20.0, foot_h);
        let pin_rect = FRect::from_xywh(lock_rect.x0 - 23.0, foot_top, 20.0, foot_h);

        let pin_col = if pin {
            palette.lavender.ink
        } else {
            palette.text_muted
        };
        let lock_col = if locked {
            palette.peach.ink
        } else {
            palette.text_muted
        };
        c.fill_rounded_rect(
            pin_rect.x0,
            pin_rect.y0,
            pin_rect.width(),
            pin_rect.height(),
            5.0,
            rgb(tokens.recessed_bg),
            tokens.recessed_bg.a(),
        );
        draw_pin_glyph(c, pin_rect.cx(), cy, rgb(pin_col), pin);
        c.fill_rounded_rect(
            lock_rect.x0,
            lock_rect.y0,
            lock_rect.width(),
            lock_rect.height(),
            5.0,
            rgb(tokens.recessed_bg),
            tokens.recessed_bg.a(),
        );
        draw_lock_glyph(c, lock_rect.cx(), cy, rgb(lock_col), locked);
        draw_chip_button(
            c,
            size_rect,
            size_tag,
            tokens.recessed_bg,
            tokens.recessed_border,
            palette.text_secondary,
            5.0,
            9.0,
            true,
        );
        c.fill_rounded_rect(
            open_rect.x0,
            open_rect.y0,
            open_rect.width(),
            open_rect.height(),
            5.0,
            rgb(palette.lavender.wash),
            palette.lavender.wash.a(),
        );
        c.draw_line(
            open_rect.cx() - 3.0,
            open_rect.cy() + 3.0,
            open_rect.cx() + 3.0,
            open_rect.cy() - 3.0,
            1.4,
            rgb(palette.lavender.ink),
            255,
        );
        c.draw_line(
            open_rect.cx() - 0.5,
            open_rect.cy() - 3.0,
            open_rect.cx() + 3.0,
            open_rect.cy() - 3.0,
            1.4,
            rgb(palette.lavender.ink),
            255,
        );
        c.draw_line(
            open_rect.cx() + 3.0,
            open_rect.cy() - 3.0,
            open_rect.cx() + 3.0,
            open_rect.cy() + 0.5,
            1.4,
            rgb(palette.lavender.ink),
            255,
        );
    }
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
    show_footer: bool,
) {
    let left_w = 172.0_f32;
    let div_x = area.x0 + left_w + 8.0;
    let right_left = div_x + 8.0;
    let right_w = (area.x1 - right_left).max(120.0);
    let left_col = FRect::from_xywh(area.x0, area.y0, left_w, area.height());
    let right_col = FRect::from_xywh(right_left, area.y0, right_w, area.height());

    // Header title + subtle live status dot
    let protected = is_proxy_protected(snap);
    let dot_col = if !snap.core_running {
        palette.sakura.ink
    } else if protected {
        palette.mint.ink
    } else {
        palette.text_muted
    };
    c.fill_circle(
        left_col.x0 + 5.0,
        left_col.y0 + 10.0,
        3.5,
        rgb(dot_col),
        255,
    );
    c.draw_text(
        "Clash Macaron",
        left_col.x0 + 14.0,
        left_col.y0 + 10.0,
        left_col.width() - 16.0,
        12.0,
        true,
        false,
        TextAlign::Left,
        rgb(palette.text_primary),
        255,
    );

    // 3-segment mode pill
    let seg_rect = FRect::from_xywh(left_col.x0, left_col.y0 + 28.0, left_col.width(), 26.0);
    c.fill_rounded_rect(
        seg_rect.x0,
        seg_rect.y0,
        seg_rect.width(),
        seg_rect.height(),
        9.0,
        rgb(tokens.recessed_bg),
        tokens.recessed_bg.a(),
    );
    c.stroke_rounded_rect(
        seg_rect.x0 + 0.5,
        seg_rect.y0 + 0.5,
        seg_rect.width() - 1.0,
        seg_rect.height() - 1.0,
        8.5,
        0.9,
        rgb(tokens.recessed_border),
        tokens.recessed_border.a(),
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
        if active {
            let triad = mode_triad(mode, palette);
            draw_chip_button(
                c,
                r,
                i18n.mode_label(mode),
                triad.wash,
                triad.border,
                triad.ink,
                6.5,
                10.0,
                true,
            );
        } else {
            c.draw_text(
                i18n.mode_label(mode),
                r.x0,
                r.cy(),
                r.width(),
                10.0,
                false,
                false,
                TextAlign::Center,
                rgb(palette.text_secondary),
                255,
            );
        }
    }

    // Power circle + active node details
    let row3_top = seg_rect.y1 + 12.0;
    let row3_cy = (row3_top + left_col.y1) * 0.5;
    let p_cx = left_col.x0 + 26.0;
    let power_bg = if !snap.core_running {
        palette.sakura.wash
    } else if protected {
        tokens.matcha_solid
    } else {
        tokens.recessed_bg
    };
    let power_fg = if !snap.core_running {
        palette.sakura.ink
    } else if protected {
        tokens.power_icon_on
    } else {
        palette.text_secondary
    };
    c.fill_circle(p_cx, row3_cy, 24.0, rgb(power_bg), 255);
    c.stroke_circle(p_cx, row3_cy, 23.25, 1.2, rgb(tokens.card_border), 120);
    draw_power_symbol(c, p_cx, row3_cy, 9.5, rgb(power_fg), 2.2);

    let info_left = left_col.x0 + 58.0;
    let info_w = (left_col.x1 - info_left).max(48.0);
    let active_node = resolve_active_node_summary(snap, i18n, testing_single_node);
    if let Some(ref gn) = active_node.group_name {
        c.draw_text(
            gn,
            info_left,
            row3_top + 11.0,
            info_w,
            9.5,
            false,
            false,
            TextAlign::Left,
            rgb(palette.text_muted),
            255,
        );
    }
    c.draw_text(
        &active_node.display_name,
        info_left,
        row3_top + 28.0,
        info_w,
        11.5,
        true,
        false,
        TextAlign::Left,
        rgb(palette.text_primary),
        255,
    );
    let delay_text = format_delay_label(
        active_node.alive,
        active_node.delay_ms,
        active_node.testing,
        i18n,
    );
    let delay_triad = if active_node.testing {
        palette.sky
    } else if !active_node.alive {
        palette.sakura
    } else if active_node.delay_ms.is_some_and(|d| d > 0 && d <= 150) {
        palette.mint
    } else if active_node.delay_ms.is_some_and(|d| d > 150 && d <= 400) {
        palette.peach
    } else {
        palette.lavender
    };
    let delay_w = (estimate_text_width(&delay_text, 10.5, true) + 24.0).clamp(54.0, info_w);
    let delay_rect = FRect::from_xywh(info_left, row3_top + 43.0, delay_w, 20.0);
    draw_chip_button(
        c,
        delay_rect,
        &delay_text,
        delay_triad.wash,
        delay_triad.border,
        delay_triad.ink,
        7.0,
        9.5,
        true,
    );

    // Subtle column divider
    c.draw_line(
        div_x,
        area.y0 + 4.0,
        div_x,
        area.y1 - 4.0,
        1.0,
        rgb(palette.border_subtle),
        palette.border_subtle.a(),
    );

    // Right column: SysProxy & TUN chips
    let chip_gap = 6.0_f32;
    let chip_w = ((right_col.width() - chip_gap) * 0.5).floor();
    let sys_rect = FRect::from_xywh(right_col.x0, right_col.y0, chip_w, 24.0);
    let tun_rect = FRect::from_xywh(sys_rect.x1 + chip_gap, right_col.y0, chip_w, 24.0);

    let sys_on = snap.app_config.sys_proxy.enable;
    let tun_on = snap.mihomo_config.tun.enable;
    draw_chip_button(
        c,
        sys_rect,
        if i18n.is_zh() {
            "系统代理"
        } else {
            "SysProxy"
        },
        if sys_on {
            palette.sky.wash
        } else {
            tokens.recessed_bg
        },
        if sys_on {
            palette.sky.border
        } else {
            tokens.recessed_border
        },
        if sys_on {
            palette.sky.ink
        } else {
            palette.text_muted
        },
        8.0,
        9.8,
        sys_on,
    );
    draw_chip_button(
        c,
        tun_rect,
        "TUN",
        if tun_on {
            palette.mint.wash
        } else {
            tokens.recessed_bg
        },
        if tun_on {
            palette.mint.border
        } else {
            tokens.recessed_border
        },
        if tun_on {
            palette.mint.ink
        } else {
            palette.text_muted
        },
        8.0,
        9.8,
        tun_on,
    );

    // Speed readout row
    let spd_y = right_col.y0 + 38.0;
    let dl_txt = format!("DL {}", format_speed(snap.traffic_current.down));
    let ul_txt = format!("UL {}", format_speed(snap.traffic_current.up));
    c.draw_text(
        &dl_txt,
        right_col.x0,
        spd_y,
        right_col.width() * 0.52,
        9.8,
        true,
        true,
        TextAlign::Left,
        rgb(palette.mint.ink),
        255,
    );
    c.draw_text(
        &ul_txt,
        right_col.x0 + right_col.width() * 0.50,
        spd_y,
        right_col.width() * 0.50,
        9.8,
        false,
        true,
        TextAlign::Right,
        rgb(palette.sky.ink),
        255,
    );

    // Mini traffic sparkline
    let chart_top = spd_y + 13.0;
    let chart_bot = if show_footer {
        right_col.y1 - 28.0
    } else {
        right_col.y1 - 18.0
    };
    let chart_rect = FRect::new(
        right_col.x0,
        chart_top,
        right_col.x1,
        chart_bot.max(chart_top + 24.0),
    );
    draw_speed_sparkline(c, chart_rect, snap, palette, tokens);

    // Optional exit IP / connection count caption or utility footer
    if show_footer {
        let size_tag = match snap.app_config.desktop_widget_size {
            DesktopWidgetSize::Small => "S",
            DesktopWidgetSize::Medium => "M",
            DesktopWidgetSize::Large => "L",
        };
        draw_utility_footer(
            c,
            right_col,
            snap.app_config.desktop_widget_pin_desktop,
            snap.app_config.desktop_widget_locked,
            size_tag,
            None,
            palette,
            tokens,
        );
    } else if let Some(ip_lbl) = format_exit_ip_label(snap) {
        c.draw_text(
            &ip_lbl,
            right_col.x0,
            right_col.y1 - 7.0,
            right_col.width(),
            9.0,
            false,
            true,
            TextAlign::Left,
            rgb(palette.text_muted),
            255,
        );
    }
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
    let radius = f32::from(CARD_CORNER_RADIUS);

    let (bg_rgb, bg_a) = rgba(tokens.card_bg);
    let (br_rgb, br_a) = rgba(tokens.card_border);
    c.fill_rounded_rect(0.75, 0.75, lw - 1.5, lh - 1.5, radius, bg_rgb, bg_a);
    c.stroke_rounded_rect(0.75, 0.75, lw - 1.5, lh - 1.5, radius, 1.2, br_rgb, br_a);

    match size {
        DesktopWidgetSize::Small => {
            let inner = card.shrink(12.0, 12.0);
            let size_btn = FRect::from_xywh(inner.x1 - 22.0, inner.y0 + 1.0, 22.0, 18.0);
            let pin_btn = FRect::from_xywh(size_btn.x0 - 21.0, inner.y0 + 1.0, 18.0, 18.0);
            c.draw_text(
                "Macaron",
                inner.x0,
                inner.y0 + 10.0,
                pin_btn.x0 - inner.x0 - 4.0,
                11.5,
                true,
                false,
                TextAlign::Left,
                rgb(palette.text_primary),
                255,
            );
            c.fill_rounded_rect(
                pin_btn.x0,
                pin_btn.y0,
                pin_btn.width(),
                pin_btn.height(),
                5.0,
                rgb(tokens.recessed_bg),
                tokens.recessed_bg.a(),
            );
            draw_pin_glyph(
                c,
                pin_btn.cx(),
                pin_btn.cy(),
                rgb(if snap.app_config.desktop_widget_pin_desktop {
                    palette.lavender.ink
                } else {
                    palette.text_muted
                }),
                snap.app_config.desktop_widget_pin_desktop,
            );
            draw_chip_button(
                c,
                size_btn,
                "S",
                tokens.recessed_bg,
                tokens.recessed_border,
                palette.text_secondary,
                5.0,
                9.0,
                true,
            );

            let protected = is_proxy_protected(snap);
            let p_bg = if !snap.core_running {
                palette.sakura.wash
            } else if protected {
                tokens.matcha_solid
            } else {
                tokens.recessed_bg
            };
            let p_fg = if !snap.core_running {
                palette.sakura.ink
            } else if protected {
                tokens.power_icon_on
            } else {
                palette.text_secondary
            };
            c.fill_circle(card.cx(), inner.y0 + 60.0, 27.0, rgb(p_bg), 255);
            draw_power_symbol(c, card.cx(), inner.y0 + 60.0, 10.5, rgb(p_fg), 2.4);

            let row_a_top = inner.y1 - 45.0;
            let mode_lbl = i18n.mode_label(snap.mihomo_config.mode);
            let triad = mode_triad(snap.mihomo_config.mode, &palette);
            let mode_w = (estimate_text_width(mode_lbl, 10.5, false) + 14.0).clamp(32.0, 48.0);
            let mode_rect = FRect::from_xywh(inner.x0, row_a_top, mode_w, 18.0);
            draw_chip_button(
                c,
                mode_rect,
                mode_lbl,
                triad.wash,
                triad.border,
                triad.ink,
                6.0,
                9.5,
                true,
            );

            let (badge_txt, badge_triad, badge_ink) =
                resolve_small_status_badge(snap, &palette, i18n);
            let badge_x = mode_rect.x1 + 6.0;
            let badge_rect = FRect::new(badge_x, row_a_top, inner.x1, row_a_top + 18.0);
            draw_chip_button(
                c,
                badge_rect,
                badge_txt,
                badge_triad.wash,
                badge_triad.border,
                badge_ink,
                6.0,
                9.0,
                true,
            );

            let spd_y = inner.y1 - 10.0;
            let dl_s = format!("D {}", format_speed(snap.traffic_current.down));
            let ul_s = format!("U {}", format_speed(snap.traffic_current.up));
            c.draw_text(
                &dl_s,
                inner.x0,
                spd_y,
                inner.width() * 0.50,
                9.2,
                true,
                true,
                TextAlign::Left,
                rgb(palette.mint.ink),
                255,
            );
            c.draw_text(
                &ul_s,
                inner.x0 + inner.width() * 0.50,
                spd_y,
                inner.width() * 0.50,
                9.2,
                false,
                true,
                TextAlign::Right,
                rgb(palette.sky.ink),
                255,
            );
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
            c.draw_line(
                inner.x0,
                div1_y,
                inner.x1,
                div1_y,
                1.0,
                rgb(palette.border_subtle),
                palette.border_subtle.a(),
            );
            c.draw_line(
                inner.x0,
                div2_y,
                inner.x1,
                div2_y,
                1.0,
                rgb(palette.border_subtle),
                palette.border_subtle.a(),
            );

            let hdr_rect = FRect::from_xywh(inner.x0, div1_y + 7.0, inner.width(), 22.0);
            let list_rect = large_node_list_frect(card);

            if let Some(group) = resolve_primary_group(snap) {
                let test_btn_w = if i18n.is_zh() { 54.0 } else { 56.0 };
                c.draw_text(
                    &group.name,
                    hdr_rect.x0,
                    hdr_rect.cy(),
                    hdr_rect.width() - test_btn_w - 8.0,
                    11.0,
                    true,
                    false,
                    TextAlign::Left,
                    rgb(palette.text_primary),
                    255,
                );
                let test_rect = FRect::from_xywh(
                    hdr_rect.x1 - test_btn_w,
                    hdr_rect.y0 + 1.0,
                    test_btn_w,
                    20.0,
                );
                let test_lbl = if group.testing {
                    if i18n.is_zh() {
                        "测速中"
                    } else {
                        "Testing"
                    }
                } else if i18n.is_zh() {
                    "测速"
                } else {
                    "Test"
                };
                draw_chip_button(
                    c,
                    test_rect,
                    test_lbl,
                    palette.sky.wash,
                    palette.sky.border,
                    palette.sky.ink,
                    6.0,
                    9.5,
                    true,
                );

                let visible =
                    select_all_visible_nodes(group, snap.app_config.hide_unavailable_proxies);
                let max_scroll = compute_max_scroll(visible.len(), list_rect.height());
                let clamped_scroll = scroll_offset.clamp(0.0, max_scroll);
                let right_pad = if max_scroll > 0.5 { 7.0 } else { 0.0 };
                let row_w = (list_rect.width() - right_pad).max(120.0);

                c.save();
                c.clip_rounded_rect(
                    list_rect.x0,
                    list_rect.y0,
                    list_rect.width(),
                    list_rect.height(),
                    6.0,
                );
                let first_idx = (clamped_scroll / LARGE_NODE_ROW_PITCH).floor().max(0.0) as usize;
                for (idx, node) in visible.iter().enumerate().skip(first_idx) {
                    let ry = list_rect.y0 + (idx as f32) * LARGE_NODE_ROW_PITCH - clamped_scroll;
                    if ry >= list_rect.y1 {
                        break;
                    }
                    let row = FRect::from_xywh(list_rect.x0, ry, row_w, LARGE_NODE_ROW_H);
                    let selected = node.name == group.now;
                    let row_bg = if selected {
                        palette.lavender.wash
                    } else {
                        tint_fill(tokens.recessed_bg, 0.47)
                    };
                    let row_br = if selected {
                        palette.lavender.border
                    } else {
                        palette.border_subtle
                    };
                    c.fill_rounded_rect(
                        row.x0,
                        row.y0,
                        row.width(),
                        row.height(),
                        7.0,
                        rgb(row_bg),
                        row_bg.a(),
                    );
                    c.stroke_rounded_rect(
                        row.x0 + 0.5,
                        row.y0 + 0.5,
                        row.width() - 1.0,
                        row.height() - 1.0,
                        6.5,
                        0.8,
                        rgb(row_br),
                        row_br.a(),
                    );
                    let dot_c = if selected {
                        palette.lavender.ink
                    } else if node.alive {
                        palette.mint.ink
                    } else {
                        palette.sakura.ink
                    };
                    c.fill_circle(row.x0 + 10.0, row.cy(), 2.8, rgb(dot_c), 255);
                    let delay_str = format_delay_label(node.alive, node.delay_ms, false, i18n);
                    c.draw_text(
                        &node.name,
                        row.x0 + 20.0,
                        row.cy(),
                        (row.width() - 82.0).max(40.0),
                        10.2,
                        selected,
                        false,
                        TextAlign::Left,
                        rgb(if selected {
                            palette.lavender.ink
                        } else {
                            palette.text_primary
                        }),
                        255,
                    );
                    let d_col = if !node.alive {
                        palette.sakura.ink
                    } else if node.delay_ms.is_some_and(|d| d > 0 && d <= 150) {
                        palette.mint.ink
                    } else if node.delay_ms.is_some_and(|d| d > 150 && d <= 400) {
                        palette.peach.ink
                    } else {
                        palette.text_muted
                    };
                    c.draw_text(
                        &delay_str,
                        row.x1 - 58.0,
                        row.cy(),
                        52.0,
                        9.5,
                        false,
                        true,
                        TextAlign::Right,
                        rgb(d_col),
                        255,
                    );
                }
                c.restore();

                // Minimal scrollbar indicator when list overflows
                if max_scroll > 0.5 {
                    let track_h = list_rect.height();
                    let thumb_h =
                        (track_h * (track_h / (track_h + max_scroll))).clamp(18.0, track_h);
                    let frac = clamped_scroll / max_scroll;
                    let thumb_y = list_rect.y0 + frac * (track_h - thumb_h);
                    c.fill_rounded_rect(
                        list_rect.x1 - 4.0,
                        thumb_y,
                        3.0,
                        thumb_h,
                        1.5,
                        rgb(palette.text_muted),
                        120,
                    );
                }
            } else {
                c.draw_text(
                    i18n.tr(TextKey::DesktopWidgetNoNodes),
                    list_rect.x0,
                    list_rect.cy(),
                    list_rect.width(),
                    10.5,
                    false,
                    false,
                    TextAlign::Center,
                    rgb(palette.text_muted),
                    255,
                );
            }

            let foot_rect = FRect::new(inner.x0, inner.y1 - footer_h, inner.x1, inner.y1);
            draw_utility_footer(
                c,
                foot_rect,
                snap.app_config.desktop_widget_pin_desktop,
                snap.app_config.desktop_widget_locked,
                "L",
                Some(i18n.tr(TextKey::DesktopWidgetOpenMain)),
                &palette,
                &tokens,
            );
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
                let mut compact = UiSnapshot {
                    core_running: snap.core_running,
                    app_config: snap.app_config.clone(),
                    mihomo_config: snap.mihomo_config.clone(),
                    traffic_current: snap.traffic_current,
                    traffic_history: snap.traffic_history.clone(),
                    // Retain full `groups` via O(1) Arc clone so nested subgroup chains resolve identically.
                    groups: Arc::clone(&snap.groups),
                    ..UiSnapshot::default()
                };
                compact.network_probe.ip_info = snap.network_probe.ip_info.clone();
                Some((next_key, testing, compact))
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
