pub mod connections;
pub mod network;
pub mod overrides;
pub mod profiles;
pub mod proxies;
pub mod rules;
pub mod settings;
pub mod traffic_logs;

use crate::i18n::I18n;
use crate::icons::{
    icon_danger_button, icon_ghost_button, icon_pill_badge, icon_primary_button,
    icon_secondary_button,
};
use crate::primitives::{segmented_control, vector_search_capsule};
use crate::theme::{ThemePalette, FONT_MICRO};
use cp_types::{AppConfig, CoreCommand, OutboundMode, ProxyGroupView};
use egui::{
    pos2, vec2, Color32, CornerRadius, Response, RichText, Sense, Stroke, StrokeKind, TextStyle,
    TextWrapMode, Ui, WidgetText,
};

/// Strips a leading core executable stem (e.g. `"clash-rs"` or `"mihomo"`) from a raw
/// version string only when followed by a separator (`whitespace`, `-`, or `/`).
/// Returns `None` when the raw version is empty or equals `stem` verbatim (avoiding duplicates).
pub fn strip_core_version_prefix<'a>(stem: &str, raw_ver: &'a str) -> Option<&'a str> {
    let trimmed = raw_ver.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(stem) {
        return None;
    }
    if let Some(prefix) = trimmed.get(..stem.len()) {
        if prefix.eq_ignore_ascii_case(stem) {
            let rest = &trimmed[stem.len()..];
            if rest.starts_with(|c: char| c.is_whitespace() || matches!(c, '-' | '/')) {
                let cleaned =
                    rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '/'));
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
                return None;
            }
        }
    }
    Some(trimmed)
}

