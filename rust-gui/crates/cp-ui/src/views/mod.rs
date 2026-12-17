pub mod connections;
pub mod network;
pub mod overrides;
pub mod profiles;
pub mod proxies;
pub mod rules;
pub mod settings;
pub mod traffic_logs;

use crate::i18n::I18n;
use crate::theme::{tint_fill, ThemePalette};
use cp_types::{AppConfig, CoreCommand, OutboundMode, ProxyGroupView};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Response, RichText,
    Sense, Stroke, TextEdit, Ui,
};

/// Smooth animated iOS/macOS-style pill toggle switch.
pub fn toggle_switch(ui: &mut Ui, on: &mut bool, palette: &ThemePalette) -> Response {
    let desired_size = vec2(38.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }

    let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
    if ui.is_rect_visible(rect) {
        let bg_off = if palette.is_dark {
            Color32::from_rgb(0x2B, 0x33, 0x46)
        } else {
            Color32::from_rgb(0xCB, 0xD5, 0xE1)
        };
        let bg = lerp_color(bg_off, palette.accent, how_on);
        let radius = (rect.height() * 0.5).round() as u8;
        let stroke_col = if response.hovered() {
            palette.accent
        } else {
            Color32::TRANSPARENT
        };

        ui.painter().rect(
            rect,
            CornerRadius::same(radius),
            bg,
            Stroke::new(1.0_f32, stroke_col),
            egui::StrokeKind::Inside,
        );

        let circle_r = rect.height() * 0.5 - 2.5;
        let left_x = rect.left() + rect.height() * 0.5;
        let right_x = rect.right() - rect.height() * 0.5;
        let center_x = egui::lerp(left_x..=right_x, how_on);
        ui.painter()
            .circle_filled(pos2(center_x, rect.center().y), circle_r, Color32::WHITE);
    }
    response
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

/// Fixed 28.0px height rounded search capsule that aligns with 0px vertical error alongside
/// standard 28.0px toolbar buttons and `ComboBox` controls.
pub fn search_input_capsule(
    ui: &mut Ui,
    query: &mut String,
    hint: &str,
    width: f32,
    palette: &ThemePalette,
) -> Response {
    let target_w = width.max(108.0);
    let (rect, _) = ui.allocate_exact_size(vec2(target_w, 28.0), Sense::hover());
    let bg_idx = ui.painter().add(egui::Shape::Noop);

    let inner_rect = rect.shrink2(vec2(8.0, 0.0));
    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child_ui.spacing_mut().interact_size.y = 20.0;
    child_ui.spacing_mut().item_spacing.x = 5.0;

    let (icon_rect, _) = child_ui.allocate_exact_size(vec2(14.0, 20.0), Sense::hover());
    child_ui.painter().text(
        icon_rect.center(),
        Align2::CENTER_CENTER,
        "🔍",
        FontId::proportional(12.0),
        palette.text_muted,
    );

    let has_clear = !query.is_empty();
    let clear_reserve = if has_clear { 23.0 } else { 0.0 };
    let edit_w = (inner_rect.width() - 19.0 - clear_reserve).max(36.0);

    let text_resp = child_ui.add(
        TextEdit::singleline(query)
            .hint_text(hint)
            .desired_width(edit_w)
            .frame(false),
    );

    if has_clear {
        let (clear_rect, clear_resp) =
            child_ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
        if clear_resp.hovered() {
            child_ui.painter().rect_filled(
                clear_rect,
                CornerRadius::same(4),
                tint_fill(palette.text_muted, 0.20),
            );
        }
        child_ui.painter().text(
            clear_rect.center(),
            Align2::CENTER_CENTER,
            "✕",
            FontId::proportional(10.5),
            if clear_resp.hovered() {
                palette.text_primary
            } else {
                palette.text_muted
            },
        );
        if clear_resp.clicked() {
            query.clear();
        }
    }

    let border_col = if text_resp.has_focus() {
        palette.accent
    } else if text_resp.hovered() {
        tint_fill(palette.accent, 0.55)
    } else {
        palette.border
    };
    ui.painter().set(
        bg_idx,
        egui::Shape::rect_filled(rect, CornerRadius::same(8), palette.bg_input),
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, border_col),
        egui::StrokeKind::Inside,
    );

    text_resp
}

/// Renders a compact rounded pill badge.
pub fn pill_badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        });
}

/// Primary vibrant electric-blue CTA button.
pub fn accent_button(ui: &mut Ui, label: &str, palette: &ThemePalette) -> Response {
    let btn = egui::Button::new(
        RichText::new(label)
            .size(12.5)
            .strong()
            .color(Color32::WHITE),
    )
    .fill(palette.accent)
    .stroke(Stroke::new(1.0_f32, palette.accent))
    .corner_radius(CornerRadius::same(8));
    ui.add(btn)
}

