pub mod app;
pub mod command_palette;
pub mod desktop_widget;
pub mod floating_pill;
pub mod fuzzy;
pub mod i18n;
pub mod icons;
pub mod macaron_art;
#[cfg(target_os = "macos")]
pub(crate) mod macos_desktop_widget;
#[cfg(target_os = "macos")]
pub(crate) mod macos_objc;
pub mod primitives;
pub mod theme;
pub mod tray;
pub mod views;
pub mod win32_desktop_widget;

pub use app::{is_linux_wayland_session, update_window_viewport_id, ClashPartyNativeApp};
pub use tray::load_app_icon_rgba;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command_palette::{
        bash_proxy_env_snippet, build_palette_entries, powershell_proxy_env_snippet, PaletteAction,
    };
    use crate::fuzzy::{fuzzy_matches, fuzzy_score};
    use crate::i18n::{I18n, TextKey};
    use crate::theme::{
        build_egui_style, build_system_font_definitions, classify_delay, resolve_is_dark,
        LatencyTier, ThemePalette,
    };
    use crate::tray::{
        decode_tray_state_rgba, format_tray_tooltip, resolve_tray_visual_state, TrayVisualState,
    };
    use crate::views::{
        is_group_visible_for_mode, is_manual_selectable_group, is_unfixable_group,
        profiles::normalize_epoch_secs, settings::is_valid_delay_test_url,
    };
    use cp_types::{
        AppLanguage, CoreCommand, CoreVariant, DesktopWidgetSize, NavPage, OutboundMode,
        ProxyGroupView, ProxyNodeView, ShellEnvKind, ThemeMode, TrafficSample, UiSnapshot,
        WindowController,
    };
    use egui::{CornerRadius, FontFamily, Theme};
    use std::sync::Arc;

    #[test]
    fn public_api_signatures_match_cp_app_contract() {
        type SharedSnap = Arc<parking_lot::RwLock<UiSnapshot>>;
        type CmdSender = tokio::sync::mpsc::UnboundedSender<CoreCommand>;
        type WinCtrl = Arc<dyn WindowController>;
        type AppCtor = for<'a> fn(
            &'a eframe::CreationContext<'a>,
            SharedSnap,
            CmdSender,
            std::path::PathBuf,
            Arc<std::sync::atomic::AtomicBool>,
            bool,
            Arc<std::sync::atomic::AtomicBool>,
            WinCtrl,
        ) -> ClashPartyNativeApp;
        type TrayInitFn =
            fn(SharedSnap, CmdSender, WinCtrl) -> anyhow::Result<tray::SystemTrayController>;
        type IconRgba = (Vec<u8>, u32, u32);
        type LoadIconFn = fn() -> Option<IconRgba>;

        fn assert_eframe_app<T: eframe::App>() {}
        assert_eframe_app::<ClashPartyNativeApp>();

        let _new_fn: AppCtor = ClashPartyNativeApp::new;
        let _init_tray_fn: TrayInitFn = tray::init_system_tray;
        let _sync_tray_fn: fn(&mut tray::SystemTrayController, &UiSnapshot) =
            tray::SystemTrayController::sync_from_snapshot;
        let _icon_fn: LoadIconFn = load_app_icon_rgba;
    }

    #[test]
    fn fuzzy_region_aliases_match_bilingual_proxy_nodes() {
        // Hong Kong aliases: hk / xg
        assert!(fuzzy_matches("hk", "香港 IEPL 01"));
        assert!(fuzzy_matches("xg", "Hong Kong BGP 02"));
        assert!(fuzzy_matches("xg", "[HK] Premium"));

        // Japan aliases: jp / rb
        assert!(fuzzy_matches("jp", "日本 东京 01"));
        assert!(fuzzy_matches("rb", "Japan Tokyo IIJ"));
        assert!(fuzzy_matches("rb", "JP-Osaka-03"));

        // Singapore aliases: sg / xjp
        assert!(fuzzy_matches("sg", "新加坡 狮城 01"));
        assert!(fuzzy_matches("xjp", "Singapore Direct"));

        // US / TW / KR aliases
        assert!(fuzzy_matches("mg", "美国 洛杉矶 GIA"));
        assert!(fuzzy_matches("mg", "US-SanJose-01"));
        assert!(fuzzy_matches("tw", "台湾 台北 Hinet"));
        assert!(fuzzy_matches("kr", "韩国 首尔 BGP"));

        // Short ASCII alias boundary protection: "mg" -> US must NOT falsely match "Russia" or "Australia"
        assert!(!fuzzy_matches("mg", "Russia Moscow 01"));
        assert!(!fuzzy_matches("mg", "Australia Sydney 01"));
    }

    #[test]
    fn fuzzy_scoring_ranks_exact_and_multi_token_matches() {
        let exact = fuzzy_score("HK-01", "HK-01").expect("exact match");
        let prefix = fuzzy_score("HK-01", "HK-01-IEPL-Transit").expect("prefix match");
        let alias = fuzzy_score("xg", "香港 IEPL 专线 01").expect("alias match");

        assert!(exact > prefix);
        assert!(alias > 0);

        // Multi-token query requires all tokens to match
        assert!(fuzzy_matches("xg iepl", "香港 IEPL 01"));
        assert!(!fuzzy_matches("xg iepl", "香港 BGP 01"));
    }

    #[test]
    fn command_palette_prefix_filters_commands_only_and_exposes_new_pages_and_shells() {
        let mut snap = UiSnapshot::default();
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "香港 01".to_string(),
            all: vec![ProxyNodeView {
                name: "香港 TUN 测试节点".to_string(),
                proxy_type: "Trojan".to_string(),
                alive: true,
                delay_ms: Some(42),
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });

        let entries = build_palette_entries(&snap, "> tun", I18n::new(AppLanguage::ZhCn));
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|e| e.is_command));
        assert!(entries
            .iter()
            .any(|e| matches!(e.action, PaletteAction::ToggleTun(true))));

        // Verify navigation to Network & Overrides, GeoData updater, Lightweight mode, and all 5 shells
        let all_cmds = build_palette_entries(&snap, ">", I18n::new(AppLanguage::ZhCn));
        assert!(all_cmds
            .iter()
            .any(|e| e.action == PaletteAction::Navigate(NavPage::Network)));
        assert!(all_cmds
            .iter()
            .any(|e| e.action == PaletteAction::Navigate(NavPage::Overrides)));
        assert!(all_cmds
            .iter()
            .any(|e| e.action == PaletteAction::UpdateGeoData));
        assert!(all_cmds
            .iter()
            .any(|e| e.action == PaletteAction::QuitWithoutCore));
        assert!(all_cmds
            .iter()
            .any(|e| e.action == PaletteAction::ToggleDesktopWidget(true)));
        assert!(all_cmds
            .iter()
            .any(|e| e.action == PaletteAction::CycleDesktopWidgetSize));

        for shell in ShellEnvKind::ALL {
            assert!(
                all_cmds.iter().any(|e| matches!(
                    e.action,
                    PaletteAction::CopyShellProxyEnv { shell: s, .. } if s == shell
                )),
                "missing command palette env exporter for {shell:?}"
            );
        }
    }

    #[test]
    fn command_palette_finds_nodes_by_region_alias_and_respects_hide_offline() {
        let mut snap = UiSnapshot::default();
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "主力节点".to_string(),
            group_type: "Selector".to_string(),
            now: "日本 01".to_string(),
            all: vec![
                ProxyNodeView {
                    name: "日本 01".to_string(),
                    proxy_type: "VLESS".to_string(),
                    alive: true,
                    delay_ms: Some(68),
                    udp: true,
                    smart_weight: Some(0.92),
                    provider_name: Some("MainProvider".to_string()),
                },
                ProxyNodeView {
                    name: "日本 离线节点".to_string(),
                    proxy_type: "VMess".to_string(),
                    alive: false,
                    delay_ms: None,
                    udp: false,
                    smart_weight: None,
                    provider_name: None,
                },
            ],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });

        let all_jp = build_palette_entries(&snap, "rb", I18n::new(AppLanguage::ZhCn));
        let node_count = all_jp.iter().filter(|e| !e.is_command).count();
        assert_eq!(node_count, 2);

        snap.app_config.hide_unavailable_proxies = true;
        let alive_only = build_palette_entries(&snap, "rb", I18n::new(AppLanguage::ZhCn));
        let alive_nodes: Vec<_> = alive_only.iter().filter(|e| !e.is_command).collect();
        assert_eq!(alive_nodes.len(), 1);
        assert_eq!(
            alive_nodes[0].action,
            PaletteAction::SelectProxy {
                group: "主力节点".to_string(),
                proxy: "日本 01".to_string(),
            }
        );
    }

    #[test]
    fn terminal_proxy_env_snippets_include_configured_port() {
        let pwsh = powershell_proxy_env_snippet(7897);
        assert!(pwsh.contains("$env:HTTP_PROXY=\"http://127.0.0.1:7897\""));
        assert!(pwsh.contains("socks5://127.0.0.1:7897"));

        let bash = bash_proxy_env_snippet(7897);
        assert!(bash.contains("export http_proxy=\"http://127.0.0.1:7897\""));
        assert!(bash.contains("all_proxy=\"socks5://127.0.0.1:7897\""));
    }

    #[test]
    fn i18n_covers_all_keys_in_zh_cn_and_en_us() {
        let zh = I18n::new(AppLanguage::ZhCn);
        let en = I18n::new(AppLanguage::EnUs);

        assert!(TextKey::ALL.len() >= 84);
        for &key in TextKey::ALL {
            let zh_txt = zh.tr(key);
            let en_txt = en.tr(key);
            assert!(!zh_txt.trim().is_empty(), "empty zh-CN text for {key:?}");
            assert!(!en_txt.trim().is_empty(), "empty en-US text for {key:?}");
        }

        for page in [
            NavPage::Proxies,
            NavPage::Profiles,
            NavPage::Overrides,
            NavPage::Connections,
            NavPage::Rules,
            NavPage::Network,
            NavPage::TrafficLogs,
            NavPage::Settings,
        ] {
            assert_ne!(zh.nav_label(page), en.nav_label(page));
        }

        assert_eq!(zh.mode_label(OutboundMode::Rule), "规则");
        assert_eq!(en.mode_label(OutboundMode::Rule), "Rule");
        assert_eq!(
            zh.core_variant_label(CoreVariant::MihomoSpecific),
            "Mihomo 指定版本"
        );
        assert_eq!(
            en.core_variant_label(CoreVariant::MihomoSpecific),
            "Mihomo Specific"
        );
        assert_eq!(zh.widget_size_label(DesktopWidgetSize::Small), "小 170×170");
        assert_eq!(
            en.widget_size_label(DesktopWidgetSize::Medium),
            "Medium 364×170"
        );
        assert_eq!(zh.widget_size_label(DesktopWidgetSize::Large), "大 364×364");
    }

    #[test]
    fn embedded_four_color_tray_pngs_decode_to_valid_rgba() {
        let (app_rgba, app_w, app_h) = load_app_icon_rgba().expect("decode primary app icon");
        assert!(app_w > 0 && app_h > 0);
        assert_eq!(app_rgba.len(), (app_w * app_h * 4) as usize);

        let states = [
            TrayVisualState::IdleDefault,
            TrayVisualState::SysProxyBlue,
            TrayVisualState::TunGreen,
            TrayVisualState::DualTurboRed,
        ];
        let mut buffers = Vec::new();
        for st in states {
            let (rgba, w, h) =
                decode_tray_state_rgba(st).unwrap_or_else(|| panic!("decode icon {st:?}"));
            assert!(w >= 16 && h >= 16);
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            buffers.push(rgba);
        }

        // Ensure colored tray icons are genuinely distinct assets
        assert_ne!(buffers[0], buffers[1], "default vs blue icon must differ");
        assert_ne!(buffers[1], buffers[2], "blue vs green icon must differ");
        assert_ne!(buffers[2], buffers[3], "green vs red icon must differ");
    }

    #[test]
    fn tray_visual_state_and_tooltip_reflect_snapshot() {
        assert_eq!(
            resolve_tray_visual_state(false, false),
            TrayVisualState::IdleDefault
        );
        assert_eq!(
            resolve_tray_visual_state(true, false),
            TrayVisualState::SysProxyBlue
        );
        assert_eq!(
            resolve_tray_visual_state(false, true),
            TrayVisualState::TunGreen
        );
        assert_eq!(
            resolve_tray_visual_state(true, true),
            TrayVisualState::DualTurboRed
        );

        let mut snap = UiSnapshot::default();
        snap.app_config.sys_proxy.enable = true;
        snap.mihomo_config.tun.enable = false;
        snap.traffic_current = TrafficSample {
            up: 2048,
            down: 1_048_576,
        };
        let tip = format_tray_tooltip(&snap);
        assert!(tip.contains(&snap.display_version));
        assert!(tip.contains("SYS:ON"));
        assert!(tip.contains("TUN:OFF"));
        assert!(tip.contains("1.0 MB/s"));
    }

    #[test]
    fn theme_latency_tiers_and_visuals_match_design_tokens() {
        assert_eq!(classify_delay(true, Some(45)), LatencyTier::Fast);
        assert_eq!(classify_delay(true, Some(119)), LatencyTier::Fast);
        assert_eq!(classify_delay(true, Some(120)), LatencyTier::Medium);
        assert_eq!(classify_delay(true, Some(299)), LatencyTier::Medium);
        assert_eq!(classify_delay(true, Some(300)), LatencyTier::Slow);
        assert_eq!(classify_delay(true, None), LatencyTier::Unavailable);
        assert_eq!(classify_delay(false, Some(35)), LatencyTier::Unavailable);

        let dark = ThemePalette::obsidian_dark();
        let light = ThemePalette::porcelain_light();
        assert_eq!(dark.delay_badge_colors(true, Some(50)).0, dark.success);
        assert_eq!(dark.delay_badge_colors(true, Some(200)).0, dark.warning);
        assert_eq!(dark.delay_badge_colors(false, None).0, dark.danger);

        let dark_style = build_egui_style(&dark);
        let light_style = build_egui_style(&light);
        assert!(dark_style.visuals.dark_mode);
        assert!(!light_style.visuals.dark_mode);
        assert_eq!(
            dark_style.visuals.window_corner_radius,
            CornerRadius::same(14)
        );
        assert_eq!(
            dark_style.visuals.widgets.inactive.corner_radius,
            CornerRadius::same(10)
        );
    }

    #[test]
    fn theme_mode_resolves_system_and_explicit_overrides() {
        assert!(resolve_is_dark(ThemeMode::Dark, Some(Theme::Light)));
        assert!(!resolve_is_dark(ThemeMode::Light, Some(Theme::Dark)));
        assert!(resolve_is_dark(ThemeMode::System, Some(Theme::Dark)));
        assert!(!resolve_is_dark(ThemeMode::System, Some(Theme::Light)));
        assert!(resolve_is_dark(ThemeMode::System, None));
    }

    #[test]
    fn system_font_loader_builds_valid_fallback_chains() {
        let (fonts, loaded_path) = build_system_font_definitions();
        let prop = fonts
            .families
            .get(&FontFamily::Proportional)
            .expect("proportional family");
        let mono = fonts
            .families
            .get(&FontFamily::Monospace)
            .expect("monospace family");
        assert!(!prop.is_empty());
        assert!(!mono.is_empty());

        if loaded_path.is_some() {
            assert_eq!(prop[0], "system_cjk");
            assert!(mono.iter().any(|k| k == "system_cjk"));
        }
    }

    #[test]
    fn group_capabilities_and_global_visibility_rules_are_strict() {
        assert!(is_manual_selectable_group("Selector"));
        assert!(is_manual_selectable_group("select"));
        assert!(is_manual_selectable_group("Smart"));
        assert!(!is_manual_selectable_group("URLTest"));
        assert!(!is_manual_selectable_group("url-test"));
        assert!(!is_manual_selectable_group("Fallback"));
        assert!(!is_manual_selectable_group("LoadBalance"));

        assert!(!is_unfixable_group("Selector"));
        assert!(!is_unfixable_group("select"));
        assert!(is_unfixable_group("Smart"));
        assert!(is_unfixable_group("URLTest"));
        assert!(is_unfixable_group("url-test"));
        assert!(is_unfixable_group("Fallback"));

        let global_group = ProxyGroupView {
            name: "GLOBAL".to_string(),
            group_type: "Selector".to_string(),
            now: "香港 01".to_string(),
            all: vec![ProxyNodeView {
                name: "香港 01".to_string(),
                proxy_type: "Trojan".to_string(),
                alive: true,
                delay_ms: Some(32),
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        };
        let urltest_group = ProxyGroupView {
            name: "AutoFast".to_string(),
            group_type: "URLTest".to_string(),
            now: "日本 01".to_string(),
            all: vec![ProxyNodeView {
                name: "日本 01".to_string(),
                proxy_type: "VLESS".to_string(),
                alive: true,
                delay_ms: Some(45),
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        };

        assert!(!is_group_visible_for_mode(
            &global_group,
            OutboundMode::Rule
        ));
        assert!(is_group_visible_for_mode(
            &global_group,
            OutboundMode::Global
        ));

        let mut snap = UiSnapshot::default();
        snap.mihomo_config.mode = OutboundMode::Rule;
        let groups_mut = Arc::make_mut(&mut snap.groups);
        groups_mut.push(global_group);
        groups_mut.push(urltest_group);

        // Neither GLOBAL (in Rule mode) nor URLTest nodes should appear as manual selections
        let rule_entries = build_palette_entries(&snap, "", I18n::new(AppLanguage::ZhCn));
        assert!(rule_entries.iter().all(|e| e.is_command));

        // Switching to Global mode surfaces GLOBAL's selectable nodes
        snap.mihomo_config.mode = OutboundMode::Global;
        let global_entries = build_palette_entries(&snap, "hk", I18n::new(AppLanguage::ZhCn));
        assert!(global_entries.iter().any(|e| {
            e.action
                == PaletteAction::SelectProxy {
                    group: "GLOBAL".to_string(),
                    proxy: "香港 01".to_string(),
                }
        }));
    }

    #[test]
    fn epoch_timestamps_and_delay_url_validation_handle_edge_cases() {
        assert_eq!(normalize_epoch_secs(0), None);
        assert_eq!(normalize_epoch_secs(1_735_000_000), Some(1_735_000_000));
        assert_eq!(normalize_epoch_secs(1_735_000_000_123), Some(1_735_000_000));
        assert_eq!(normalize_epoch_secs(10_000_000_000), Some(10_000_000));

        assert!(is_valid_delay_test_url(
            "https://www.gstatic.com/generate_204"
        ));
        assert!(is_valid_delay_test_url("http://cp.cloudflare.com/"));
        assert!(!is_valid_delay_test_url(""));
        assert!(!is_valid_delay_test_url("https://"));
        assert!(!is_valid_delay_test_url("ftp://example.com"));
        assert!(!is_valid_delay_test_url("https://example.com/with space"));
    }
}