/// Smooth animated desktop pill toggle switch (`36 x 20 px`).
pub fn toggle_switch(ui: &mut Ui, on: &mut bool, palette: &ThemePalette) -> Response {
    let desired_size = vec2(36.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, Sense::click());
    let enabled = ui.is_enabled();
    if enabled && response.clicked() {
        *on = !*on;
        response.mark_changed();
    }

    let how_on = if enabled {
        ui.ctx().animate_bool_responsive(response.id, *on)
    } else if *on {
        1.0
    } else {
        0.0
    };
    if ui.is_rect_visible(rect) && ui.is_visible() {
        let radius = (rect.height() * 0.5).round() as u8;
        let circle_r = rect.height() * 0.5 - 2.5;
        let left_x = rect.left() + rect.height() * 0.5;
        let right_x = rect.right() - rect.height() * 0.5;
        let center_x = egui::lerp(left_x..=right_x, how_on);

        if enabled {
            let bg_off = if palette.is_dark {
                Color32::from_rgb(0x3D, 0x35, 0x50)
            } else {
                Color32::from_rgb(0xDC, 0xCF, 0xC1)
            };
            let bg = lerp_color(bg_off, palette.accent_primary, how_on);
            let stroke_col = if response.hovered() {
                palette.border_strong
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect(
                rect,
                CornerRadius::same(radius),
                bg,
                Stroke::new(1.0_f32, stroke_col),
                StrokeKind::Inside,
            );
            let knob_col = if palette.is_dark {
                lerp_color(palette.text_primary, palette.accent_primary_fg, how_on)
            } else {
                palette.accent_primary_fg
            };
            ui.painter()
                .circle_filled(pos2(center_x, rect.center().y), circle_r, knob_col);
        } else {
            // Paint muted opaque disabled state directly (bypassing egui's 50% bg_panel fade)
            let (bg, border, knob) = if palette.is_dark {
                (
                    Color32::from_rgb(0x3B, 0x34, 0x48),
                    Color32::from_rgb(0x64, 0x59, 0x76),
                    Color32::from_rgb(0x9A, 0x8F, 0xA8),
                )
            } else {
                (
                    Color32::from_rgb(0xDC, 0xD2, 0xC4),
                    Color32::from_rgb(0xA9, 0x9B, 0x8B),
                    Color32::from_rgb(0x6F, 0x64, 0x5B),
                )
            };
            let painter = ui
                .ctx()
                .layer_painter(ui.layer_id())
                .with_clip_rect(ui.clip_rect());
            painter.rect(
                rect,
                CornerRadius::same(radius),
                bg,
                Stroke::new(1.0_f32, border),
                StrokeKind::Inside,
            );
            painter.circle_filled(pos2(center_x, rect.center().y), circle_r, knob);
        }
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

/// Exact `30.0px` height vector-icon search input box.
pub fn search_input_capsule(
    ui: &mut Ui,
    query: &mut String,
    hint: &str,
    width: f32,
    palette: &ThemePalette,
) -> Response {
    vector_search_capsule(ui, query, hint, width, palette)
}

/// Compact rounded pill badge without emoji dependencies.
pub fn pill_badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    icon_pill_badge(ui, None, text, fg, bg);
}

/// Primary CTA button (`30.0px` height, `6px` radius).
pub fn primary_button(ui: &mut Ui, label: &str, palette: &ThemePalette) -> Response {
    icon_primary_button(ui, None, label, palette)
}

/// Alias for [`primary_button`].
pub fn accent_button(ui: &mut Ui, label: &str, palette: &ThemePalette) -> Response {
    icon_primary_button(ui, None, label, palette)
}

/// Neutral secondary outline button (`30.0px` height, `6px` radius, 1px hairline border).
pub fn secondary_button(ui: &mut Ui, label: &str, palette: &ThemePalette) -> Response {
    icon_secondary_button(ui, None, label, palette)
}

/// Borderless ghost button (`30.0px` height).
pub fn ghost_button(ui: &mut Ui, label: &str, palette: &ThemePalette) -> Response {
    icon_ghost_button(ui, None, label, palette)
}

/// Restrained destructive button (`30.0px` height).
pub fn danger_button(
    ui: &mut Ui,
    label: &str,
    confirming: bool,
    palette: &ThemePalette,
) -> Response {
    icon_danger_button(ui, None, label, confirming, palette)
}

/// Legacy shim mapped to restrained neutral secondary button (or destructive when `tone == palette.danger`)
/// so multi-color rainbow button soup is eliminated everywhere.
pub fn tinted_button(ui: &mut Ui, label: &str, tone: Color32, palette: &ThemePalette) -> Response {
    if tone == palette.danger {
        icon_danger_button(ui, None, label, false, palette)
    } else {
        icon_secondary_button(ui, None, label, palette)
    }
}

/// Restrained 3-way segmented selector for `OutboundMode` (`Rule` / `Global` / `Direct`, exact `30.0px` height).
pub fn outbound_mode_segmented(
    ui: &mut Ui,
    current: OutboundMode,
    palette: &ThemePalette,
    i18n: I18n,
) -> Option<OutboundMode> {
    let options = [
        (OutboundMode::Rule, i18n.mode_label(OutboundMode::Rule)),
        (OutboundMode::Global, i18n.mode_label(OutboundMode::Global)),
        (OutboundMode::Direct, i18n.mode_label(OutboundMode::Direct)),
    ];
    segmented_control(ui, current, &options, palette)
}

/// Measures the exact horizontal pixel width of [`crate::primitives::macaron_pill_badge`].
pub(crate) fn measure_macaron_pill_width(ui: &Ui, text: &str) -> f32 {
    let galley = WidgetText::from(RichText::new(text).size(FONT_MICRO).strong()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    (18.0 + galley.size().x).ceil() + 2.0
}

/// Builds `CoreCommand::UpdateAppPreferences` from an `AppConfig` snapshot (forwarding all 22 fields).
pub fn prefs_command_from_config(cfg: &AppConfig) -> CoreCommand {
    CoreCommand::UpdateAppPreferences {
        theme: cfg.app_theme,
        language: cfg.language,
        silent_start: cfg.silent_start,
        use_window_frame: cfg.use_window_frame,
        show_floating_window: cfg.show_floating_window,
        spin_floating_icon: cfg.spin_floating_icon,
        show_desktop_widget: cfg.show_desktop_widget,
        desktop_widget_size: cfg.desktop_widget_size,
        desktop_widget_pin_desktop: cfg.desktop_widget_pin_desktop,
        desktop_widget_locked: cfg.desktop_widget_locked,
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

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{AppLanguage, DesktopWidgetSize, SmartCoreStrategy, ThemeMode};

    #[test]
    fn prefs_command_from_config_forwards_all_22_fields() {
        let cfg = AppConfig {
            app_theme: ThemeMode::Light,
            language: AppLanguage::EnUs,
            silent_start: true,
            use_window_frame: true,
            show_floating_window: true,
            spin_floating_icon: false,
            show_desktop_widget: true,
            desktop_widget_size: DesktopWidgetSize::Large,
            desktop_widget_pin_desktop: false,
            desktop_widget_locked: true,
            release_window_on_close: false,
            hide_unavailable_proxies: true,
            disable_animations: true,
            auto_check_update: false,
            github_proxy: "https://gh-proxy.org/".to_string(),
            enable_smart_override: false,
            smart_core_use_light_gbm: false,
            smart_core_collect_data: true,
            smart_core_strategy: SmartCoreStrategy::RoundRobin,
            delay_test_url: "https://cp.cloudflare.com/generate_204".to_string(),
            delay_test_timeout: 3200,
            delay_test_concurrency: 16,
            ..Default::default()
        };

        match prefs_command_from_config(&cfg) {
            CoreCommand::UpdateAppPreferences {
                theme,
                language,
                silent_start,
                use_window_frame,
                show_floating_window,
                spin_floating_icon,
                show_desktop_widget,
                desktop_widget_size,
                desktop_widget_pin_desktop,
                desktop_widget_locked,
                release_window_on_close,
                hide_unavailable_proxies,
                disable_animations,
                auto_check_update,
                github_proxy,
                enable_smart_override,
                smart_use_light_gbm,
                smart_collect_data,
                smart_strategy,
                delay_test_url,
                delay_test_timeout,
                delay_test_concurrency,
            } => {
                assert_eq!(theme, ThemeMode::Light);
                assert_eq!(language, AppLanguage::EnUs);
                assert!(silent_start);
                assert!(use_window_frame);
                assert!(show_floating_window);
                assert!(!spin_floating_icon);
                assert!(show_desktop_widget);
                assert_eq!(desktop_widget_size, DesktopWidgetSize::Large);
                assert!(!desktop_widget_pin_desktop);
                assert!(desktop_widget_locked);
                assert!(!release_window_on_close);
                assert!(hide_unavailable_proxies);
                assert!(disable_animations);
                assert!(!auto_check_update);
                assert_eq!(github_proxy, "https://gh-proxy.org/");
                assert!(!enable_smart_override);
                assert!(!smart_use_light_gbm);
                assert!(smart_collect_data);
                assert_eq!(smart_strategy, SmartCoreStrategy::RoundRobin);
                assert_eq!(delay_test_url, "https://cp.cloudflare.com/generate_204");
                assert_eq!(delay_test_timeout, 3200);
                assert_eq!(delay_test_concurrency, 16);
            }
            other => panic!("expected UpdateAppPreferences, got {other:?}"),
        }
    }
}
