use crate::i18n::I18n;
use crate::theme::ThemePalette;
use cp_types::{AppConfig, CoreCommand, OutboundMode, ThemeMode, UiSnapshot, WindowController};
use egui::Context;
use parking_lot::RwLock;
use std::f32::consts::TAU;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

#[cfg(not(windows))]
use cp_types::format_speed;
#[cfg(not(windows))]
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontId, Frame, Id, Order, Pos2, Rect, Sense, Shape,
    Stroke, StrokeKind, Ui, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId,
    WindowLevel,
};
#[cfg(not(windows))]
use std::time::Duration;

pub const PILL_WIDTH: f32 = 148.0;
pub const PILL_HEIGHT: f32 = 44.0;

#[derive(Debug, Default, Clone, Copy)]
pub struct FloatingPillAction {
    pub wake_main_window: bool,
    pub toggle_sys_proxy: Option<bool>,
    pub closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MacaronPillColors {
    card_bg: (u8, u8, u8),
    card_alpha: u8,
    border: (u8, u8, u8),
    medallion_bg: (u8, u8, u8),
    orbital_ring: (u8, u8, u8),
    cat_fill: (u8, u8, u8),
    ear_left_mint: (u8, u8, u8),
    ear_right_sky: (u8, u8, u8),
    cat_eye: (u8, u8, u8),
    cat_nose: (u8, u8, u8),
    up_sky: (u8, u8, u8),
    down_mint: (u8, u8, u8),
    mode_rule_sky: (u8, u8, u8),
    mode_global_lavender: (u8, u8, u8),
    mode_direct_peach: (u8, u8, u8),
    mode_stopped_sakura: (u8, u8, u8),
    tun_ring_mint: (u8, u8, u8),
    tun_halo_fill: (u8, u8, u8),
}

impl MacaronPillColors {
    const fn for_dark(is_dark: bool) -> Self {
        if is_dark {
            // Midnight Cocoa Macaron (Dark)
            Self {
                card_bg: (0x2B, 0x27, 0x31),
                card_alpha: 246,
                border: (0x51, 0x49, 0x5B),
                medallion_bg: (0xB8, 0xAC, 0xE6),
                orbital_ring: (0x68, 0x5B, 0x8E),
                cat_fill: (0x22, 0x1D, 0x29),
                ear_left_mint: (0x98, 0xD4, 0xBA),
                ear_right_sky: (0xA6, 0xCC, 0xEA),
                cat_eye: (0xEA, 0xE3, 0xDC),
                cat_nose: (0xE6, 0xA9, 0xB2),
                up_sky: (0xA6, 0xCC, 0xEA),
                down_mint: (0x98, 0xD4, 0xBA),
                mode_rule_sky: (0xA6, 0xCC, 0xEA),
                mode_global_lavender: (0xC5, 0xB7, 0xEC),
                mode_direct_peach: (0xE6, 0xBC, 0x98),
                mode_stopped_sakura: (0xE6, 0xA9, 0xB2),
                tun_ring_mint: (0x98, 0xD4, 0xBA),
                tun_halo_fill: (0x22, 0x32, 0x2C),
            }
        } else {
            // Vanilla Oat Patisserie (Light)
            Self {
                card_bg: (0xFC, 0xF9, 0xF4),
                card_alpha: 246,
                border: (0xDD, 0xD2, 0xC4),
                medallion_bg: (0x76, 0x68, 0xA6),
                orbital_ring: (0xD1, 0xC7, 0xE8),
                cat_fill: (0xFC, 0xF9, 0xF4),
                ear_left_mint: (0xBD, 0xD9, 0xCB),
                ear_right_sky: (0xC3, 0xD7, 0xE8),
                cat_eye: (0x45, 0x3D, 0x3B),
                cat_nose: (0xE7, 0xC4, 0xC9),
                up_sky: (0x3B, 0x65, 0x8E),
                down_mint: (0x2E, 0x6E, 0x56),
                mode_rule_sky: (0x3B, 0x65, 0x8E),
                mode_global_lavender: (0x65, 0x55, 0x99),
                mode_direct_peach: (0x94, 0x53, 0x28),
                mode_stopped_sakura: (0xA6, 0x48, 0x56),
                tun_ring_mint: (0x2E, 0x6E, 0x56),
                tun_halo_fill: (0xEC, 0xF5, 0xF0),
            }
        }
    }

    const fn mode_dot_rgb(&self, core_running: bool, mode: OutboundMode) -> (u8, u8, u8) {
        if !core_running {
            return self.mode_stopped_sakura;
        }
        match mode {
            OutboundMode::Rule => self.mode_rule_sky,
            OutboundMode::Global => self.mode_global_lavender,
            OutboundMode::Direct => self.mode_direct_peach,
        }
    }
}

fn build_update_prefs_cmd(cfg: &AppConfig) -> CoreCommand {
    CoreCommand::UpdateAppPreferences {
        theme: cfg.app_theme,
        language: cfg.language,
        use_window_frame: cfg.use_window_frame,
        show_floating_window: cfg.show_floating_window,
        spin_floating_icon: cfg.spin_floating_icon,
        release_window_on_close: cfg.release_window_on_close,
        hide_unavailable_proxies: cfg.hide_unavailable_proxies,
        disable_animations: cfg.disable_animations,
        auto_check_update: cfg.auto_check_update,
        github_proxy: cfg.github_proxy.clone(),
        enable_smart_override: cfg.enable_smart_override,
        smart_use_light_gbm: cfg.smart_core_use_light_gbm,
        smart_collect_data: cfg.smart_core_collect_data,
        smart_strategy: cfg.smart_core_strategy,
        delay_test_url: cfg.delay_test_url.clone(),
        delay_test_timeout: cfg.delay_test_timeout,
        delay_test_concurrency: cfg.delay_test_concurrency,
    }
}

/// Computes the mascot medallion's angular velocity (rad/s) proportional to `log10(total_bps + 1)`.
/// Returns `0.0` at rest (`up + down == 0`) or whenever spinning/animations are disabled.
pub fn compute_mascot_angular_velocity(
    up_bps: u64,
    down_bps: u64,
    spin_enabled: bool,
    disable_animations: bool,
) -> f32 {
    let total_bps = up_bps.saturating_add(down_bps);
    if !spin_enabled || disable_animations || total_bps == 0 {
        return 0.0;
    }
    let log_mag = ((total_bps as f64) + 1.0).log10() as f32;
    (0.28 * log_mag).clamp(0.18, 3.8)
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct CapsuleRenderKey {
    is_dark: bool,
    core_running: bool,
    sys_proxy: bool,
    tun: bool,
    mode: OutboundMode,
    up_text: String,
    down_text: String,
    angle_step: u16,
}

#[cfg(any(windows, test))]
impl CapsuleRenderKey {
    fn from_state(snap: &UiSnapshot, is_dark: bool, rotation_rad: f32) -> Self {
        let norm = rotation_rad.rem_euclid(TAU) / TAU;
        let angle_step = ((norm * 720.0).round() as u16) % 720;
        Self {
            is_dark,
            core_running: snap.core_running,
            sys_proxy: snap.app_config.sys_proxy.enable,
            tun: snap.mihomo_config.tun.enable,
            mode: snap.mihomo_config.mode,
            up_text: cp_types::format_speed(snap.traffic_current.up),
            down_text: cp_types::format_speed(snap.traffic_current.down),
            angle_step,
        }
    }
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

/// Renders the Studio Cream Macaron traffic capsule viewport on non-Windows platforms.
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
#[derive(Debug, Clone, Copy)]
struct EguiPillSpinState {
    angle_rad: f32,
    last_time: f64,
}

#[cfg(not(windows))]
fn rgb_color32(rgb: (u8, u8, u8), alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(rgb.0, rgb.1, rgb.2, alpha)
}

#[cfg(not(windows))]
fn rotate_local_pt(center: Pos2, lx: f32, ly: f32, cos_a: f32, sin_a: f32) -> Pos2 {
    pos2(
        center.x + lx * cos_a - ly * sin_a,
        center.y + lx * sin_a + ly * cos_a,
    )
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
        .with_transparent(true)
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
                    action = render_pill_contents(ui, snap, palette, i18n, cmd_tx, false);
                });
        } else {
            if vp_ctx.input(|i| i.viewport().close_requested()) {
                let mut next_cfg = snap.app_config.clone();
                next_cfg.show_floating_window = false;
                let _ = cmd_tx.send(build_update_prefs_cmd(&next_cfg));
                action.closed = true;
                return;
            }
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(Color32::TRANSPARENT))
                .show(vp_ctx, |ui| {
                    action = render_pill_contents(ui, snap, palette, i18n, cmd_tx, true);
                });
        }
    });

    action
}

