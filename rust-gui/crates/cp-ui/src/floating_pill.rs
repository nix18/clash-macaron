use crate::i18n::I18n;
use crate::theme::ThemePalette;
#[cfg(any(windows, target_os = "macos", test))]
use cp_types::AppLanguage;
use cp_types::{AppConfig, CoreCommand, OutboundMode, ThemeMode, UiSnapshot, WindowController};
use egui::Context;
use parking_lot::RwLock;
use std::f32::consts::TAU;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

#[cfg(not(any(windows, target_os = "macos")))]
use cp_types::{format_speed, FLOATING_PILL_WINDOW_TITLE};
#[cfg(not(any(windows, target_os = "macos")))]
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontId, Frame, Id, Order, Pos2, Rect, Sense, Shape,
    Stroke, StrokeKind, Ui, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId,
    WindowLevel,
};
#[cfg(not(any(windows, target_os = "macos")))]
use std::time::Duration;

pub const PILL_WIDTH: f32 = 196.0;
pub const PILL_HEIGHT: f32 = 48.0;

// Shared 3-zone logical coordinates (used identically by Win32 layered DIB and non-Windows egui):
// Zone 1 (0..48): rotating mascot medallion; Zone 2 (49..118): dual live speeds; Zone 3 (120..188): proxy badge & mode.
const MEDALLION_CX: f32 = 24.0;
const MEDALLION_CY: f32 = 24.0;
const MEDALLION_RADIUS: f32 = 17.5;
const MEDALLION_RING_RADIUS: f32 = 14.4;
const MEDALLION_CLICK_ZONE_W: f32 = 48.0;

const SPEED_ARROW_X: f32 = 49.5;
const SPEED_UP_Y: f32 = 16.0;
const SPEED_DOWN_Y: f32 = 32.0;
const SPEED_TEXT_LEFT: f32 = 54.5;
#[cfg(any(windows, target_os = "macos"))]
const SPEED_TEXT_RIGHT: f32 = 119.0;

const BADGE_LEFT: f32 = 121.0;
const BADGE_RIGHT: f32 = 187.0;
const BADGE_TOP: f32 = 7.0;
const BADGE_BOTTOM: f32 = 25.0;
const BADGE_RADIUS: f32 = 9.0;
const BADGE_BORDER_W: f32 = 1.0;

const MODE_ROW_Y: f32 = 35.5;
const MODE_DOT_RADIUS: f32 = 2.6;
const MODE_DOT_X_ZH: f32 = 141.5;
const MODE_DOT_X_EN: f32 = 138.0;
const MODE_TEXT_GAP: f32 = 6.0;
#[cfg(any(windows, target_os = "macos"))]
const MODE_TEXT_RIGHT: f32 = 185.0;

