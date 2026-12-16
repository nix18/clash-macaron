use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use cp_types::{format_speed, CoreCommand, UiSnapshot};
use egui::{
    pos2, vec2, Align, Align2, Color32, Context, CornerRadius, Frame, Id, Layout, Order, Pos2,
    Rect, RichText, Sense, Shape, Stroke, Ui, ViewportBuilder, ViewportClass, ViewportCommand,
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

/// Renders the zero-extra-process GPU mini traffic capsule (`170x52`).
/// Uses `ctx.show_viewport_immediate` when native multi-viewports are supported,
/// and gracefully degrades to an embedded top-right floating capsule otherwise.
pub fn show_floating_pill(
    ctx: &Context,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<CoreCommand>,
) -> FloatingPillAction {
    if !snap.app_config.show_floating_window {
        return FloatingPillAction::default();
    }

    let vp_id = ViewportId::from_hash_of("clash_party_floating_pill");
    let builder = ViewportBuilder::default()
        .with_title("Clash Party Traffic Pill")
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

    // Paint 30-point miniature throughput sparkline along the bottom half of the capsule
    paint_mini_sparkline(&painter, rect.shrink(3.0), snap, palette, mode_color);

    // Foreground interactive layout inside the capsule
    let content_rect = rect.shrink2(vec2(10.0, 6.0));
    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(content_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );

    // Status mode dot (halo + core circle)
    let (dot_rect, dot_resp) = child_ui.allocate_exact_size(vec2(14.0, 36.0), Sense::click());
    let dot_center = dot_rect.center();
    if sys_on || tun_on {
        child_ui
            .painter()
            .circle_filled(dot_center, 6.5, tint_fill(mode_color, 0.25));
    }
    child_ui
        .painter()
        .circle_filled(dot_center, 4.0, mode_color);
    if dot_resp.clicked() {
        action.wake_main_window = true;
    }

    // Live download / upload throughput stack
    child_ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(
            RichText::new(format!("↓ {}", format_speed(snap.traffic_current.down)))
                .size(11.5)
                .monospace()
                .strong()
                .color(palette.text_primary),
        );
        ui.label(
            RichText::new(format!("↑ {}", format_speed(snap.traffic_current.up)))
                .size(10.5)
                .monospace()
                .color(palette.text_secondary),
        );
    });

    // Right-aligned quick System Proxy toggle button
    child_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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

        let btn = egui::Button::new(RichText::new(tag).size(10.0).strong().color(pill_fg))
            .fill(pill_fill)
            .stroke(Stroke::new(1.0_f32, tint_fill(pill_fg, 0.45)))
            .corner_radius(CornerRadius::same(6))
            .min_size(vec2(32.0, 22.0));

        let toggle_resp = ui.add(btn).on_hover_text(format!(
            "{} · {}",
            i18n.tr(TextKey::SysProxy),
            i18n.mode_label(snap.mihomo_config.mode)
        ));
        if toggle_resp.clicked() {
            action.toggle_sys_proxy = Some(!sys_on);
        }
    });

    if resp.clicked() && action.toggle_sys_proxy.is_none() {
        action.wake_main_window = true;
    }

    action
}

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
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<CoreCommand>,
) -> bool {
    if let Some(enable) = action.toggle_sys_proxy {
        let _ = cmd_tx.send(CoreCommand::ToggleSystemProxy(enable));
    }
    action.wake_main_window
}
