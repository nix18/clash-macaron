use crate::i18n::I18n;
use crate::theme::ThemePalette;
use cp_types::{CoreCommand, UiSnapshot, WindowController};
use egui::Context;
use parking_lot::RwLock;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

#[cfg(not(windows))]
use crate::i18n::TextKey;
#[cfg(not(windows))]
use crate::icons::{paint_icon, ui_icon, VectorIcon};
#[cfg(not(windows))]
use crate::theme::tint_fill;
#[cfg(not(windows))]
use cp_types::format_speed;
#[cfg(not(windows))]
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, Frame, Id, Label, Layout, Order, Pos2, Rect,
    RichText, Sense, Shape, Stroke, Ui, UiBuilder, ViewportBuilder, ViewportClass, ViewportCommand,
    ViewportId, WindowLevel,
};

pub const PILL_WIDTH: f32 = 170.0;
pub const PILL_HEIGHT: f32 = 52.0;

#[derive(Debug, Default, Clone, Copy)]
pub struct FloatingPillAction {
    pub wake_main_window: bool,
    pub toggle_sys_proxy: Option<bool>,
    pub closed: bool,
}

/// Extracts the raw Win32 `HWND` (`isize`, or `0` on non-Windows) from `eframe::CreationContext`.
pub fn extract_win32_hwnd(cc: &eframe::CreationContext<'_>) -> isize {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(wh) = cc.window_handle() {
            if let RawWindowHandle::Win32(h) = wh.as_raw() {
                return h.hwnd.get();
            }
        }
        0
    }
    #[cfg(not(windows))]
    {
        let _ = cc;
        0
    }
}

/// Renders the traffic capsule fallback viewport on non-Windows platforms.
/// On Windows, returns `FloatingPillAction::default()` immediately because [`FloatingCapsuleController`]
/// renders a standalone `< 200 KB` Win32 layered topmost transparent window completely decoupled
/// from main window visibility.
#[cfg(windows)]
pub fn show_floating_pill(
    _ctx: &Context,
    _snap: &UiSnapshot,
    _palette: &ThemePalette,
    _i18n: I18n,
    _cmd_tx: &UnboundedSender<CoreCommand>,
) -> FloatingPillAction {
    FloatingPillAction::default()
}

#[cfg(not(windows))]
pub fn show_floating_pill(
    ctx: &Context,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
) -> FloatingPillAction {
    if !snap.app_config.show_floating_window {
        return FloatingPillAction::default();
    }

    let vp_id = ViewportId::from_hash_of("clash_party_floating_pill");
    let builder = ViewportBuilder::default()
        .with_title("Clash Party Traffic Pill")
        .with_position([1200.0, 72.0])
        .with_inner_size([PILL_WIDTH, PILL_HEIGHT])
        .with_min_inner_size([PILL_WIDTH, PILL_HEIGHT])
        .with_max_inner_size([PILL_WIDTH, PILL_HEIGHT])
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_window_level(WindowLevel::AlwaysOnTop);

    let mut action = FloatingPillAction::default();

    ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, class| {
        if class == ViewportClass::Embedded {
            egui::Area::new(Id::new("cp_embedded_floating_pill"))
                .order(Order::Foreground)
                .anchor(Align2::RIGHT_TOP, vec2(-18.0, 58.0))
                .show(vp_ctx, |ui| {
                    action = render_pill_contents(ui, vp_ctx, snap, palette, i18n, false);
                });
        } else {
            if vp_ctx.input(|i| i.viewport().close_requested()) {
                let mut next_cfg = snap.app_config.clone();
                next_cfg.show_floating_window = false;
                let _ = cmd_tx.send(crate::views::prefs_command_from_config(&next_cfg));
                action.closed = true;
                return;
            }
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(palette.bg_card))
                .show(vp_ctx, |ui| {
                    action = render_pill_contents(ui, vp_ctx, snap, palette, i18n, true);
                });
        }
    });

    action
}

#[cfg(not(windows))]
fn render_pill_contents(
    ui: &mut Ui,
    vp_ctx: &Context,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    is_standalone_viewport: bool,
) -> FloatingPillAction {
    let mut action = FloatingPillAction::default();
    let desired = vec2(PILL_WIDTH, PILL_HEIGHT);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click_and_drag());

    if is_standalone_viewport && resp.drag_started() {
        vp_ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }

    let mode_color = if snap.core_running {
        palette.outbound_mode_color(snap.mihomo_config.mode)
    } else {
        palette.text_muted
    };
    let sys_on = snap.app_config.sys_proxy.enable;
    let tun_on = snap.mihomo_config.tun.enable;
    let border_color = if tun_on {
        palette.success
    } else if sys_on {
        mode_color
    } else {
        palette.border
    };

    let painter = ui.painter_at(rect);
    let radius = CornerRadius::same(12);
    painter.rect(
        rect.shrink(0.5),
        radius,
        palette.bg_card,
        Stroke::new(1.2_f32, border_color),
        egui::StrokeKind::Inside,
    );

    paint_mini_sparkline(&painter, rect.shrink(3.0), snap, palette, mode_color);

    let content_rect = rect.shrink2(vec2(10.0, 6.0));
    let dot_rect = Rect::from_min_size(content_rect.min, vec2(14.0, content_rect.height()));
    let badge_w = 34.0;
    let badge_h = 22.0;
    let badge_rect = Rect::from_min_size(
        pos2(
            (content_rect.right() - badge_w).max(dot_rect.right() + 8.0),
            content_rect.center().y - badge_h * 0.5,
        ),
        vec2(badge_w, badge_h),
    );
    let speed_rect = Rect::from_min_max(
        pos2(dot_rect.right() + 5.0, content_rect.top()),
        pos2(
            (badge_rect.left() - 5.0).max(dot_rect.right() + 12.0),
            content_rect.bottom(),
        ),
    );

    let dot_resp = ui.interact(dot_rect, Id::new("cp_pill_status_dot"), Sense::click());
    let dot_center = dot_rect.center();
    if sys_on || tun_on {
        painter.circle_filled(dot_center, 6.5, tint_fill(mode_color, 0.25));
    }
    painter.circle_filled(dot_center, 4.0, mode_color);
    if dot_resp.clicked() {
        action.wake_main_window = true;
    }

    let mid_y = speed_rect.center().y;
    let down_row = Rect::from_min_max(speed_rect.min, pos2(speed_rect.right(), mid_y));
    let up_row = Rect::from_min_max(pos2(speed_rect.left(), mid_y), speed_rect.max);

    let mut down_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("cp_pill_down_row")
            .max_rect(down_row)
            .layout(Layout::left_to_right(Align::Center)),
    );
    down_ui.spacing_mut().item_spacing.x = 3.0;
    ui_icon(&mut down_ui, VectorIcon::ArrowDown, 10.0, palette.accent);
    down_ui.add(
        Label::new(
            RichText::new(format_speed(snap.traffic_current.down))
                .size(11.0)
                .monospace()
                .strong()
                .color(palette.text_primary),
        )
        .truncate(),
    );

    let mut up_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("cp_pill_up_row")
            .max_rect(up_row)
            .layout(Layout::left_to_right(Align::Center)),
    );
    up_ui.spacing_mut().item_spacing.x = 3.0;
    ui_icon(
        &mut up_ui,
        VectorIcon::ArrowUp,
        10.0,
        palette.text_secondary,
    );
    up_ui.add(
        Label::new(
            RichText::new(format_speed(snap.traffic_current.up))
                .size(10.5)
                .monospace()
                .color(palette.text_secondary),
        )
        .truncate(),
    );

    let pill_fill = if tun_on {
        tint_fill(palette.success, 0.22)
    } else if sys_on {
        tint_fill(palette.accent, 0.22)
    } else {
        palette.bg_panel
    };
    let pill_fg = if tun_on {
        palette.success
    } else if sys_on {
        palette.accent
    } else {
        palette.text_muted
    };
    let tag = if tun_on {
        "TUN"
    } else if sys_on {
        "SYS"
    } else {
        "OFF"
    };

    let _ = paint_icon;
    let mut badge_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("cp_pill_mode_badge")
            .max_rect(badge_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let btn = egui::Button::new(RichText::new(tag).size(10.0).strong().color(pill_fg))
        .fill(pill_fill)
        .stroke(Stroke::new(1.0_f32, tint_fill(pill_fg, 0.45)))
        .corner_radius(CornerRadius::same(6))
        .min_size(vec2(badge_w, badge_h));
    let toggle_resp = badge_ui.add(btn).on_hover_text(format!(
        "{} · {}",
        i18n.tr(TextKey::SysProxy),
        i18n.mode_label(snap.mihomo_config.mode)
    ));
    if toggle_resp.clicked() {
        action.toggle_sys_proxy = Some(!sys_on);
    }

    if resp.clicked() && action.toggle_sys_proxy.is_none() {
        action.wake_main_window = true;
    }

    action
}