#[derive(Debug, Default, Clone, Copy)]
pub struct FloatingPillAction {
    pub wake_main_window: bool,
    pub toggle_sys_proxy: Option<bool>,
    pub closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BadgeTriad {
    fill: (u8, u8, u8),
    border: (u8, u8, u8),
    ink: (u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PillProxyKind {
    Stopped,
    Dual,
    Tun,
    SysProxy,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PillProxyBadge {
    #[cfg_attr(not(test), allow(dead_code))]
    kind: PillProxyKind,
    status_text: &'static str,
    badge_fill: (u8, u8, u8),
    badge_border: (u8, u8, u8),
    badge_ink: (u8, u8, u8),
    mode_dot: (u8, u8, u8),
    mode_text: &'static str,
    mode_ink: (u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MacaronPillColors {
    card_bg: (u8, u8, u8),
    card_alpha: u8,
    border: (u8, u8, u8),
    medallion_bg: (u8, u8, u8),
    orbital_ring: (u8, u8, u8),
    cat_fill: (u8, u8, u8),
    cat_ear_inner: (u8, u8, u8),
    cat_cream: (u8, u8, u8),
    cat_bottom_mint: (u8, u8, u8),
    cat_eye: (u8, u8, u8),
    cat_bolt: (u8, u8, u8),
    up_sky: (u8, u8, u8),
    down_mint: (u8, u8, u8),
    mode_rule_sky: (u8, u8, u8),
    mode_global_lavender: (u8, u8, u8),
    mode_direct_peach: (u8, u8, u8),
    mode_stopped_sakura: (u8, u8, u8),
    mode_text: (u8, u8, u8),
    badge_stopped: BadgeTriad,
    badge_dual: BadgeTriad,
    badge_tun: BadgeTriad,
    badge_sys_proxy: BadgeTriad,
    badge_idle: BadgeTriad,
}

impl MacaronPillColors {
    const fn for_dark(is_dark: bool) -> Self {
        if is_dark {
            // Midnight Cocoa Macaron (Dark) — WCAG AA verified >= 6.5:1 across all badge triads
            Self {
                card_bg: (0x2B, 0x27, 0x31),
                card_alpha: 246,
                border: (0x51, 0x49, 0x5B),
                medallion_bg: (0x36, 0x30, 0x42),
                orbital_ring: (0x68, 0x5B, 0x8E),
                cat_fill: (0xB5, 0xA7, 0xE3),
                cat_ear_inner: (0x8D, 0x7D, 0xC2),
                cat_cream: (0xF7, 0xF0, 0xE0),
                cat_bottom_mint: (0x6F, 0xB8, 0x9D),
                cat_eye: (0x35, 0x2F, 0x42),
                cat_bolt: (0x37, 0xC7, 0x99),
                up_sky: (0xA6, 0xCC, 0xEA),
                down_mint: (0x98, 0xD4, 0xBA),
                mode_rule_sky: (0xA6, 0xCC, 0xEA),
                mode_global_lavender: (0xC5, 0xB7, 0xEC),
                mode_direct_peach: (0xE6, 0xBC, 0x98),
                mode_stopped_sakura: (0xE6, 0xA9, 0xB2),
                mode_text: (0xBD, 0xB4, 0xAD),
                badge_stopped: BadgeTriad {
                    fill: (0x38, 0x25, 0x2A),
                    border: (0x82, 0x4C, 0x56),
                    ink: (0xE6, 0xA9, 0xB2),
                },
                badge_dual: BadgeTriad {
                    fill: (0x2E, 0x28, 0x3D),
                    border: (0x68, 0x5B, 0x8E),
                    ink: (0xC5, 0xB7, 0xEC),
                },
                badge_tun: BadgeTriad {
                    fill: (0x22, 0x32, 0x2C),
                    border: (0x43, 0x70, 0x5D),
                    ink: (0x98, 0xD4, 0xBA),
                },
                badge_sys_proxy: BadgeTriad {
                    fill: (0x24, 0x30, 0x3B),
                    border: (0x49, 0x67, 0x82),
                    ink: (0xA6, 0xCC, 0xEA),
                },
                badge_idle: BadgeTriad {
                    fill: (0x33, 0x2E, 0x3A),
                    border: (0x56, 0x4E, 0x61),
                    ink: (0xBE, 0xB5, 0xAE),
                },
            }
        } else {
            // Vanilla Oat Patisserie (Light) — WCAG AA verified >= 5.0:1 across all badge triads
            Self {
                card_bg: (0xFC, 0xF9, 0xF4),
                card_alpha: 246,
                border: (0xDD, 0xD2, 0xC4),
                medallion_bg: (0xF7, 0xF3, 0xEC),
                orbital_ring: (0xD1, 0xC7, 0xE8),
                cat_fill: (0xA6, 0x97, 0xD6),
                cat_ear_inner: (0x8A, 0x7B, 0xBE),
                cat_cream: (0xF7, 0xF0, 0xE0),
                cat_bottom_mint: (0x74, 0xB9, 0x9F),
                cat_eye: (0x35, 0x2F, 0x42),
                cat_bolt: (0x37, 0xC7, 0x99),
                up_sky: (0x3B, 0x65, 0x8E),
                down_mint: (0x2E, 0x6E, 0x56),
                mode_rule_sky: (0x3B, 0x65, 0x8E),
                mode_global_lavender: (0x65, 0x55, 0x99),
                mode_direct_peach: (0x94, 0x53, 0x28),
                mode_stopped_sakura: (0xA6, 0x48, 0x56),
                mode_text: (0x6B, 0x61, 0x5D),
                badge_stopped: BadgeTriad {
                    fill: (0xF9, 0xEE, 0xF0),
                    border: (0xE7, 0xC4, 0xC9),
                    ink: (0xA6, 0x48, 0x56),
                },
                badge_dual: BadgeTriad {
                    fill: (0xF2, 0xEF, 0xF9),
                    border: (0xD1, 0xC7, 0xE8),
                    ink: (0x65, 0x55, 0x99),
                },
                badge_tun: BadgeTriad {
                    fill: (0xEC, 0xF5, 0xF0),
                    border: (0xBD, 0xD9, 0xCB),
                    ink: (0x2E, 0x6E, 0x56),
                },
                badge_sys_proxy: BadgeTriad {
                    fill: (0xEE, 0xF4, 0xFA),
                    border: (0xC3, 0xD7, 0xE8),
                    ink: (0x3B, 0x65, 0x8E),
                },
                badge_idle: BadgeTriad {
                    fill: (0xF1, 0xEC, 0xE4),
                    border: (0xD8, 0xCF, 0xC2),
                    ink: (0x64, 0x5B, 0x56),
                },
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

const fn resolve_pill_status_badge(
    core_running: bool,
    sys_proxy: bool,
    tun: bool,
    mode: OutboundMode,
    is_zh: bool,
    colors: &MacaronPillColors,
) -> PillProxyBadge {
    let (kind, status_text, triad) = if !core_running {
        (
            PillProxyKind::Stopped,
            if is_zh { "已停止" } else { "OFF" },
            colors.badge_stopped,
        )
    } else if sys_proxy && tun {
        (
            PillProxyKind::Dual,
            if is_zh { "双开" } else { "DUAL" },
            colors.badge_dual,
        )
    } else if tun {
        (PillProxyKind::Tun, "TUN", colors.badge_tun)
    } else if sys_proxy {
        (
            PillProxyKind::SysProxy,
            if is_zh { "系统代理" } else { "SYS" },
            colors.badge_sys_proxy,
        )
    } else {
        (
            PillProxyKind::Idle,
            if is_zh { "未代理" } else { "IDLE" },
            colors.badge_idle,
        )
    };

    let mode_text = match mode {
        OutboundMode::Rule => {
            if is_zh {
                "规则"
            } else {
                "Rule"
            }
        }
        OutboundMode::Global => {
            if is_zh {
                "全局"
            } else {
                "Global"
            }
        }
        OutboundMode::Direct => {
            if is_zh {
                "直连"
            } else {
                "Direct"
            }
        }
    };

    PillProxyBadge {
        kind,
        status_text,
        badge_fill: triad.fill,
        badge_border: triad.border,
        badge_ink: triad.ink,
        mode_dot: colors.mode_dot_rgb(core_running, mode),
        mode_text,
        mode_ink: colors.mode_text,
    }
}

fn build_update_prefs_cmd(cfg: &AppConfig) -> CoreCommand {
    crate::views::prefs_command_from_config(cfg)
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CapsuleSnapView {
    core_running: bool,
    sys_proxy: bool,
    tun: bool,
    mode: OutboundMode,
    language: AppLanguage,
    spin_floating_icon: bool,
    disable_animations: bool,
    up_bps: u64,
    down_bps: u64,
}

#[cfg(any(windows, test))]
impl CapsuleSnapView {
    fn capture(snap: &UiSnapshot) -> Self {
        Self {
            core_running: snap.core_running,
            sys_proxy: snap.app_config.sys_proxy.enable,
            tun: snap.effective_tun_active(),
            mode: snap.mihomo_config.mode,
            language: snap.app_config.language,
            spin_floating_icon: snap.app_config.spin_floating_icon,
            disable_animations: snap.app_config.disable_animations,
            up_bps: snap.traffic_current.up,
            down_bps: snap.traffic_current.down,
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct CapsuleRenderKey {
    is_dark: bool,
    core_running: bool,
    sys_proxy: bool,
    tun: bool,
    mode: OutboundMode,
    language: AppLanguage,
    up_text: String,
    down_text: String,
    angle_step: u16,
}

#[cfg(any(windows, test))]
impl CapsuleRenderKey {
    #[cfg(test)]
    fn from_state(snap: &UiSnapshot, is_dark: bool, rotation_rad: f32) -> Self {
        Self::from_view(CapsuleSnapView::capture(snap), is_dark, rotation_rad)
    }

    fn from_view(view: CapsuleSnapView, is_dark: bool, rotation_rad: f32) -> Self {
        let norm = rotation_rad.rem_euclid(TAU) / TAU;
        let angle_step = ((norm * 720.0).round() as u16) % 720;
        Self {
            is_dark,
            core_running: view.core_running,
            sys_proxy: view.sys_proxy,
            tun: view.tun,
            mode: view.mode,
            language: view.language,
            up_text: cp_types::format_speed(view.up_bps),
            down_text: cp_types::format_speed(view.down_bps),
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
#[cfg(any(windows, target_os = "macos"))]
pub fn show_floating_pill(
    _ctx: &Context,
    _snap: &UiSnapshot,
    _palette: &ThemePalette,
    _i18n: I18n,
    _cmd_tx: &UnboundedSender<CoreCommand>,
) -> FloatingPillAction {
    FloatingPillAction::default()
}

#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Debug, Clone, Copy)]
struct EguiPillSpinState {
    angle_rad: f32,
    last_time: f64,
}

#[cfg(not(any(windows, target_os = "macos")))]
fn rgb_color32(rgb: (u8, u8, u8), alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(rgb.0, rgb.1, rgb.2, alpha)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn rotate_local_pt(center: Pos2, lx: f32, ly: f32, cos_a: f32, sin_a: f32) -> Pos2 {
    pos2(
        center.x + lx * cos_a - ly * sin_a,
        center.y + lx * sin_a + ly * cos_a,
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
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
    let init_flag_id = Id::new("cp_macaron_pill_pos_initialized");
    let first_open = ctx.data_mut(|d| {
        let seen = d.get_temp::<bool>(init_flag_id).unwrap_or(false);
        d.insert_temp(init_flag_id, true);
        !seen
    });
    let mut builder = ViewportBuilder::default()
        .with_title(FLOATING_PILL_WINDOW_TITLE)
        .with_inner_size([PILL_WIDTH, PILL_HEIGHT])
        .with_min_inner_size([PILL_WIDTH, PILL_HEIGHT])
        .with_max_inner_size([PILL_WIDTH, PILL_HEIGHT])
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_taskbar(false)
        .with_window_level(WindowLevel::AlwaysOnTop);
    if first_open {
        builder = builder.with_position([1200.0, 72.0]);
    }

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
            // Unlock & re-apply fixed logical dimensions on DPI changes (e.g. moving between
            // 1080p and 4K/Retina displays) so physical Min/MaxInnerSize never clamps the pill.
            let dpi_bits = vp_ctx.pixels_per_point().to_bits();
            let dpi_id = Id::new("cp_macaron_pill_last_dpi_bits");
            let prev_dpi_bits = vp_ctx.data_mut(|d| {
                let prev = d.get_temp::<u32>(dpi_id).unwrap_or(0);
                d.insert_temp(dpi_id, dpi_bits);
                prev
            });
            if prev_dpi_bits != 0 && prev_dpi_bits != dpi_bits {
                let target = vec2(PILL_WIDTH, PILL_HEIGHT);
                vp_ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(64.0, 24.0)));
                vp_ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(vec2(1024.0, 256.0)));
                vp_ctx.send_viewport_cmd(ViewportCommand::InnerSize(target));
                vp_ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(target));
                vp_ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(target));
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

#[cfg(not(any(windows, target_os = "macos")))]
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

    if is_standalone_viewport && resp.drag_started_by(egui::PointerButton::Primary) {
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

    // 2. Zone 1 (0..48): Left circular mascot medallion + rotating dashed orbital ring + rotated cat emblem
    let med_center = pos2(rect.left() + MEDALLION_CX, rect.top() + MEDALLION_CY);
    painter.circle_filled(
        med_center,
        MEDALLION_RADIUS,
        rgb_color32(colors.medallion_bg, 255),
    );

    let orbital_col = rgb_color32(colors.orbital_ring, 235);
    let n_dashes = 14usize;
    let sector = TAU / (n_dashes as f32);
    let dash_span = sector * 0.54;
    let r_ring = MEDALLION_RING_RADIUS;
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

    // Style A: Soft Taro cat ears + dome, vanilla cream band, mint bottom shell, dot eyes, lightning bolt
    let left_ear = vec![
        rotate_local_pt(med_center, -6.2, -0.5, cos_a, sin_a),
        rotate_local_pt(med_center, -5.8, -6.6, cos_a, sin_a),
        rotate_local_pt(med_center, -1.0, -3.3, cos_a, sin_a),
    ];
    let right_ear = vec![
        rotate_local_pt(med_center, 6.2, -0.5, cos_a, sin_a),
        rotate_local_pt(med_center, 5.8, -6.6, cos_a, sin_a),
        rotate_local_pt(med_center, 1.0, -3.3, cos_a, sin_a),
    ];
    painter.add(Shape::convex_polygon(left_ear, cat_col, Stroke::NONE));
    painter.add(Shape::convex_polygon(right_ear, cat_col, Stroke::NONE));

    let ear_inner_col = rgb_color32(colors.cat_ear_inner, 255);
    let inner_l = vec![
        rotate_local_pt(med_center, -5.0, -1.5, cos_a, sin_a),
        rotate_local_pt(med_center, -4.8, -5.1, cos_a, sin_a),
        rotate_local_pt(med_center, -2.2, -3.2, cos_a, sin_a),
    ];
    let inner_r = vec![
        rotate_local_pt(med_center, 5.0, -1.5, cos_a, sin_a),
        rotate_local_pt(med_center, 4.8, -5.1, cos_a, sin_a),
        rotate_local_pt(med_center, 2.2, -3.2, cos_a, sin_a),
    ];
    painter.add(Shape::convex_polygon(inner_l, ear_inner_col, Stroke::NONE));
    painter.add(Shape::convex_polygon(inner_r, ear_inner_col, Stroke::NONE));

    // Mint bottom shell
    let mut bot_pts = Vec::with_capacity(16);
    for i in 0..16 {
        let th = (i as f32) * TAU / 16.0;
        bot_pts.push(rotate_local_pt(
            med_center,
            6.1 * th.cos(),
            4.0 + 3.0 * th.sin(),
            cos_a,
            sin_a,
        ));
    }
    painter.add(Shape::convex_polygon(
        bot_pts,
        rgb_color32(colors.cat_bottom_mint, 255),
        Stroke::NONE,
    ));

    // Vanilla cream filling strip
    let cream_pts = vec![
        rotate_local_pt(med_center, -6.2, 1.2, cos_a, sin_a),
        rotate_local_pt(med_center, 6.2, 1.2, cos_a, sin_a),
        rotate_local_pt(med_center, 6.2, 3.6, cos_a, sin_a),
        rotate_local_pt(med_center, -6.2, 3.6, cos_a, sin_a),
    ];
    painter.add(Shape::convex_polygon(
        cream_pts,
        rgb_color32(colors.cat_cream, 255),
        Stroke::NONE,
    ));

    // Top Taro macaron dome
    let mut top_pts = Vec::with_capacity(18);
    for i in 0..18 {
        let th = (i as f32) * TAU / 18.0;
        top_pts.push(rotate_local_pt(
            med_center,
            6.6 * th.cos(),
            -0.6 + 3.8 * th.sin(),
            cos_a,
            sin_a,
        ));
    }
    painter.add(Shape::convex_polygon(top_pts, cat_col, Stroke::NONE));

    // Espresso dot eyes
    let eye_col = rgb_color32(colors.cat_eye, 255);
    painter.circle_filled(
        rotate_local_pt(med_center, -2.5, -0.5, cos_a, sin_a),
        1.05,
        eye_col,
    );
    painter.circle_filled(
        rotate_local_pt(med_center, 2.5, -0.5, cos_a, sin_a),
        1.05,
        eye_col,
    );

    // Signature mint routing lightning bolt
    let bolt_col = rgb_color32(colors.cat_bolt, 255);
    let bolt_top = vec![
        rotate_local_pt(med_center, 1.2, -0.4, cos_a, sin_a),
        rotate_local_pt(med_center, -2.0, 2.7, cos_a, sin_a),
        rotate_local_pt(med_center, 0.4, 2.7, cos_a, sin_a),
    ];
    let bolt_bot = vec![
        rotate_local_pt(med_center, 2.0, 2.2, cos_a, sin_a),
        rotate_local_pt(med_center, -0.4, 2.2, cos_a, sin_a),
        rotate_local_pt(med_center, -1.2, 5.6, cos_a, sin_a),
    ];
    painter.add(Shape::convex_polygon(bolt_top, bolt_col, Stroke::NONE));
    painter.add(Shape::convex_polygon(bolt_bot, bolt_col, Stroke::NONE));

    // 3. Zone 2 (49..118): Dual speeds (upload Sky top, download Mint bottom) with crisp vector arrows
    let up_col = rgb_color32(colors.up_sky, 255);
    let down_col = rgb_color32(colors.down_mint, 255);
    let arrow_x = rect.left() + SPEED_ARROW_X;
    let up_y = rect.top() + SPEED_UP_Y;
    let down_y = rect.top() + SPEED_DOWN_Y;

    let draw_vec_arrow = |cx: f32, cy: f32, pointing_down: bool, col: Color32| {
        let half_h = 3.5_f32;
        let wing = 2.3_f32;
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

    let speed_font = FontId::monospace(10.5);
    let text_x = rect.left() + SPEED_TEXT_LEFT;
    let speed_clip = Rect::from_min_max(
        pos2(text_x, rect.top()),
        pos2(rect.left() + BADGE_LEFT - 2.0, rect.bottom()),
    );
    let speed_painter = painter.with_clip_rect(speed_clip);
    speed_painter.text(
        pos2(text_x, up_y),
        Align2::LEFT_CENTER,
        format_speed(snap.traffic_current.up),
        speed_font.clone(),
        up_col,
    );
    speed_painter.text(
        pos2(text_x, down_y),
        Align2::LEFT_CENTER,
        format_speed(snap.traffic_current.down),
        speed_font,
        down_col,
    );

    // 4. Zone 3 (120..188): Two-row proxy status badge capsule + outbound mode row
    let zh = i18n.is_zh();
    let badge = resolve_pill_status_badge(
        snap.core_running,
        snap.app_config.sys_proxy.enable,
        snap.effective_tun_active(),
        snap.mihomo_config.mode,
        zh,
        &colors,
    );

    let badge_rect = Rect::from_min_max(
        pos2(rect.left() + BADGE_LEFT, rect.top() + BADGE_TOP),
        pos2(rect.left() + BADGE_RIGHT, rect.top() + BADGE_BOTTOM),
    );
    painter.rect(
        badge_rect,
        CornerRadius::same(BADGE_RADIUS.round() as u8),
        rgb_color32(badge.badge_fill, 255),
        Stroke::new(BADGE_BORDER_W, rgb_color32(badge.badge_border, 255)),
        StrokeKind::Inside,
    );
    painter.text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        badge.status_text,
        FontId::proportional(10.0),
        rgb_color32(badge.badge_ink, 255),
    );

    let dot_cx = rect.left() + if zh { MODE_DOT_X_ZH } else { MODE_DOT_X_EN };
    let mode_y = rect.top() + MODE_ROW_Y;
    painter.circle_filled(
        pos2(dot_cx, mode_y),
        MODE_DOT_RADIUS,
        rgb_color32(badge.mode_dot, 255),
    );
    painter.text(
        pos2(dot_cx + MODE_TEXT_GAP, mode_y),
        Align2::LEFT_CENTER,
        badge.mode_text,
        FontId::proportional(9.8),
        rgb_color32(badge.mode_ink, 255),
    );

    // Left-click (no drag) on the left mascot medallion (48px zone) wakes/toggles main window
    let medallion_zone = Rect::from_min_size(rect.min, vec2(MEDALLION_CLICK_ZONE_W, PILL_HEIGHT));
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
    let mode = snap.mihomo_config.mode;
    let sys_on = snap.app_config.sys_proxy.enable;
    let tun_on = snap.effective_tun_active();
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
    use cp_types::{format_speed, resolve_auto_hidpi_scale, FloatingWindowSavedState};
    use std::cell::RefCell;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow, SelectObject,
        SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
        DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
        FF_DONTCARE, FW_BOLD, FW_MEDIUM, FW_SEMIBOLD, HBITMAP, HDC, HFONT, HGDIOBJ, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, OUT_TT_PRECIS, RGBQUAD, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, SetThreadDpiAwarenessContext,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, EndMenu, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowRect,
        KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW,
        SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW,
        TrackPopupMenu, TranslateMessage, UpdateLayeredWindow, CS_DBLCLKS, GWLP_USERDATA,
        HTCAPTION, IDC_ARROW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN,
        SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WM_APP, WM_CANCELMODE, WM_DESTROY,
        WM_DISPLAYCHANGE, WM_DPICHANGED, WM_EXITSIZEMOVE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const LOGICAL_CAPSULE_W: f32 = PILL_WIDTH;
    const LOGICAL_CAPSULE_H: f32 = PILL_HEIGHT;
    const TIMER_ID_ANIM: usize = 1;
    const ANIM_INTERVAL_MS: u32 = 66;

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
        language: AppLanguage,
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

    /// Queries the live target HiDPI scale and work-area rectangle for the floating capsule,
    /// combining Per-Monitor V2 DPI (`GetDpiForWindow` / `GetDpiForMonitor`) with automatic
    /// monitor resolution detection (1080p / 2K / 4K auto-HiDPI even when OS scale is 100%).
    /// When `suggested_rect` is provided (from `WM_DPICHANGED`), resolves the TARGET monitor via
    /// `MonitorFromRect` instead of the stale pre-move source monitor.
    unsafe fn query_capsule_display_metrics(
        hwnd: Option<HWND>,
        explicit_dpi: Option<u32>,
        suggested_rect: Option<RECT>,
    ) -> (f32, RECT) {
        let mut work_rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work_rect as *mut RECT).cast(), 0);

        let primary_mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let active_mon = suggested_rect
            .map(|sr| MonitorFromRect(&sr, MONITOR_DEFAULTTONEAREST))
            .filter(|m| !m.is_null())
            .or_else(|| {
                hwnd.map(|h| MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
                    .filter(|m| !m.is_null())
            })
            .unwrap_or(primary_mon);

        let mut phys_w = GetSystemMetrics(SM_CXSCREEN).max(0) as u32;
        let mut phys_h = GetSystemMetrics(SM_CYSCREEN).max(0) as u32;

        if !active_mon.is_null() {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                rcMonitor: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                rcWork: work_rect,
                dwFlags: 0,
            };
            if GetMonitorInfoW(active_mon, &mut mi) != 0 {
                work_rect = mi.rcWork;
                let mw = (mi.rcMonitor.right - mi.rcMonitor.left).max(0) as u32;
                let mh = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(0) as u32;
                if mw > 0 && mh > 0 {
                    phys_w = mw;
                    phys_h = mh;
                }
            }
        }

        let mut dpi = explicit_dpi.filter(|&d| d > 0).unwrap_or(0);
        if dpi == 0 {
            if let Some(h) = hwnd {
                let d = GetDpiForWindow(h);
                if d > 0 {
                    dpi = d;
                }
            }
        }
        if dpi == 0 && !active_mon.is_null() {
            let mut dx: u32 = 0;
            let mut dy: u32 = 0;
            if GetDpiForMonitor(active_mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
                dpi = dx;
            }
        }
        if dpi == 0 {
            let d = GetDpiForSystem();
            dpi = if d > 0 { d } else { 96 };
        }

        let os_scale = (dpi as f32 / 96.0).clamp(1.0, 4.0);
        let target_scale = resolve_auto_hidpi_scale(phys_w, phys_h, os_scale);
        (target_scale, work_rect)
    }

    fn clamp_rect_to_work_area(x: i32, y: i32, w: i32, h: i32, work: RECT) -> (i32, i32) {
        let min_x = work.left;
        let min_y = work.top;
        let max_x = (work.right - w).max(min_x);
        let max_y = (work.bottom - h).max(min_y);
        (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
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
        badge: PillProxyBadge,
        cx: f32,
        cy: f32,
        hw: f32,
        hh: f32,
        radius: f32,
        border_t: f32,
        med_cx: f32,
        med_cy: f32,
        med_r: f32,
        badge_cx: f32,
        badge_cy: f32,
        badge_hw: f32,
        badge_hh: f32,
        badge_r: f32,
        badge_border_t: f32,
        dot_cx: f32,
        dot_cy: f32,
        dot_r: f32,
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

        // Zone 1: Left circular mascot medallion + rotating dashed orbital ring + rotated cat emblem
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
                if (12.2..=16.6).contains(&r_local) {
                    let d_ring = dashed_ring_sdf(lx, ly, MEDALLION_RING_RADIUS, 0.62) * p.scale;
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

                // Style A: Soft Taro cat ears + dome, vanilla cream band, mint bottom shell, dot eyes, lightning bolt
                if r_local < 11.8 {
                    let d_bot = ellipse_sdf(lx, ly - 3.9, 6.2, 3.1) * p.scale;
                    let bot_cov = (0.5 - d_bot).clamp(0.0, 1.0) * med_cov;
                    if bot_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            p.colors.cat_bottom_mint.0,
                            p.colors.cat_bottom_mint.1,
                            p.colors.cat_bottom_mint.2,
                            (255.0 * bot_cov).round() as u8,
                        );
                    }

                    let d_cream = rounded_box_sdf(lx, ly, 0.0, 2.2, 6.3, 1.35, 1.1) * p.scale;
                    let cream_cov = (0.5 - d_cream).clamp(0.0, 1.0) * med_cov;
                    if cream_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            p.colors.cat_cream.0,
                            p.colors.cat_cream.1,
                            p.colors.cat_cream.2,
                            (255.0 * cream_cov).round() as u8,
                        );
                    }

                    let d_top = ellipse_sdf(lx, ly + 0.6, 6.6, 3.8);
                    let d_ear_l = triangle_sdf(lx, ly, -6.1, -0.5, -5.8, -6.6, -1.0, -3.3) - 0.65;
                    let d_ear_r = triangle_sdf(lx, ly, 6.1, -0.5, 5.8, -6.6, 1.0, -3.3) - 0.65;
                    let d_cat = d_top.min(d_ear_l).min(d_ear_r) * p.scale;
                    let cat_cov = (0.5 - d_cat).clamp(0.0, 1.0) * med_cov;
                    if cat_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            p.colors.cat_fill.0,
                            p.colors.cat_fill.1,
                            p.colors.cat_fill.2,
                            (255.0 * cat_cov).round() as u8,
                        );

                        let d_in_l = (triangle_sdf(lx, ly, -5.0, -1.5, -4.8, -5.1, -2.2, -3.2)
                            - 0.24)
                            * p.scale;
                        let d_in_r = (triangle_sdf(lx, ly, 5.0, -1.5, 4.8, -5.1, 2.2, -3.2) - 0.24)
                            * p.scale;
                        let in_cov = (0.5 - d_in_l.min(d_in_r)).clamp(0.0, 1.0) * cat_cov;
                        if in_cov > 0.0 {
                            pixel = blend_over_premul(
                                pixel,
                                p.colors.cat_ear_inner.0,
                                p.colors.cat_ear_inner.1,
                                p.colors.cat_ear_inner.2,
                                (245.0 * in_cov).round() as u8,
                            );
                        }

                        // Minimal espresso dot eyes
                        let d_eye_l = ((lx + 2.5).hypot(ly + 0.5) - 1.0) * p.scale;
                        let d_eye_r = ((lx - 2.5).hypot(ly + 0.5) - 1.0) * p.scale;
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
                    }

                    // Center routing lightning spark across cream wave
                    let d_bolt_top = triangle_sdf(lx, ly, 1.2, -0.4, -2.0, 2.7, 0.4, 2.7);
                    let d_bolt_bot = triangle_sdf(lx, ly, 2.0, 2.2, -0.4, 2.2, -1.2, 5.6);
                    let d_bolt = d_bolt_top.min(d_bolt_bot) * p.scale;
                    let bolt_cov = (0.5 - d_bolt).clamp(0.0, 1.0) * med_cov;
                    if bolt_cov > 0.0 {
                        pixel = blend_over_premul(
                            pixel,
                            p.colors.cat_bolt.0,
                            p.colors.cat_bolt.1,
                            p.colors.cat_bolt.2,
                            (255.0 * bolt_cov).round() as u8,
                        );
                    }
                }
            }
        }

        // Zone 3 (top): Right-top rounded proxy status badge capsule (pastel fill + 1px hairline border)
        if px >= p.badge_cx - p.badge_hw - 1.5 && py <= p.badge_cy + p.badge_hh + 1.5 {
            let d_badge = rounded_box_sdf(
                px, py, p.badge_cx, p.badge_cy, p.badge_hw, p.badge_hh, p.badge_r,
            );
            let badge_cov = (0.5 - d_badge).clamp(0.0, 1.0) * outer_cov;
            if badge_cov > 0.0 {
                pixel = blend_over_premul(
                    pixel,
                    p.badge.badge_fill.0,
                    p.badge.badge_fill.1,
                    p.badge.badge_fill.2,
                    (255.0 * badge_cov).round() as u8,
                );
                let b_border_cov = (0.5 + d_badge + p.badge_border_t).clamp(0.0, 1.0) * badge_cov;
                if b_border_cov > 0.0 {
                    pixel = blend_over_premul(
                        pixel,
                        p.badge.badge_border.0,
                        p.badge.badge_border.1,
                        p.badge.badge_border.2,
                        (255.0 * b_border_cov).round() as u8,
                    );
                }
            }
        }

        // Zone 3 (bottom): Outbound mode semantic indicator dot (radius 2.6px)
        let d_dot = (px - p.dot_cx).hypot(py - p.dot_cy) - p.dot_r;
        if d_dot < 1.0 {
            let dot_cov = (0.5 - d_dot).clamp(0.0, 1.0) * outer_cov;
            if dot_cov > 0.0 {
                pixel = blend_over_premul(
                    pixel,
                    p.badge.mode_dot.0,
                    p.badge.mode_dot.1,
                    p.badge.mode_dot.2,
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
        font_badge: HFONT,
        font_mode: HFONT,
        phys_w: i32,
        phys_h: i32,
        scale: f32,
        canvas: Vec<u32>,
    }

    impl GdiCapsuleSurface {
        unsafe fn create(scale: f32) -> anyhow::Result<Self> {
            let phys_w = (LOGICAL_CAPSULE_W * scale).round().max(148.0) as i32;
            let phys_h = (LOGICAL_CAPSULE_H * scale).round().max(36.0) as i32;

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

            let font_speed_up = make_font(11.0, FW_SEMIBOLD, "Consolas");
            let font_speed_down = make_font(11.0, FW_BOLD, "Consolas");
            let font_badge = make_font(10.0, FW_SEMIBOLD, "Microsoft YaHei UI");
            let font_mode = make_font(9.8, FW_MEDIUM, "Microsoft YaHei UI");

            let pixel_len = (phys_w * phys_h) as usize;
            Ok(Self {
                mem_dc,
                dib,
                prev_bmp,
                bits_ptr: raw_bits as *mut u32,
                font_speed_up,
                font_speed_down,
                font_badge,
                font_mode,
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
            view: CapsuleSnapView,
            is_dark: bool,
            rotation_rad: f32,
        ) {
            let w = self.phys_w;
            let h = self.phys_h;
            let wf = w as f32;
            let hf = h as f32;
            let s = self.scale;

            let colors = MacaronPillColors::for_dark(is_dark);
            let is_zh = I18n::new(view.language).is_zh();
            let badge = resolve_pill_status_badge(
                view.core_running,
                view.sys_proxy,
                view.tun,
                view.mode,
                is_zh,
                &colors,
            );
            let dot_cx_logical = if is_zh { MODE_DOT_X_ZH } else { MODE_DOT_X_EN };

            let margin = 1.0 * s;
            let hh = hf * 0.5 - margin;
            let badge_cx = ((BADGE_LEFT + BADGE_RIGHT) * 0.5) * s;
            let badge_cy = ((BADGE_TOP + BADGE_BOTTOM) * 0.5) * s;
            let badge_hw = ((BADGE_RIGHT - BADGE_LEFT) * 0.5) * s;
            let badge_hh = ((BADGE_BOTTOM - BADGE_TOP) * 0.5) * s;
            let params = CapsuleSampleParams {
                colors,
                badge,
                cx: wf * 0.5,
                cy: hf * 0.5,
                hw: wf * 0.5 - margin,
                hh,
                radius: hh,
                border_t: 1.35 * s,
                med_cx: MEDALLION_CX * s,
                med_cy: MEDALLION_CY * s,
                med_r: MEDALLION_RADIUS * s,
                badge_cx,
                badge_cy,
                badge_hw,
                badge_hh,
                badge_r: BADGE_RADIUS * s,
                badge_border_t: BADGE_BORDER_W * s,
                dot_cx: dot_cx_logical * s,
                dot_cy: MODE_ROW_Y * s,
                dot_r: MODE_DOT_RADIUS * s,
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
            // Flat-fill optimization strictly stays inside middle speed zone (between medallion and right badge)
            // so left medallion, right rounded proxy status badge, and mode dot always receive 2x2 supersampling.
            let flat_x_min = ((MEDALLION_CX + MEDALLION_RADIUS + 2.5) * s).ceil() as i32;
            let flat_x_max = ((BADGE_LEFT - 2.0) * s).floor() as i32;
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
                    // 2x2 supersampling for razor-sharp outer pill, orbital ring, rotated cat, status badge & mode dot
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
                let wing_w = 2.3 * s;
                let wing_h = 2.3 * s;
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

            draw_arrow(
                &mut self.canvas,
                SPEED_ARROW_X * s,
                SPEED_UP_Y * s,
                false,
                colors.up_sky,
            );
            draw_arrow(
                &mut self.canvas,
                SPEED_ARROW_X * s,
                SPEED_DOWN_Y * s,
                true,
                colors.down_mint,
            );

            let up_str = format_speed(view.up_bps);
            let down_str = format_speed(view.down_bps);

            let text_left = (SPEED_TEXT_LEFT * s).round() as i32;
            let text_right = (SPEED_TEXT_RIGHT * s).round() as i32;
            let up_rc = RECT {
                left: text_left,
                top: (7.5 * s).round() as i32,
                right: text_right,
                bottom: (24.5 * s).round() as i32,
            };
            let down_rc = RECT {
                left: text_left,
                top: (23.5 * s).round() as i32,
                right: text_right,
                bottom: (40.5 * s).round() as i32,
            };

            self.composite_gdi_text(self.font_speed_up, &up_str, up_rc, DT_LEFT, colors.up_sky);
            self.composite_gdi_text(
                self.font_speed_down,
                &down_str,
                down_rc,
                DT_LEFT,
                colors.down_mint,
            );

            // Right-top status badge label (centered inside rounded badge capsule)
            let badge_rc = RECT {
                left: ((BADGE_LEFT + 1.5) * s).round() as i32,
                top: (BADGE_TOP * s).round() as i32,
                right: ((BADGE_RIGHT - 1.5) * s).round() as i32,
                bottom: (BADGE_BOTTOM * s).round() as i32,
            };
            self.composite_gdi_text(
                self.font_badge,
                badge.status_text,
                badge_rc,
                DT_CENTER,
                badge.badge_ink,
            );

            // Right-bottom outbound mode label next to semantic dot
            let mode_rc = RECT {
                left: ((dot_cx_logical + MODE_TEXT_GAP) * s).round() as i32,
                top: (28.5 * s).round() as i32,
                right: (MODE_TEXT_RIGHT * s).round() as i32,
                bottom: (42.5 * s).round() as i32,
            };
            self.composite_gdi_text(
                self.font_mode,
                badge.mode_text,
                mode_rc,
                DT_LEFT,
                badge.mode_ink,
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
                for font in [
                    self.font_speed_up,
                    self.font_speed_down,
                    self.font_badge,
                    self.font_mode,
                ] {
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

        unsafe fn paint_if_dirty(&mut self, hwnd: HWND, view: CapsuleSnapView, is_dark: bool) {
            let next_key = CapsuleRenderKey::from_view(view, is_dark, self.rotation_rad);
            if self.last_render_key.as_ref() != Some(&next_key) {
                self.surface
                    .render_and_present(hwnd, view, is_dark, self.rotation_rad);
                self.last_render_key = Some(next_key);
            }
        }

        unsafe fn reconcile_dpi_and_display(
            &mut self,
            hwnd: HWND,
            explicit_dpi: Option<u32>,
            suggested_rect: Option<RECT>,
        ) {
            let (target_scale, work_rect) =
                query_capsule_display_metrics(Some(hwnd), explicit_dpi, suggested_rect);
            let scale_changed = (target_scale - self.surface.scale).abs() >= 0.02;

            if scale_changed {
                if let Ok(new_surface) = GdiCapsuleSurface::create(target_scale) {
                    let new_w = new_surface.phys_w;
                    let new_h = new_surface.phys_h;
                    self.surface = new_surface;
                    self.last_render_key = None;

                    let (next_x, next_y) = if let Some(sr) = suggested_rect {
                        // Clamp against the TARGET monitor resolved via `MonitorFromRect` so
                        // cross-monitor `WM_DPICHANGED` drags never bounce back to the source monitor.
                        clamp_rect_to_work_area(sr.left, sr.top, new_w, new_h, work_rect)
                    } else {
                        let mut cur_rc = RECT {
                            left: 0,
                            top: 0,
                            right: 0,
                            bottom: 0,
                        };
                        let (raw_x, raw_y) = if GetWindowRect(hwnd, &mut cur_rc) != 0 {
                            (cur_rc.left, cur_rc.top)
                        } else {
                            resolve_initial_position(&self.saved_state, new_w, new_h, target_scale)
                        };
                        clamp_rect_to_work_area(raw_x, raw_y, new_w, new_h, work_rect)
                    };
                    let _ = SetWindowPos(
                        hwnd,
                        null_mut(),
                        next_x,
                        next_y,
                        new_w,
                        new_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    if self.is_shown || self.want_visible.load(Ordering::Acquire) {
                        let view = CapsuleSnapView::capture(&self.snapshot.read());
                        let is_dark = self.want_dark.load(Ordering::Acquire);
                        self.paint_if_dirty(hwnd, view, is_dark);
                    }
                    if suggested_rect.is_none() {
                        self.persist_current_rect(hwnd);
                    }
                }
                return;
            }

            // Skip work-area clamping during active cross-monitor `WM_DPICHANGED` drags; clamp on
            // `WM_EXITSIZEMOVE`, `WM_DISPLAYCHANGE`, and show transitions.
            if suggested_rect.is_some() {
                return;
            }

            // Even when DPI scale is unchanged (e.g. resolution drop or monitor unplug), keep the
            // capsule visible inside the live work area.
            let mut cur_rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut cur_rc) != 0 {
                let (clamped_x, clamped_y) = clamp_rect_to_work_area(
                    cur_rc.left,
                    cur_rc.top,
                    self.surface.phys_w,
                    self.surface.phys_h,
                    work_rect,
                );
                if clamped_x != cur_rc.left || clamped_y != cur_rc.top {
                    let _ = SetWindowPos(
                        hwnd,
                        null_mut(),
                        clamped_x,
                        clamped_y,
                        self.surface.phys_w,
                        self.surface.phys_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    self.persist_current_rect(hwnd);
                }
            }
        }

        unsafe fn sync_visibility_and_paint(&mut self, hwnd: HWND) {
            let should_show = self.want_visible.load(Ordering::Acquire);
            let is_dark = self.want_dark.load(Ordering::Acquire);

            if should_show {
                if !self.is_shown {
                    self.reconcile_dpi_and_display(hwnd, None, None);
                }
                let view = CapsuleSnapView::capture(&self.snapshot.read());
                let omega = compute_mascot_angular_velocity(
                    view.up_bps,
                    view.down_bps,
                    view.spin_floating_icon,
                    view.disable_animations,
                );
                self.paint_if_dirty(hwnd, view, is_dark);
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
            let view = CapsuleSnapView::capture(&self.snapshot.read());
            let omega = compute_mascot_angular_velocity(
                view.up_bps,
                view.down_bps,
                view.spin_floating_icon,
                view.disable_animations,
            );
            let now = Instant::now();
            if omega > 0.0 {
                let dt = now
                    .saturating_duration_since(self.last_anim_tick)
                    .as_secs_f32()
                    .clamp(0.0, 0.25);
                self.last_anim_tick = now;
                self.rotation_rad = (self.rotation_rad + omega * dt).rem_euclid(TAU);
                self.paint_if_dirty(hwnd, view, is_dark);
            } else {
                self.last_anim_tick = now;
                // Stop timer immediately at rest (0 Hz), painting once if speed just dropped to 0
                self.ensure_anim_timer(hwnd, false);
                self.paint_if_dirty(hwnd, view, is_dark);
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
                let click_tol = (6.0 * ctx.surface.scale).round().max(6.0) as i32;
                let is_dbl = ctx.last_body_click_at.is_some_and(|prev_at| {
                    prev_at.elapsed() <= Duration::from_millis(400)
                        && (cursor_pt.x - ctx.last_body_click_pt.x).abs() <= click_tol
                        && (cursor_pt.y - ctx.last_body_click_pt.y).abs() <= click_tol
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
                s.effective_tun_active(),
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
                        ctx.reconcile_dpi_and_display(hwnd, None, None);
                        ctx.persist_current_rect(hwnd);
                    }
                    return 0;
                }
                WM_DPICHANGED => {
                    let new_dpi = (wparam & 0xFFFF) as u32;
                    let suggested = if lparam != 0 {
                        Some(*(lparam as *const RECT))
                    } else {
                        None
                    };
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.reconcile_dpi_and_display(hwnd, Some(new_dpi), suggested);
                    }
                    return 0;
                }
                WM_DISPLAYCHANGE => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.reconcile_dpi_and_display(hwnd, None, None);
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
                tun: s.effective_tun_active(),
                core_running: s.core_running,
                mode: s.mihomo_config.mode,
                language: s.app_config.language,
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
                    // Ensure this dedicated Win32 capsule thread uses Per-Monitor V2 DPI coordinates
                    // even if spawned before `winit` finishes process-wide DPI initialization.
                    unsafe {
                        let _ = SetThreadDpiAwarenessContext(
                            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                        );
                    }
                    let _ = ensure_capsule_class();
                    let (scale, _) = unsafe { query_capsule_display_metrics(None, None, None) };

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
                    let title: Vec<u16> = "Clash Macaron Capsule\0".encode_utf16().collect();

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
                            guard.reconcile_dpi_and_display(hwnd, None, None);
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

#[cfg(target_os = "macos")]
mod macos_capsule {
    use super::*;
    use crate::macos_objc::{
        appkit_to_top_left_y, autorelease_obj, class_addMethod, cls, create_overlay_panel,
        dispatch_main_async, init_view_layer, msg_send_rect0, ns_string, objc_allocateClassPair,
        objc_lookUpClass, objc_msgSend, objc_registerClassPair, panel_backing_scale,
        primary_screen_bounds_and_scale, release_obj, resolve_macos_system_dark, retain_obj,
        run_on_main_thread, sel, set_view_layer_cg_image, top_left_to_appkit_y, AutoreleasePool,
        CGWindowLevelForKey, CgCanvas, MsgSend0, MsgSend0Isize, MsgSend0Point, MsgSend0Void,
        MsgSend1Bool, MsgSend1Isize, MsgSend1Point, MsgSend1Ptr, MsgSend1PtrRetPtr,
        MsgSend1RectRetPtr, MsgSend2PointPtrRetPoint, MsgSend5Timer, NSPoint, NSRect, ObjcBool,
        TextAlign, K_CG_FLOATING_WINDOW_LEVEL_KEY, OBJC_NO, OBJC_YES,
    };
    use cp_types::{format_speed, FloatingWindowSavedState};
    use std::cell::RefCell;
    use std::ffi::{c_void, CStr};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::Path;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    static CAPSULE_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct CapsuleFrameState {
        core_running: bool,
        sys_proxy: bool,
        tun: bool,
        mode: OutboundMode,
        language: AppLanguage,
        up_bps: u64,
        down_bps: u64,
        spin_enabled: bool,
        disable_animations: bool,
    }

    impl CapsuleFrameState {
        fn from_snapshot(snap: &UiSnapshot) -> Self {
            Self {
                core_running: snap.core_running,
                sys_proxy: snap.app_config.sys_proxy.enable,
                tun: snap.effective_tun_active(),
                mode: snap.mihomo_config.mode,
                language: snap.app_config.language,
                up_bps: snap.traffic_current.up,
                down_bps: snap.traffic_current.down,
                spin_enabled: snap.app_config.spin_floating_icon,
                disable_animations: snap.app_config.disable_animations,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct MacosCapsuleRenderKey {
        is_dark: bool,
        scale_x100: u16,
        core_running: bool,
        sys_proxy: bool,
        tun: bool,
        mode: OutboundMode,
        language: AppLanguage,
        up_bps: u64,
        down_bps: u64,
        angle_step: u16,
    }

    impl MacosCapsuleRenderKey {
        fn from_frame(
            frame: CapsuleFrameState,
            is_dark: bool,
            scale_x100: u16,
            angle_rad: f32,
        ) -> Self {
            let norm = angle_rad.rem_euclid(TAU) / TAU;
            let angle_step = ((norm * 720.0).round() as u16) % 720;
            Self {
                is_dark,
                scale_x100,
                core_running: frame.core_running,
                sys_proxy: frame.sys_proxy,
                tun: frame.tun,
                mode: frame.mode,
                language: frame.language,
                up_bps: frame.up_bps,
                down_bps: frame.down_bps,
                angle_step,
            }
        }
    }

    const ANIM_INTERVAL_SECS: f64 = 0.066;

    const MENU_CMD_SHOW_MAIN: isize = 101;
    const MENU_CMD_MODE_RULE: isize = 102;
    const MENU_CMD_MODE_GLOBAL: isize = 103;
    const MENU_CMD_MODE_DIRECT: isize = 104;
    const MENU_CMD_SYS_PROXY: isize = 105;
    const MENU_CMD_TUN_MODE: isize = 106;
    const MENU_CMD_HIDE_PILL: isize = 107;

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

    fn save_capsule_position(data_dir: &Path, prev: &mut FloatingWindowSavedState, x: i32, y: i32) {
        prev.x = Some(x);
        prev.y = Some(y);
        prev.width = PILL_WIDTH.round() as u32;
        prev.height = PILL_HEIGHT.round() as u32;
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

    fn render_capsule_canvas(
        canvas_slot: &mut Option<CgCanvas>,
        frame: CapsuleFrameState,
        is_dark: bool,
        angle_rad: f32,
        scale: f64,
    ) -> Option<crate::macos_objc::CgImageOwned> {
        let c = CgCanvas::begin_frame(canvas_slot, PILL_WIDTH, PILL_HEIGHT, scale)?;
        let colors = MacaronPillColors::for_dark(is_dark);
        let is_zh = frame.language == AppLanguage::ZhCn;
        let badge = resolve_pill_status_badge(
            frame.core_running,
            frame.sys_proxy,
            frame.tun,
            frame.mode,
            is_zh,
            &colors,
        );

        let r = PILL_HEIGHT * 0.5;
        c.fill_rounded_rect(
            0.75,
            0.75,
            PILL_WIDTH - 1.5,
            PILL_HEIGHT - 1.5,
            r - 0.75,
            colors.card_bg,
            colors.card_alpha,
        );
        c.stroke_rounded_rect(
            0.75,
            0.75,
            PILL_WIDTH - 1.5,
            PILL_HEIGHT - 1.5,
            r - 0.75,
            1.35,
            colors.border,
            255,
        );

        // Zone 1: Mascot medallion + orbital ring + rotating Style A cat
        c.fill_circle(
            MEDALLION_CX,
            MEDALLION_CY,
            MEDALLION_RADIUS,
            colors.medallion_bg,
            255,
        );

        let n_dashes = 14usize;
        let sector = TAU / (n_dashes as f32);
        let dash_span = sector * 0.54;
        for idx in 0..n_dashes {
            let a0 = angle_rad + (idx as f32) * sector;
            let a1 = a0 + dash_span;
            let am = (a0 + a1) * 0.5;
            let pts = [
                (
                    MEDALLION_CX + MEDALLION_RING_RADIUS * a0.cos(),
                    MEDALLION_CY + MEDALLION_RING_RADIUS * a0.sin(),
                ),
                (
                    MEDALLION_CX + MEDALLION_RING_RADIUS * am.cos(),
                    MEDALLION_CY + MEDALLION_RING_RADIUS * am.sin(),
                ),
                (
                    MEDALLION_CX + MEDALLION_RING_RADIUS * a1.cos(),
                    MEDALLION_CY + MEDALLION_RING_RADIUS * a1.sin(),
                ),
            ];
            c.stroke_polyline(&pts, 1.25, colors.orbital_ring, 235);
        }

        let cos_a = angle_rad.cos();
        let sin_a = angle_rad.sin();
        let rot = |lx: f32, ly: f32| -> (f32, f32) {
            (
                MEDALLION_CX + lx * cos_a - ly * sin_a,
                MEDALLION_CY + lx * sin_a + ly * cos_a,
            )
        };

        c.fill_polygon(
            &[rot(-6.2, -0.5), rot(-5.8, -6.6), rot(-1.0, -3.3)],
            colors.cat_fill,
            255,
        );
        c.fill_polygon(
            &[rot(6.2, -0.5), rot(5.8, -6.6), rot(1.0, -3.3)],
            colors.cat_fill,
            255,
        );
        c.fill_polygon(
            &[rot(-5.0, -1.5), rot(-4.8, -5.1), rot(-2.2, -3.2)],
            colors.cat_ear_inner,
            255,
        );
        c.fill_polygon(
            &[rot(5.0, -1.5), rot(4.8, -5.1), rot(2.2, -3.2)],
            colors.cat_ear_inner,
            255,
        );

        let mut bot = [(0.0_f32, 0.0_f32); 16];
        for (i, pt) in bot.iter_mut().enumerate() {
            let th = (i as f32) * TAU / 16.0;
            *pt = rot(6.1 * th.cos(), 4.0 + 3.0 * th.sin());
        }
        c.fill_polygon(&bot, colors.cat_bottom_mint, 255);
        c.fill_polygon(
            &[rot(-6.2, 1.2), rot(6.2, 1.2), rot(6.2, 3.6), rot(-6.2, 3.6)],
            colors.cat_cream,
            255,
        );
        let mut top = [(0.0_f32, 0.0_f32); 18];
        for (i, pt) in top.iter_mut().enumerate() {
            let th = (i as f32) * TAU / 18.0;
            *pt = rot(6.6 * th.cos(), -0.6 + 3.8 * th.sin());
        }
        c.fill_polygon(&top, colors.cat_fill, 255);

        let el = rot(-2.5, -0.5);
        let er = rot(2.5, -0.5);
        c.fill_circle(el.0, el.1, 1.05, colors.cat_eye, 255);
        c.fill_circle(er.0, er.1, 1.05, colors.cat_eye, 255);
        c.fill_polygon(
            &[rot(1.2, -0.4), rot(-2.0, 2.7), rot(0.4, 2.7)],
            colors.cat_bolt,
            255,
        );
        c.fill_polygon(
            &[rot(2.0, 2.2), rot(-0.4, 2.2), rot(-1.2, 5.6)],
            colors.cat_bolt,
            255,
        );

        // Zone 2: Dual speeds with crisp vector triangles
        c.fill_polygon(
            &[
                (SPEED_ARROW_X, SPEED_UP_Y - 3.0),
                (SPEED_ARROW_X - 2.6, SPEED_UP_Y + 2.0),
                (SPEED_ARROW_X + 2.6, SPEED_UP_Y + 2.0),
            ],
            colors.up_sky,
            255,
        );
        c.fill_polygon(
            &[
                (SPEED_ARROW_X, SPEED_DOWN_Y + 3.0),
                (SPEED_ARROW_X - 2.6, SPEED_DOWN_Y - 2.0),
                (SPEED_ARROW_X + 2.6, SPEED_DOWN_Y - 2.0),
            ],
            colors.down_mint,
            255,
        );

        let up_text = format_speed(frame.up_bps);
        let down_text = format_speed(frame.down_bps);
        let speed_w = SPEED_TEXT_RIGHT - SPEED_TEXT_LEFT;
        c.draw_text(
            &up_text,
            SPEED_TEXT_LEFT,
            SPEED_UP_Y,
            speed_w,
            10.5,
            false,
            true,
            TextAlign::Left,
            colors.up_sky,
            255,
        );
        c.draw_text(
            &down_text,
            SPEED_TEXT_LEFT,
            SPEED_DOWN_Y,
            speed_w,
            10.5,
            false,
            true,
            TextAlign::Left,
            colors.down_mint,
            255,
        );

        // Zone 3: Status badge + outbound mode indicator
        let bw = BADGE_RIGHT - BADGE_LEFT;
        let bh = BADGE_BOTTOM - BADGE_TOP;
        c.fill_rounded_rect(
            BADGE_LEFT,
            BADGE_TOP,
            bw,
            bh,
            BADGE_RADIUS,
            badge.badge_fill,
            255,
        );
        c.stroke_rounded_rect(
            BADGE_LEFT + 0.5,
            BADGE_TOP + 0.5,
            bw - 1.0,
            bh - 1.0,
            BADGE_RADIUS - 0.5,
            BADGE_BORDER_W,
            badge.badge_border,
            255,
        );
        c.draw_text(
            badge.status_text,
            BADGE_LEFT + 2.0,
            (BADGE_TOP + BADGE_BOTTOM) * 0.5,
            bw - 4.0,
            9.5,
            true,
            false,
            TextAlign::Center,
            badge.badge_ink,
            255,
        );

        let dot_x = if is_zh { MODE_DOT_X_ZH } else { MODE_DOT_X_EN };
        c.fill_circle(dot_x, MODE_ROW_Y, MODE_DOT_RADIUS, badge.mode_dot, 255);
        let mode_x = dot_x + MODE_TEXT_GAP;
        c.draw_text(
            badge.mode_text,
            mode_x,
            MODE_ROW_Y,
            (MODE_TEXT_RIGHT - mode_x).max(20.0),
            9.5,
            false,
            false,
            TextAlign::Left,
            badge.mode_ink,
            255,
        );

        c.finish_cg_image()
    }

    struct MacosCapsuleState {
        panel: *mut c_void,
        view: *mut c_void,
        timer: *mut c_void,
        timer_target: *mut c_void,
        menu_target: *mut c_void,
        canvas: Option<CgCanvas>,
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
        saved_state: FloatingWindowSavedState,
        visible: bool,
        is_dark: bool,
        angle_rad: f32,
        last_anim_at: Instant,
        last_key: Option<MacosCapsuleRenderKey>,
        drag_start_mouse: Option<NSPoint>,
        drag_start_origin: NSPoint,
        drag_moved: bool,
    }

    impl MacosCapsuleState {
        unsafe fn ensure_panel(&mut self) {
            if !self.panel.is_null() {
                return;
            }
            let (screen_w, screen_h, _) = primary_screen_bounds_and_scale();
            let top_x = self
                .saved_state
                .x
                .map(f64::from)
                .filter(|x| (-4_000.0..=16_000.0).contains(x))
                .unwrap_or((screen_w - f64::from(PILL_WIDTH) - 36.0).max(24.0));
            let top_y = self
                .saved_state
                .y
                .map(f64::from)
                .filter(|y| (-4_000.0..=8_000.0).contains(y))
                .unwrap_or(64.0);
            let appkit_y = top_left_to_appkit_y(top_y, f64::from(PILL_HEIGHT), screen_h);

            let level = CGWindowLevelForKey(K_CG_FLOATING_WINDOW_LEVEL_KEY) as isize;
            let rect = NSRect::new(
                top_x,
                appkit_y,
                f64::from(PILL_WIDTH),
                f64::from(PILL_HEIGHT),
            );
            let panel = create_overlay_panel(rect, level);
            if panel.is_null() {
                return;
            }

            let view_cls = ensure_capsule_view_class();
            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let init_frame: MsgSend1RectRetPtr = std::mem::transmute(objc_msgSend as *const ());
            let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());

            let view = init_frame(
                alloc(view_cls, sel(c"alloc")),
                sel(c"initWithFrame:"),
                NSRect::new(0.0, 0.0, f64::from(PILL_WIDTH), f64::from(PILL_HEIGHT)),
            );
            if view.is_null() {
                release_obj(panel);
                return;
            }
            init_view_layer(view);
            set_ptr(panel, sel(c"setContentView:"), view);
            self.panel = panel;
            self.view = view;
        }

        unsafe fn stop_timer(&mut self) {
            if !self.timer.is_null() {
                let msg0_void: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
                msg0_void(self.timer, sel(c"invalidate"));
                release_obj(self.timer);
                self.timer = ptr::null_mut();
            }
        }

        unsafe fn sync_timer(&mut self, omega: f32) {
            if self.visible && omega > 0.0 {
                if self.timer.is_null() && !self.timer_target.is_null() {
                    self.last_anim_at = Instant::now();
                    let sched: MsgSend5Timer = std::mem::transmute(objc_msgSend as *const ());
                    let t = sched(
                        cls(c"NSTimer"),
                        sel(c"scheduledTimerWithTimeInterval:target:selector:userInfo:repeats:"),
                        ANIM_INTERVAL_SECS,
                        self.timer_target,
                        sel(c"tickSpin:"),
                        ptr::null_mut(),
                        OBJC_YES,
                    );
                    if !t.is_null() {
                        self.timer = retain_obj(t);
                    }
                }
            } else {
                self.stop_timer();
            }
        }

        unsafe fn redraw_if_dirty(&mut self, prefetched: Option<CapsuleFrameState>) {
            if !self.visible || self.panel.is_null() || self.view.is_null() {
                return;
            }
            let _pool = AutoreleasePool::new();
            let frame = prefetched.unwrap_or_else(|| {
                let snap = self.snapshot.read();
                CapsuleFrameState::from_snapshot(&snap)
            });
            let omega = compute_mascot_angular_velocity(
                frame.up_bps,
                frame.down_bps,
                frame.spin_enabled,
                frame.disable_animations,
            );
            let scale = panel_backing_scale(self.panel);
            let scale_x100 = (scale * 100.0).round() as u16;
            let next_key =
                MacosCapsuleRenderKey::from_frame(frame, self.is_dark, scale_x100, self.angle_rad);
            if self.last_key != Some(next_key) {
                if let Some(img) = render_capsule_canvas(
                    &mut self.canvas,
                    frame,
                    self.is_dark,
                    self.angle_rad,
                    scale,
                ) {
                    set_view_layer_cg_image(self.view, img.0, scale);
                    self.last_key = Some(next_key);
                }
            }
            self.sync_timer(omega);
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
                self.ensure_panel();
                let was_visible = self.visible;
                self.visible = true;
                if !was_visible || dark_changed {
                    self.last_key = None;
                }
                self.redraw_if_dirty(None);
                if !was_visible && !self.panel.is_null() {
                    let order_front: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
                    order_front(self.panel, sel(c"orderFrontRegardless"));
                }
            } else {
                self.visible = false;
                self.drag_start_mouse = None;
                self.drag_moved = false;
                self.stop_timer();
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
    }

    impl Drop for MacosCapsuleState {
        fn drop(&mut self) {
            let _pool = AutoreleasePool::new();
            unsafe {
                self.stop_timer();
                if !self.panel.is_null() {
                    let msg0_void: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
                    msg0_void(self.panel, sel(c"close"));
                    release_obj(self.panel);
                    self.panel = ptr::null_mut();
                }
                release_obj(self.view);
                release_obj(self.timer_target);
                release_obj(self.menu_target);
            }
        }
    }

    thread_local! {
        static ACTIVE_MACOS_CAPSULE: RefCell<Option<MacosCapsuleState>> = const { RefCell::new(None) };
    }

    extern "C" fn on_spin_tick(_self: *mut c_void, _cmd: *const c_void, _timer: *mut c_void) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            ACTIVE_MACOS_CAPSULE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        if !state.visible {
                            unsafe { state.stop_timer() };
                            return;
                        }
                        let now = Instant::now();
                        let dt = now
                            .saturating_duration_since(state.last_anim_at)
                            .as_secs_f32()
                            .clamp(0.0, 0.25);
                        state.last_anim_at = now;
                        let frame = {
                            let s = state.snapshot.read();
                            CapsuleFrameState::from_snapshot(&s)
                        };
                        let omega = compute_mascot_angular_velocity(
                            frame.up_bps,
                            frame.down_bps,
                            frame.spin_enabled,
                            frame.disable_animations,
                        );
                        if omega > 0.0 {
                            state.angle_rad = (state.angle_rad + omega * dt).rem_euclid(TAU);
                        }
                        unsafe { state.redraw_if_dirty(Some(frame)) };
                    }
                }
            });
        }));
    }

    extern "C" fn on_mouse_down(_self: *mut c_void, _cmd: *const c_void, _event: *mut c_void) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            ACTIVE_MACOS_CAPSULE.with(|slot| {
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
            ACTIVE_MACOS_CAPSULE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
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
            let click_action = ACTIVE_MACOS_CAPSULE.with(|slot| {
                let mut guard = slot.try_borrow_mut().ok()?;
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
                        if (-4_000..=16_000).contains(&top_x) && (-4_000..=8_000).contains(&top_y) {
                            save_capsule_position(
                                &state.data_dir,
                                &mut state.saved_state,
                                top_x,
                                top_y,
                            );
                        }
                    }
                    return None;
                }

                if view.is_null() || event.is_null() {
                    return None;
                }
                let (lx, ly) = unsafe {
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
                    // Convert default AppKit bottom-left NSView coords to top-left pill coords.
                    (view_pt.x as f32, PILL_HEIGHT - (view_pt.y as f32))
                };

                if (0.0..=MEDALLION_CLICK_ZONE_W).contains(&lx) {
                    Some((
                        0u8,
                        Arc::clone(&state.snapshot),
                        state.cmd_tx.clone(),
                        Arc::clone(&state.win_ctrl),
                    ))
                } else if (BADGE_LEFT..=BADGE_RIGHT).contains(&lx)
                    && (BADGE_TOP..=BADGE_BOTTOM).contains(&ly)
                {
                    Some((
                        1u8,
                        Arc::clone(&state.snapshot),
                        state.cmd_tx.clone(),
                        Arc::clone(&state.win_ctrl),
                    ))
                } else {
                    None
                }
            });

            if let Some((kind, snap, cmd_tx, win_ctrl)) = click_action {
                if kind == 0 {
                    let release_on_close = snap.read().app_config.release_window_on_close;
                    let was_visible = win_ctrl.is_visible();
                    win_ctrl.toggle_visibility(release_on_close);
                    if !was_visible {
                        let _ = cmd_tx.send(CoreCommand::RefreshAll);
                    }
                } else {
                    if !snap.read().core_running {
                        return;
                    }
                    let _ = cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                        cp_types::WidgetAction::TogglePrimaryProxy,
                    ));
                }
            }
        }));
    }

    extern "C" fn on_right_mouse_down(view: *mut c_void, _cmd: *const c_void, event: *mut c_void) {
        if view.is_null() || event.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _pool = AutoreleasePool::new();
            // Copy state and retain `menu_target` + `view`, then DROP the RefCell borrow BEFORE
            // running modal `popUpContextMenu:withEvent:forView:` so hide/sync/teardown cannot
            // fail with BorrowMutError or dangle `view`.
            let menu_ctx = ACTIVE_MACOS_CAPSULE.with(|slot| {
                let guard = slot.try_borrow().ok()?;
                let state = guard.as_ref()?;
                if state.menu_target.is_null() {
                    return None;
                }
                let win_visible = state.win_ctrl.is_visible();
                let (zh, mode, sys_proxy, tun) = {
                    let s = state.snapshot.read();
                    (
                        s.app_config.language == AppLanguage::ZhCn,
                        s.mihomo_config.mode,
                        s.app_config.sys_proxy.enable,
                        s.effective_tun_active(),
                    )
                };
                let (target, retained_view) =
                    unsafe { (retain_obj(state.menu_target), retain_obj(view)) };
                Some((win_visible, zh, mode, sys_proxy, tun, target, retained_view))
            });
            let Some((win_visible, zh, mode, sys_proxy, tun, menu_target, retained_view)) =
                menu_ctx
            else {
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
                        sel(c"firePillMenuAction:"),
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
                    MENU_CMD_SHOW_MAIN,
                    None,
                );
                sep();
                add(
                    if zh { "规则模式" } else { "Rule Mode" },
                    MENU_CMD_MODE_RULE,
                    Some(mode == OutboundMode::Rule),
                );
                add(
                    if zh { "全局模式" } else { "Global Mode" },
                    MENU_CMD_MODE_GLOBAL,
                    Some(mode == OutboundMode::Global),
                );
                add(
                    if zh { "直连模式" } else { "Direct Mode" },
                    MENU_CMD_MODE_DIRECT,
                    Some(mode == OutboundMode::Direct),
                );
                sep();
                add(
                    if zh { "系统代理" } else { "System Proxy" },
                    MENU_CMD_SYS_PROXY,
                    Some(sys_proxy),
                );
                add(
                    if zh {
                        "TUN 虚拟网卡"
                    } else {
                        "TUN Virtual NIC"
                    },
                    MENU_CMD_TUN_MODE,
                    Some(tun),
                );
                sep();
                add(
                    if zh {
                        "隐藏悬浮窗"
                    } else {
                        "Hide Floating Window"
                    },
                    MENU_CMD_HIDE_PILL,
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

    extern "C" fn on_pill_menu_action(
        _self: *mut c_void,
        _cmd: *const c_void,
        sender: *mut c_void,
    ) {
        if sender.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let tag: isize = unsafe {
                let f: MsgSend0Isize = std::mem::transmute(objc_msgSend as *const ());
                f(sender, sel(c"tag"))
            };
            let ctx = ACTIVE_MACOS_CAPSULE.with(|slot| {
                let guard = slot.try_borrow().ok()?;
                let state = guard.as_ref()?;
                Some((
                    Arc::clone(&state.snapshot),
                    state.cmd_tx.clone(),
                    Arc::clone(&state.win_ctrl),
                ))
            });
            let Some((snap, cmd_tx, win_ctrl)) = ctx else {
                return;
            };
            match tag {
                MENU_CMD_SHOW_MAIN => {
                    let release_on_close = snap.read().app_config.release_window_on_close;
                    let was_visible = win_ctrl.is_visible();
                    win_ctrl.toggle_visibility(release_on_close);
                    if !was_visible {
                        let _ = cmd_tx.send(CoreCommand::RefreshAll);
                    }
                }
                MENU_CMD_MODE_RULE => {
                    let _ = cmd_tx.send(CoreCommand::SetOutboundMode(OutboundMode::Rule));
                }
                MENU_CMD_MODE_GLOBAL => {
                    let _ = cmd_tx.send(CoreCommand::SetOutboundMode(OutboundMode::Global));
                }
                MENU_CMD_MODE_DIRECT => {
                    let _ = cmd_tx.send(CoreCommand::SetOutboundMode(OutboundMode::Direct));
                }
                MENU_CMD_SYS_PROXY => {
                    let next = !snap.read().app_config.sys_proxy.enable;
                    let _ = cmd_tx.send(CoreCommand::ToggleSystemProxy(next));
                }
                MENU_CMD_TUN_MODE => {
                    let next = !snap.read().effective_tun_active();
                    let _ = cmd_tx.send(CoreCommand::ToggleTun(next));
                }
                MENU_CMD_HIDE_PILL => {
                    let cfg = {
                        let mut w = snap.write();
                        w.app_config.show_floating_window = false;
                        w.app_config.clone()
                    };
                    let _ = cmd_tx.send(build_update_prefs_cmd(&cfg));
                    notify_floating_visibility_changed(false, cfg.app_theme);
                }
                _ => {}
            }
        }));
    }

    extern "C" fn accepts_first_mouse(
        _self: *mut c_void,
        _cmd: *const c_void,
        _event: *mut c_void,
    ) -> ObjcBool {
        OBJC_YES
    }

    unsafe fn ensure_capsule_view_class() -> *mut c_void {
        const NAME: &CStr = c"CPMacaronFloatingPillView";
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
            sel(c"rightMouseDown:"),
            on_right_mouse_down as *const () as *mut c_void,
            c"v@:@".as_ptr(),
        );
        objc_registerClassPair(new_cls);
        new_cls
    }

    unsafe fn ensure_target_class(
        name: &CStr,
        selector: &CStr,
        imp: extern "C" fn(*mut c_void, *const c_void, *mut c_void),
    ) -> *mut c_void {
        let existing = objc_lookUpClass(name.as_ptr());
        if !existing.is_null() {
            return existing;
        }
        let new_cls = objc_allocateClassPair(cls(c"NSObject"), name.as_ptr(), 0);
        if new_cls.is_null() {
            return cls(c"NSObject");
        }
        class_addMethod(
            new_cls,
            sel(selector),
            imp as *const () as *mut c_void,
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

    pub(super) struct MacosCapsuleBridge {
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
        sync_state: Arc<parking_lot::Mutex<BridgeSyncState>>,
    }

    impl MacosCapsuleBridge {
        pub(super) fn new(
            snapshot: Arc<RwLock<UiSnapshot>>,
            cmd_tx: UnboundedSender<CoreCommand>,
            data_dir: PathBuf,
            win_ctrl: Arc<dyn WindowController>,
        ) -> Self {
            CAPSULE_SHUTTING_DOWN.store(false, Ordering::Release);
            Self {
                snapshot,
                cmd_tx,
                data_dir,
                win_ctrl,
                sync_state: Arc::new(parking_lot::Mutex::new(BridgeSyncState {
                    last_visible: false,
                    sync_queued: false,
                    pending: None,
                })),
            }
        }

        pub(super) fn resolve_dark_for_mode(&self, mode: ThemeMode) -> bool {
            resolve_dark(mode)
        }

        pub(super) fn sync(&mut self, visible: bool, is_dark: bool) {
            if CAPSULE_SHUTTING_DOWN.load(Ordering::Acquire) {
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
            sync_state: Arc<parking_lot::Mutex<BridgeSyncState>>,
            always_async: bool,
        ) {
            let task = move || {
                if CAPSULE_SHUTTING_DOWN.load(Ordering::Acquire) {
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
                        vis && s.app_config.show_floating_window,
                        resolve_dark(s.app_config.app_theme),
                    )
                };
                if vis && !effective_vis {
                    let mut st = sync_state.lock();
                    if st.pending.is_none() {
                        st.last_visible = false;
                    }
                }
                let busy = ACTIVE_MACOS_CAPSULE.with(|slot| {
                    let Ok(mut guard) = slot.try_borrow_mut() else {
                        return true;
                    };
                    if CAPSULE_SHUTTING_DOWN.load(Ordering::Acquire) {
                        return false;
                    }
                    if guard.is_none() {
                        if !effective_vis {
                            return false;
                        }
                        let (timer_target, menu_target) = unsafe {
                            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
                            let init: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
                            let t_cls = ensure_target_class(
                                c"CPMacaronPillTimerTarget",
                                c"tickSpin:",
                                on_spin_tick,
                            );
                            let m_cls = ensure_target_class(
                                c"CPMacaronPillMenuTarget",
                                c"firePillMenuAction:",
                                on_pill_menu_action,
                            );
                            (
                                init(alloc(t_cls, sel(c"alloc")), sel(c"init")),
                                init(alloc(m_cls, sel(c"alloc")), sel(c"init")),
                            )
                        };
                        let saved_state = load_saved_capsule_state(&data_dir);
                        *guard = Some(MacosCapsuleState {
                            panel: ptr::null_mut(),
                            view: ptr::null_mut(),
                            timer: ptr::null_mut(),
                            timer_target,
                            menu_target,
                            canvas: None,
                            snapshot: Arc::clone(&snap_ref),
                            cmd_tx: cmd_tx.clone(),
                            data_dir: data_dir.clone(),
                            win_ctrl: Arc::clone(&win_ctrl),
                            saved_state,
                            visible: false,
                            is_dark: effective_dark,
                            angle_rad: 0.0,
                            last_anim_at: Instant::now(),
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
                if busy && !CAPSULE_SHUTTING_DOWN.load(Ordering::Acquire) {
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
                        Self::dispatch_drain(
                            snap_ref, cmd_tx, data_dir, win_ctrl, sync_state, true,
                        );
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

    pub(super) fn teardown() {
        CAPSULE_SHUTTING_DOWN.store(true, Ordering::Release);
        run_on_main_thread(|| {
            let took =
                ACTIVE_MACOS_CAPSULE.with(|slot| slot.try_borrow_mut().ok().map(|mut g| g.take()));
            if took.is_none() {
                dispatch_main_async(|| {
                    ACTIVE_MACOS_CAPSULE.with(|slot| {
                        if let Ok(mut guard) = slot.try_borrow_mut() {
                            let _ = guard.take();
                        }
                    });
                });
            }
        });
    }
}

#[cfg(windows)]
type CapsuleBridgeWeak = std::sync::Weak<parking_lot::Mutex<win32_capsule::Win32CapsuleBridge>>;

#[cfg(target_os = "macos")]
type CapsuleBridgeWeak = std::sync::Weak<parking_lot::Mutex<macos_capsule::MacosCapsuleBridge>>;

#[cfg(any(windows, target_os = "macos"))]
static ACTIVE_CAPSULE_BRIDGE: std::sync::OnceLock<parking_lot::Mutex<Option<CapsuleBridgeWeak>>> =
    std::sync::OnceLock::new();

/// Immediately notifies the active standalone floating capsule when visibility is toggled
/// from the system tray so the capsule appears or hides with zero latency even while hibernated.
pub(crate) fn notify_floating_visibility_changed(visible: bool, theme_mode: ThemeMode) {
    #[cfg(any(windows, target_os = "macos"))]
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
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (visible, theme_mode);
    }
}

/// Standalone OS floating traffic capsule controller (pure Win32 layered DIB window on Windows;
/// pure AppKit transparent NSPanel on macOS; multi-viewport `show_floating_pill` on Linux).
#[derive(Clone)]
pub struct FloatingCapsuleController {
    #[cfg(windows)]
    inner: Arc<parking_lot::Mutex<win32_capsule::Win32CapsuleBridge>>,
    #[cfg(target_os = "macos")]
    inner: Arc<parking_lot::Mutex<macos_capsule::MacosCapsuleBridge>>,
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
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::new(parking_lot::Mutex::new(
                macos_capsule::MacosCapsuleBridge::new(snapshot, cmd_tx, data_dir, win_ctrl),
            ));
            let slot = ACTIVE_CAPSULE_BRIDGE.get_or_init(|| parking_lot::Mutex::new(None));
            *slot.lock() = Some(Arc::downgrade(&inner));
            Self { inner }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (snapshot, cmd_tx, data_dir, win_ctrl);
            Self {}
        }
    }

    pub fn sync(&mut self, visible: bool, is_dark: bool) {
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.inner.lock().sync(visible, is_dark);
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (visible, is_dark);
        }
    }

    pub fn shutdown(&mut self) {
        #[cfg(target_os = "macos")]
        macos_capsule::teardown();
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
        snap.app_config.language = AppLanguage::ZhCn;
        snap.app_config.sys_proxy.enable = false;
        snap.mihomo_config.tun.enable = false;
        snap.mihomo_config.mode = OutboundMode::Rule;

        let k1 = CapsuleRenderKey::from_state(&snap, false, 0.0);
        let k2 = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_eq!(k1, k2, "identical idle state must not trigger repaint");

        let k_dark = CapsuleRenderKey::from_state(&snap, true, 0.0);
        assert_ne!(k1, k_dark, "theme switch must invalidate render key");

        snap.app_config.sys_proxy.enable = true;
        let k_sys = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_ne!(
            k1, k_sys,
            "sys_proxy state change must invalidate render key"
        );

        snap.mihomo_config.tun.enable = true;
        if cfg!(any(target_os = "macos", windows)) {
            let k_tun_unauth = CapsuleRenderKey::from_state(&snap, false, 0.0);
            assert_eq!(
                k_sys, k_tun_unauth,
                "unauthorized TUN must remain visually inactive until core is elevated"
            );
        }
        snap.metrics.is_elevated = true;
        let k_tun = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_ne!(k_sys, k_tun, "TUN state change must invalidate render key");

        snap.mihomo_config.mode = OutboundMode::Global;
        let k_mode = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_ne!(
            k_tun, k_mode,
            "outbound mode change must invalidate render key"
        );

        snap.app_config.language = AppLanguage::EnUs;
        let k_lang = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_ne!(k_mode, k_lang, "language switch must invalidate render key");

        snap.core_running = false;
        let k_stopped = CapsuleRenderKey::from_state(&snap, false, 0.0);
        assert_ne!(
            k_lang, k_stopped,
            "core_running change must invalidate render key"
        );

        snap.traffic_current = TrafficSample {
            up: 4096,
            down: 65_536,
        };
        let k_active = CapsuleRenderKey::from_state(&snap, false, 0.0);
        let k_rotated = CapsuleRenderKey::from_state(&snap, false, 0.25);
        assert_ne!(k_stopped, k_active);
        assert_ne!(k_active, k_rotated);
    }

    #[test]
    fn floating_capsule_prefs_command_preserves_all_app_config_fields() {
        let cfg = AppConfig {
            silent_start: true,
            use_window_frame: true,
            show_floating_window: false,
            spin_floating_icon: false,
            show_desktop_widget: true,
            desktop_widget_size: cp_types::DesktopWidgetSize::Large,
            desktop_widget_pin_desktop: false,
            desktop_widget_locked: true,
            disable_animations: true,
            auto_check_update: false,
            github_proxy: "https://mirror.example.com".to_string(),
            ..AppConfig::default()
        };

        match build_update_prefs_cmd(&cfg) {
            CoreCommand::UpdateAppPreferences {
                silent_start,
                use_window_frame,
                show_floating_window,
                spin_floating_icon,
                show_desktop_widget,
                desktop_widget_size,
                desktop_widget_pin_desktop,
                desktop_widget_locked,
                disable_animations,
                auto_check_update,
                github_proxy,
                ..
            } => {
                assert!(silent_start);
                assert!(use_window_frame);
                assert!(!show_floating_window);
                assert!(!spin_floating_icon);
                assert!(show_desktop_widget);
                assert_eq!(desktop_widget_size, cp_types::DesktopWidgetSize::Large);
                assert!(!desktop_widget_pin_desktop);
                assert!(desktop_widget_locked);
                assert!(disable_animations);
                assert!(!auto_check_update);
                assert_eq!(github_proxy, "https://mirror.example.com");
            }
            other => panic!("expected UpdateAppPreferences, got {other:?}"),
        }
    }

    #[test]
    fn resolve_pill_status_badge_covers_all_five_states_bilingual_and_wcag_aa() {
        use crate::theme::contrast_ratio;

        let to_c32 = |rgb: (u8, u8, u8)| egui::Color32::from_rgb(rgb.0, rgb.1, rgb.2);

        for is_dark in [false, true] {
            let colors = MacaronPillColors::for_dark(is_dark);
            let theme_name = if is_dark { "Dark" } else { "Light" };

            let cases = [
                (
                    false,
                    true,
                    true,
                    PillProxyKind::Stopped,
                    "已停止",
                    "OFF",
                    colors.badge_stopped,
                ),
                (
                    true,
                    true,
                    true,
                    PillProxyKind::Dual,
                    "双开",
                    "DUAL",
                    colors.badge_dual,
                ),
                (
                    true,
                    false,
                    true,
                    PillProxyKind::Tun,
                    "TUN",
                    "TUN",
                    colors.badge_tun,
                ),
                (
                    true,
                    true,
                    false,
                    PillProxyKind::SysProxy,
                    "系统代理",
                    "SYS",
                    colors.badge_sys_proxy,
                ),
                (
                    true,
                    false,
                    false,
                    PillProxyKind::Idle,
                    "未代理",
                    "IDLE",
                    colors.badge_idle,
                ),
            ];

            for (running, sys, tun, expected_kind, zh_label, en_label, expected_triad) in cases {
                let b_zh =
                    resolve_pill_status_badge(running, sys, tun, OutboundMode::Rule, true, &colors);
                let b_en = resolve_pill_status_badge(
                    running,
                    sys,
                    tun,
                    OutboundMode::Rule,
                    false,
                    &colors,
                );

                assert_eq!(b_zh.kind, expected_kind);
                assert_eq!(b_en.kind, expected_kind);
                assert_eq!(b_zh.status_text, zh_label);
                assert_eq!(b_en.status_text, en_label);
                assert_eq!(b_zh.badge_fill, expected_triad.fill);
                assert_eq!(b_zh.badge_border, expected_triad.border);
                assert_eq!(b_zh.badge_ink, expected_triad.ink);

                let cr_badge = contrast_ratio(to_c32(b_zh.badge_ink), to_c32(b_zh.badge_fill));
                assert!(
                    cr_badge >= 4.5,
                    "{theme_name} {expected_kind:?}: badge ink/fill contrast {cr_badge:.2} < 4.5"
                );
            }

            let cr_mode = contrast_ratio(to_c32(colors.mode_text), to_c32(colors.card_bg));
            assert!(
                cr_mode >= 4.5,
                "{theme_name}: mode label on card_bg contrast {cr_mode:.2} < 4.5"
            );

            // Outbound mode labels & indicator dots across all 3 modes plus stopped override
            for (mode, zh_mode, en_mode, dot_rgb) in [
                (OutboundMode::Rule, "规则", "Rule", colors.mode_rule_sky),
                (
                    OutboundMode::Global,
                    "全局",
                    "Global",
                    colors.mode_global_lavender,
                ),
                (
                    OutboundMode::Direct,
                    "直连",
                    "Direct",
                    colors.mode_direct_peach,
                ),
            ] {
                let b_zh = resolve_pill_status_badge(true, true, false, mode, true, &colors);
                let b_en = resolve_pill_status_badge(true, true, false, mode, false, &colors);
                assert_eq!(b_zh.mode_text, zh_mode);
                assert_eq!(b_en.mode_text, en_mode);
                assert_eq!(b_zh.mode_dot, dot_rgb);

                let b_stopped = resolve_pill_status_badge(false, true, false, mode, true, &colors);
                assert_eq!(b_stopped.mode_dot, colors.mode_stopped_sakura);
                assert_eq!(b_stopped.mode_text, zh_mode);
            }
        }
    }

    #[test]
    fn pill_dimensions_and_static_hygiene_enforce_compact_layout_without_emoji_or_rtl() {
        assert_eq!(PILL_WIDTH, 196.0);
        assert_eq!(PILL_HEIGHT, 48.0);
        assert_eq!((PILL_HEIGHT * 0.5).round() as u8, 24);
        assert_eq!(
            cp_types::FLOATING_PILL_WINDOW_TITLE,
            "Clash Macaron Traffic Pill"
        );

        let mut snap = UiSnapshot {
            core_running: true,
            ..Default::default()
        };
        snap.app_config.sys_proxy.enable = true;
        snap.app_config.spin_floating_icon = true;
        snap.app_config.disable_animations = false;
        snap.traffic_current.up = 1024;
        snap.traffic_current.down = 4096;
        let view = CapsuleSnapView::capture(&snap);
        assert!(view.core_running);
        assert!(view.sys_proxy);
        assert!(!view.tun);
        assert!(view.spin_floating_icon);
        assert!(!view.disable_animations);
        assert!(
            compute_mascot_angular_velocity(
                view.up_bps,
                view.down_bps,
                view.spin_floating_icon,
                view.disable_animations,
            ) > 0.0
        );
        let key = CapsuleRenderKey::from_view(view, false, 0.5);
        assert_eq!(key, CapsuleRenderKey::from_state(&snap, false, 0.5));

        let src = include_str!("floating_pill.rs");
        let forbidden_rtl = ["Layout::", "right_", "to_", "left"].concat();
        assert!(
            !src.contains(&forbidden_rtl),
            "floating_pill.rs must never use RTL layout"
        );
        for ch in src.chars() {
            let cp = ch as u32;
            let is_emoji_or_dingbat = (0x2600..=0x27BF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || cp == 0xFE0F
                || cp == 0x200D;
            assert!(
                !is_emoji_or_dingbat,
                "floating_pill.rs must not contain Unicode Emoji/Dingbat U+{cp:04X}"
            );
        }
    }

    #[test]
    fn macaron_pill_palette_matches_light_and_dark_design_tokens() {
        let light = MacaronPillColors::for_dark(false);
        assert_eq!(light.card_bg, (0xFC, 0xF9, 0xF4));
        assert_eq!(light.card_alpha, 246);
        assert_eq!(light.border, (0xDD, 0xD2, 0xC4));
        assert_eq!(light.medallion_bg, (0xF7, 0xF3, 0xEC));
        assert_eq!(light.orbital_ring, (0xD1, 0xC7, 0xE8));
        assert_eq!(light.cat_fill, (0xA6, 0x97, 0xD6));
        assert_eq!(light.cat_bottom_mint, (0x74, 0xB9, 0x9F));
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
        assert_eq!(dark.medallion_bg, (0x36, 0x30, 0x42));
        assert_eq!(dark.orbital_ring, (0x68, 0x5B, 0x8E));
        assert_eq!(dark.cat_fill, (0xB5, 0xA7, 0xE3));
        assert_eq!(dark.cat_eye, (0x35, 0x2F, 0x42));
        assert_eq!(dark.up_sky, (0xA6, 0xCC, 0xEA));
        assert_eq!(dark.down_mint, (0x98, 0xD4, 0xBA));
    }
}