#[cfg(not(windows))]
fn render_pill_contents(
    ui: &mut Ui,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
    is_standalone_viewport: bool,
) -> FloatingPillAction {
    let vp_ctx = ui.ctx().clone();
    let mut action = FloatingPillAction::default();
    let desired = vec2(PILL_WIDTH, PILL_HEIGHT);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click_and_drag());

    if is_standalone_viewport && resp.drag_started() {
        vp_ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }

    // Traffic-reactive mascot rotation with strict 0 Hz rest behavior
    let omega = compute_mascot_angular_velocity(
        snap.traffic_current.up,
        snap.traffic_current.down,
        snap.app_config.spin_floating_icon,
        snap.app_config.disable_animations,
    );
    let now_secs = vp_ctx.input(|i| i.time);
    let spin_id = Id::new("cp_macaron_pill_spin_state");
    let angle_rad = vp_ctx.data_mut(|data| {
        let mut st = data
            .get_temp::<EguiPillSpinState>(spin_id)
            .unwrap_or(EguiPillSpinState {
                angle_rad: 0.0,
                last_time: now_secs,
            });
        if omega > 0.0 {
            let dt = ((now_secs - st.last_time) as f32).clamp(0.0, 0.25);
            st.angle_rad = (st.angle_rad + omega * dt).rem_euclid(TAU);
        }
        st.last_time = now_secs;
        data.insert_temp(spin_id, st);
        st.angle_rad
    });
    if omega > 0.0 {
        vp_ctx.request_repaint_after(Duration::from_millis(50));
    }

    let colors = MacaronPillColors::for_dark(palette.is_dark);
    let painter = ui.painter_at(rect);

    // 1. Studio Cream Macaron / Twilight Cocoa outer capsule
    let radius = CornerRadius::same((PILL_HEIGHT * 0.5).round() as u8);
    painter.rect(
        rect.shrink(0.75),
        radius,
        rgb_color32(colors.card_bg, colors.card_alpha),
        Stroke::new(1.35_f32, rgb_color32(colors.border, 255)),
        StrokeKind::Inside,
    );

    // 2. Left circular mascot medallion + rotating dashed orbital ring + rotated cat emblem
    let med_center = pos2(rect.left() + 22.0, rect.center().y);
    painter.circle_filled(med_center, 16.5, rgb_color32(colors.medallion_bg, 255));

    let orbital_col = rgb_color32(colors.orbital_ring, 235);
    let n_dashes = 14usize;
    let sector = TAU / (n_dashes as f32);
    let dash_span = sector * 0.54;
    let r_ring = 13.6_f32;
    for idx in 0..n_dashes {
        let a0 = angle_rad + (idx as f32) * sector;
        let a1 = a0 + dash_span;
        let am = (a0 + a1) * 0.5;
        let p0 = pos2(
            med_center.x + r_ring * a0.cos(),
            med_center.y + r_ring * a0.sin(),
        );
        let pm = pos2(
            med_center.x + r_ring * am.cos(),
            med_center.y + r_ring * am.sin(),
        );
        let p1 = pos2(
            med_center.x + r_ring * a1.cos(),
            med_center.y + r_ring * a1.sin(),
        );
        painter.add(Shape::line(
            vec![p0, pm, p1],
            Stroke::new(1.25_f32, orbital_col),
        ));
    }

    let cos_a = angle_rad.cos();
    let sin_a = angle_rad.sin();
    let cat_col = rgb_color32(colors.cat_fill, 255);

    // Left & right cat ears (convex triangles)
    let left_ear = vec![
        rotate_local_pt(med_center, -5.8, 0.2, cos_a, sin_a),
        rotate_local_pt(med_center, -5.9, -6.5, cos_a, sin_a),
        rotate_local_pt(med_center, -1.0, -3.2, cos_a, sin_a),
    ];
    let right_ear = vec![
        rotate_local_pt(med_center, 5.8, 0.2, cos_a, sin_a),
        rotate_local_pt(med_center, 5.9, -6.5, cos_a, sin_a),
        rotate_local_pt(med_center, 1.0, -3.2, cos_a, sin_a),
    ];
    painter.add(Shape::convex_polygon(left_ear, cat_col, Stroke::NONE));
    painter.add(Shape::convex_polygon(right_ear, cat_col, Stroke::NONE));

    // Rounded cat face ellipse polygon (20-gon)
    let mut face_pts = Vec::with_capacity(20);
    for i in 0..20 {
        let th = (i as f32) * TAU / 20.0;
        face_pts.push(rotate_local_pt(
            med_center,
            6.5 * th.cos(),
            1.4 + 5.2 * th.sin(),
            cos_a,
            sin_a,
        ));
    }
    painter.add(Shape::convex_polygon(face_pts, cat_col, Stroke::NONE));

    // Mint left inner ear & Sky right inner ear hints
    let inner_l = vec![
        rotate_local_pt(med_center, -4.7, -1.2, cos_a, sin_a),
        rotate_local_pt(med_center, -4.8, -4.9, cos_a, sin_a),
        rotate_local_pt(med_center, -2.2, -3.1, cos_a, sin_a),
    ];
    let inner_r = vec![
        rotate_local_pt(med_center, 4.7, -1.2, cos_a, sin_a),
        rotate_local_pt(med_center, 4.8, -4.9, cos_a, sin_a),
        rotate_local_pt(med_center, 2.2, -3.1, cos_a, sin_a),
    ];
    painter.add(Shape::convex_polygon(
        inner_l,
        rgb_color32(colors.ear_left_mint, 255),
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        inner_r,
        rgb_color32(colors.ear_right_sky, 255),
        Stroke::NONE,
    ));

    // Dark plum eyes & sakura nose
    let eye_col = rgb_color32(colors.cat_eye, 255);
    painter.circle_filled(
        rotate_local_pt(med_center, -2.3, 1.0, cos_a, sin_a),
        1.1,
        eye_col,
    );
    painter.circle_filled(
        rotate_local_pt(med_center, 2.3, 1.0, cos_a, sin_a),
        1.1,
        eye_col,
    );
    painter.circle_filled(
        rotate_local_pt(med_center, 0.0, 2.5, cos_a, sin_a),
        0.8,
        rgb_color32(colors.cat_nose, 255),
    );

    // 3. Right-column dual speeds (upload Sky top, download Mint bottom) with crisp vector arrows
    let up_col = rgb_color32(colors.up_sky, 255);
    let down_col = rgb_color32(colors.down_mint, 255);
    let arrow_x = rect.left() + 48.0;
    let up_y = rect.top() + 14.0;
    let down_y = rect.top() + 30.0;

    let draw_vec_arrow = |cx: f32, cy: f32, pointing_down: bool, col: Color32| {
        let half_h = 3.6_f32;
        let wing = 2.4_f32;
        let (tip_y, tail_y, wing_y) = if pointing_down {
            (cy + half_h, cy - half_h, cy + half_h - wing)
        } else {
            (cy - half_h, cy + half_h, cy - half_h + wing)
        };
        let stroke = Stroke::new(1.4_f32, col);
        painter.line_segment([pos2(cx, tail_y), pos2(cx, tip_y)], stroke);
        painter.line_segment([pos2(cx - wing, wing_y), pos2(cx, tip_y)], stroke);
        painter.line_segment([pos2(cx + wing, wing_y), pos2(cx, tip_y)], stroke);
    };

    draw_vec_arrow(arrow_x, up_y, false, up_col);
    draw_vec_arrow(arrow_x, down_y, true, down_col);

    let speed_font = FontId::monospace(10.8);
    let text_x = rect.left() + 54.0;
    painter.text(
        pos2(text_x, up_y),
        Align2::LEFT_CENTER,
        format_speed(snap.traffic_current.up),
        speed_font.clone(),
        up_col,
    );
    painter.text(
        pos2(text_x, down_y),
        Align2::LEFT_CENTER,
        format_speed(snap.traffic_current.down),
        speed_font,
        down_col,
    );

    // 4. Right mode dot (Sky=Rule, Lavender=Global, Peach=Direct; soft Mint ring when TUN active)
    let dot_center = pos2(rect.right() - 12.5, rect.center().y);
    let mode_rgb = colors.mode_dot_rgb(snap.core_running, snap.mihomo_config.mode);
    if snap.mihomo_config.tun.enable {
        painter.circle(
            dot_center,
            5.4,
            rgb_color32(colors.tun_halo_fill, 220),
            Stroke::new(1.4_f32, rgb_color32(colors.tun_ring_mint, 240)),
        );
    }
    painter.circle_filled(dot_center, 3.2, rgb_color32(mode_rgb, 255));

    // Left-click (no drag) on the left mascot medallion (~44px zone) wakes/toggles main window
    let medallion_zone = Rect::from_min_size(rect.min, vec2(44.0, PILL_HEIGHT));
    if resp.clicked()
        && resp
            .interact_pointer_pos()
            .is_some_and(|p| medallion_zone.contains(p))
    {
        action.wake_main_window = true;
    }
    if resp.double_clicked() {
        action.wake_main_window = true;
    }

    // Compact right-click context menu matching native Win32 popup actions
    let zh = i18n.is_zh();
    let mode = snap.mihomo_config.mode;
    let sys_on = snap.app_config.sys_proxy.enable;
    let tun_on = snap.mihomo_config.tun.enable;
    resp.context_menu(|ui| {
        if ui
            .button(if zh {
                "显示 / 隐藏主窗口"
            } else {
                "Show / Hide Main Window"
            })
            .clicked()
        {
            action.wake_main_window = true;
            ui.close_menu();
        }
        ui.separator();
        for (target_mode, label) in [
            (
                OutboundMode::Rule,
                if zh { "规则模式" } else { "Rule Mode" },
            ),
            (
                OutboundMode::Global,
                if zh { "全局模式" } else { "Global Mode" },
            ),
            (
                OutboundMode::Direct,
                if zh { "直连模式" } else { "Direct Mode" },
            ),
        ] {
            if ui.selectable_label(mode == target_mode, label).clicked() {
                let _ = cmd_tx.send(CoreCommand::SetOutboundMode(target_mode));
                ui.close_menu();
            }
        }
        ui.separator();
        if ui
            .selectable_label(sys_on, if zh { "系统代理" } else { "System Proxy" })
            .clicked()
        {
            action.toggle_sys_proxy = Some(!sys_on);
            ui.close_menu();
        }
        if ui
            .selectable_label(
                tun_on,
                if zh {
                    "TUN 虚拟网卡"
                } else {
                    "TUN Virtual NIC"
                },
            )
            .clicked()
        {
            let _ = cmd_tx.send(CoreCommand::ToggleTun(!tun_on));
            ui.close_menu();
        }
        ui.separator();
        if ui
            .button(if zh {
                "隐藏悬浮窗"
            } else {
                "Hide Floating Window"
            })
            .clicked()
        {
            let mut next_cfg = snap.app_config.clone();
            next_cfg.show_floating_window = false;
            let _ = cmd_tx.send(build_update_prefs_cmd(&next_cfg));
            action.closed = true;
            ui.close_menu();
        }
    });

    action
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
    use cp_types::{format_speed, FloatingWindowSavedState};
    use std::cell::RefCell;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
        DEFAULT_PITCH, DIB_RGB_COLORS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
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
        TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WM_APP, WM_CANCELMODE, WM_DESTROY,
        WM_EXITSIZEMOVE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
        WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const LOGICAL_CAPSULE_W: f32 = PILL_WIDTH;
    const LOGICAL_CAPSULE_H: f32 = PILL_HEIGHT;
    const MEDALLION_CLICK_ZONE_W: f32 = 44.0;
    const TIMER_ID_ANIM: usize = 1;
    const ANIM_INTERVAL_MS: u32 = 50;

    pub(super) const WM_APP_CAPSULE_SYNC: u32 = WM_APP + 0x51;
    pub(super) const WM_APP_CAPSULE_QUIT: u32 = WM_APP + 0x52;

    const MENU_CMD_SHOW_MAIN: usize = 101;
    const MENU_CMD_MODE_RULE: usize = 102;
    const MENU_CMD_MODE_GLOBAL: usize = 103;
    const MENU_CMD_MODE_DIRECT: usize = 104;
    const MENU_CMD_SYS_PROXY: usize = 105;
    const MENU_CMD_TUN_MODE: usize = 106;
    const MENU_CMD_HIDE_PILL: usize = 107;

    static CAPSULE_CLASS_ATOM: OnceLock<u16> = OnceLock::new();

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct BridgeSyncSig {
        visible: bool,
        is_dark: bool,
        sys_proxy: bool,
        tun: bool,
        core_running: bool,
        mode: OutboundMode,
        spin_floating_icon: bool,
        disable_animations: bool,
        up_bps: u64,
        down_bps: u64,
    }

    fn load_saved_capsule_state(data_dir: &Path) -> FloatingWindowSavedState {
        let json_path = data_dir.join("floating-window-state.json");
        if let Some(state) = std::fs::read_to_string(&json_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<FloatingWindowSavedState>(&raw).ok())
        {
            return state;
        }
        let yaml_path = data_dir.join("floating-window.yaml");
        std::fs::read_to_string(&yaml_path)
            .ok()
            .and_then(|raw| serde_yaml_ng::from_str::<FloatingWindowSavedState>(&raw).ok())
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
    fn average_4_premul(s0: u32, s1: u32, s2: u32, s3: u32) -> u32 {
        let a = (((s0 >> 24) & 0xFF)
            + ((s1 >> 24) & 0xFF)
            + ((s2 >> 24) & 0xFF)
            + ((s3 >> 24) & 0xFF)
            + 2)
            >> 2;
        let r = (((s0 >> 16) & 0xFF)
            + ((s1 >> 16) & 0xFF)
            + ((s2 >> 16) & 0xFF)
            + ((s3 >> 16) & 0xFF)
            + 2)
            >> 2;
        let g =
            (((s0 >> 8) & 0xFF) + ((s1 >> 8) & 0xFF) + ((s2 >> 8) & 0xFF) + ((s3 >> 8) & 0xFF) + 2)
                >> 2;
        let b = ((s0 & 0xFF) + (s1 & 0xFF) + (s2 & 0xFF) + (s3 & 0xFF) + 2) >> 2;
        (a << 24) | (r << 16) | (g << 8) | b
    }

    #[inline]
    fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
        let qx = (px - cx).abs() - (hw - r);
        let qy = (py - cy).abs() - (hh - r);
        let outside = qx.max(0.0).hypot(qy.max(0.0));
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn triangle_sdf(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
        let e0x = bx - ax;
        let e0y = by - ay;
        let e1x = cx - bx;
        let e1y = cy - by;
        let e2x = ax - cx;
        let e2y = ay - cy;

        let v0x = px - ax;
        let v0y = py - ay;
        let v1x = px - bx;
        let v1y = py - by;
        let v2x = px - cx;
        let v2y = py - cy;

        let t0 = ((v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y)).clamp(0.0, 1.0);
        let t1 = ((v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y)).clamp(0.0, 1.0);
        let t2 = ((v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y)).clamp(0.0, 1.0);

        let pq0x = v0x - e0x * t0;
        let pq0y = v0y - e0y * t0;
        let pq1x = v1x - e1x * t1;
        let pq1y = v1y - e1y * t1;
        let pq2x = v2x - e2x * t2;
        let pq2y = v2y - e2y * t2;

        let orient = (e0x * e2y - e0y * e2x).signum();
        let d = (pq0x * pq0x + pq0y * pq0y)
            .min(pq1x * pq1x + pq1y * pq1y)
            .min(pq2x * pq2x + pq2y * pq2y);

        let s0 = orient * (v0x * e0y - v0y * e0x);
        let s1 = orient * (v1x * e1y - v1y * e1x);
        let s2 = orient * (v2x * e2y - v2y * e2x);
        let inside = s0.min(s1).min(s2);
        -d.sqrt() * inside.signum()
    }

    #[inline]
    fn ellipse_sdf(px: f32, py: f32, rx: f32, ry: f32) -> f32 {
        let ex = px / rx;
        let ey = py / ry;
        let k0 = ex.hypot(ey);
        let k1 = (ex / rx).hypot(ey / ry);
        if k1 > 1e-6 {
            k0 * (k0 - 1.0) / k1
        } else {
            -rx.min(ry)
        }
    }

    #[inline]
    fn dashed_ring_sdf(lx: f32, ly: f32, r_ring: f32, half_stroke: f32) -> f32 {
        const N_DASHES: f32 = 14.0;
        const SECTOR: f32 = TAU / N_DASHES;
        const HALF_DASH: f32 = SECTOR * 0.27;

        let r = lx.hypot(ly);
        let theta = ly.atan2(lx).rem_euclid(TAU);
        let local_theta = (theta % SECTOR) - SECTOR * 0.5;
        let d_center = if local_theta.abs() <= HALF_DASH {
            (r - r_ring).abs()
        } else {
            let da = local_theta.abs() - HALF_DASH;
            (r * r + r_ring * r_ring - 2.0 * r * r_ring * da.cos())
                .max(0.0)
                .sqrt()
        };
        d_center - half_stroke
    }

    struct CapsuleSampleParams {
        colors: MacaronPillColors,
        mode_rgb: (u8, u8, u8),
        tun_on: bool,
        cx: f32,
        cy: f32,
        hw: f32,
        hh: f32,
        radius: f32,
        border_t: f32,
        med_cx: f32,
        med_cy: f32,
        med_r: f32,
        dot_cx: f32,
        dot_cy: f32,
        scale: f32,
        inv_scale: f32,
        cos_neg: f32,
        sin_neg: f32,
    }

    #[inline]
    fn sample_macaron_capsule(px: f32, py: f32, p: &CapsuleSampleParams) -> u32 {
        let dist = rounded_box_sdf(px, py, p.cx, p.cy, p.hw, p.hh, p.radius);
        let outer_cov = (0.5 - dist).clamp(0.0, 1.0);
        if outer_cov <= 0.0 {
            return 0;
        }

        let mut pixel = pack_premul_bgra(
            p.colors.card_bg.0,
            p.colors.card_bg.1,
            p.colors.card_bg.2,
            ((p.colors.card_alpha as f32) * outer_cov).round() as u8,
        );

        // Soft warm capsule border stroke
        let border_cov = (0.5 + dist + p.border_t).clamp(0.0, 1.0) * outer_cov;
        if border_cov > 0.0 {
            pixel = blend_over_premul(
                pixel,
                p.colors.border.0,
                p.colors.border.1,
                p.colors.border.2,
                (255.0 * border_cov).round() as u8,
            );
        }

        // Left circular mascot medallion + rotating dashed orbital ring + rotated cat emblem
        let dx_m = px - p.med_cx;
        let dy_m = py - p.med_cy;
        let d_med = dx_m.hypot(dy_m) - p.med_r;
        if d_med < 1.0 {
            let med_cov = (0.5 - d_med).clamp(0.0, 1.0);
            if med_cov > 0.0 {
                pixel = blend_over_premul(
                    pixel,
                    p.colors.medallion_bg.0,
                    p.colors.medallion_bg.1,
                    p.colors.medallion_bg.2,
                    (255.0 * med_cov).round() as u8,
                );

                // Transform into medallion-local rotated logical coordinates
                let lx = (dx_m * p.cos_neg - dy_m * p.sin_neg) * p.inv_scale;
                let ly = (dx_m * p.sin_neg + dy_m * p.cos_neg) * p.inv_scale;

                // Dotted orbital ring inside medallion
                let r_local = lx.hypot(ly);
                if (11.5..=15.8).contains(&r_local) {
                    let d_ring = dashed_ring_sdf(lx, ly, 13.6, 0.62) * p.scale;
                    let ring_cov = (0.5 - d_ring).clamp(0.0, 1.0) * med_cov;
                    if ring_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            p.colors.orbital_ring.0,
                            p.colors.orbital_ring.1,
                            p.colors.orbital_ring.2,
                            (238.0 * ring_cov).round() as u8,
                        );
                    }
                }

                // Cat silhouette (plump rounded face + two soft-tipped ears)
                if r_local < 11.5 {
                    let d_face = ellipse_sdf(lx, ly - 1.4, 6.5, 5.2);
                    let d_ear_l = triangle_sdf(lx, ly, -5.7, 0.2, -5.9, -6.5, -1.1, -3.3) - 0.72;
                    let d_ear_r = triangle_sdf(lx, ly, 5.7, 0.2, 5.9, -6.5, 1.1, -3.3) - 0.72;
                    let d_cat = d_face.min(d_ear_l).min(d_ear_r) * p.scale;
                    let cat_cov = (0.5 - d_cat).clamp(0.0, 1.0) * med_cov;
                    if cat_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            p.colors.cat_fill.0,
                            p.colors.cat_fill.1,
                            p.colors.cat_fill.2,
                            (255.0 * cat_cov).round() as u8,
                        );

                        // Mint left inner ear hint
                        let d_in_l = (triangle_sdf(lx, ly, -4.7, -1.2, -4.8, -4.9, -2.2, -3.1)
                            - 0.28)
                            * p.scale;
                        let in_l_cov = (0.5 - d_in_l).clamp(0.0, 1.0) * cat_cov;
                        if in_l_cov > 0.0 {
                            pixel = blend_over_premul(
                                pixel,
                                p.colors.ear_left_mint.0,
                                p.colors.ear_left_mint.1,
                                p.colors.ear_left_mint.2,
                                (245.0 * in_l_cov).round() as u8,
                            );
                        }

                        // Sky right inner ear hint
                        let d_in_r = (triangle_sdf(lx, ly, 4.7, -1.2, 4.8, -4.9, 2.2, -3.1) - 0.28)
                            * p.scale;
                        let in_r_cov = (0.5 - d_in_r).clamp(0.0, 1.0) * cat_cov;
                        if in_r_cov > 0.0 {
                            pixel = blend_over_premul(
                                pixel,
                                p.colors.ear_right_sky.0,
                                p.colors.ear_right_sky.1,
                                p.colors.ear_right_sky.2,
                                (245.0 * in_r_cov).round() as u8,
                            );
                        }

                        // Two dark plum eyes
                        let d_eye_l = ((lx + 2.3).hypot(ly - 1.0) - 1.05) * p.scale;
                        let d_eye_r = ((lx - 2.3).hypot(ly - 1.0) - 1.05) * p.scale;
                        let eye_cov = (0.5 - d_eye_l.min(d_eye_r)).clamp(0.0, 1.0) * cat_cov;
                        if eye_cov > 0.0 {
                            pixel = blend_over_premul(
                                pixel,
                                p.colors.cat_eye.0,
                                p.colors.cat_eye.1,
                                p.colors.cat_eye.2,
                                (255.0 * eye_cov).round() as u8,
                            );
                        }

                        // Tiny sakura nose
                        let d_nose = (lx.hypot(ly - 2.5) - 0.78) * p.scale;
                        let nose_cov = (0.5 - d_nose).clamp(0.0, 1.0) * cat_cov;
                        if nose_cov > 0.0 {
                            pixel = blend_over_premul(
                                pixel,
                                p.colors.cat_nose.0,
                                p.colors.cat_nose.1,
                                p.colors.cat_nose.2,
                                (240.0 * nose_cov).round() as u8,
                            );
                        }
                    }
                }
            }
        }

        // Far-right mode indicator dot + optional soft Mint outer ring when TUN is active
        let d_dot_center = (px - p.dot_cx).hypot(py - p.dot_cy);
        if p.tun_on {
            let halo_r = 5.6 * p.scale;
            if d_dot_center < halo_r + 1.0 {
                let halo_cov = (0.5 - (d_dot_center - halo_r)).clamp(0.0, 1.0);
                if halo_cov > 0.0 {
                    pixel = blend_over_premul(
                        pixel,
                        p.colors.tun_halo_fill.0,
                        p.colors.tun_halo_fill.1,
                        p.colors.tun_halo_fill.2,
                        (215.0 * halo_cov).round() as u8,
                    );
                    let ring_dist = (d_dot_center - 5.1 * p.scale).abs() - 0.72 * p.scale;
                    let ring_cov = (0.5 - ring_dist).clamp(0.0, 1.0);
                    if ring_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            p.colors.tun_ring_mint.0,
                            p.colors.tun_ring_mint.1,
                            p.colors.tun_ring_mint.2,
                            (240.0 * ring_cov).round() as u8,
                        );
                    }
                }
            }
        }
        let dot_r = 3.2 * p.scale;
        if d_dot_center < dot_r + 1.0 {
            let dot_cov = (0.5 - (d_dot_center - dot_r)).clamp(0.0, 1.0);
            if dot_cov > 0.0 {
                pixel = blend_over_premul(
                    pixel,
                    p.mode_rgb.0,
                    p.mode_rgb.1,
                    p.mode_rgb.2,
                    (255.0 * dot_cov).round() as u8,
                );
            }
        }

        pixel
    }

    struct GdiCapsuleSurface {
        mem_dc: HDC,
        dib: HBITMAP,
        prev_bmp: HGDIOBJ,
        bits_ptr: *mut u32,
        font_speed_up: HFONT,
        font_speed_down: HFONT,
        phys_w: i32,
        phys_h: i32,
        scale: f32,
        canvas: Vec<u32>,
    }

    impl GdiCapsuleSurface {
        unsafe fn create(scale: f32) -> anyhow::Result<Self> {
            let phys_w = (LOGICAL_CAPSULE_W * scale).round().max(112.0) as i32;
            let phys_h = (LOGICAL_CAPSULE_H * scale).round().max(34.0) as i32;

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
                let mut wide: Vec<u16> = face.encode_utf16().collect();
                wide.truncate(31);
                wide.push(0);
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

            let font_speed_up = make_font(11.5, FW_SEMIBOLD, "Consolas");
            let font_speed_down = make_font(11.5, FW_BOLD, "Consolas");

            let pixel_len = (phys_w * phys_h) as usize;
            Ok(Self {
                mem_dc,
                dib,
                prev_bmp,
                bits_ptr: raw_bits as *mut u32,
                font_speed_up,
                font_speed_down,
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

        unsafe fn render_and_present(
            &mut self,
            hwnd: HWND,
            snap: &UiSnapshot,
            is_dark: bool,
            rotation_rad: f32,
        ) {
            let w = self.phys_w;
            let h = self.phys_h;
            let wf = w as f32;
            let hf = h as f32;
            let s = self.scale;

            let colors = MacaronPillColors::for_dark(is_dark);
            let tun_on = snap.mihomo_config.tun.enable;
            let mode_rgb = colors.mode_dot_rgb(snap.core_running, snap.mihomo_config.mode);

            let margin = 1.0 * s;
            let hh = hf * 0.5 - margin;
            let params = CapsuleSampleParams {
                colors,
                mode_rgb,
                tun_on,
                cx: wf * 0.5,
                cy: hf * 0.5,
                hw: wf * 0.5 - margin,
                hh,
                radius: hh,
                border_t: 1.35 * s,
                med_cx: 22.0 * s,
                med_cy: hf * 0.5,
                med_r: 16.5 * s,
                dot_cx: wf - 12.5 * s,
                dot_cy: hf * 0.5,
                scale: s,
                inv_scale: 1.0 / s,
                cos_neg: (-rotation_rad).cos(),
                sin_neg: (-rotation_rad).sin(),
            };

            let flat_bg_pixel = pack_premul_bgra(
                colors.card_bg.0,
                colors.card_bg.1,
                colors.card_bg.2,
                colors.card_alpha,
            );
            let flat_x_min = (42.0 * s).ceil() as i32;
            let flat_x_max = (wf - 21.0 * s).floor() as i32;
            let flat_y_min = (4.5 * s).ceil() as i32;
            let flat_y_max = (hf - 4.5 * s).floor() as i32;

            let stride = w as usize;
            for y in 0..h {
                let row_off = (y as usize) * stride;
                let in_flat_y = y >= flat_y_min && y <= flat_y_max;
                let yf = y as f32;

                for x in 0..w {
                    if in_flat_y && x >= flat_x_min && x <= flat_x_max {
                        self.canvas[row_off + x as usize] = flat_bg_pixel;
                        continue;
                    }
                    // 2x2 supersampling for razor-sharp rounded pill, orbital ring, rotated cat & mode dot
                    let xf = x as f32;
                    let s0 = sample_macaron_capsule(xf + 0.25, yf + 0.25, &params);
                    let s1 = sample_macaron_capsule(xf + 0.75, yf + 0.25, &params);
                    let s2 = sample_macaron_capsule(xf + 0.25, yf + 0.75, &params);
                    let s3 = sample_macaron_capsule(xf + 0.75, yf + 0.75, &params);
                    self.canvas[row_off + x as usize] = average_4_premul(s0, s1, s2, s3);
                }
            }

            // Anti-aliased geometric up/down vector arrows (zero font glyph reliance)
            let draw_arrow = |canvas: &mut [u32],
                              cx_a: f32,
                              cy_a: f32,
                              pointing_down: bool,
                              rgb: (u8, u8, u8)| {
                let half_h = 3.5 * s;
                let wing_w = 2.4 * s;
                let wing_h = 2.4 * s;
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
                                (250.0 * cov).round() as u8,
                            );
                        }
                    }
                }
            };

            draw_arrow(&mut self.canvas, 48.0 * s, 14.0 * s, false, colors.up_sky);
            draw_arrow(&mut self.canvas, 48.0 * s, 30.0 * s, true, colors.down_mint);

            let up_str = format_speed(snap.traffic_current.up);
            let down_str = format_speed(snap.traffic_current.down);

            let text_left = (53.5 * s).round() as i32;
            let text_right = (wf - 19.5 * s).round() as i32;
            let up_rc = RECT {
                left: text_left,
                top: (4.0 * s).round() as i32,
                right: text_right,
                bottom: (23.0 * s).round() as i32,
            };
            let down_rc = RECT {
                left: text_left,
                top: (21.0 * s).round() as i32,
                right: text_right,
                bottom: (40.0 * s).round() as i32,
            };

            self.composite_gdi_text(self.font_speed_up, &up_str, up_rc, DT_LEFT, colors.up_sky);
            self.composite_gdi_text(
                self.font_speed_down,
                &down_str,
                down_rc,
                DT_LEFT,
                colors.down_mint,
            );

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
                for font in [self.font_speed_up, self.font_speed_down] {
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
        rotation_rad: f32,
        last_anim_tick: Instant,
        last_render_key: Option<CapsuleRenderKey>,
        last_body_click_at: Option<Instant>,
        last_body_click_pt: POINT,
    }

    impl CapsuleWndContext {
        unsafe fn ensure_anim_timer(&mut self, hwnd: HWND, should_run: bool) {
            if should_run && !self.timer_active {
                let _ = SetTimer(hwnd, TIMER_ID_ANIM, ANIM_INTERVAL_MS, None);
                self.timer_active = true;
                self.last_anim_tick = Instant::now();
            } else if !should_run && self.timer_active {
                let _ = KillTimer(hwnd, TIMER_ID_ANIM);
                self.timer_active = false;
            }
        }

        unsafe fn paint_if_dirty(&mut self, hwnd: HWND, snap: &UiSnapshot, is_dark: bool) {
            let next_key = CapsuleRenderKey::from_state(snap, is_dark, self.rotation_rad);
            if self.last_render_key.as_ref() != Some(&next_key) {
                self.surface
                    .render_and_present(hwnd, snap, is_dark, self.rotation_rad);
                self.last_render_key = Some(next_key);
            }
        }

        unsafe fn sync_visibility_and_paint(&mut self, hwnd: HWND) {
            let should_show = self.want_visible.load(Ordering::Acquire);
            let is_dark = self.want_dark.load(Ordering::Acquire);

            if should_show {
                let snap = self.snapshot.read().clone();
                let omega = compute_mascot_angular_velocity(
                    snap.traffic_current.up,
                    snap.traffic_current.down,
                    snap.app_config.spin_floating_icon,
                    snap.app_config.disable_animations,
                );
                self.paint_if_dirty(hwnd, &snap, is_dark);
                if !self.is_shown {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    self.is_shown = true;
                }
                self.ensure_anim_timer(hwnd, omega > 0.0);
            } else {
                self.ensure_anim_timer(hwnd, false);
                if self.is_shown {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    self.is_shown = false;
                }
            }
        }

        unsafe fn handle_anim_tick(&mut self, hwnd: HWND) {
            if !self.is_shown || !self.want_visible.load(Ordering::Acquire) {
                self.ensure_anim_timer(hwnd, false);
                return;
            }
            let is_dark = self.want_dark.load(Ordering::Acquire);
            let snap = self.snapshot.read().clone();
            let omega = compute_mascot_angular_velocity(
                snap.traffic_current.up,
                snap.traffic_current.down,
                snap.app_config.spin_floating_icon,
                snap.app_config.disable_animations,
            );
            let now = Instant::now();
            if omega > 0.0 {
                let dt = now
                    .saturating_duration_since(self.last_anim_tick)
                    .as_secs_f32()
                    .clamp(0.0, 0.25);
                self.last_anim_tick = now;
                self.rotation_rad = (self.rotation_rad + omega * dt).rem_euclid(TAU);
                self.paint_if_dirty(hwnd, &snap, is_dark);
            } else {
                self.last_anim_tick = now;
                // Stop timer immediately at rest (0 Hz), painting once if speed just dropped to 0
                self.ensure_anim_timer(hwnd, false);
                self.paint_if_dirty(hwnd, &snap, is_dark);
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
        let (in_medallion_zone, cursor_pt) = {
            let Ok(ctx) = cell.try_borrow() else {
                return;
            };
            let x = (lparam as u32 & 0xFFFF) as i16 as i32;
            let medallion_right = (MEDALLION_CLICK_ZONE_W * ctx.surface.scale).round() as i32;
            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            (x < medallion_right, pt)
        };

        // `RefCell` MUST be unborrowed before entering Win32's modal `WM_NCLBUTTONDOWN` drag loop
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
        let moved = after_rc.left != before_rc.left || after_rc.top != before_rc.top;

        if moved {
            if let Ok(mut ctx) = cell.try_borrow_mut() {
                ctx.last_body_click_at = None;
                ctx.persist_current_rect(hwnd);
            }
            return;
        }

        // Stationary click (no drag): left mascot medallion immediately toggles main window!
        let toggle_action = if let Ok(mut ctx) = cell.try_borrow_mut() {
            if in_medallion_zone {
                ctx.last_body_click_at = None;
                let release_on_close = ctx.snapshot.read().app_config.release_window_on_close;
                Some((
                    Arc::clone(&ctx.win_ctrl),
                    ctx.cmd_tx.clone(),
                    release_on_close,
                ))
            } else {
                // Stationary double-click on speed column also toggles main window
                let is_dbl = ctx.last_body_click_at.is_some_and(|prev_at| {
                    prev_at.elapsed() <= Duration::from_millis(400)
                        && (cursor_pt.x - ctx.last_body_click_pt.x).abs() <= 6
                        && (cursor_pt.y - ctx.last_body_click_pt.y).abs() <= 6
                });
                if is_dbl {
                    ctx.last_body_click_at = None;
                    let release_on_close = ctx.snapshot.read().app_config.release_window_on_close;
                    Some((
                        Arc::clone(&ctx.win_ctrl),
                        ctx.cmd_tx.clone(),
                        release_on_close,
                    ))
                } else {
                    ctx.last_body_click_at = Some(Instant::now());
                    ctx.last_body_click_pt = cursor_pt;
                    None
                }
            }
        } else {
            None
        };

        if let Some((win_ctrl, cmd_tx, release_on_close)) = toggle_action {
            let was_visible = win_ctrl.is_visible();
            win_ctrl.toggle_visibility(release_on_close);
            if !was_visible {
                let _ = cmd_tx.send(CoreCommand::RefreshAll);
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
            MENU_CMD_HIDE_PILL,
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
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as usize;
        let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
        let _ = DestroyMenu(hmenu);

        if chosen == 0 {
            return;
        }

        let post_action: Option<Arc<dyn WindowController>> =
            if let Ok(mut ctx) = cell.try_borrow_mut() {
                let wc = Arc::clone(&ctx.win_ctrl);
                match chosen {
                    MENU_CMD_SHOW_MAIN => {
                        let cmd_tx = ctx.cmd_tx.clone();
                        drop(ctx);
                        let was_visible = wc.is_visible();
                        wc.toggle_visibility(release_on_close);
                        if !was_visible {
                            let _ = cmd_tx.send(CoreCommand::RefreshAll);
                        }
                        None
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
                    MENU_CMD_SYS_PROXY => {
                        let _ = ctx.cmd_tx.send(CoreCommand::ToggleSystemProxy(!sys_on));
                        Some(wc)
                    }
                    MENU_CMD_TUN_MODE => {
                        let _ = ctx.cmd_tx.send(CoreCommand::ToggleTun(!tun_on));
                        Some(wc)
                    }
                    MENU_CMD_HIDE_PILL => {
                        ctx.want_visible.store(false, Ordering::Release);
                        let cfg = {
                            let mut w = ctx.snapshot.write();
                            w.app_config.show_floating_window = false;
                            w.app_config.clone()
                        };
                        let _ = ctx.cmd_tx.send(build_update_prefs_cmd(&cfg));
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
                WM_TIMER if wparam == TIMER_ID_ANIM => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.handle_anim_tick(hwnd);
                    }
                    return 0;
                }
                WM_LBUTTONDOWN => {
                    handle_capsule_left_down(cell, hwnd, lparam);
                    return 0;
                }
                WM_LBUTTONDBLCLK | WM_NCLBUTTONDBLCLK => {
                    let toggle_args = if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.last_body_click_at = None;
                        let release_on_close =
                            ctx.snapshot.read().app_config.release_window_on_close;
                        Some((
                            Arc::clone(&ctx.win_ctrl),
                            ctx.cmd_tx.clone(),
                            release_on_close,
                        ))
                    } else {
                        None
                    };
                    if let Some((win_ctrl, cmd_tx, release_on_close)) = toggle_args {
                        let was_visible = win_ctrl.is_visible();
                        win_ctrl.toggle_visibility(release_on_close);
                        if !was_visible {
                            let _ = cmd_tx.send(CoreCommand::RefreshAll);
                        }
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
                        ctx.ensure_anim_timer(hwnd, false);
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
        last_sync_sig: Option<BridgeSyncSig>,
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
                last_sync_sig: None,
                join_handle: None,
            }
        }

        pub(super) fn resolve_dark_for_mode(&self, mode: ThemeMode) -> bool {
            match mode {
                ThemeMode::Dark => true,
                ThemeMode::Light => false,
                ThemeMode::System => self.want_dark.load(Ordering::Acquire),
            }
        }

        fn capture_sync_sig(&self, visible: bool, is_dark: bool) -> BridgeSyncSig {
            let s = self.snapshot.read();
            BridgeSyncSig {
                visible,
                is_dark,
                sys_proxy: s.app_config.sys_proxy.enable,
                tun: s.mihomo_config.tun.enable,
                core_running: s.core_running,
                mode: s.mihomo_config.mode,
                spin_floating_icon: s.app_config.spin_floating_icon,
                disable_animations: s.app_config.disable_animations,
                up_bps: s.traffic_current.up,
                down_bps: s.traffic_current.down,
            }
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
                        rotation_rad: 0.0,
                        last_anim_tick: Instant::now(),
                        last_render_key: None,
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
                self.last_sync_sig = None;
                return;
            }

            let was_visible = self.want_visible.swap(visible, Ordering::AcqRel);
            let was_dark = self.want_dark.swap(is_dark, Ordering::AcqRel);
            let next_sig = self.capture_sync_sig(visible, is_dark);

            if visible && self.join_handle.is_none() {
                self.last_sync_sig = Some(next_sig);
                self.spawn_thread_if_needed();
                return;
            }

            let changed = was_visible != visible
                || was_dark != is_dark
                || self.last_sync_sig != Some(next_sig);
            self.last_sync_sig = Some(next_sig);

            if changed {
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

#[cfg(windows)]
type CapsuleBridgeWeak = std::sync::Weak<parking_lot::Mutex<win32_capsule::Win32CapsuleBridge>>;

#[cfg(windows)]
static ACTIVE_CAPSULE_BRIDGE: std::sync::OnceLock<parking_lot::Mutex<Option<CapsuleBridgeWeak>>> =
    std::sync::OnceLock::new();

/// Immediately notifies the active standalone floating capsule when visibility is toggled
/// from the system tray so the capsule appears or hides with zero latency even while hibernated.
pub(crate) fn notify_floating_visibility_changed(visible: bool, theme_mode: ThemeMode) {
    #[cfg(windows)]
    {
        if let Some(slot) = ACTIVE_CAPSULE_BRIDGE.get() {
            let weak = slot.lock().clone();
            if let Some(arc) = weak.and_then(|w| w.upgrade()) {
                let mut bridge = arc.lock();
                let is_dark = bridge.resolve_dark_for_mode(theme_mode);
                bridge.sync(visible, is_dark);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (visible, theme_mode);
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
            let inner = Arc::new(parking_lot::Mutex::new(
                win32_capsule::Win32CapsuleBridge::new(snapshot, cmd_tx, data_dir, win_ctrl),
            ));
            let slot = ACTIVE_CAPSULE_BRIDGE.get_or_init(|| parking_lot::Mutex::new(None));
            *slot.lock() = Some(Arc::downgrade(&inner));
            Self { inner }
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

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::TrafficSample;

    #[test]
    fn mascot_angular_velocity_is_zero_at_rest_and_scales_with_log_traffic() {
        assert_eq!(compute_mascot_angular_velocity(0, 0, true, false), 0.0);
        assert_eq!(
            compute_mascot_angular_velocity(5_000_000, 10_000_000, false, false),
            0.0
        );
        assert_eq!(
            compute_mascot_angular_velocity(5_000_000, 10_000_000, true, true),
            0.0
        );

        let v_low = compute_mascot_angular_velocity(512, 512, true, false);
        let v_mid = compute_mascot_angular_velocity(128_000, 1_048_576, true, false);
        let v_high = compute_mascot_angular_velocity(5_000_000, 100_000_000, true, false);
        assert!(v_low > 0.0);
        assert!(v_mid > v_low);
        assert!(v_high > v_mid);
        assert!(v_high <= 3.8);
    }

    #[test]
    fn capsule_render_key_suppresses_redundant_repaints_at_rest() {
        let mut snap = UiSnapshot {
            core_running: true,
            traffic_current: TrafficSample { up: 0, down: 0 },
            ..UiSnapshot::default()
        };

        let k1 = CapsuleRenderKey::from_state(&snap, false, 0.0);
        let k2 = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_eq!(k1, k2, "identical idle state must not trigger repaint");

        let k_dark = CapsuleRenderKey::from_state(&snap, true, 0.0);
        assert_ne!(k1, k_dark, "theme switch must invalidate render key");

        snap.mihomo_config.tun.enable = true;
        let k_tun = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_ne!(k1, k_tun, "TUN state change must invalidate render key");

        snap.traffic_current = TrafficSample {
            up: 4096,
            down: 65_536,
        };
        let k_active = CapsuleRenderKey::from_state(&snap, false, 0.0);
        let k_rotated = CapsuleRenderKey::from_state(&snap, false, 0.25);
        assert_ne!(k_tun, k_active);
        assert_ne!(k_active, k_rotated);
    }

    #[test]
    fn floating_capsule_prefs_command_preserves_all_app_config_fields() {
        let cfg = AppConfig {
            use_window_frame: true,
            show_floating_window: false,
            spin_floating_icon: false,
            disable_animations: true,
            auto_check_update: false,
            github_proxy: "https://mirror.example.com".to_string(),
            ..AppConfig::default()
        };

        match build_update_prefs_cmd(&cfg) {
            CoreCommand::UpdateAppPreferences {
                use_window_frame,
                show_floating_window,
                spin_floating_icon,
                disable_animations,
                auto_check_update,
                github_proxy,
                ..
            } => {
                assert!(use_window_frame);
                assert!(!show_floating_window);
                assert!(!spin_floating_icon);
                assert!(disable_animations);
                assert!(!auto_check_update);
                assert_eq!(github_proxy, "https://mirror.example.com");
            }
            other => panic!("expected UpdateAppPreferences, got {other:?}"),
        }
    }

    #[test]
    fn macaron_pill_palette_matches_light_and_dark_design_tokens() {
        let light = MacaronPillColors::for_dark(false);
        assert_eq!(light.card_bg, (0xFC, 0xF9, 0xF4));
        assert_eq!(light.card_alpha, 246);
        assert_eq!(light.border, (0xDD, 0xD2, 0xC4));
        assert_eq!(light.medallion_bg, (0x76, 0x68, 0xA6));
        assert_eq!(light.orbital_ring, (0xD1, 0xC7, 0xE8));
        assert_eq!(light.cat_fill, (0xFC, 0xF9, 0xF4));
        assert_eq!(light.up_sky, (0x3B, 0x65, 0x8E));
        assert_eq!(light.down_mint, (0x2E, 0x6E, 0x56));
        assert_eq!(
            light.mode_dot_rgb(true, OutboundMode::Rule),
            light.mode_rule_sky
        );
        assert_eq!(
            light.mode_dot_rgb(true, OutboundMode::Global),
            light.mode_global_lavender
        );
        assert_eq!(
            light.mode_dot_rgb(true, OutboundMode::Direct),
            light.mode_direct_peach
        );

        let dark = MacaronPillColors::for_dark(true);
        assert_eq!(dark.card_bg, (0x2B, 0x27, 0x31));
        assert_eq!(dark.card_alpha, 246);
        assert_eq!(dark.border, (0x51, 0x49, 0x5B));
        assert_eq!(dark.medallion_bg, (0xB8, 0xAC, 0xE6));
        assert_eq!(dark.orbital_ring, (0x68, 0x5B, 0x8E));
        assert_eq!(dark.cat_fill, (0x22, 0x1D, 0x29));
        assert_eq!(dark.cat_eye, (0xEA, 0xE3, 0xDC));
        assert_eq!(dark.up_sky, (0xA6, 0xCC, 0xEA));
        assert_eq!(dark.down_mint, (0x98, 0xD4, 0xBA));
    }
}