#[cfg(not(windows))]
fn paint_mini_sparkline(
    painter: &egui::Painter,
    bounds: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    accent: Color32,
) {
    const WINDOW_POINTS: usize = 30;
    let total = snap.traffic_history.len();
    let skip = total.saturating_sub(WINDOW_POINTS);
    let samples: Vec<u64> = snap
        .traffic_history
        .iter()
        .skip(skip)
        .map(|s| s.down.saturating_add(s.up))
        .collect();

    if samples.len() < 2 {
        return;
    }

    let peak = samples.iter().copied().max().unwrap_or(1024).max(4096) as f32;
    let chart_top = bounds.bottom() - bounds.height() * 0.46;
    let chart_bottom = bounds.bottom() - 1.0;
    let chart_h = (chart_bottom - chart_top).max(4.0);
    let step_x = bounds.width() / (WINDOW_POINTS.saturating_sub(1).max(1) as f32);
    let x_offset = (WINDOW_POINTS.saturating_sub(samples.len()) as f32) * step_x;

    let mut line_pts: Vec<Pos2> = Vec::with_capacity(samples.len());
    for (idx, val) in samples.iter().copied().enumerate() {
        let norm = (val as f32 / peak).clamp(0.0, 1.0);
        let x = bounds.left() + x_offset + (idx as f32) * step_x;
        let y = chart_bottom - norm * chart_h;
        line_pts.push(pos2(x, y));
    }

    let fill_color = tint_fill(accent, if palette.is_dark { 0.14 } else { 0.10 });
    for pair in line_pts.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        let quad = vec![p0, p1, pos2(p1.x, chart_bottom), pos2(p0.x, chart_bottom)];
        painter.add(Shape::convex_polygon(quad, fill_color, Stroke::NONE));
    }

    painter.add(Shape::line(
        line_pts,
        Stroke::new(1.3_f32, tint_fill(accent, 0.55)),
    ));
}

pub fn apply_pill_action(
    action: FloatingPillAction,
    cmd_tx: &UnboundedSender<CoreCommand>,
) -> bool {
    if let Some(enable) = action.toggle_sys_proxy {
        let _ = cmd_tx.send(CoreCommand::ToggleSystemProxy(enable));
    }
    action.wake_main_window
}