/// Tinted secondary action button.
pub fn tinted_button(ui: &mut Ui, label: &str, tone: Color32, palette: &ThemePalette) -> Response {
    let fill = tint_fill(tone, if palette.is_dark { 0.18 } else { 0.12 });
    let btn = egui::Button::new(RichText::new(label).size(12.0).strong().color(tone))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, tint_fill(tone, 0.45)))
        .corner_radius(CornerRadius::same(8));
    ui.add(btn)
}

/// Three-way segmented selector for `OutboundMode` (`Rule` / `Global` / `Direct`).
pub fn outbound_mode_segmented(
    ui: &mut Ui,
    current: OutboundMode,
    palette: &ThemePalette,
    i18n: I18n,
) -> Option<OutboundMode> {
    let mut clicked_mode = None;
    egui::Frame::new()
        .fill(palette.bg_input)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.horizontal(|ui| {
                for candidate in [
                    OutboundMode::Rule,
                    OutboundMode::Global,
                    OutboundMode::Direct,
                ] {
                    let active = current == candidate;
                    let mode_col = palette.outbound_mode_color(candidate);
                    let fill = if active {
                        mode_col
                    } else {
                        Color32::TRANSPARENT
                    };
                    let fg = if active {
                        Color32::WHITE
                    } else {
                        palette.text_secondary
                    };
                    let btn = egui::Button::new(
                        RichText::new(i18n.mode_label(candidate))
                            .size(12.5)
                            .strong()
                            .color(fg),
                    )
                    .fill(fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(6))
                    .min_size(vec2(54.0, 24.0));

                    if ui.add(btn).clicked() && !active {
                        clicked_mode = Some(candidate);
                    }
                }
            });
        });
    clicked_mode
}

/// Styled metric summary tile used across Connections, Traffic/Logs, and Native HUD.
pub fn stat_metric_tile(
    ui: &mut Ui,
    title: &str,
    value: &str,
    subtitle: Option<&str>,
    accent: Color32,
    palette: &ThemePalette,
    min_width: f32,
) {
    egui::Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(min_width);
            ui.horizontal(|ui| {
                let (bar_rect, _) = ui.allocate_exact_size(vec2(3.5, 34.0), Sense::hover());
                ui.painter()
                    .rect_filled(bar_rect, CornerRadius::same(2), accent);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(title)
                            .size(11.5)
                            .color(palette.text_secondary),
                    );
                    ui.label(
                        RichText::new(value)
                            .size(16.0)
                            .strong()
                            .monospace()
                            .color(palette.text_primary),
                    );
                    if let Some(sub) = subtitle {
                        ui.label(RichText::new(sub).size(10.5).color(palette.text_muted));
                    }
                });
            });
        });
}

/// Builds `CoreCommand::UpdateAppPreferences` from an `AppConfig` snapshot.
pub fn prefs_command_from_config(cfg: &AppConfig) -> CoreCommand {
    CoreCommand::UpdateAppPreferences {
        theme: cfg.app_theme,
        language: cfg.language,
        show_floating_window: cfg.show_floating_window,
        release_window_on_close: cfg.release_window_on_close,
        hide_unavailable_proxies: cfg.hide_unavailable_proxies,
        enable_smart_override: cfg.enable_smart_override,
        smart_use_light_gbm: cfg.smart_core_use_light_gbm,
        smart_collect_data: cfg.smart_core_collect_data,
        smart_strategy: cfg.smart_core_strategy,
        delay_test_url: cfg.delay_test_url.clone(),
        delay_test_timeout: cfg.delay_test_timeout,
        delay_test_concurrency: cfg.delay_test_concurrency,
    }
}

/// Returns whether a proxy policy group should be visible under the active [`OutboundMode`].
pub fn is_group_visible_for_mode(group: &ProxyGroupView, mode: OutboundMode) -> bool {
    if mode == OutboundMode::Global {
        group.name.eq_ignore_ascii_case("GLOBAL") || !group.hidden
    } else {
        !group.hidden && !group.name.eq_ignore_ascii_case("GLOBAL")
    }
}

/// Returns whether a policy group supports manual node selection and lowest-latency auto-pick
/// (`Selector` / `select` / `Smart`).
pub fn is_manual_selectable_group(group_type: &str) -> bool {
    let gt = group_type.trim();
    gt.eq_ignore_ascii_case("selector")
        || gt.eq_ignore_ascii_case("select")
        || gt.eq_ignore_ascii_case("smart")
}

/// Returns whether a policy group supports unpinning/reverting to automatic fallback selection
/// (`Smart` / `URLTest` / `url-test` / `Fallback`). Ordinary `Selector` groups do not.
pub fn is_unfixable_group(group_type: &str) -> bool {
    let gt = group_type.to_ascii_lowercase();
    gt.contains("smart")
        || gt.contains("urltest")
        || gt.contains("url-test")
        || gt.contains("fallback")
}