#[cfg(windows)]
mod win32_capsule {
    use super::*;
    use crate::views::prefs_command_from_config;
    use cp_types::{format_speed, FloatingWindowSavedState, OutboundMode};
    use std::cell::RefCell;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
        DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
        FF_DONTCARE, FW_BOLD, FW_SEMIBOLD, HBITMAP, HDC, HFONT, HGDIOBJ, OUT_TT_PRECIS, RGBQUAD,
        TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, EndMenu, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowRect,
        KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW,
        SetForegroundWindow, SetTimer, ShowWindow, SystemParametersInfoW, TrackPopupMenu,
        TranslateMessage, UpdateLayeredWindow, CS_DBLCLKS, GWLP_USERDATA, HTCAPTION, IDC_ARROW,
        MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WM_APP, WM_CANCELMODE, WM_DESTROY,
        WM_EXITSIZEMOVE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
        WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_POPUP,
    };

    const LOGICAL_CAPSULE_W: f32 = 176.0;
    const LOGICAL_CAPSULE_H: f32 = 54.0;
    const TIMER_ID_REFRESH: usize = 1;
    const REFRESH_INTERVAL_MS: u32 = 1000;

    pub(super) const WM_APP_CAPSULE_SYNC: u32 = WM_APP + 0x51;
    pub(super) const WM_APP_CAPSULE_QUIT: u32 = WM_APP + 0x52;

    const MENU_CMD_SHOW_MAIN: usize = 101;
    const MENU_CMD_SYS_PROXY: usize = 102;
    const MENU_CMD_TUN_MODE: usize = 103;
    const MENU_CMD_MODE_RULE: usize = 104;
    const MENU_CMD_MODE_GLOBAL: usize = 105;
    const MENU_CMD_MODE_DIRECT: usize = 106;
    const MENU_CMD_CLOSE_PILL: usize = 107;

    static CAPSULE_CLASS_ATOM: OnceLock<u16> = OnceLock::new();

    fn load_saved_capsule_state(data_dir: &Path) -> FloatingWindowSavedState {
        let path = data_dir.join("floating-window-state.json");
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<FloatingWindowSavedState>(&raw).ok())
            .unwrap_or_default()
    }

    fn save_capsule_position(
        data_dir: &Path,
        prev: &mut FloatingWindowSavedState,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) {
        prev.x = Some(x);
        prev.y = Some(y);
        prev.width = w.max(64) as u32;
        prev.height = h.max(24) as u32;
        let path = data_dir.join("floating-window-state.json");
        if let Ok(bytes) = serde_json::to_vec_pretty(prev) {
            let tmp = data_dir.join(format!(
                ".floating-window-state.json.tmp.{}",
                std::process::id()
            ));
            if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, &bytes);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }

    fn resolve_initial_position(
        saved: &FloatingWindowSavedState,
        phys_w: i32,
        phys_h: i32,
        scale: f32,
    ) -> (i32, i32) {
        let mut work_rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // SAFETY: Queries primary monitor work area rectangle and virtual desktop bounding box.
        let (virt_left, virt_top, virt_right, virt_bottom) = unsafe {
            let _ =
                SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work_rect as *mut RECT).cast(), 0);
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if vw > 0 && vh > 0 {
                (vx, vy, vx + vw, vy + vh)
            } else {
                (
                    work_rect.left,
                    work_rect.top,
                    work_rect.right,
                    work_rect.bottom,
                )
            }
        };

        if let (Some(sx), Some(sy)) = (saved.x, saved.y) {
            let in_bounds = sx + phys_w >= virt_left + 48
                && sx <= virt_right - 48
                && sy + phys_h >= virt_top + 24
                && sy <= virt_bottom - 24;
            if in_bounds {
                return (sx, sy);
            }
        }

        let default_x = work_rect.right - phys_w - (24.0 * scale).round() as i32;
        let default_y = work_rect.top + (72.0 * scale).round() as i32;
        (
            default_x.max(work_rect.left + 8),
            default_y.max(work_rect.top + 8),
        )
    }

    #[inline]
    fn pack_premul_bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
        let a32 = a as u32;
        let rp = ((r as u32) * a32 + 127) / 255;
        let gp = ((g as u32) * a32 + 127) / 255;
        let bp = ((b as u32) * a32 + 127) / 255;
        (a32 << 24) | (rp << 16) | (gp << 8) | bp
    }

    #[inline]
    fn blend_over_premul(dst: u32, src_r: u8, src_g: u8, src_b: u8, src_a: u8) -> u32 {
        if src_a == 0 {
            return dst;
        }
        let sa = src_a as u32;
        let inv = 255 - sa;

        let da = (dst >> 24) & 0xFF;
        let dr = (dst >> 16) & 0xFF;
        let dg = (dst >> 8) & 0xFF;
        let db = dst & 0xFF;

        let sr_p = ((src_r as u32) * sa + 127) / 255;
        let sg_p = ((src_g as u32) * sa + 127) / 255;
        let sb_p = ((src_b as u32) * sa + 127) / 255;

        let out_a = (sa + ((da * inv + 127) / 255)).min(255);
        let out_r = (sr_p + ((dr * inv + 127) / 255)).min(255);
        let out_g = (sg_p + ((dg * inv + 127) / 255)).min(255);
        let out_b = (sb_p + ((db * inv + 127) / 255)).min(255);

        (out_a << 24) | (out_r << 16) | (out_g << 8) | out_b
    }

    #[inline]
    fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
        let qx = (px - cx).abs() - (hw - r);
        let qy = (py - cy).abs() - (hh - r);
        let outside = qx.max(0.0).hypot(qy.max(0.0));
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    }

    struct GdiCapsuleSurface {
        mem_dc: HDC,
        dib: HBITMAP,
        prev_bmp: HGDIOBJ,
        bits_ptr: *mut u32,
        font_speed_down: HFONT,
        font_speed_up: HFONT,
        font_badge: HFONT,
        phys_w: i32,
        phys_h: i32,
        scale: f32,
        canvas: Vec<u32>,
    }

    impl GdiCapsuleSurface {
        unsafe fn create(scale: f32) -> anyhow::Result<Self> {
            let phys_w = (LOGICAL_CAPSULE_W * scale).round().max(120.0) as i32;
            let phys_h = (LOGICAL_CAPSULE_H * scale).round().max(38.0) as i32;

            let mem_dc = CreateCompatibleDC(null_mut());
            if mem_dc.is_null() {
                anyhow::bail!("CreateCompatibleDC failed for floating capsule");
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: phys_w,
                    biHeight: -phys_h, // top-down BGRA DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: (phys_w * phys_h * 4) as u32,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [RGBQUAD {
                    rgbBlue: 0,
                    rgbGreen: 0,
                    rgbRed: 0,
                    rgbReserved: 0,
                }],
            };

            let mut raw_bits: *mut core::ffi::c_void = null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut raw_bits, null_mut(), 0);
            if dib.is_null() || raw_bits.is_null() {
                let _ = DeleteDC(mem_dc);
                anyhow::bail!("CreateDIBSection failed for floating capsule");
            }

            let prev_bmp = SelectObject(mem_dc, dib as HGDIOBJ);
            let _ = SetBkMode(mem_dc, TRANSPARENT as i32);

            let make_font = |px_height: f32, weight: u32, face: &str| -> HFONT {
                let mut wide: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
                wide.truncate(32);
                CreateFontW(
                    -(px_height * scale).round() as i32,
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_TT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    ANTIALIASED_QUALITY as u32,
                    (DEFAULT_PITCH | FF_DONTCARE) as u32,
                    wide.as_ptr(),
                )
            };

            let font_speed_down = make_font(12.5, FW_BOLD, "Consolas");
            let font_speed_up = make_font(11.0, FW_SEMIBOLD, "Consolas");
            let font_badge = make_font(11.0, FW_BOLD, "Segoe UI");

            let pixel_len = (phys_w * phys_h) as usize;
            Ok(Self {
                mem_dc,
                dib,
                prev_bmp,
                bits_ptr: raw_bits as *mut u32,
                font_speed_down,
                font_speed_up,
                font_badge,
                phys_w,
                phys_h,
                scale,
                canvas: vec![0u32; pixel_len],
            })
        }

        unsafe fn composite_gdi_text(
            &mut self,
            font: HFONT,
            text: &str,
            mut rc: RECT,
            align_flags: u32,
            color_rgb: (u8, u8, u8),
        ) {
            let x0 = rc.left.clamp(0, self.phys_w) as usize;
            let x1 = rc.right.clamp(0, self.phys_w) as usize;
            let y0 = rc.top.clamp(0, self.phys_h) as usize;
            let y1 = rc.bottom.clamp(0, self.phys_h) as usize;
            if x0 >= x1 || y0 >= y1 {
                return;
            }

            let stride = self.phys_w as usize;
            let dib_slice =
                std::slice::from_raw_parts_mut(self.bits_ptr, (self.phys_w * self.phys_h) as usize);

            // Clear target sub-rect to pure black so GDI glyph luminance encodes exact alpha coverage
            for y in y0..y1 {
                let row = y * stride;
                dib_slice[row + x0..row + x1].fill(0);
            }

            let old_font = if !font.is_null() {
                SelectObject(self.mem_dc, font as HGDIOBJ)
            } else {
                null_mut()
            };
            let _ = SetTextColor(self.mem_dc, 0x00FF_FFFF);

            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = DrawTextW(
                self.mem_dc,
                wide.as_ptr(),
                -1,
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | align_flags,
            );

            if !old_font.is_null() {
                let _ = SelectObject(self.mem_dc, old_font);
            }

            let (fg_r, fg_g, fg_b) = color_rgb;
            for y in y0..y1 {
                let row = y * stride;
                for x in x0..x1 {
                    let px = dib_slice[row + x];
                    if (px & 0x00FF_FFFF) == 0 {
                        continue;
                    }
                    let mr = (px >> 16) & 0xFF;
                    let mg = (px >> 8) & 0xFF;
                    let mb = px & 0xFF;
                    let cov = ((mr * 77 + mg * 150 + mb * 29 + 128) >> 8).min(255) as u8;
                    if cov > 0 {
                        self.canvas[row + x] =
                            blend_over_premul(self.canvas[row + x], fg_r, fg_g, fg_b, cov);
                    }
                }
            }
        }

        unsafe fn render_and_present(&mut self, hwnd: HWND, snap: &UiSnapshot, is_dark: bool) {
            let w = self.phys_w;
            let h = self.phys_h;
            let wf = w as f32;
            let hf = h as f32;
            let s = self.scale;

            let sys_on = snap.app_config.sys_proxy.enable;
            let tun_on = snap.mihomo_config.tun.enable;
            let mode = snap.mihomo_config.mode;

            let (bg_top, bg_bot, bg_alpha): ((u8, u8, u8), (u8, u8, u8), u8) = if is_dark {
                ((0x1F, 0x25, 0x35), (0x14, 0x18, 0x23), 244)
            } else {
                ((0xFF, 0xFF, 0xFF), (0xF3, 0xF6, 0xFC), 248)
            };

            let accent_rgb: (u8, u8, u8) = if tun_on {
                if is_dark {
                    (0x10, 0xB9, 0x81)
                } else {
                    (0x05, 0x96, 0x69)
                }
            } else if sys_on {
                match mode {
                    OutboundMode::Global => {
                        if is_dark {
                            (0x06, 0xB6, 0xD4)
                        } else {
                            (0x08, 0x91, 0xB2)
                        }
                    }
                    OutboundMode::Direct => {
                        if is_dark {
                            (0x10, 0xB9, 0x81)
                        } else {
                            (0x05, 0x96, 0x69)
                        }
                    }
                    OutboundMode::Rule => {
                        if is_dark {
                            (0x3B, 0x82, 0xF6)
                        } else {
                            (0x25, 0x63, 0xEB)
                        }
                    }
                }
            } else if is_dark {
                (0x64, 0x74, 0x8B)
            } else {
                (0x94, 0xA3, 0xB8)
            };

            let border_rgb: (u8, u8, u8) = if tun_on || sys_on {
                accent_rgb
            } else if is_dark {
                (0x2E, 0x37, 0x4B)
            } else {
                (0xCB, 0xD5, 0xE1)
            };

            let dot_rgb: (u8, u8, u8) = if !snap.core_running {
                if is_dark {
                    (0xEF, 0x44, 0x44)
                } else {
                    (0xDC, 0x26, 0x26)
                }
            } else {
                accent_rgb
            };

            // Precompute 30-point throughput waveform Y coordinates
            const SPARK_PTS: usize = 30;
            let hist_len = snap.traffic_history.len();
            let skip = hist_len.saturating_sub(SPARK_PTS);
            let mut samples = [0u64; SPARK_PTS];
            let count = hist_len.min(SPARK_PTS);
            let start_slot = SPARK_PTS - count;
            for (i, sample) in snap
                .traffic_history
                .iter()
                .skip(skip)
                .take(count)
                .enumerate()
            {
                samples[start_slot + i] = sample.down.saturating_add(sample.up);
            }
            let peak = samples.iter().copied().max().unwrap_or(4096).max(4096) as f32;

            let chart_left = 4.0 * s;
            let chart_right = wf - 4.0 * s;
            let chart_w = (chart_right - chart_left).max(1.0);
            let chart_bottom = hf - 2.5 * s;
            let chart_top = hf - hf * 0.44;
            let chart_h = (chart_bottom - chart_top).max(4.0);

            let mut spark_y_per_x = vec![chart_bottom; w as usize];
            if count >= 2 {
                for x in 0..w {
                    let xf = x as f32 + 0.5;
                    let t =
                        ((xf - chart_left) / chart_w).clamp(0.0, 1.0) * ((SPARK_PTS - 1) as f32);
                    let idx0 = (t.floor() as usize).min(SPARK_PTS - 1);
                    let idx1 = (idx0 + 1).min(SPARK_PTS - 1);
                    let frac = t - (idx0 as f32);
                    let v0 = (samples[idx0] as f32 / peak).clamp(0.0, 1.0);
                    let v1 = (samples[idx1] as f32 / peak).clamp(0.0, 1.0);
                    let v = v0 + (v1 - v0) * frac;
                    spark_y_per_x[x as usize] = chart_bottom - v * chart_h;
                }
            }

            let margin = 1.2 * s;
            let cx = wf * 0.5;
            let cy = hf * 0.5;
            let hw = wf * 0.5 - margin;
            let hh = hf * 0.5 - margin;
            let radius = (15.0 * s).min(hh);
            let border_t = 1.35 * s;

            let dot_cx = 16.0 * s;
            let dot_cy = hf * 0.5;
            let dot_r = 4.1 * s;
            let halo_r = 7.2 * s;

            let badge_w = 38.0 * s;
            let badge_h = 23.0 * s;
            let badge_cx = wf - 10.0 * s - badge_w * 0.5;
            let badge_cy = hf * 0.5;
            let badge_hw = badge_w * 0.5;
            let badge_hh = badge_h * 0.5;
            let badge_r = 6.5 * s;

            let badge_fill_rgb: (u8, u8, u8) = if tun_on || sys_on {
                accent_rgb
            } else if is_dark {
                (0x25, 0x2C, 0x3D)
            } else {
                (0xE2, 0xE8, 0xF0)
            };
            let badge_fill_alpha: u8 = if tun_on || sys_on {
                if is_dark {
                    58
                } else {
                    38
                }
            } else if is_dark {
                190
            } else {
                210
            };

            let stride = w as usize;
            for y in 0..h {
                let py = y as f32 + 0.5;
                let v_ratio = (py / hf).clamp(0.0, 1.0);
                let base_r =
                    (bg_top.0 as f32 + (bg_bot.0 as f32 - bg_top.0 as f32) * v_ratio) as u8;
                let base_g =
                    (bg_top.1 as f32 + (bg_bot.1 as f32 - bg_top.1 as f32) * v_ratio) as u8;
                let base_b =
                    (bg_top.2 as f32 + (bg_bot.2 as f32 - bg_top.2 as f32) * v_ratio) as u8;
                let row_off = (y as usize) * stride;

                for x in 0..w {
                    let px = x as f32 + 0.5;
                    let dist = rounded_box_sdf(px, py, cx, cy, hw, hh, radius);
                    let outer_cov = (0.5 - dist).clamp(0.0, 1.0);
                    if outer_cov <= 0.0 {
                        self.canvas[row_off + x as usize] = 0;
                        continue;
                    }

                    let mut pixel = pack_premul_bgra(
                        base_r,
                        base_g,
                        base_b,
                        ((bg_alpha as f32) * outer_cov).round() as u8,
                    );

                    // Sparkline area & anti-aliased crest line inside capsule interior
                    if count >= 2 && dist < -0.5 {
                        let sy = spark_y_per_x[x as usize];
                        if py >= sy - 1.2 * s {
                            if py >= sy {
                                let depth = ((py - sy) / chart_h).clamp(0.0, 1.0);
                                let area_a = ((if is_dark { 46.0 } else { 32.0 })
                                    * (1.0 - depth * 0.68)
                                    * outer_cov)
                                    .round() as u8;
                                pixel = blend_over_premul(
                                    pixel,
                                    accent_rgb.0,
                                    accent_rgb.1,
                                    accent_rgb.2,
                                    area_a,
                                );
                            }
                            let crest_d = (py - sy).abs();
                            let crest_cov = (1.15 * s - crest_d).clamp(0.0, 1.0);
                            if crest_cov > 0.0 {
                                let line_a = (155.0 * crest_cov * outer_cov).round() as u8;
                                pixel = blend_over_premul(
                                    pixel,
                                    accent_rgb.0,
                                    accent_rgb.1,
                                    accent_rgb.2,
                                    line_a,
                                );
                            }
                        }
                    }

                    // Anti-aliased capsule border ring
                    let inner_edge = dist + border_t;
                    let border_cov = (0.5 + inner_edge).clamp(0.0, 1.0) * outer_cov;
                    if border_cov > 0.0 {
                        let b_alpha = ((if tun_on || sys_on { 225.0 } else { 195.0 }) * border_cov)
                            .round() as u8;
                        pixel = blend_over_premul(
                            pixel,
                            border_rgb.0,
                            border_rgb.1,
                            border_rgb.2,
                            b_alpha,
                        );
                    }

                    // Left status halo + core circle
                    let d_dot = (px - dot_cx).hypot(py - dot_cy);
                    if (sys_on || tun_on) && d_dot < halo_r + 1.0 {
                        let h_cov = (halo_r + 0.5 - d_dot).clamp(0.0, 1.0);
                        if h_cov > 0.0 {
                            pixel = blend_over_premul(
                                pixel,
                                dot_rgb.0,
                                dot_rgb.1,
                                dot_rgb.2,
                                (64.0 * h_cov).round() as u8,
                            );
                        }
                    }
                    if d_dot < dot_r + 1.0 {
                        let c_cov = (dot_r + 0.5 - d_dot).clamp(0.0, 1.0);
                        if c_cov > 0.0 {
                            pixel = blend_over_premul(
                                pixel,
                                dot_rgb.0,
                                dot_rgb.1,
                                dot_rgb.2,
                                (255.0 * c_cov).round() as u8,
                            );
                        }
                    }

                    // Right TUN / SYS / OFF rounded pill button
                    let b_dist =
                        rounded_box_sdf(px, py, badge_cx, badge_cy, badge_hw, badge_hh, badge_r);
                    let b_cov = (0.5 - b_dist).clamp(0.0, 1.0);
                    if b_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            badge_fill_rgb.0,
                            badge_fill_rgb.1,
                            badge_fill_rgb.2,
                            ((badge_fill_alpha as f32) * b_cov).round() as u8,
                        );
                        let b_ring = (0.5 + b_dist + 1.0 * s).clamp(0.0, 1.0) * b_cov;
                        if b_ring > 0.0 {
                            let base_stroke = if tun_on || sys_on { 145.0 } else { 110.0 };
                            let stroke_a = (base_stroke * b_ring).round() as u8;
                            pixel = blend_over_premul(
                                pixel,
                                border_rgb.0,
                                border_rgb.1,
                                border_rgb.2,
                                stroke_a,
                            );
                        }
                    }

                    self.canvas[row_off + x as usize] = pixel;
                }
            }

            // Crisp GDI text overlays composited with exact luminance coverage
            let text_primary = if is_dark {
                (0xF1, 0xF5, 0xF9)
            } else {
                (0x0F, 0x17, 0x2A)
            };
            let text_secondary = if is_dark {
                (0x94, 0xA3, 0xB8)
            } else {
                (0x47, 0x55, 0x69)
            };
            let badge_fg = if tun_on || sys_on {
                accent_rgb
            } else if is_dark {
                (0x94, 0xA3, 0xB8)
            } else {
                (0x64, 0x74, 0x8B)
            };

            let down_str = format_speed(snap.traffic_current.down);
            let up_str = format_speed(snap.traffic_current.up);
            let tag_str = if tun_on {
                "TUN"
            } else if sys_on {
                "SYS"
            } else {
                "OFF"
            };

            // Anti-aliased geometric down/up vector arrows (zero font glyph reliance)
            let draw_arrow = |canvas: &mut [u32],
                              cx_a: f32,
                              cy_a: f32,
                              pointing_down: bool,
                              rgb: (u8, u8, u8)| {
                let half_h = 3.9 * s;
                let wing_w = 2.8 * s;
                let wing_h = 2.8 * s;
                let half_stroke = (0.72 * s).max(0.55);
                let tip_y = if pointing_down {
                    cy_a + half_h
                } else {
                    cy_a - half_h
                };
                let tail_y = if pointing_down {
                    cy_a - half_h
                } else {
                    cy_a + half_h
                };
                let wing_y = if pointing_down {
                    tip_y - wing_h
                } else {
                    tip_y + wing_h
                };
                let segs = [
                    (cx_a, tail_y, cx_a, tip_y),
                    (cx_a - wing_w, wing_y, cx_a, tip_y),
                    (cx_a + wing_w, wing_y, cx_a, tip_y),
                ];
                let min_x = ((cx_a - wing_w - 2.0 * s).floor() as i32).max(0);
                let max_x = ((cx_a + wing_w + 2.0 * s).ceil() as i32).min(w - 1);
                let min_y = ((cy_a - half_h - 2.0 * s).floor() as i32).max(0);
                let max_y = ((cy_a + half_h + 2.0 * s).ceil() as i32).min(h - 1);
                for yy in min_y..=max_y {
                    let py = yy as f32 + 0.5;
                    let ro = (yy as usize) * stride;
                    for xx in min_x..=max_x {
                        let px = xx as f32 + 0.5;
                        let mut best_d = f32::MAX;
                        for &(ax, ay, bx, by) in &segs {
                            let vx = bx - ax;
                            let vy = by - ay;
                            let len_sq = vx * vx + vy * vy;
                            let t = if len_sq > 1e-5 {
                                ((px - ax) * vx + (py - ay) * vy) / len_sq
                            } else {
                                0.0
                            }
                            .clamp(0.0, 1.0);
                            let dx = px - (ax + t * vx);
                            let dy = py - (ay + t * vy);
                            best_d = best_d.min(dx.hypot(dy));
                        }
                        let cov = (half_stroke + 0.5 - best_d).clamp(0.0, 1.0);
                        if cov > 0.0 {
                            let idx = ro + xx as usize;
                            canvas[idx] = blend_over_premul(
                                canvas[idx],
                                rgb.0,
                                rgb.1,
                                rgb.2,
                                (245.0 * cov).round() as u8,
                            );
                        }
                    }
                }
            };

            draw_arrow(&mut self.canvas, 31.0 * s, 16.5 * s, true, accent_rgb);
            draw_arrow(&mut self.canvas, 31.0 * s, 37.0 * s, false, text_secondary);

            let text_left = (37.5 * s).round() as i32;
            let text_right = (badge_cx - badge_hw - 4.0 * s).round() as i32;
            let down_rc = RECT {
                left: text_left,
                top: (5.0 * s).round() as i32,
                right: text_right,
                bottom: (28.0 * s).round() as i32,
            };
            let up_rc = RECT {
                left: text_left,
                top: (26.0 * s).round() as i32,
                right: text_right,
                bottom: (48.0 * s).round() as i32,
            };
            let badge_rc = RECT {
                left: (badge_cx - badge_hw).round() as i32,
                top: (badge_cy - badge_hh).round() as i32,
                right: (badge_cx + badge_hw).round() as i32,
                bottom: (badge_cy + badge_hh).round() as i32,
            };

            self.composite_gdi_text(
                self.font_speed_down,
                &down_str,
                down_rc,
                DT_LEFT,
                text_primary,
            );
            self.composite_gdi_text(self.font_speed_up, &up_str, up_rc, DT_LEFT, text_secondary);
            self.composite_gdi_text(self.font_badge, tag_str, badge_rc, DT_CENTER, badge_fg);

            let dib_slice =
                std::slice::from_raw_parts_mut(self.bits_ptr, (self.phys_w * self.phys_h) as usize);
            dib_slice.copy_from_slice(&self.canvas);

            let size = SIZE { cx: w, cy: h };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            let _ = UpdateLayeredWindow(
                hwnd,
                null_mut(),
                null(),
                &size,
                self.mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
    }

    impl Drop for GdiCapsuleSurface {
        fn drop(&mut self) {
            // SAFETY: Releases owned GDI fonts, DIB section, and memory DC in reverse order.
            unsafe {
                if !self.prev_bmp.is_null() && !self.mem_dc.is_null() {
                    let _ = SelectObject(self.mem_dc, self.prev_bmp);
                }
                for font in [self.font_speed_down, self.font_speed_up, self.font_badge] {
                    if !font.is_null() {
                        let _ = DeleteObject(font as HGDIOBJ);
                    }
                }
                if !self.dib.is_null() {
                    let _ = DeleteObject(self.dib as HGDIOBJ);
                }
                if !self.mem_dc.is_null() {
                    let _ = DeleteDC(self.mem_dc);
                }
            }
        }
    }

    struct CapsuleWndContext {
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
        want_visible: Arc<AtomicBool>,
        want_dark: Arc<AtomicBool>,
        surface: GdiCapsuleSurface,
        saved_state: FloatingWindowSavedState,
        is_shown: bool,
        timer_active: bool,
        last_body_click_at: Option<Instant>,
        last_body_click_pt: POINT,
    }

    impl CapsuleWndContext {
        unsafe fn sync_visibility_and_paint(&mut self, hwnd: HWND) {
            let should_show = self.want_visible.load(Ordering::Acquire);
            let is_dark = self.want_dark.load(Ordering::Acquire);

            if should_show {
                let snap = self.snapshot.read().clone();
                self.surface.render_and_present(hwnd, &snap, is_dark);
                if !self.is_shown {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    self.is_shown = true;
                }
                if !self.timer_active {
                    let _ = SetTimer(hwnd, TIMER_ID_REFRESH, REFRESH_INTERVAL_MS, None);
                    self.timer_active = true;
                }
            } else {
                if self.timer_active {
                    let _ = KillTimer(hwnd, TIMER_ID_REFRESH);
                    self.timer_active = false;
                }
                if self.is_shown {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    self.is_shown = false;
                }
            }
        }

        unsafe fn persist_current_rect(&mut self, hwnd: HWND) {
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut rc) != 0 && rc.left > -16_000 && rc.top > -16_000 {
                save_capsule_position(
                    &self.data_dir,
                    &mut self.saved_state,
                    rc.left,
                    rc.top,
                    self.surface.phys_w,
                    self.surface.phys_h,
                );
            }
        }
    }

    #[inline]
    unsafe fn get_capsule_userdata<T>(hwnd: HWND) -> *const T {
        #[cfg(target_pointer_width = "64")]
        {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                as *const T
        }
        #[cfg(target_pointer_width = "32")]
        {
            (windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongW(hwnd, GWLP_USERDATA)
                as isize) as *const T
        }
    }

    #[inline]
    unsafe fn set_capsule_userdata(hwnd: HWND, ptr_val: isize) {
        #[cfg(target_pointer_width = "64")]
        {
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                ptr_val,
            );
        }
        #[cfg(target_pointer_width = "32")]
        {
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongW(
                hwnd,
                GWLP_USERDATA,
                ptr_val as i32,
            );
        }
    }

    unsafe fn handle_capsule_left_down(
        cell: &RefCell<CapsuleWndContext>,
        hwnd: HWND,
        lparam: LPARAM,
    ) {
        let cursor_pt = {
            let Ok(mut ctx) = cell.try_borrow_mut() else {
                return;
            };
            let x = (lparam as u32 & 0xFFFF) as i16 as i32;
            let s = ctx.surface.scale;
            let dot_zone_right = (26.0 * s).round() as i32;
            let badge_zone_left = ctx.surface.phys_w - (50.0 * s).round() as i32;

            // Clicking left status dot or right TUN/SYS/OFF pill toggles System Proxy directly
            if x < dot_zone_right || x >= badge_zone_left {
                let next_sys = !ctx.snapshot.read().app_config.sys_proxy.enable;
                let _ = ctx.cmd_tx.send(CoreCommand::ToggleSystemProxy(next_sys));
                let win_ctrl = Arc::clone(&ctx.win_ctrl);
                drop(ctx);
                win_ctrl.request_repaint();
                return;
            }

            // Detect rapid stationary double-click on draggable body
            let mut cursor_pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut cursor_pt);
            if let Some(prev_at) = ctx.last_body_click_at {
                let within_time = prev_at.elapsed() <= Duration::from_millis(400);
                let within_dist = (cursor_pt.x - ctx.last_body_click_pt.x).abs() <= 6
                    && (cursor_pt.y - ctx.last_body_click_pt.y).abs() <= 6;
                if within_time && within_dist {
                    ctx.last_body_click_at = None;
                    let win_ctrl = Arc::clone(&ctx.win_ctrl);
                    drop(ctx);
                    win_ctrl.show_and_focus();
                    return;
                }
            }
            cursor_pt
        };

        // `RefMut` MUST be dropped before entering Win32's modal `WM_NCLBUTTONDOWN` drag loop
        // so re-entrant `WM_TIMER` / `WM_EXITSIZEMOVE` / `WM_APP_CAPSULE_SYNC` never alias `&mut`.
        let mut before_rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let _ = GetWindowRect(hwnd, &mut before_rc);

        let _ = ReleaseCapture();
        let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);

        let mut after_rc = before_rc;
        let _ = GetWindowRect(hwnd, &mut after_rc);
        if let Ok(mut ctx) = cell.try_borrow_mut() {
            if after_rc.left != before_rc.left || after_rc.top != before_rc.top {
                ctx.last_body_click_at = None;
                ctx.persist_current_rect(hwnd);
            } else {
                ctx.last_body_click_at = Some(Instant::now());
                ctx.last_body_click_pt = cursor_pt;
            }
        }
    }

    unsafe fn handle_capsule_context_menu(cell: &RefCell<CapsuleWndContext>, hwnd: HWND) {
        let (zh, sys_on, tun_on, mode, win_visible, release_on_close) = {
            let Ok(ctx) = cell.try_borrow() else {
                return;
            };
            let s = ctx.snapshot.read();
            (
                I18n::new(s.app_config.language).is_zh(),
                s.app_config.sys_proxy.enable,
                s.mihomo_config.tun.enable,
                s.mihomo_config.mode,
                ctx.win_ctrl.is_visible(),
                s.app_config.release_window_on_close,
            )
        };

        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            return;
        }

        let append_item = |id: usize, checked: bool, text: &str| {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let flags = MF_STRING | if checked { MF_CHECKED } else { 0 };
            let _ = AppendMenuW(hmenu, flags, id, wide.as_ptr());
        };

        append_item(
            MENU_CMD_SHOW_MAIN,
            false,
            if win_visible {
                if zh {
                    "隐藏主窗口"
                } else {
                    "Hide Main Window"
                }
            } else if zh {
                "显示主窗口"
            } else {
                "Show Main Window"
            },
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        append_item(
            MENU_CMD_SYS_PROXY,
            sys_on,
            if zh { "系统代理" } else { "System Proxy" },
        );
        append_item(
            MENU_CMD_TUN_MODE,
            tun_on,
            if zh {
                "TUN 虚拟网卡"
            } else {
                "TUN Virtual NIC"
            },
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        append_item(
            MENU_CMD_MODE_RULE,
            mode == OutboundMode::Rule,
            if zh { "规则模式" } else { "Rule Mode" },
        );
        append_item(
            MENU_CMD_MODE_GLOBAL,
            mode == OutboundMode::Global,
            if zh { "全局模式" } else { "Global Mode" },
        );
        append_item(
            MENU_CMD_MODE_DIRECT,
            mode == OutboundMode::Direct,
            if zh { "直连模式" } else { "Direct Mode" },
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        append_item(
            MENU_CMD_CLOSE_PILL,
            false,
            if zh {
                "隐藏悬浮窗"
            } else {
                "Hide Floating Window"
            },
        );

        // `RefCell` is completely unborrowed while `TrackPopupMenu` runs its modal message loop.
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            hmenu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as usize;
        let _ = DestroyMenu(hmenu);

        if chosen == 0 {
            return;
        }

        let post_action: Option<Arc<dyn WindowController>> =
            if let Ok(mut ctx) = cell.try_borrow_mut() {
                let wc = Arc::clone(&ctx.win_ctrl);
                match chosen {
                    MENU_CMD_SHOW_MAIN => {
                        drop(ctx);
                        if wc.is_visible() {
                            wc.hide_to_tray(release_on_close);
                        } else {
                            wc.show_and_focus();
                        }
                        None
                    }
                    MENU_CMD_SYS_PROXY => {
                        let _ = ctx.cmd_tx.send(CoreCommand::ToggleSystemProxy(!sys_on));
                        Some(wc)
                    }
                    MENU_CMD_TUN_MODE => {
                        let _ = ctx.cmd_tx.send(CoreCommand::ToggleTun(!tun_on));
                        Some(wc)
                    }
                    MENU_CMD_MODE_RULE => {
                        let _ = ctx
                            .cmd_tx
                            .send(CoreCommand::SetOutboundMode(OutboundMode::Rule));
                        Some(wc)
                    }
                    MENU_CMD_MODE_GLOBAL => {
                        let _ = ctx
                            .cmd_tx
                            .send(CoreCommand::SetOutboundMode(OutboundMode::Global));
                        Some(wc)
                    }
                    MENU_CMD_MODE_DIRECT => {
                        let _ = ctx
                            .cmd_tx
                            .send(CoreCommand::SetOutboundMode(OutboundMode::Direct));
                        Some(wc)
                    }
                    MENU_CMD_CLOSE_PILL => {
                        ctx.want_visible.store(false, Ordering::Release);
                        let cfg = {
                            let mut w = ctx.snapshot.write();
                            w.app_config.show_floating_window = false;
                            w.app_config.clone()
                        };
                        let _ = ctx.cmd_tx.send(prefs_command_from_config(&cfg));
                        ctx.sync_visibility_and_paint(hwnd);
                        Some(wc)
                    }
                    _ => None,
                }
            } else {
                None
            };

        if let Some(wc) = post_action {
            wc.request_repaint();
        }
    }

    unsafe extern "system" fn capsule_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_APP_CAPSULE_QUIT {
            let _ = EndMenu();
            let _ = SendMessageW(hwnd, WM_CANCELMODE, 0, 0);
            PostQuitMessage(0);
            return 0;
        }

        let cell_ptr = get_capsule_userdata::<RefCell<CapsuleWndContext>>(hwnd);
        if !cell_ptr.is_null() {
            let cell = &*cell_ptr;
            match msg {
                WM_APP_CAPSULE_SYNC => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.sync_visibility_and_paint(hwnd);
                    }
                    return 0;
                }
                WM_TIMER if wparam == TIMER_ID_REFRESH => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        if ctx.is_shown && ctx.want_visible.load(Ordering::Acquire) {
                            let is_dark = ctx.want_dark.load(Ordering::Acquire);
                            let snap = ctx.snapshot.read().clone();
                            ctx.surface.render_and_present(hwnd, &snap, is_dark);
                        }
                    }
                    return 0;
                }
                WM_LBUTTONDOWN => {
                    handle_capsule_left_down(cell, hwnd, lparam);
                    return 0;
                }
                WM_LBUTTONDBLCLK | WM_NCLBUTTONDBLCLK => {
                    let wc = if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.last_body_click_at = None;
                        Some(Arc::clone(&ctx.win_ctrl))
                    } else {
                        None
                    };
                    if let Some(win_ctrl) = wc {
                        win_ctrl.show_and_focus();
                    }
                    return 0;
                }
                WM_RBUTTONUP => {
                    handle_capsule_context_menu(cell, hwnd);
                    return 0;
                }
                WM_EXITSIZEMOVE => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.persist_current_rect(hwnd);
                    }
                    return 0;
                }
                WM_DESTROY => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        if ctx.timer_active {
                            let _ = KillTimer(hwnd, TIMER_ID_REFRESH);
                            ctx.timer_active = false;
                        }
                    }
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn ensure_capsule_class() -> u16 {
        *CAPSULE_CLASS_ATOM.get_or_init(|| {
            let class_name: Vec<u16> = "ClashPartyNativeCapsuleWnd\0".encode_utf16().collect();
            // SAFETY: Registers the layered capsule Win32 window class once per process.
            unsafe {
                let hinst = GetModuleHandleW(null());
                let cursor = LoadCursorW(null_mut(), IDC_ARROW);
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(capsule_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: cursor,
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: class_name.as_ptr(),
                    hIconSm: null_mut(),
                };
                RegisterClassExW(&wc)
            }
        })
    }

    pub(super) struct Win32CapsuleBridge {
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
        hwnd_raw: Arc<AtomicIsize>,
        want_visible: Arc<AtomicBool>,
        want_dark: Arc<AtomicBool>,
        alive: Arc<AtomicBool>,
        last_state_bits: AtomicU32,
        join_handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Win32CapsuleBridge {
        pub(super) fn new(
            snapshot: Arc<RwLock<UiSnapshot>>,
            cmd_tx: UnboundedSender<CoreCommand>,
            data_dir: PathBuf,
            win_ctrl: Arc<dyn WindowController>,
        ) -> Self {
            Self {
                snapshot,
                cmd_tx,
                data_dir,
                win_ctrl,
                hwnd_raw: Arc::new(AtomicIsize::new(0)),
                want_visible: Arc::new(AtomicBool::new(false)),
                want_dark: Arc::new(AtomicBool::new(true)),
                alive: Arc::new(AtomicBool::new(true)),
                last_state_bits: AtomicU32::new(u32::MAX),
                join_handle: None,
            }
        }

        fn pack_visual_bits(&self, visible: bool, is_dark: bool) -> u32 {
            let s = self.snapshot.read();
            let mode_bits = match s.mihomo_config.mode {
                OutboundMode::Rule => 0u32,
                OutboundMode::Global => 1u32,
                OutboundMode::Direct => 2u32,
            };
            (u32::from(visible))
                | (u32::from(is_dark) << 1)
                | (u32::from(s.app_config.sys_proxy.enable) << 2)
                | (u32::from(s.mihomo_config.tun.enable) << 3)
                | (u32::from(s.core_running) << 4)
                | (mode_bits << 5)
        }

        fn spawn_thread_if_needed(&mut self) {
            if self.join_handle.is_some() {
                return;
            }

            let snapshot = Arc::clone(&self.snapshot);
            let cmd_tx = self.cmd_tx.clone();
            let data_dir = self.data_dir.clone();
            let win_ctrl = Arc::clone(&self.win_ctrl);
            let hwnd_slot = Arc::clone(&self.hwnd_raw);
            let want_visible = Arc::clone(&self.want_visible);
            let want_dark = Arc::clone(&self.want_dark);
            let alive = Arc::clone(&self.alive);

            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);

            if let Ok(handle) = std::thread::Builder::new()
                .name("cp-win32-capsule".to_string())
                .spawn(move || {
                    let _ = ensure_capsule_class();
                    let dpi = unsafe {
                        let d = GetDpiForSystem();
                        if d == 0 {
                            96
                        } else {
                            d
                        }
                    };
                    let scale = (dpi as f32 / 96.0).clamp(1.0, 3.0);

                    let surface = match unsafe { GdiCapsuleSurface::create(scale) } {
                        Ok(s) => s,
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to allocate Win32 floating capsule GDI surface");
                            let _ = ready_tx.send(());
                            return;
                        }
                    };

                    let saved_state = load_saved_capsule_state(&data_dir);
                    let (init_x, init_y) = resolve_initial_position(
                        &saved_state,
                        surface.phys_w,
                        surface.phys_h,
                        scale,
                    );

                    let class_name: Vec<u16> =
                        "ClashPartyNativeCapsuleWnd\0".encode_utf16().collect();
                    let title: Vec<u16> = "Clash Party Capsule\0".encode_utf16().collect();

                    // SAFETY: Creates a borderless topmost layered toolwindow (`WS_EX_NOACTIVATE`)
                    // that never steals focus, never occupies the taskbar, and omits Alt+Tab entry.
                    let hwnd = unsafe {
                        let hinst = GetModuleHandleW(null());
                        CreateWindowExW(
                            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                            class_name.as_ptr(),
                            title.as_ptr(),
                            WS_POPUP,
                            init_x,
                            init_y,
                            surface.phys_w,
                            surface.phys_h,
                            null_mut(),
                            null_mut(),
                            hinst,
                            null(),
                        )
                    };

                    if hwnd.is_null() {
                        tracing::warn!("CreateWindowExW failed for Win32 floating capsule");
                        let _ = ready_tx.send(());
                        return;
                    }

                    let wnd_ctx = Box::new(RefCell::new(CapsuleWndContext {
                        snapshot,
                        cmd_tx,
                        data_dir,
                        win_ctrl,
                        want_visible,
                        want_dark,
                        surface,
                        saved_state,
                        is_shown: false,
                        timer_active: false,
                        last_body_click_at: None,
                        last_body_click_pt: POINT { x: 0, y: 0 },
                    }));

                    unsafe {
                        set_capsule_userdata(
                            hwnd,
                            (&*wnd_ctx as *const RefCell<CapsuleWndContext>) as isize,
                        );
                        if let Ok(mut guard) = wnd_ctx.try_borrow_mut() {
                            guard.sync_visibility_and_paint(hwnd);
                        }
                    }

                    hwnd_slot.store(hwnd as isize, Ordering::Release);
                    let _ = ready_tx.send(());

                    unsafe {
                        let mut msg: MSG = std::mem::zeroed();
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            if msg.message == WM_APP_CAPSULE_QUIT
                                || !alive.load(Ordering::Acquire)
                            {
                                break;
                            }
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }

                        hwnd_slot.store(0, Ordering::Release);
                        set_capsule_userdata(hwnd, 0);
                        let _ = DestroyWindow(hwnd);
                    }
                    drop(wnd_ctx);
                })
            {
                let _ = ready_rx.recv();
                self.join_handle = Some(handle);
            }
        }

        pub(super) fn sync(&mut self, visible: bool, is_dark: bool) {
            if !visible && self.join_handle.is_none() {
                self.want_visible.store(false, Ordering::Release);
                self.want_dark.store(is_dark, Ordering::Release);
                return;
            }

            let was_visible = self.want_visible.swap(visible, Ordering::AcqRel);
            let was_dark = self.want_dark.swap(is_dark, Ordering::AcqRel);

            if visible && self.join_handle.is_none() {
                let bits = self.pack_visual_bits(visible, is_dark);
                self.last_state_bits.store(bits, Ordering::Release);
                self.spawn_thread_if_needed();
                return;
            }

            let next_bits = self.pack_visual_bits(visible, is_dark);
            let prev_bits = self.last_state_bits.swap(next_bits, Ordering::AcqRel);
            if was_visible != visible || was_dark != is_dark || next_bits != prev_bits {
                let raw = self.hwnd_raw.load(Ordering::Acquire);
                if raw != 0 {
                    // SAFETY: Posts non-blocking sync signal to the capsule window loop.
                    unsafe {
                        let _ = PostMessageW(raw as HWND, WM_APP_CAPSULE_SYNC, 0, 0);
                    }
                }
            }
        }
    }

    impl Drop for Win32CapsuleBridge {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Release);
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                // SAFETY: Signals the Win32 capsule message pump to terminate and destroy its HWND.
                unsafe {
                    let _ = PostMessageW(raw as HWND, WM_APP_CAPSULE_QUIT, 0, 0);
                }
            }
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Standalone OS floating traffic capsule controller (`< 200 KB` pure Win32 layered topmost DIB
/// window on Windows; zero-overhead no-op delegating to multi-viewport `show_floating_pill` on Unix).
#[derive(Clone)]
pub struct FloatingCapsuleController {
    #[cfg(windows)]
    inner: Arc<parking_lot::Mutex<win32_capsule::Win32CapsuleBridge>>,
}

impl FloatingCapsuleController {
    pub fn new(
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
    ) -> Self {
        #[cfg(windows)]
        {
            Self {
                inner: Arc::new(parking_lot::Mutex::new(
                    win32_capsule::Win32CapsuleBridge::new(snapshot, cmd_tx, data_dir, win_ctrl),
                )),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (snapshot, cmd_tx, data_dir, win_ctrl);
            Self {}
        }
    }

    pub fn sync(&mut self, visible: bool, is_dark: bool) {
        #[cfg(windows)]
        {
            self.inner.lock().sync(visible, is_dark);
        }
        #[cfg(not(windows))]
        {
            let _ = (visible, is_dark);
        }
    }
}
