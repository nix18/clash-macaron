use crate::i18n::{I18n, TextKey};
use crate::icons::{
    compact_ghost_button, compact_secondary_button, icon_primary_button, icon_secondary_button,
    neutral_tag, ui_icon, VectorIcon,
};
use crate::macaron_art::paint_cloud_network_spot;
use crate::primitives::{
    dismissible_notice_banner, info_tiles_grid, macaron_pill_badge, segmented_control, split_row,
    text_input_box, wavy_divider, InlineNoticeTracker,
};
use crate::theme::{
    tint_fill, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_MICRO, FONT_TITLE,
};
use crate::views::{measure_macaron_pill_width, toggle_switch};
use cp_types::{
    compare_core_version_tuple, core_versions_match, format_bytes, format_nameserver_policy_text,
    is_core_version_up_to_date, normalize_core_version, normalize_route_exclude_cidr,
    parse_nameserver_policy_text, AppLanguage, AppUpdateStatus, ClashRsRepoSource, CoreCommand,
    CoreVariant, DesktopWidgetSize, FindProcessMode, MihomoDnsConfig, MihomoSnifferConfig,
    OpenDirTarget, SmartCoreStrategy, SysProxyConfig, ThemeMode, TunConfig, UiSnapshot,
    UpdateCheckInterval, DEFAULT_PAC_SCRIPT, DEFAULT_PRIVATE_ROUTE_EXCLUDES,
};
use egui::{
    pos2, vec2, Align, ComboBox, CornerRadius, DragValue, Frame, Layout, Margin, RichText,
    ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, TextStyle, TextWrapMode, Ui,
    WidgetText,
};
use parking_lot::RwLock;
use std::hash::Hash;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TunStackChoice {
    Mixed,
    Gvisor,
    System,
}

impl TunStackChoice {
    fn from_str_lossy(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("gvisor") {
            Self::Gvisor
        } else if raw.eq_ignore_ascii_case("system") {
            Self::System
        } else {
            Self::Mixed
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Mixed => "mixed",
            Self::Gvisor => "gvisor",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DnsEnhancedChoice {
    FakeIp,
    RedirHost,
    Normal,
}

impl DnsEnhancedChoice {
    fn from_str_lossy(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("redir-host") {
            Self::RedirHost
        } else if raw.eq_ignore_ascii_case("normal") {
            Self::Normal
        } else {
            Self::FakeIp
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::FakeIp => "fake-ip",
            Self::RedirHost => "redir-host",
            Self::Normal => "normal",
        }
    }
}

pub struct SettingsViewState {
    initialized: bool,
    // Ports
    last_ext_ports: (u16, u16, u16, bool),
    pub mixed_port: u16,
    pub socks_port: u16,
    pub http_port: u16,
    pub allow_lan: bool,
    // Benchmark
    last_ext_bench: (String, u32, usize),
    pub delay_test_url: String,
    pub delay_test_timeout: u32,
    pub delay_test_concurrency: usize,
    // App Update Mirror Proxy
    last_ext_github_proxy: String,
    pub github_proxy_draft: String,
    // Core Channel Panel Selection & Collapsible Historical Tag Pickers
    last_ext_core: CoreVariant,
    pub selected_core_panel: Option<CoreVariant>,
    pub selected_mihomo_tag: String,
    pub mihomo_tag_filter: String,
    pub show_mihomo_history: bool,
    pub show_clash_rs_history: bool,
    pub clash_rs_tag_filter: String,
    pub selected_clash_rs_tag: String,
    pub last_clash_rs_source: Option<ClashRsRepoSource>,
    pub last_core_panel_tab: Option<CoreVariant>,
    // System Proxy & PAC
    last_ext_sysproxy_sig: String,
    pub sysproxy_mode: String,
    pub sysproxy_host: String,
    pub sysproxy_bypass_text: String,
    pub sysproxy_pac_script: String,
    // TUN Advanced
    last_ext_tun_sig: String,
    pub tun_stack: String,
    pub tun_mtu: u32,
    pub tun_auto_route: bool,
    pub tun_strict_route: bool,
    pub tun_auto_detect_interface: bool,
    pub tun_dns_hijack_text: String,
    pub tun_route_exclude_text: String,
    // DNS & Sniffer
    last_ext_dns_sniff_sig: String,
    pub control_dns: bool,
    pub use_nameserver_policy: bool,
    pub dns_fake_ip_bypass_text: String,
    pub dns_enhanced_mode: String,
    pub dns_ipv6: bool,
    pub dns_fake_ip_range: String,
    pub dns_fake_ip_filter_text: String,
    pub dns_default_ns_text: String,
    pub dns_nameserver_text: String,
    pub dns_nameserver_policy_text: String,
    pub dns_policy_draft_domain: String,
    pub dns_policy_draft_servers: String,
    pub control_sniff: bool,
    pub sniff_parse_pure_ip: bool,
    pub sniff_override_destination: bool,
    // Inline notice trackers (hover-paused auto-dismiss + manual close)
    core_notice_tracker: InlineNoticeTracker,
    app_notice_tracker: InlineNoticeTracker,
}

impl Default for SettingsViewState {
    fn default() -> Self {
        let def_dns = MihomoDnsConfig::default();
        let def_sys = SysProxyConfig::default();
        let def_tun = TunConfig::default();
        let def_sniff = MihomoSnifferConfig::default();
        Self {
            initialized: false,
            last_ext_ports: (7890, 0, 0, false),
            mixed_port: 7890,
            socks_port: 0,
            http_port: 0,
            allow_lan: false,
            last_ext_bench: (String::new(), 5000, 32),
            delay_test_url: "https://www.gstatic.com/generate_204".to_string(),
            delay_test_timeout: 5000,
            delay_test_concurrency: 32,
            last_ext_github_proxy: String::new(),
            github_proxy_draft: String::new(),
            last_ext_core: CoreVariant::ClashRs,
            selected_core_panel: None,
            selected_mihomo_tag: String::new(),
            mihomo_tag_filter: String::new(),
            show_mihomo_history: false,
            show_clash_rs_history: false,
            clash_rs_tag_filter: String::new(),
            selected_clash_rs_tag: String::new(),
            last_clash_rs_source: None,
            last_core_panel_tab: None,
            last_ext_sysproxy_sig: String::new(),
            sysproxy_mode: def_sys.mode,
            sysproxy_host: "127.0.0.1".to_string(),
            sysproxy_bypass_text: def_sys.bypass.join(", "),
            sysproxy_pac_script: DEFAULT_PAC_SCRIPT.trim().to_string(),
            last_ext_tun_sig: String::new(),
            tun_stack: def_tun.stack,
            tun_mtu: def_tun.mtu,
            tun_auto_route: def_tun.auto_route,
            tun_strict_route: def_tun.strict_route,
            tun_auto_detect_interface: def_tun.auto_detect_interface,
            tun_dns_hijack_text: def_tun.dns_hijack.join(", "),
            tun_route_exclude_text: def_tun.route_exclude_address.join("\n"),
            last_ext_dns_sniff_sig: String::new(),
            control_dns: false,
            use_nameserver_policy: false,
            dns_fake_ip_bypass_text: String::new(),
            dns_enhanced_mode: def_dns.enhanced_mode,
            dns_ipv6: def_dns.ipv6,
            dns_fake_ip_range: def_dns.fake_ip_range,
            dns_fake_ip_filter_text: def_dns.fake_ip_filter.join(", "),
            dns_default_ns_text: def_dns.default_nameserver.join(", "),
            dns_nameserver_text: def_dns.nameserver.join("\n"),
            dns_nameserver_policy_text: format_nameserver_policy_text(&def_dns.nameserver_policy),
            dns_policy_draft_domain: String::new(),
            dns_policy_draft_servers: String::new(),
            control_sniff: true,
            sniff_parse_pure_ip: def_sniff.parse_pure_ip,
            sniff_override_destination: def_sniff.override_destination,
            core_notice_tracker: InlineNoticeTracker::default(),
            app_notice_tracker: InlineNoticeTracker::default(),
        }
    }
}

impl SettingsViewState {
    fn sync_drafts_if_external_changed(&mut self, snap: &UiSnapshot) {
        let ext_ports = (
            snap.mihomo_config.mixed_port,
            snap.mihomo_config.socks_port,
            snap.mihomo_config.port,
            snap.mihomo_config.allow_lan,
        );
        let ext_bench = (
            snap.app_config.delay_test_url.clone(),
            snap.app_config.delay_test_timeout,
            snap.app_config.delay_test_concurrency,
        );

        if !self.initialized || self.last_ext_ports != ext_ports {
            self.mixed_port = ext_ports.0;
            self.socks_port = ext_ports.1;
            self.http_port = ext_ports.2;
            self.allow_lan = ext_ports.3;
            self.last_ext_ports = ext_ports;
        }
        if !self.initialized || self.last_ext_bench != ext_bench {
            self.delay_test_url = ext_bench.0.clone();
            self.delay_test_timeout = ext_bench.1;
            self.delay_test_concurrency = ext_bench.2;
            self.last_ext_bench = ext_bench;
        }

        if !self.initialized || self.last_ext_github_proxy != snap.app_config.github_proxy {
            self.github_proxy_draft = snap.app_config.github_proxy.clone();
            self.last_ext_github_proxy = snap.app_config.github_proxy.clone();
        }

        if !self.initialized {
            self.last_ext_core = snap.app_config.core;
        } else if self.last_ext_core != snap.app_config.core {
            self.last_ext_core = snap.app_config.core;
            self.selected_core_panel = None;
        }

        if self.selected_mihomo_tag.trim().is_empty() {
            if let Some(installed) = snap
                .core_update
                .specific_version
                .as_deref()
                .or(snap.app_config.specific_core_version.as_deref())
                .filter(|s| !s.trim().is_empty())
            {
                self.selected_mihomo_tag = installed.to_string();
            } else if let Some(first_tag) = snap.core_update.available_tags.first() {
                self.selected_mihomo_tag = first_tag.clone();
            }
        }

        let sp = &snap.app_config.sys_proxy;
        let sp_sig = format!(
            "{}|{:?}|{:?}|{}",
            sp.mode,
            sp.host,
            sp.bypass,
            sp.effective_pac_template()
        );
        if !self.initialized || self.last_ext_sysproxy_sig != sp_sig {
            self.sysproxy_mode = if sp.is_auto_mode() {
                "auto".to_string()
            } else {
                "manual".to_string()
            };
            self.sysproxy_host = sp.resolved_host().to_string();
            self.sysproxy_bypass_text = sp.bypass.join(", ");
            self.sysproxy_pac_script = sp.effective_pac_template().trim().to_string();
            self.last_ext_sysproxy_sig = sp_sig;
        }

        let tun = &snap.mihomo_config.tun;
        let tun_sig = format!(
            "{}|{}|{}|{}|{}|{:?}|{:?}",
            tun.stack,
            tun.mtu,
            tun.auto_route,
            tun.strict_route,
            tun.auto_detect_interface,
            tun.dns_hijack,
            tun.route_exclude_address
        );
        if !self.initialized || self.last_ext_tun_sig != tun_sig {
            self.tun_stack = tun.stack.to_ascii_lowercase();
            self.tun_mtu = tun.mtu;
            self.tun_auto_route = tun.auto_route;
            self.tun_strict_route = tun.strict_route;
            self.tun_auto_detect_interface = tun.auto_detect_interface;
            self.tun_dns_hijack_text = tun.dns_hijack.join(", ");
            self.tun_route_exclude_text = tun.route_exclude_address.join("\n");
            self.last_ext_tun_sig = tun_sig;
        }

        let eff_dns = snap.mihomo_config.dns.clone().unwrap_or_default();
        let eff_sniff = snap.mihomo_config.sniffer.clone().unwrap_or_default();
        let ext_control_dns = snap
            .app_config
            .extra
            .get("controlDns")
            .and_then(serde_yaml_ng::Value::as_bool)
            .unwrap_or(snap.app_config.control_dns);
        let ext_use_ns_policy = snap
            .app_config
            .extra
            .get("useNameserverPolicy")
            .and_then(serde_yaml_ng::Value::as_bool)
            .unwrap_or(snap.app_config.use_nameserver_policy);
        let ext_control_sniff = snap
            .app_config
            .extra
            .get("controlSniff")
            .and_then(serde_yaml_ng::Value::as_bool)
            .unwrap_or(snap.app_config.control_sniff);
        let ext_fake_ip_bypass: Vec<String> = if !snap.app_config.dns_fake_ip_bypass.is_empty() {
            snap.app_config.dns_fake_ip_bypass.clone()
        } else {
            snap.app_config
                .extra
                .get("dnsFakeIpBypass")
                .and_then(serde_yaml_ng::Value::as_sequence)
                .map(|seq| {
                    seq.iter()
                        .filter_map(serde_yaml_ng::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        let dns_sig = format!(
            "{}|{}|{:?}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{}|{}|{}",
            ext_control_dns,
            ext_use_ns_policy,
            ext_fake_ip_bypass,
            eff_dns.enhanced_mode,
            eff_dns.ipv6,
            eff_dns.fake_ip_range,
            eff_dns.fake_ip_filter,
            eff_dns.default_nameserver,
            eff_dns.nameserver,
            eff_dns.nameserver_policy,
            ext_control_sniff,
            eff_sniff.parse_pure_ip,
            eff_sniff.override_destination
        );
        if !self.initialized || self.last_ext_dns_sniff_sig != dns_sig {
            self.control_dns = ext_control_dns;
            self.use_nameserver_policy = ext_use_ns_policy;
            self.dns_fake_ip_bypass_text = ext_fake_ip_bypass.join(", ");
            self.dns_enhanced_mode = eff_dns.enhanced_mode;
            self.dns_ipv6 = eff_dns.ipv6;
            self.dns_fake_ip_range = eff_dns.fake_ip_range;
            self.dns_fake_ip_filter_text = eff_dns.fake_ip_filter.join(", ");
            self.dns_default_ns_text = eff_dns.default_nameserver.join(", ");
            self.dns_nameserver_text = eff_dns.nameserver.join("\n");
            self.dns_nameserver_policy_text =
                format_nameserver_policy_text(&eff_dns.nameserver_policy);
            self.control_sniff = ext_control_sniff;
            self.sniff_parse_pure_ip = eff_sniff.parse_pure_ip;
            self.sniff_override_destination = eff_sniff.override_destination;
            self.last_ext_dns_sniff_sig = dns_sig;
        }

        self.initialized = true;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        self.sync_drafts_if_external_changed(snap);

        ScrollArea::vertical()
            .id_salt("cp_settings_scroll")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(2.0);
                let full_w = ui.available_width();
                let col_w = (full_w - 8.0).clamp(320.0, 880.0);
                let pad_left = ((full_w - 8.0 - col_w) * 0.5).floor().max(0.0);

                ui.horizontal(|ui| {
                    if pad_left > 0.0 {
                        ui.add_space(pad_left);
                    }
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.set_max_width(col_w);

                        // 1. Clean Top Runtime Summary Card
                        self.render_runtime_summary_card(ui, snap, palette, i18n);
                        ui.add_space(18.0);

                        // 2. Startup & Window Behavior
                        self.render_startup_window_section(
                            ui,
                            snap,
                            snapshot_lock,
                            palette,
                            i18n,
                            cmd_tx,
                        );
                        ui.add_space(18.0);

                        // 3. Appearance & Desktop Floating Capsule
                        self.render_appearance_floating_section(
                            ui,
                            snap,
                            snapshot_lock,
                            palette,
                            i18n,
                            cmd_tx,
                        );
                        ui.add_space(18.0);

                        // 4. Proxy & Latency Preferences
                        self.render_proxy_latency_section(
                            ui,
                            col_w,
                            snap,
                            snapshot_lock,
                            palette,
                            i18n,
                            cmd_tx,
                        );
                        ui.add_space(18.0);

                        // 5. Mihomo Kernel Management (State-Driven) & Dynamic Smart Routing
                        self.render_core_smart_section(
                            ui,
                            snap,
                            snapshot_lock,
                            palette,
                            i18n,
                            cmd_tx,
                        );
                        ui.add_space(18.0);

                        // 4. App Update Card (nix18/clash-macaron)
                        self.render_app_update_section(
                            ui,
                            col_w,
                            snap,
                            snapshot_lock,
                            palette,
                            i18n,
                            cmd_tx,
                        );
                        ui.add_space(18.0);

                        // 5. Network & Listening Ports
                        self.render_network_ports_section(ui, snap, palette, i18n, cmd_tx);
                        ui.add_space(18.0);

                        // 6. System Proxy & PAC
                        self.render_sysproxy_pac_section(ui, snap, palette, i18n, cmd_tx);
                        ui.add_space(18.0);

                        // 7. TUN Interface
                        self.render_tun_section(ui, col_w, snap, palette, i18n, cmd_tx);
                        ui.add_space(18.0);

                        // 8. DNS & Sniffer
                        self.render_dns_sniffer_section(ui, col_w, snap, palette, i18n, cmd_tx);
                        ui.add_space(18.0);

                        // 9. Directories & Diagnostics
                        self.render_about_directories_section(ui, snap, palette, i18n, cmd_tx);
                        ui.add_space(20.0);
                    });
                });
            });
    }

    fn render_runtime_summary_card(
        &self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
    ) {
        let app_ver = format_display_version(&snap.display_version);
        let specific_tag = snap
            .core_update
            .specific_version
            .as_deref()
            .or(snap.app_config.specific_core_version.as_deref())
            .filter(|s| !s.trim().is_empty());

        let core_ver = if !snap.core_version.is_empty() {
            let stem = snap.app_config.core.executable_stem();
            match super::strip_core_version_prefix(stem, &snap.core_version) {
                Some(clean_ver) => format!("{stem} {clean_ver}"),
                None => stem.to_string(),
            }
        } else if snap.app_config.core == CoreVariant::MihomoSpecific {
            match specific_tag {
                Some(tag) => format!("mihomo-specific {tag}"),
                None => "mihomo-specific".to_string(),
            }
        } else {
            snap.app_config.core.executable_stem().to_string()
        };

        let gui_bytes = if snap.metrics.gui_private_bytes > 0 {
            snap.metrics.gui_private_bytes
        } else {
            snap.metrics.gui_rss_bytes
        };
        let gui_mem = if gui_bytes > 0 {
            format_bytes(gui_bytes)
        } else {
            "-".to_string()
        };
        let core_mem = if snap.metrics.core_inuse_bytes > 0 {
            format_bytes(snap.metrics.core_inuse_bytes)
        } else {
            "-".to_string()
        };
        let mem_summary = if i18n.is_zh() {
            format!("界面 {gui_mem} · 内核 {core_mem}")
        } else {
            format!("UI {gui_mem} · Core {core_mem}")
        };

        let startup_summary = if snap.metrics.startup_ms > 0 {
            format!("{} ms", snap.metrics.startup_ms)
        } else {
            "-".to_string()
        };

        let mode_txt = if snap.metrics.is_portable {
            i18n.tr(TextKey::PortableMode)
        } else {
            i18n.tr(TextKey::StandardMode)
        };
        let priv_txt = if snap.metrics.is_elevated {
            i18n.tr(TextKey::PrivilegeElevated)
        } else {
            i18n.tr(TextKey::PrivilegeStandard)
        };

        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;

            split_row(
                ui,
                "cp_settings_runtime_summary_hdr",
                74.0,
                142.0,
                460.0,
                |ui, left_w| {
                    ui.vertical(|ui| {
                        ui.set_max_width(left_w);
                        ui.spacing_mut().item_spacing.y = 6.0;

                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                            ui.label(
                                RichText::new(i18n.tr(TextKey::AppTitle))
                                    .size(FONT_TITLE)
                                    .strong()
                                    .color(palette.text_primary),
                            );
                            macaron_pill_badge(ui, &app_ver, palette.lavender);
                            if snap.core_running {
                                macaron_pill_badge(ui, i18n.tr(TextKey::CoreRunning), palette.mint);
                            } else {
                                macaron_pill_badge(
                                    ui,
                                    i18n.tr(TextKey::CoreStopped),
                                    palette.sakura,
                                );
                            }
                        });

                        let env_line = if i18n.is_zh() {
                            format!(
                                "{mode_txt} · {priv_txt} · 监听端口 :{}",
                                snap.mihomo_config.mixed_port
                            )
                        } else {
                            format!(
                                "{mode_txt} · {priv_txt} · Port :{}",
                                snap.mihomo_config.mixed_port
                            )
                        };
                        ui.label(
                            RichText::new(env_line)
                                .size(FONT_CAPTION)
                                .color(palette.text_secondary),
                        );

                        if !snap.upstream_version.is_empty() {
                            let base_line = if i18n.is_zh() {
                                format!(
                                    "兼容配置基线 v{} · 发布仓库 {}",
                                    snap.upstream_version,
                                    effective_release_repo(snap)
                                )
                            } else {
                                format!(
                                    "Config schema v{} · Repo {}",
                                    snap.upstream_version,
                                    effective_release_repo(snap)
                                )
                            };
                            ui.label(
                                RichText::new(base_line)
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.text_muted),
                            );
                        }
                    });
                },
                |ui| {
                    let (spot_rect, _) = ui.allocate_exact_size(vec2(140.0, 74.0), Sense::hover());
                    paint_cloud_network_spot(ui.painter(), spot_rect, palette);
                },
            );

            wavy_divider(ui, palette);

            let fields = [
                (
                    if i18n.is_zh() {
                        "应用版本"
                    } else {
                        "App Version"
                    },
                    app_ver.as_str(),
                ),
                (
                    if i18n.is_zh() {
                        "运行内核"
                    } else {
                        "Active Core"
                    },
                    core_ver.as_str(),
                ),
                (
                    if i18n.is_zh() {
                        "内存占用"
                    } else {
                        "Memory Usage"
                    },
                    mem_summary.as_str(),
                ),
                (
                    if i18n.is_zh() {
                        "启动耗时"
                    } else {
                        "Startup"
                    },
                    startup_summary.as_str(),
                ),
            ];
            info_tiles_grid(ui, "cp_settings_top_runtime_tiles", &fields, 175.0, palette);
        });
    }

    fn render_startup_window_section(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        settings_section_header(
            ui,
            "sec_hdr_startup_window",
            if i18n.is_zh() {
                "启动与窗口行为"
            } else {
                "Startup & Window"
            },
            0.0,
            palette,
            |_| {},
        );

        let mut next_lang = snap.app_config.language;
        let mut silent_start = snap.app_config.silent_start;
        let mut release_on_close = snap.app_config.release_window_on_close;
        let mut instant_changed = false;

        settings_group_card(ui, palette, |ui| {
            let lang_opts = [
                (AppLanguage::ZhCn, "简体中文"),
                (AppLanguage::EnUs, "English"),
            ];
            let lang_w = measure_segmented_width(ui, next_lang, &lang_opts);
            settings_row(
                ui,
                "row_startup_lang",
                i18n.tr(TextKey::LanguageLabel),
                None,
                lang_w,
                false,
                palette,
                |ui| {
                    if let Some(lang) = segmented_control(ui, next_lang, &lang_opts, palette) {
                        next_lang = lang;
                        instant_changed = true;
                    }
                },
            );

            settings_row(
                ui,
                "row_startup_auto_launch",
                if i18n.is_zh() {
                    "开机自动启动"
                } else {
                    "Launch at Login"
                },
                Some(if i18n.is_zh() {
                    "登录系统时自动启动 Clash Macaron（Windows 任务计划/注册表 · macOS LaunchAgent · Linux Autostart）"
                } else {
                    "Automatically launch Clash Macaron on system login"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    let mut auto_launch = snap.auto_launch_enabled;
                    if toggle_switch(ui, &mut auto_launch, palette).changed() {
                        let _ = cmd_tx.send(CoreCommand::ToggleAutoLaunch(auto_launch));
                    }
                },
            );

            settings_row(
                ui,
                "row_startup_silent_start",
                if i18n.is_zh() {
                    "启动时隐藏主窗口（静默启动至托盘）"
                } else {
                    "Start hidden in tray (Silent Start)"
                },
                Some(if i18n.is_zh() {
                    "默认关闭：启动后直接显示主界面；开启后启动自动隐藏至托盘"
                } else {
                    "Off by default: show main window on launch; enable to start hidden in tray"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut silent_start, palette).changed() {
                        instant_changed = true;
                    }
                },
            );

            settings_row(
                ui,
                "row_startup_tray_close",
                if i18n.is_zh() {
                    "关闭窗口至托盘释放内存"
                } else {
                    "Release render resources when hidden"
                },
                Some(if i18n.is_zh() {
                    if cfg!(windows) {
                        "关闭主窗口时最小化至托盘；最小化或关闭时回收后台渲染内存"
                    } else {
                        "关闭主窗口时最小化至托盘并回收后台渲染内存"
                    }
                } else if cfg!(windows) {
                    "Minimize to tray on close; release background rendering memory on minimize or close"
                } else {
                    "Minimize to tray on close and trim background memory pages"
                }),
                36.0,
                true,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut release_on_close, palette).changed() {
                        instant_changed = true;
                    }
                },
            );
        });

        if instant_changed {
            dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                cfg.language = next_lang;
                cfg.silent_start = silent_start;
                cfg.release_window_on_close = release_on_close;
            });
        }
    }

    fn render_appearance_floating_section(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        settings_section_header(
            ui,
            "sec_hdr_appearance_floating",
            if i18n.is_zh() {
                "外观与桌面悬浮窗"
            } else {
                "Appearance & Floating Capsule"
            },
            0.0,
            palette,
            |_| {},
        );

        let mut next_theme = snap.app_config.app_theme;
        let mut use_window_frame = snap.app_config.use_window_frame;
        let mut show_float = snap.app_config.show_floating_window;
        let mut spin_float = snap.app_config.spin_floating_icon;
        let mut disable_anims = snap.app_config.disable_animations;
        let mut show_widget = snap.app_config.show_desktop_widget;
        let mut widget_size = snap.app_config.desktop_widget_size;
        let mut widget_pin = snap.app_config.desktop_widget_pin_desktop;
        let mut widget_locked = snap.app_config.desktop_widget_locked;
        let mut instant_changed = false;

        settings_group_card(ui, palette, |ui| {
            let theme_opts = [
                (
                    ThemeMode::System,
                    if i18n.is_zh() {
                        "跟随系统"
                    } else {
                        "System"
                    },
                ),
                (
                    ThemeMode::Light,
                    if i18n.is_zh() {
                        "燕麦奶霜"
                    } else {
                        "Oat Cream"
                    },
                ),
                (
                    ThemeMode::Dark,
                    if i18n.is_zh() {
                        "午夜可可"
                    } else {
                        "Midnight Cocoa"
                    },
                ),
            ];
            let theme_w = measure_segmented_width(ui, next_theme, &theme_opts);
            settings_row(
                ui,
                "row_appear_theme",
                i18n.tr(TextKey::ThemeLabel),
                Some(if i18n.is_zh() {
                    "在浅色燕麦奶霜与深色午夜可可护眼主题间切换"
                } else {
                    "Switch between Oat Cream light and Midnight Cocoa dark eye-comfort themes"
                }),
                theme_w,
                false,
                palette,
                |ui| {
                    if let Some(th) = segmented_control(ui, next_theme, &theme_opts, palette) {
                        next_theme = th;
                        instant_changed = true;
                    }
                },
            );

            settings_row(
                ui,
                "row_appear_native_frame",
                if i18n.is_zh() {
                    "使用系统原生标题栏"
                } else {
                    "Use native OS titlebar"
                },
                Some(if i18n.is_zh() {
                    "启用系统默认窗口边框与标题栏（重启应用后生效）"
                } else {
                    "Use standard OS window decorations and titlebar (restart required)"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut use_window_frame, palette).changed() {
                        instant_changed = true;
                    }
                },
            );

            settings_row(
                ui,
                "row_appear_float",
                if i18n.is_zh() {
                    "桌面悬浮窗"
                } else {
                    "Floating speed capsule"
                },
                Some(if i18n.is_zh() {
                    "在桌面悬浮展示实时速率、代理状态与当前出站模式"
                } else {
                    "Show floating desktop capsule with live speed, proxy status, and active mode"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut show_float, palette).changed() {
                        instant_changed = true;
                    }
                },
            );

            settings_row(
                ui,
                "row_appear_float_spin",
                if i18n.is_zh() {
                    "悬浮窗图标随流量旋转"
                } else {
                    "Rotate capsule icon on traffic"
                },
                Some(if i18n.is_zh() {
                    "存在实时网络吞吐时让悬浮窗图标缓慢旋转提示"
                } else {
                    "Gently rotate the capsule icon while network traffic is active"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut spin_float, palette).changed() {
                        instant_changed = true;
                    }
                },
            );

            settings_row(
                ui,
                "row_appear_disable_anim",
                if i18n.is_zh() {
                    "减弱界面微动效"
                } else {
                    "Reduce UI animations"
                },
                Some(if i18n.is_zh() {
                    "减少界面过渡动画以保持低开销静态显示"
                } else {
                    "Minimize interface transition animations for lower overhead"
                }),
                36.0,
                true,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut disable_anims, palette).changed() {
                        instant_changed = true;
                    }
                },
            );
        });

        ui.add_space(18.0);

        settings_section_header(
            ui,
            "sec_hdr_desktop_widget",
            if i18n.is_zh() {
                "桌面小组件（Shadowrocket × 马卡龙风格）"
            } else {
                "Desktop Widget (Shadowrocket × Macaron)"
            },
            0.0,
            palette,
            |_| {},
        );

        settings_group_card(ui, palette, |ui| {
            settings_row(
                ui,
                "row_widget_enable",
                i18n.tr(TextKey::DesktopWidget),
                Some(if i18n.is_zh() {
                    "独立马卡龙桌面控制卡，默认全局置顶并支持小 / 中 / 大三档尺寸与单节点测速"
                } else {
                    "Standalone Macaron desktop card; floats always on top by default with S/M/L sizes and single-node ping"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut show_widget, palette).changed() {
                        instant_changed = true;
                    }
                },
            );

            let size_opts = [
                (
                    DesktopWidgetSize::Small,
                    i18n.tr(TextKey::DesktopWidgetSizeSmall),
                ),
                (
                    DesktopWidgetSize::Medium,
                    i18n.tr(TextKey::DesktopWidgetSizeMedium),
                ),
                (
                    DesktopWidgetSize::Large,
                    i18n.tr(TextKey::DesktopWidgetSizeLarge),
                ),
            ];
            let size_w = measure_segmented_width(ui, widget_size, &size_opts);
            settings_row(
                ui,
                "row_widget_size",
                i18n.tr(TextKey::DesktopWidgetSizeLabel),
                Some(if i18n.is_zh() {
                    "遵循 Apple 标准三档桌面小组件尺寸，支持一键循环切换"
                } else {
                    "Standard Apple desktop widget sizes; cycle directly from the widget"
                }),
                size_w,
                false,
                palette,
                |ui| {
                    if let Some(next_sz) = segmented_control(ui, widget_size, &size_opts, palette) {
                        widget_size = next_sz;
                        instant_changed = true;
                    }
                },
            );

            let mut widget_always_on_top = !widget_pin;
            settings_row(
                ui,
                "row_widget_pin_desktop",
                i18n.tr(TextKey::DesktopWidgetAlwaysOnTop),
                Some(if i18n.is_zh() {
                    "默认开启（与悬浮窗一致），小 / 中 / 大三种尺寸共享生效；关闭后贴靠桌面壁纸层"
                } else {
                    "Enabled by default (matching Floating Pill) across S/M/L sizes; turn off to pin to the desktop layer"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut widget_always_on_top, palette).changed() {
                        widget_pin = !widget_always_on_top;
                        instant_changed = true;
                    }
                },
            );

            settings_row(
                ui,
                "row_widget_locked",
                i18n.tr(TextKey::DesktopWidgetLockPosition),
                Some(if i18n.is_zh() {
                    "锁定小组件坐标防止误触拖拽移动"
                } else {
                    "Lock widget position to prevent accidental dragging"
                }),
                36.0,
                true,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut widget_locked, palette).changed() {
                        instant_changed = true;
                    }
                },
            );
        });

        if instant_changed {
            dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                cfg.app_theme = next_theme;
                cfg.use_window_frame = use_window_frame;
                cfg.show_floating_window = show_float;
                cfg.spin_floating_icon = spin_float;
                cfg.disable_animations = disable_anims;
                cfg.show_desktop_widget = show_widget;
                cfg.desktop_widget_size = widget_size;
                cfg.desktop_widget_pin_desktop = widget_pin;
                cfg.desktop_widget_locked = widget_locked;
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_proxy_latency_section(
        &mut self,
        ui: &mut Ui,
        col_w: f32,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let trimmed_url = self.delay_test_url.trim().to_string();
        let url_valid = is_valid_delay_test_url(&trimmed_url);
        let save_lbl = i18n.tr(TextKey::SavePreferences);
        let save_w = measure_btn_width(ui, false, save_lbl, true);

        settings_section_header(
            ui,
            "sec_hdr_proxy_latency",
            if i18n.is_zh() {
                "代理与测速偏好"
            } else {
                "Proxy & Latency Preferences"
            },
            save_w,
            palette,
            |ui| {
                ui.add_enabled_ui(url_valid, |ui| {
                    if icon_primary_button(ui, None, save_lbl, palette).clicked() {
                        let timeout = self.delay_test_timeout.clamp(500, 30_000);
                        let concurrency = self.delay_test_concurrency.clamp(1, 64);
                        self.delay_test_url = trimmed_url.clone();
                        self.delay_test_timeout = timeout;
                        self.delay_test_concurrency = concurrency;
                        self.last_ext_bench = (trimmed_url.clone(), timeout, concurrency);
                        dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                            cfg.delay_test_url = trimmed_url.clone();
                            cfg.delay_test_timeout = timeout;
                            cfg.delay_test_concurrency = concurrency;
                        });
                    }
                });
            },
        );

        let mut hide_unavailable = snap.app_config.hide_unavailable_proxies;
        let mut hide_changed = false;

        settings_group_card(ui, palette, |ui| {
            settings_row(
                ui,
                "row_proxy_hide_unavail",
                if i18n.is_zh() {
                    "隐藏不可用节点"
                } else {
                    "Hide unavailable proxies"
                },
                Some(if i18n.is_zh() {
                    "在策略组节点列表中自动隐藏超时或离线节点"
                } else {
                    "Filter out timed-out or offline nodes in proxy group views"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    if toggle_switch(ui, &mut hide_unavailable, palette).changed() {
                        hide_changed = true;
                    }
                },
            );

            let url_box_w = ((col_w - 32.0) * 0.54).clamp(296.0, 380.0);
            let url_sub = if !url_valid {
                Some(if i18n.is_zh() {
                    "请输入以 http:// 或 https:// 开头的有效测试地址"
                } else {
                    "Must start with http:// or https:// without spaces"
                })
            } else {
                None
            };
            settings_row(
                ui,
                "row_proxy_delay_url",
                i18n.tr(TextKey::DelayTestUrlLabel),
                url_sub,
                url_box_w,
                false,
                palette,
                |ui| {
                    text_input_box(
                        ui,
                        &mut self.delay_test_url,
                        "https://www.gstatic.com/generate_204",
                        url_box_w,
                        palette,
                    );
                },
            );

            settings_row(
                ui,
                "row_proxy_delay_timeout",
                i18n.tr(TextKey::DelayTestTimeoutLabel),
                None,
                96.0,
                false,
                palette,
                |ui| {
                    ui.add_sized(
                        [96.0, CONTROL_HEIGHT],
                        DragValue::new(&mut self.delay_test_timeout)
                            .range(500..=30_000)
                            .speed(100),
                    );
                },
            );

            settings_row(
                ui,
                "row_proxy_delay_conc",
                i18n.tr(TextKey::DelayTestConcurrencyLabel),
                None,
                96.0,
                true,
                palette,
                |ui| {
                    ui.add_sized(
                        [96.0, CONTROL_HEIGHT],
                        DragValue::new(&mut self.delay_test_concurrency).range(1..=64),
                    );
                },
            );
        });

        if hide_changed {
            dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                cfg.hide_unavailable_proxies = hide_unavailable;
            });
        }
    }

    fn render_core_smart_section(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let reload_lbl = i18n.tr(TextKey::ReloadCore);
        let hdr_right_w = measure_btn_width(ui, true, reload_lbl, false);

        let core_op_busy = snap.core_update.installing_clash_rs
            || snap.core_update.installing_tag.is_some()
            || snap.core_update.clash_rs_installing_tag.is_some()
            || snap.core_update.upgrading;
        settings_section_header(
            ui,
            "sec_hdr_core_smart",
            if i18n.is_zh() {
                "内核管理"
            } else {
                "Core Management"
            },
            hdr_right_w,
            palette,
            |ui| {
                ui.add_enabled_ui(!core_op_busy, |ui| {
                    if icon_secondary_button(ui, Some(VectorIcon::Refresh), reload_lbl, palette)
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::RestartCore);
                    }
                });
            },
        );

        // Use disk-verified `core_update.specific_version` so stale `config.yaml` entries
        // never deadlock the historical version picker when `cores/mihomo-specific` is absent.
        let installed_specific = snap
            .core_update
            .specific_version
            .as_deref()
            .filter(|s| !s.trim().is_empty());

        let active_tab = snap.app_config.core.ui_channel();
        let displayed_tab = self
            .selected_core_panel
            .map(CoreVariant::ui_channel)
            .unwrap_or(active_tab);

        if self.last_clash_rs_source != Some(snap.app_config.clash_rs_source) {
            if self.last_clash_rs_source.is_some() {
                self.selected_clash_rs_tag.clear();
                self.clash_rs_tag_filter.clear();
            }
            self.last_clash_rs_source = Some(snap.app_config.clash_rs_source);
        }
        if self.last_core_panel_tab != Some(displayed_tab) {
            self.core_notice_tracker.reset();
            self.last_core_panel_tab = Some(displayed_tab);
        }

        let show_smart_panel = displayed_tab == CoreVariant::MihomoSmart;
        let core_source = classify_core_source(snap.active_core_path.as_deref(), &snap.data_dir);

        let mut smart_override = snap.app_config.enable_smart_override;
        let mut light_gbm = snap.app_config.smart_core_use_light_gbm;
        let mut collect_data = snap.app_config.smart_core_collect_data;
        let mut strategy = snap.app_config.smart_core_strategy;
        let mut smart_changed = false;

        settings_group_card(ui, palette, |ui| {
            // 1. Core Channel Selector Header + Active Version & Source Pills + Open Core Dir Shortcut
            let variant_resp =
                Frame::new()
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 8.0;

                        let open_dir_lbl = if i18n.is_zh() {
                            "打开内核目录"
                        } else {
                            "Open Core Dir"
                        };
                        let open_dir_w = measure_compact_btn_width(ui, true, open_dir_lbl) + 2.0;

                        split_row(
                            ui,
                            "cp_settings_core_top_bar",
                            24.0,
                            open_dir_w,
                            360.0,
                            |ui, left_w| {
                                ui.scope(|ui| {
                                    ui.set_max_width(left_w);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                        ui.label(
                                            RichText::new(i18n.tr(TextKey::CoreVariantLabel))
                                                .size(FONT_BODY)
                                                .strong()
                                                .color(palette.text_primary),
                                        );
                                        if !snap.core_version.trim().is_empty() {
                                            macaron_pill_badge(
                                                ui,
                                                &format!(
                                                    "{}: {}",
                                                    if i18n.is_zh() { "当前" } else { "Active" },
                                                    snap.core_version.trim()
                                                ),
                                                palette.mint,
                                            );
                                        }
                                        if let Some(source) = core_source {
                                            let (src_lbl, src_triad) = match source {
                                                CoreSourceKind::BundledSidecar => (
                                                    if i18n.is_zh() {
                                                        "内置 sidecar"
                                                    } else {
                                                        "Bundled sidecar"
                                                    },
                                                    palette.sky,
                                                ),
                                                CoreSourceKind::UserCores => (
                                                    if i18n.is_zh() {
                                                        "用户 cores"
                                                    } else {
                                                        "User cores"
                                                    },
                                                    palette.lavender,
                                                ),
                                                CoreSourceKind::CustomPath => (
                                                    if i18n.is_zh() {
                                                        "自定义路径"
                                                    } else {
                                                        "Custom path"
                                                    },
                                                    palette.peach,
                                                ),
                                            };
                                            macaron_pill_badge(ui, src_lbl, src_triad);
                                        }
                                    });
                                });
                            },
                            |ui| {
                                if compact_secondary_button(
                                    ui,
                                    Some(VectorIcon::Folder),
                                    open_dir_lbl,
                                    palette,
                                )
                                .clicked()
                                {
                                    let _ = cmd_tx
                                        .send(CoreCommand::OpenDirectory(OpenDirTarget::Core));
                                }
                            },
                        );

                        let wide_opts = [
                            (CoreVariant::ClashRs, "Clash RS"),
                            (
                                CoreVariant::Mihomo,
                                if i18n.is_zh() {
                                    "Mihomo 稳定版"
                                } else {
                                    "Mihomo Stable"
                                },
                            ),
                            (CoreVariant::MihomoAlpha, "Mihomo Alpha"),
                            (CoreVariant::MihomoSmart, "Mihomo Smart"),
                        ];
                        let narrow_opts = [
                            (CoreVariant::ClashRs, "Clash RS"),
                            (
                                CoreVariant::Mihomo,
                                if i18n.is_zh() { "稳定版" } else { "Stable" },
                            ),
                            (CoreVariant::MihomoAlpha, "Alpha"),
                            (CoreVariant::MihomoSmart, "Smart"),
                        ];
                        let wide_seg = measure_segmented_width(ui, displayed_tab, &wide_opts)
                            <= ui.available_width() - 2.0;
                        let variant_opts = if wide_seg { wide_opts } else { narrow_opts };
                        ui.add_enabled_ui(!core_op_busy, |ui| {
                            if let Some(next_tab) =
                                segmented_control(ui, displayed_tab, &variant_opts, palette)
                            {
                                self.core_notice_tracker.reset();
                                if next_tab == CoreVariant::ClashRs
                                    && !snap.core_update.clash_rs_installed
                                {
                                    self.selected_core_panel = Some(CoreVariant::ClashRs);
                                } else if next_tab == active_tab {
                                    self.selected_core_panel = None;
                                } else {
                                    self.selected_core_panel = None;
                                    let _ = cmd_tx.send(CoreCommand::SwitchCoreVariant(next_tab));
                                }
                            }
                        });
                    });
            paint_row_hairline(ui, variant_resp.response.rect, palette);

            // 2. Channel-Scoped Body (strictly isolated per tab: zero cross-tab badges or banners)
            let notice_matches_tab = snap
                .core_update
                .status_channel
                .is_none_or(|ch| ch.ui_channel() == displayed_tab);
            let (core_icon, core_msg, core_triad, core_timeout) = if !notice_matches_tab {
                (VectorIcon::CheckCircle, None, palette.mint, Some(6.0))
            } else if let Some(ref err) = snap.core_update.last_error {
                (
                    VectorIcon::AlertTriangle,
                    Some(err.as_str()),
                    palette.sakura,
                    Some(12.0),
                )
            } else {
                (
                    VectorIcon::CheckCircle,
                    snap.core_update.status_message.as_deref(),
                    palette.mint,
                    Some(6.0),
                )
            };

            let check_lbl = if snap.core_update.checking {
                if i18n.is_zh() {
                    "检查中..."
                } else {
                    "Checking..."
                }
            } else if i18n.is_zh() {
                "检查版本"
            } else {
                "Check Updates"
            };

            let body_resp = Frame::new()
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.0;

                    match displayed_tab {
                        CoreVariant::ClashRs => {
                            let installed = snap.core_update.clash_rs_installed;
                            let installing = snap.core_update.installing_clash_rs;
                            let active_is_clash_rs = snap.app_config.core == CoreVariant::ClashRs;
                            let remote_opt = snap.core_update.latest_clash_rs.as_deref();
                            let source = snap.app_config.clash_rs_source;
                            let clash_rs_pinned = snap
                                .core_update
                                .clash_rs_pinned_version
                                .as_deref()
                                .or(if installed {
                                    snap.app_config.clash_rs_pinned_version.as_deref()
                                } else {
                                    None
                                })
                                .map(str::trim)
                                .filter(|s| !s.is_empty());

                            let tags_for_source: &[String] =
                                if snap.core_update.clash_rs_tags_source == Some(source) {
                                    &snap.core_update.clash_rs_available_tags
                                } else {
                                    &[]
                                };
                            if self.selected_clash_rs_tag.trim().is_empty()
                                && !tags_for_source.is_empty()
                            {
                                if let Some(pinned) = clash_rs_pinned
                                    .filter(|p| tags_for_source.iter().any(|t| t == p))
                                {
                                    self.selected_clash_rs_tag = pinned.to_string();
                                } else if let Some(first_tag) = tags_for_source.first() {
                                    self.selected_clash_rs_tag = first_tag.clone();
                                }
                            }

                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                ui.label(
                                    RichText::new("Clash RS")
                                        .size(FONT_BODY)
                                        .strong()
                                        .color(palette.text_primary),
                                );
                                if installed {
                                    macaron_pill_badge(
                                        ui,
                                        if active_is_clash_rs {
                                            if i18n.is_zh() { "运行中" } else { "Active" }
                                        } else if i18n.is_zh() {
                                            "已安装"
                                        } else {
                                            "Installed"
                                        },
                                        palette.mint,
                                    );
                                } else {
                                    macaron_pill_badge(
                                        ui,
                                        if i18n.is_zh() {
                                            "未安装"
                                        } else {
                                            "Not Installed"
                                        },
                                        palette.peach,
                                    );
                                }
                                if let Some(tag) = clash_rs_pinned {
                                    macaron_pill_badge(
                                        ui,
                                        &if i18n.is_zh() {
                                            format!("已锁定: {tag}")
                                        } else {
                                            format!("Pinned: {tag}")
                                        },
                                        palette.lavender,
                                    );
                                }
                                if let Some(remote) = remote_opt {
                                    let local_ver = snap.core_version.trim();
                                    let local_norm = normalize_core_version(local_ver);
                                    let remote_is_latest_tag =
                                        remote.eq_ignore_ascii_case("latest");
                                    let can_compare_active = installed
                                        && active_is_clash_rs
                                        && clash_rs_pinned.is_none()
                                        && !remote_is_latest_tag;
                                    if can_compare_active && core_versions_match(local_ver, remote)
                                    {
                                        macaron_pill_badge(
                                            ui,
                                            if i18n.is_zh() {
                                                "已是最新"
                                            } else {
                                                "Up to date"
                                            },
                                            palette.mint,
                                        );
                                    } else if can_compare_active
                                        && !local_norm.is_empty()
                                        && local_norm != "unknown"
                                    {
                                        let is_newer = compare_core_version_tuple(local_ver, remote)
                                            == Some(std::cmp::Ordering::Less);
                                        let (prefix, badge_color) = if is_newer {
                                            (
                                                if i18n.is_zh() {
                                                    "可升级至"
                                                } else {
                                                    "Upgrade to"
                                                },
                                                palette.peach,
                                            )
                                        } else {
                                            (
                                                if i18n.is_zh() {
                                                    "可切换至"
                                                } else {
                                                    "Switch to"
                                                },
                                                palette.sky,
                                            )
                                        };
                                        macaron_pill_badge(
                                            ui,
                                            &format!("{prefix} {remote}"),
                                            badge_color,
                                        );
                                    } else if remote_is_latest_tag {
                                        macaron_pill_badge(
                                            ui,
                                            if i18n.is_zh() {
                                                "最新预览版 (latest)"
                                            } else {
                                                "Nightly (latest)"
                                            },
                                            palette.sky,
                                        );
                                    } else {
                                        macaron_pill_badge(
                                            ui,
                                            &format!(
                                                "{}: {remote}",
                                                if i18n.is_zh() { "最新" } else { "Latest" }
                                            ),
                                            palette.sky,
                                        );
                                    }
                                }
                            });

                            let source_opts = if i18n.is_zh() {
                                [
                                    (ClashRsRepoSource::Fork, "Fork (nix18)"),
                                    (ClashRsRepoSource::Official, "官方 (oxi-proxy)"),
                                ]
                            } else {
                                [
                                    (ClashRsRepoSource::Fork, "Fork (nix18)"),
                                    (ClashRsRepoSource::Official, "Official (oxi-proxy)"),
                                ]
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "发布源"
                                    } else {
                                        "Source"
                                    })
                                    .size(FONT_CAPTION)
                                    .color(palette.text_secondary),
                                );
                                ui.add_enabled_ui(!core_op_busy, |ui| {
                                    if let Some(next_source) =
                                        segmented_control(ui, source, &source_opts, palette)
                                    {
                                        if next_source != source {
                                            self.core_notice_tracker.reset();
                                            self.selected_clash_rs_tag.clear();
                                            self.clash_rs_tag_filter.clear();
                                            let _ = cmd_tx
                                                .send(CoreCommand::SetClashRsSource(next_source));
                                        }
                                    }
                                });
                            });

                            ui.label(
                                RichText::new(match (source, i18n.is_zh()) {
                                    (ClashRsRepoSource::Fork, true) => {
                                        "默认使用 nix18/clash-rs 构建，含 BBRv3 弱网/抗乱序预设、自定义 DoH 路径与 Windows 纯 IPv4 网卡 TUN 修复，可随时切回官方源。"
                                    }
                                    (ClashRsRepoSource::Fork, false) => {
                                        "Uses nix18/clash-rs builds with BBRv3 adaptive/high-hop presets, custom DoH paths, and Windows IPv4-only TUN UDP fixes. Switch back to official anytime."
                                    }
                                    (ClashRsRepoSource::Official, true) => {
                                        "使用 oxi-proxy/clash-rs 官方构建；需要 BBRv3 弱网预设或自定义路径 DoH 等补丁时可切回 Fork 源。"
                                    }
                                    (ClashRsRepoSource::Official, false) => {
                                        "Uses official oxi-proxy/clash-rs builds. Switch to Fork for BBRv3 presets and custom DoH path patches."
                                    }
                                })
                                .size(FONT_CAPTION)
                                .color(palette.text_secondary),
                            );

                            let quic_cc = snap.app_config.clash_rs_quic_cc;
                            let quic_cc_opts = if i18n.is_zh() {
                                [
                                    (
                                        cp_types::ClashRsQuicCcPreset::Standard,
                                        cp_types::ClashRsQuicCcPreset::Standard.label_zh(),
                                    ),
                                    (
                                        cp_types::ClashRsQuicCcPreset::Adaptive,
                                        cp_types::ClashRsQuicCcPreset::Adaptive.label_zh(),
                                    ),
                                    (
                                        cp_types::ClashRsQuicCcPreset::LowLatency,
                                        cp_types::ClashRsQuicCcPreset::LowLatency.label_zh(),
                                    ),
                                    (
                                        cp_types::ClashRsQuicCcPreset::HighHop,
                                        cp_types::ClashRsQuicCcPreset::HighHop.label_zh(),
                                    ),
                                ]
                            } else {
                                [
                                    (
                                        cp_types::ClashRsQuicCcPreset::Standard,
                                        cp_types::ClashRsQuicCcPreset::Standard.label_en(),
                                    ),
                                    (
                                        cp_types::ClashRsQuicCcPreset::Adaptive,
                                        cp_types::ClashRsQuicCcPreset::Adaptive.label_en(),
                                    ),
                                    (
                                        cp_types::ClashRsQuicCcPreset::LowLatency,
                                        cp_types::ClashRsQuicCcPreset::LowLatency.label_en(),
                                    ),
                                    (
                                        cp_types::ClashRsQuicCcPreset::HighHop,
                                        cp_types::ClashRsQuicCcPreset::HighHop.label_en(),
                                    ),
                                ]
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "QUIC 拥塞预设 (BBRv3)"
                                    } else {
                                        "QUIC BBRv3 Preset"
                                    })
                                    .size(FONT_CAPTION)
                                    .color(palette.text_secondary),
                                );
                                if let Some(next_cc) =
                                    segmented_control(ui, quic_cc, &quic_cc_opts, palette)
                                {
                                    if next_cc != quic_cc {
                                        let _ = cmd_tx.send(CoreCommand::SetClashRsQuicCc(next_cc));
                                    }
                                }
                            });

                            ui.label(
                                RichText::new(match (quic_cc, i18n.is_zh()) {
                                    (cp_types::ClashRsQuicCcPreset::Standard, true) => {
                                        "标准 IETF BBRv3（bbr3）：通畅与拥堵链路均衡公平，兼容所有 TUIC / Hysteria2（非 Brutal）节点。"
                                    }
                                    (cp_types::ClashRsQuicCcPreset::Standard, false) => {
                                        "Standard IETF BBRv3 (bbr3): balanced throughput and CUBIC fairness for TUIC and non-Brutal Hysteria2."
                                    }
                                    (cp_types::ClashRsQuicCcPreset::Adaptive, true) => {
                                        "弱网自适应（bbr3-adaptive）：无排队膨胀时自动放宽丢包容忍并按乱序动态抬升阈值，适合晚高峰丢包、Wi-Fi/移动网络（需 Fork v0.14.1.9+）。"
                                    }
                                    (cp_types::ClashRsQuicCcPreset::Adaptive, false) => {
                                        "Adaptive (bbr3-adaptive): RTT-gated loss tolerance + adaptive reordering threshold for lossy/wireless links (Fork v0.14.1.9+)."
                                    }
                                    (cp_types::ClashRsQuicCcPreset::LowLatency, true) => {
                                        "低延迟交互（bbr3-low-latency）：收紧窗口与排队上限，P99 排队延迟可降 35%-48%，适合游戏、语音与 SSH（需 Fork v0.14.1.9+）。"
                                    }
                                    (cp_types::ClashRsQuicCcPreset::LowLatency, false) => {
                                        "Low Latency (bbr3-low-latency): tighter cwnd/headroom cutting P99 queue delay for gaming, voice, and SSH (Fork v0.14.1.9+)."
                                    }
                                    (cp_types::ClashRsQuicCcPreset::HighHop, true) => {
                                        "高跃点抗乱序（bbr3-high-hop）：自适应丢包容忍叠加高乱序阈值，消除多跳 ECMP 路径虚假重传（需 Fork v0.14.1.9+）。"
                                    }
                                    (cp_types::ClashRsQuicCcPreset::HighHop, false) => {
                                        "High-Hop (bbr3-high-hop): adaptive loss tolerance with high reordering threshold for multi-hop ECMP paths (Fork v0.14.1.9+)."
                                    }
                                })
                                .size(FONT_CAPTION)
                                .color(palette.text_secondary),
                            );

                            let install_lbl = if installing {
                                let checking_now = notice_matches_tab
                                    && snap.core_update.status_message.as_deref().is_some_and(|m| {
                                        m.contains("检查")
                                            || m.to_ascii_lowercase().contains("checking")
                                    });
                                if checking_now {
                                    if i18n.is_zh() {
                                        "检查中..."
                                    } else {
                                        "Checking..."
                                    }
                                } else if i18n.is_zh() {
                                    "下载中..."
                                } else {
                                    "Downloading..."
                                }
                            } else if !installed {
                                if i18n.is_zh() {
                                    "下载内核"
                                } else {
                                    "Download Core"
                                }
                            } else if clash_rs_pinned.is_some() {
                                if i18n.is_zh() {
                                    "恢复最新版"
                                } else {
                                    "Switch to Latest"
                                }
                            } else if i18n.is_zh() {
                                "更新内核"
                            } else {
                                "Update Core"
                            };

                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                                ui.add_enabled_ui(!snap.core_update.checking, |ui| {
                                    if icon_secondary_button(
                                        ui,
                                        Some(VectorIcon::Refresh),
                                        check_lbl,
                                        palette,
                                    )
                                    .clicked()
                                    {
                                        self.core_notice_tracker.reset();
                                        let _ = cmd_tx.send(CoreCommand::CheckCoreVersionFor(
                                            CoreVariant::ClashRs,
                                        ));
                                    }
                                });
                                ui.add_enabled_ui(!core_op_busy, |ui| {
                                    if icon_primary_button(
                                        ui,
                                        Some(VectorIcon::Download),
                                        install_lbl,
                                        palette,
                                    )
                                    .clicked()
                                    {
                                        self.core_notice_tracker.reset();
                                        let _ = cmd_tx.send(CoreCommand::InstallClashRsCore);
                                    }
                                });
                                if installed && !active_is_clash_rs {
                                    ui.add_enabled_ui(!core_op_busy, |ui| {
                                        if icon_secondary_button(
                                            ui,
                                            Some(VectorIcon::Play),
                                            if i18n.is_zh() {
                                                "切换至 Clash RS"
                                            } else {
                                                "Activate Clash RS"
                                            },
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            self.selected_core_panel = None;
                                            let _ = cmd_tx.send(CoreCommand::SwitchCoreVariant(
                                                CoreVariant::ClashRs,
                                            ));
                                        }
                                    });
                                }
                            });

                            // Collapsible Historical Version Sub-panel (Fork & Official)
                            let clash_rs_history_forced = clash_rs_pinned.is_some()
                                || snap.core_update.clash_rs_tags_loading
                                || snap.core_update.clash_rs_installing_tag.is_some();
                            let clash_rs_history_open =
                                self.show_clash_rs_history || clash_rs_history_forced;

                            paint_inner_hairline(ui, palette);

                            let toggle_lbl = if clash_rs_history_open {
                                if i18n.is_zh() { "收起" } else { "Hide" }
                            } else if i18n.is_zh() {
                                "展开"
                            } else {
                                "Choose Version"
                            };
                            let toggle_icon = if clash_rs_history_open {
                                VectorIcon::ChevronDown
                            } else {
                                VectorIcon::ChevronRight
                            };
                            let toggle_w = measure_compact_btn_width(ui, true, toggle_lbl) + 2.0;

                            split_row(
                                ui,
                                "cp_settings_clash_rs_hist_hdr",
                                24.0,
                                toggle_w,
                                300.0,
                                |ui, _| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                        ui.label(
                                            RichText::new(if i18n.is_zh() {
                                                format!("指定历史版本 ({})", source.repo_slug())
                                            } else {
                                                format!(
                                                    "Historical Versions ({})",
                                                    source.repo_slug()
                                                )
                                            })
                                            .size(FONT_CAPTION)
                                            .strong()
                                            .color(if clash_rs_history_open {
                                                palette.text_primary
                                            } else {
                                                palette.text_secondary
                                            }),
                                        );
                                        if !tags_for_source.is_empty() {
                                            let tag_cnt = if i18n.is_zh() {
                                                format!("{} 个可选版本", tags_for_source.len())
                                            } else {
                                                format!("{} tags", tags_for_source.len())
                                            };
                                            macaron_pill_badge(ui, &tag_cnt, palette.sky);
                                        }
                                    });
                                },
                                |ui| {
                                    ui.add_enabled_ui(!clash_rs_history_forced, |ui| {
                                        if compact_secondary_button(
                                            ui,
                                            Some(toggle_icon),
                                            toggle_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.show_clash_rs_history =
                                                !self.show_clash_rs_history;
                                        }
                                    });
                                },
                            );

                            if clash_rs_history_open {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "从当前发布源拉取历史版本标签，经 SHA-256 与冒烟校验后切换并锁定；点击「恢复最新版」即可回到最新通道"
                                    } else {
                                        "Fetch release tags from the selected source, verify SHA-256 & smoke-test, then pin; click Switch to Latest anytime"
                                    })
                                    .size(FONT_CAPTION)
                                    .color(palette.text_muted),
                                );

                                let fetch_lbl = if snap.core_update.clash_rs_tags_loading {
                                    if i18n.is_zh() {
                                        "获取中..."
                                    } else {
                                        "Fetching..."
                                    }
                                } else if i18n.is_zh() {
                                    "获取版本列表"
                                } else {
                                    "Fetch Tags"
                                };

                                let install_tag_lbl =
                                    match snap.core_update.clash_rs_installing_tag.as_deref() {
                                        Some(t) => {
                                            if i18n.is_zh() {
                                                format!("正在安装 {t}...")
                                            } else {
                                                format!("Installing {t}...")
                                            }
                                        }
                                        None => {
                                            if i18n.is_zh() {
                                                "下载并切换".to_string()
                                            } else {
                                                "Install Selected".to_string()
                                            }
                                        }
                                    };

                                let format_clash_rs_tag = |tag: &str| -> String {
                                    if tag.eq_ignore_ascii_case("latest") {
                                        if i18n.is_zh() {
                                            "latest (预览版)".to_string()
                                        } else {
                                            "latest (Nightly)".to_string()
                                        }
                                    } else {
                                        tag.to_string()
                                    }
                                };

                                let filter_lower =
                                    self.clash_rs_tag_filter.trim().to_ascii_lowercase();
                                let filtered_tags: Vec<&String> = tags_for_source
                                    .iter()
                                    .filter(|t| {
                                        filter_lower.is_empty()
                                            || t.to_ascii_lowercase().contains(&filter_lower)
                                    })
                                    .collect();

                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);

                                    ui.add_enabled_ui(!snap.core_update.clash_rs_tags_loading, |ui| {
                                        if icon_secondary_button(
                                            ui,
                                            Some(VectorIcon::Refresh),
                                            fetch_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            let _ = cmd_tx
                                                .send(CoreCommand::FetchClashRsTags { source });
                                        }
                                    });

                                    if !tags_for_source.is_empty() {
                                        text_input_box(
                                            ui,
                                            &mut self.clash_rs_tag_filter,
                                            if i18n.is_zh() {
                                                "筛选标签 (如 v0.13)"
                                            } else {
                                                "Filter tags (v0.13)"
                                            },
                                            136.0,
                                            palette,
                                        );
                                    }

                                    let combo_selected =
                                        if self.selected_clash_rs_tag.trim().is_empty() {
                                            if i18n.is_zh() {
                                                "选择历史版本...".to_string()
                                            } else {
                                                "Select version tag...".to_string()
                                            }
                                        } else {
                                            format_clash_rs_tag(self.selected_clash_rs_tag.trim())
                                        };

                                    ComboBox::from_id_salt("cp_settings_clash_rs_tag_combo")
                                        .width(168.0)
                                        .truncate()
                                        .selected_text(combo_selected)
                                        .show_ui(ui, |ui| {
                                            if filtered_tags.is_empty() {
                                                ui.label(
                                                    RichText::new(if tags_for_source.is_empty() {
                                                        if i18n.is_zh() {
                                                            "请先点击「获取版本列表」"
                                                        } else {
                                                            "Click Fetch Tags first"
                                                        }
                                                    } else if i18n.is_zh() {
                                                        "无匹配的标签"
                                                    } else {
                                                        "No matching tags"
                                                    })
                                                    .size(FONT_CAPTION)
                                                    .color(palette.text_muted),
                                                );
                                            } else {
                                                for tag in &filtered_tags {
                                                    let display =
                                                        format_clash_rs_tag(tag.as_str());
                                                    ui.selectable_value(
                                                        &mut self.selected_clash_rs_tag,
                                                        (*tag).clone(),
                                                        display,
                                                    );
                                                }
                                            }
                                        });

                                    let selected_clean =
                                        self.selected_clash_rs_tag.trim().to_string();
                                    let can_install = !core_op_busy && !selected_clean.is_empty();
                                    ui.add_enabled_ui(can_install, |ui| {
                                        if icon_primary_button(
                                            ui,
                                            Some(VectorIcon::Download),
                                            &install_tag_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            let _ = cmd_tx.send(CoreCommand::InstallClashRsTag {
                                                source,
                                                tag: selected_clean,
                                            });
                                        }
                                    });
                                });
                            }
                        }
                        CoreVariant::Mihomo | CoreVariant::MihomoSpecific => {
                            let active_is_stable = snap.app_config.core == CoreVariant::Mihomo;
                            let active_is_specific =
                                snap.app_config.core == CoreVariant::MihomoSpecific;
                            let remote_opt = snap.core_update.latest_stable.as_deref();

                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "Mihomo 稳定版"
                                    } else {
                                        "Mihomo Stable"
                                    })
                                    .size(FONT_BODY)
                                    .strong()
                                    .color(palette.text_primary),
                                );
                                if active_is_stable || active_is_specific {
                                    macaron_pill_badge(
                                        ui,
                                        if i18n.is_zh() { "运行中" } else { "Active" },
                                        palette.mint,
                                    );
                                }
                                if active_is_specific {
                                    if let Some(tag) = installed_specific {
                                        macaron_pill_badge(
                                            ui,
                                            &if i18n.is_zh() {
                                                format!("已锁定: {tag}")
                                            } else {
                                                format!("Pinned: {tag}")
                                            },
                                            palette.lavender,
                                        );
                                    }
                                }
                                if let Some(remote) = remote_opt {
                                    render_mihomo_remote_badge(
                                        ui,
                                        remote,
                                        &snap.core_version,
                                        active_is_stable,
                                        palette,
                                        i18n,
                                    );
                                }
                            });

                            let upgrade_lbl = if snap.core_update.upgrading {
                                let checking_now = notice_matches_tab
                                    && snap.core_update.status_message.as_deref().is_some_and(|m| {
                                        m.contains("检查")
                                            || m.to_ascii_lowercase().contains("checking")
                                    });
                                if checking_now {
                                    if i18n.is_zh() {
                                        "检查中..."
                                    } else {
                                        "Checking..."
                                    }
                                } else if i18n.is_zh() {
                                    "升级中..."
                                } else {
                                    "Upgrading..."
                                }
                            } else if i18n.is_zh() {
                                "在线升级内核"
                            } else {
                                "Upgrade Core"
                            };

                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                                ui.add_enabled_ui(!snap.core_update.checking, |ui| {
                                    if icon_secondary_button(
                                        ui,
                                        Some(VectorIcon::Refresh),
                                        check_lbl,
                                        palette,
                                    )
                                    .clicked()
                                    {
                                        self.core_notice_tracker.reset();
                                        let _ = cmd_tx.send(CoreCommand::CheckCoreVersionFor(
                                            CoreVariant::Mihomo,
                                        ));
                                    }
                                });
                                ui.add_enabled_ui(!core_op_busy, |ui| {
                                    if active_is_specific {
                                        if icon_primary_button(
                                            ui,
                                            Some(VectorIcon::Refresh),
                                            if i18n.is_zh() {
                                                "恢复最新稳定版"
                                            } else {
                                                "Restore Stable"
                                            },
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            self.selected_core_panel = None;
                                            let _ = cmd_tx.send(CoreCommand::SwitchCoreVariant(
                                                CoreVariant::Mihomo,
                                            ));
                                        }
                                    } else if active_is_stable {
                                        if icon_primary_button(
                                            ui,
                                            Some(VectorIcon::Download),
                                            upgrade_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            let _ = cmd_tx.send(CoreCommand::UpgradeActiveCore);
                                        }
                                    } else if icon_primary_button(
                                        ui,
                                        Some(VectorIcon::Play),
                                        if i18n.is_zh() {
                                            "切换启用"
                                        } else {
                                            "Activate"
                                        },
                                        palette,
                                    )
                                    .clicked()
                                    {
                                        self.core_notice_tracker.reset();
                                        self.selected_core_panel = None;
                                        let _ = cmd_tx.send(CoreCommand::SwitchCoreVariant(
                                            CoreVariant::Mihomo,
                                        ));
                                    }
                                });
                            });

                            // Collapsible Historical Version Sub-panel (MetaCubeX/mihomo)
                            let mihomo_history_forced = active_is_specific
                                || snap.core_update.tags_loading
                                || snap.core_update.installing_tag.is_some();
                            let mihomo_history_open =
                                self.show_mihomo_history || mihomo_history_forced;

                            paint_inner_hairline(ui, palette);

                            let toggle_lbl = if mihomo_history_open {
                                if i18n.is_zh() { "收起" } else { "Hide" }
                            } else if i18n.is_zh() {
                                "展开"
                            } else {
                                "Choose Version"
                            };
                            let toggle_icon = if mihomo_history_open {
                                VectorIcon::ChevronDown
                            } else {
                                VectorIcon::ChevronRight
                            };
                            let toggle_w = measure_compact_btn_width(ui, true, toggle_lbl) + 2.0;

                            split_row(
                                ui,
                                "cp_settings_mihomo_hist_hdr",
                                24.0,
                                toggle_w,
                                300.0,
                                |ui, _| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                        ui.label(
                                            RichText::new(if i18n.is_zh() {
                                                "指定历史版本 (MetaCubeX/mihomo)"
                                            } else {
                                                "Historical Versions (MetaCubeX/mihomo)"
                                            })
                                            .size(FONT_CAPTION)
                                            .strong()
                                            .color(if mihomo_history_open {
                                                palette.text_primary
                                            } else {
                                                palette.text_secondary
                                            }),
                                        );
                                        if !snap.core_update.available_tags.is_empty() {
                                            let tag_cnt = if i18n.is_zh() {
                                                format!(
                                                    "{} 个可选版本",
                                                    snap.core_update.available_tags.len()
                                                )
                                            } else {
                                                format!(
                                                    "{} tags",
                                                    snap.core_update.available_tags.len()
                                                )
                                            };
                                            macaron_pill_badge(ui, &tag_cnt, palette.sky);
                                        }
                                    });
                                },
                                |ui| {
                                    ui.add_enabled_ui(!mihomo_history_forced, |ui| {
                                        if compact_secondary_button(
                                            ui,
                                            Some(toggle_icon),
                                            toggle_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.show_mihomo_history = !self.show_mihomo_history;
                                        }
                                    });
                                },
                            );

                            if mihomo_history_open {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "按需拉取 MetaCubeX/mihomo 历史发行标签，下载校验后自动切换并锁定；点击「恢复最新稳定版」即可切回"
                                    } else {
                                        "Fetch MetaCubeX/mihomo release tags to download, verify, and pin any specific version; click Restore Stable anytime"
                                    })
                                    .size(FONT_CAPTION)
                                    .color(palette.text_muted),
                                );

                                let fetch_lbl = if snap.core_update.tags_loading {
                                    if i18n.is_zh() {
                                        "获取中..."
                                    } else {
                                        "Fetching..."
                                    }
                                } else if i18n.is_zh() {
                                    "获取版本列表"
                                } else {
                                    "Fetch Tags"
                                };

                                let install_tag_lbl =
                                    match snap.core_update.installing_tag.as_deref() {
                                        Some(t) => {
                                            if i18n.is_zh() {
                                                format!("正在安装 {t}...")
                                            } else {
                                                format!("Installing {t}...")
                                            }
                                        }
                                        None => {
                                            if i18n.is_zh() {
                                                "下载并切换".to_string()
                                            } else {
                                                "Install Selected".to_string()
                                            }
                                        }
                                    };

                                let filter_lower =
                                    self.mihomo_tag_filter.trim().to_ascii_lowercase();
                                let filtered_tags: Vec<&String> = snap
                                    .core_update
                                    .available_tags
                                    .iter()
                                    .filter(|t| {
                                        filter_lower.is_empty()
                                            || t.to_ascii_lowercase().contains(&filter_lower)
                                    })
                                    .collect();

                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);

                                    ui.add_enabled_ui(!snap.core_update.tags_loading, |ui| {
                                        if icon_secondary_button(
                                            ui,
                                            Some(VectorIcon::Refresh),
                                            fetch_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            let _ = cmd_tx.send(CoreCommand::FetchMihomoTags);
                                        }
                                    });

                                    if !snap.core_update.available_tags.is_empty() {
                                        text_input_box(
                                            ui,
                                            &mut self.mihomo_tag_filter,
                                            if i18n.is_zh() {
                                                "筛选标签 (如 v1.19)"
                                            } else {
                                                "Filter tags (v1.19)"
                                            },
                                            136.0,
                                            palette,
                                        );
                                    }

                                    let combo_selected =
                                        if self.selected_mihomo_tag.trim().is_empty() {
                                            if i18n.is_zh() {
                                                "选择历史版本..."
                                            } else {
                                                "Select version tag..."
                                            }
                                        } else {
                                            self.selected_mihomo_tag.as_str()
                                        };

                                    ComboBox::from_id_salt("cp_settings_mihomo_tag_combo")
                                        .width(168.0)
                                        .truncate()
                                        .selected_text(combo_selected)
                                        .show_ui(ui, |ui| {
                                            if filtered_tags.is_empty() {
                                                ui.label(
                                                    RichText::new(
                                                        if snap.core_update.available_tags.is_empty()
                                                        {
                                                            if i18n.is_zh() {
                                                                "请先点击「获取版本列表」"
                                                            } else {
                                                                "Click Fetch Tags first"
                                                            }
                                                        } else if i18n.is_zh() {
                                                            "无匹配的标签"
                                                        } else {
                                                            "No matching tags"
                                                        },
                                                    )
                                                    .size(FONT_CAPTION)
                                                    .color(palette.text_muted),
                                                );
                                            } else {
                                                for tag in &filtered_tags {
                                                    ui.selectable_value(
                                                        &mut self.selected_mihomo_tag,
                                                        (*tag).clone(),
                                                        (*tag).as_str(),
                                                    );
                                                }
                                            }
                                        });

                                    let selected_clean =
                                        self.selected_mihomo_tag.trim().to_string();
                                    let can_install = !core_op_busy && !selected_clean.is_empty();
                                    ui.add_enabled_ui(can_install, |ui| {
                                        if icon_primary_button(
                                            ui,
                                            Some(VectorIcon::Download),
                                            &install_tag_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            let _ = cmd_tx.send(CoreCommand::InstallSpecificCore {
                                                tag: selected_clean,
                                            });
                                        }
                                    });

                                    if let Some(installed_tag) = installed_specific {
                                        if !active_is_specific {
                                            let use_lbl = if i18n.is_zh() {
                                                "启用已装历史版"
                                            } else {
                                                "Use Installed Version"
                                            };
                                            ui.add_enabled_ui(!core_op_busy, |ui| {
                                                if icon_secondary_button(
                                                    ui,
                                                    Some(VectorIcon::Play),
                                                    use_lbl,
                                                    palette,
                                                )
                                                .on_hover_text(installed_tag)
                                                .clicked()
                                                {
                                                    self.core_notice_tracker.reset();
                                                    self.selected_core_panel = None;
                                                    let _ = cmd_tx.send(
                                                        CoreCommand::SwitchCoreVariant(
                                                            CoreVariant::MihomoSpecific,
                                                        ),
                                                    );
                                                }
                                            });
                                        }
                                    }
                                });
                            }
                        }
                        CoreVariant::MihomoAlpha | CoreVariant::MihomoSmart => {
                            let is_active = snap.app_config.core == displayed_tab;
                            let channel_title = match displayed_tab {
                                CoreVariant::MihomoAlpha => "Mihomo Alpha",
                                _ => "Mihomo Smart",
                            };
                            let remote_opt = match displayed_tab {
                                CoreVariant::MihomoAlpha => {
                                    snap.core_update.latest_alpha.as_deref()
                                }
                                _ => snap.core_update.latest_smart.as_deref(),
                            };

                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                ui.label(
                                    RichText::new(channel_title)
                                        .size(FONT_BODY)
                                        .strong()
                                        .color(palette.text_primary),
                                );
                                if is_active {
                                    macaron_pill_badge(
                                        ui,
                                        if i18n.is_zh() { "运行中" } else { "Active" },
                                        palette.mint,
                                    );
                                }
                                if let Some(remote) = remote_opt {
                                    render_mihomo_remote_badge(
                                        ui,
                                        remote,
                                        &snap.core_version,
                                        is_active,
                                        palette,
                                        i18n,
                                    );
                                }
                            });

                            let upgrade_lbl = if snap.core_update.upgrading {
                                let checking_now = notice_matches_tab
                                    && snap.core_update.status_message.as_deref().is_some_and(|m| {
                                        m.contains("检查")
                                            || m.to_ascii_lowercase().contains("checking")
                                    });
                                if checking_now {
                                    if i18n.is_zh() {
                                        "检查中..."
                                    } else {
                                        "Checking..."
                                    }
                                } else if i18n.is_zh() {
                                    "升级中..."
                                } else {
                                    "Upgrading..."
                                }
                            } else if i18n.is_zh() {
                                "在线升级内核"
                            } else {
                                "Upgrade Core"
                            };

                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                                ui.add_enabled_ui(!snap.core_update.checking, |ui| {
                                    if icon_secondary_button(
                                        ui,
                                        Some(VectorIcon::Refresh),
                                        check_lbl,
                                        palette,
                                    )
                                    .clicked()
                                    {
                                        self.core_notice_tracker.reset();
                                        let _ = cmd_tx
                                            .send(CoreCommand::CheckCoreVersionFor(displayed_tab));
                                    }
                                });
                                ui.add_enabled_ui(!core_op_busy, |ui| {
                                    if is_active {
                                        if icon_primary_button(
                                            ui,
                                            Some(VectorIcon::Download),
                                            upgrade_lbl,
                                            palette,
                                        )
                                        .clicked()
                                        {
                                            self.core_notice_tracker.reset();
                                            let _ = cmd_tx.send(CoreCommand::UpgradeActiveCore);
                                        }
                                    } else if icon_primary_button(
                                        ui,
                                        Some(VectorIcon::Play),
                                        if i18n.is_zh() {
                                            "切换启用"
                                        } else {
                                            "Activate"
                                        },
                                        palette,
                                    )
                                    .clicked()
                                    {
                                        self.core_notice_tracker.reset();
                                        self.selected_core_panel = None;
                                        let _ = cmd_tx
                                            .send(CoreCommand::SwitchCoreVariant(displayed_tab));
                                    }
                                });
                            });
                        }
                    }

                    dismissible_notice_banner(
                        ui,
                        format!("cp_settings_core_notice_{}", displayed_tab.executable_stem()),
                        &mut self.core_notice_tracker,
                        core_icon,
                        core_msg,
                        core_triad,
                        core_timeout,
                        snap.app_config.disable_animations,
                    );
                });

            // 3. Dynamic Smart Routing Sub-section (ONLY visible when Smart is selected or active)
            if show_smart_panel {
                paint_row_hairline(ui, body_resp.response.rect, palette);

                let flush_lbl = i18n.tr(TextKey::FlushSmartCache);
                let flush_w = measure_compact_btn_width(ui, true, flush_lbl) + 2.0;
                let smart_hdr_resp =
                    Frame::new()
                        .inner_margin(Margin::symmetric(16, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            split_row(
                                ui,
                                "cp_settings_smart_subhdr",
                                24.0,
                                flush_w,
                                320.0,
                                |ui, _| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                                        ui.label(
                                            RichText::new(if i18n.is_zh() {
                                                "Smart 智能选路参数"
                                            } else {
                                                "Smart Routing Parameters"
                                            })
                                            .size(FONT_BODY)
                                            .strong()
                                            .color(palette.text_primary),
                                        );
                                        macaron_pill_badge(ui, "LightGBM", palette.lavender);
                                    });
                                },
                                |ui| {
                                    if compact_secondary_button(
                                        ui,
                                        Some(VectorIcon::Trash),
                                        flush_lbl,
                                        palette,
                                    )
                                    .clicked()
                                    {
                                        let _ = cmd_tx.send(CoreCommand::FlushSmartCache);
                                    }
                                },
                            );
                        });
                paint_row_hairline(ui, smart_hdr_resp.response.rect, palette);

                settings_row(
                    ui,
                    "row_smart_override",
                    i18n.tr(TextKey::SmartOverrideLabel),
                    None,
                    36.0,
                    false,
                    palette,
                    |ui| {
                        if toggle_switch(ui, &mut smart_override, palette).changed() {
                            smart_changed = true;
                        }
                    },
                );

                settings_row(
                    ui,
                    "row_smart_lgbm",
                    i18n.tr(TextKey::SmartLightGbmLabel),
                    None,
                    36.0,
                    false,
                    palette,
                    |ui| {
                        if toggle_switch(ui, &mut light_gbm, palette).changed() {
                            smart_changed = true;
                        }
                    },
                );

                settings_row(
                    ui,
                    "row_smart_collect",
                    i18n.tr(TextKey::SmartCollectDataLabel),
                    None,
                    36.0,
                    false,
                    palette,
                    |ui| {
                        if toggle_switch(ui, &mut collect_data, palette).changed() {
                            smart_changed = true;
                        }
                    },
                );

                let strat_opts = [
                    (
                        SmartCoreStrategy::StickySessions,
                        i18n.smart_strategy_label(SmartCoreStrategy::StickySessions),
                    ),
                    (
                        SmartCoreStrategy::RoundRobin,
                        i18n.smart_strategy_label(SmartCoreStrategy::RoundRobin),
                    ),
                ];
                let strat_w = measure_segmented_width(ui, strategy, &strat_opts);
                settings_row(
                    ui,
                    "row_smart_strategy",
                    i18n.tr(TextKey::SmartStrategyLabel),
                    None,
                    strat_w,
                    true,
                    palette,
                    |ui| {
                        if let Some(next_st) = segmented_control(ui, strategy, &strat_opts, palette)
                        {
                            strategy = next_st;
                            smart_changed = true;
                        }
                    },
                );
            }
        });

        if smart_changed {
            dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                cfg.enable_smart_override = smart_override;
                cfg.smart_core_use_light_gbm = light_gbm;
                cfg.smart_core_collect_data = collect_data;
                cfg.smart_core_strategy = strategy;
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_app_update_section(
        &mut self,
        ui: &mut Ui,
        col_w: f32,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let app_ver = format_display_version(&snap.display_version);
        let repo = effective_release_repo(snap);
        let right_badges_w =
            measure_macaron_pill_width(ui, &app_ver) + 6.0 + measure_macaron_pill_width(ui, repo);

        settings_section_header(
            ui,
            "sec_hdr_app_update",
            if i18n.is_zh() {
                "应用版本更新"
            } else {
                "Application Updates"
            },
            right_badges_w,
            palette,
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                macaron_pill_badge(ui, &app_ver, palette.lavender);
                macaron_pill_badge(ui, repo, palette.sky);
            },
        );

        let cur_interval = if snap.app_config.auto_check_update {
            snap.app_config.update_check_interval
        } else {
            UpdateCheckInterval::Never
        };
        let ignored_ver = snap
            .app_config
            .ignored_update_version
            .trim()
            .trim_start_matches('v')
            .to_string();

        settings_group_card(ui, palette, |ui| {
            Frame::new()
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.0;

                    render_title_and_subtitle(
                        ui,
                        if i18n.is_zh() {
                            "检查更新频率"
                        } else {
                            "Update Check Interval"
                        },
                        Some(if i18n.is_zh() {
                            "启动时及按选定频率在后台检查 GitHub 新版本；发现更新时弹出更新内容窗口"
                        } else {
                            "Checks GitHub Releases on startup and at the selected interval, showing a modal with release notes when an update is found"
                        }),
                        ui.available_width(),
                        palette,
                    );

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for &interval in UpdateCheckInterval::ALL {
                            let lbl = if i18n.is_zh() {
                                interval.label_zh()
                            } else {
                                interval.label_en()
                            };
                            let active = cur_interval == interval;
                            if macaron_preset_chip(ui, lbl, active, palette).clicked() && !active {
                                let auto_check = interval != UpdateCheckInterval::Never;
                                if let Some(mut w) = snapshot_lock.try_write() {
                                    w.app_config.update_check_interval = interval;
                                    w.app_config.auto_check_update = auto_check;
                                }
                                let _ = cmd_tx.send(CoreCommand::SetUpdateCheckInterval(interval));
                            }
                        }
                    });

                    if !ignored_ver.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                            macaron_pill_badge(
                                ui,
                                &if i18n.is_zh() {
                                    format!("已忽略 v{ignored_ver}")
                                } else {
                                    format!("Ignored v{ignored_ver}")
                                },
                                palette.peach,
                            );
                            let clear_lbl = if i18n.is_zh() {
                                "取消忽略"
                            } else {
                                "Unignore"
                            };
                            if compact_ghost_button(ui, None, clear_lbl, palette).clicked() {
                                if let Some(mut w) = snapshot_lock.try_write() {
                                    w.app_config.ignored_update_version.clear();
                                }
                                let _ = cmd_tx.send(CoreCommand::IgnoreUpdateVersion(None));
                            }
                        });
                    }
                });
            wavy_divider(ui, palette);

            // GitHub Mirror / Proxy Presets + Editable Input + Apply
            let mirror_resp = Frame::new()
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.0;

                    render_title_and_subtitle(
                        ui,
                        if i18n.is_zh() {
                            "GitHub 下载镜像 / 代理"
                        } else {
                            "GitHub Download Mirror / Proxy"
                        },
                        Some(if i18n.is_zh() {
                            "加速应用更新包、Clash RS 与历史内核下载，留空则优先使用本地代理或直连"
                        } else {
                            "Speeds up release & core downloads; leave empty for local proxy or direct"
                        }),
                        ui.available_width(),
                        palette,
                    );

                    let cur_norm = normalize_proxy_compare(&snap.app_config.github_proxy);
                    let presets: &[(&str, &str, &str)] = &[
                        (
                            "直连/本地代理 (Auto)",
                            "Direct / Local Proxy (Auto)",
                            "",
                        ),
                        ("gh-proxy.org", "gh-proxy.org", "https://gh-proxy.org/"),
                        ("ghfast.top", "ghfast.top", "https://ghfast.top/"),
                    ];
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for &(zh_lbl, en_lbl, val) in presets {
                            let lbl = if i18n.is_zh() { zh_lbl } else { en_lbl };
                            let active = cur_norm == normalize_proxy_compare(val);
                            if macaron_preset_chip(ui, lbl, active, palette).clicked() {
                                self.github_proxy_draft = val.to_string();
                                self.last_ext_github_proxy = val.to_string();
                                dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                                    cfg.github_proxy = val.to_string();
                                });
                            }
                        }
                    });

                    let apply_lbl = if i18n.is_zh() { "应用" } else { "Apply" };
                    let apply_w = measure_btn_width(ui, true, apply_lbl, false);
                    let input_w = (col_w - 48.0 - apply_w - 8.0).clamp(180.0, 560.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                        let resp = text_input_box(
                            ui,
                            &mut self.github_proxy_draft,
                            if i18n.is_zh() {
                                "自定义前缀如 https://gh-proxy.org/（留空为自动）"
                            } else {
                                "Custom prefix e.g. https://gh-proxy.org/ (empty = auto)"
                            },
                            input_w,
                            palette,
                        );
                        let submit_enter =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let apply_clicked =
                            icon_secondary_button(ui, Some(VectorIcon::Check), apply_lbl, palette)
                                .clicked();
                        if submit_enter || apply_clicked {
                            let clean = self.github_proxy_draft.trim().to_string();
                            self.github_proxy_draft = clean.clone();
                            self.last_ext_github_proxy = clean.clone();
                            dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                                cfg.github_proxy = clean;
                            });
                        }
                    });
                });
            paint_row_hairline(ui, mirror_resp.response.rect, palette);

            // Action Row + Dynamic App Update State Panel
            Frame::new()
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 10.0;

                    let upd = &snap.app_update;
                    let is_busy = matches!(
                        upd.status,
                        AppUpdateStatus::Checking
                            | AppUpdateStatus::Downloading
                            | AppUpdateStatus::Verifying
                            | AppUpdateStatus::Installing
                    );

                    let check_lbl = if upd.status == AppUpdateStatus::Checking {
                        if i18n.is_zh() {
                            "检查中..."
                        } else {
                            "Checking..."
                        }
                    } else if i18n.is_zh() {
                        "检查更新"
                    } else {
                        "Check for Updates"
                    };
                    let releases_lbl = if i18n.is_zh() {
                        "发布页"
                    } else {
                        "Releases"
                    };

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                        ui.add_enabled_ui(!is_busy, |ui| {
                            if icon_secondary_button(
                                ui,
                                Some(VectorIcon::Refresh),
                                check_lbl,
                                palette,
                            )
                            .clicked()
                            {
                                self.app_notice_tracker.reset();
                                let _ = cmd_tx.send(CoreCommand::CheckAppUpdate { manual: true });
                            }
                        });
                        if icon_secondary_button(
                            ui,
                            Some(VectorIcon::ExternalLink),
                            releases_lbl,
                            palette,
                        )
                        .clicked()
                        {
                            let _ = cmd_tx.send(CoreCommand::OpenReleasePage);
                        }

                        match upd.status {
                            AppUpdateStatus::UpToDate => {
                                macaron_pill_badge(
                                    ui,
                                    if i18n.is_zh() {
                                        "已是最新版本"
                                    } else {
                                        "Up to date"
                                    },
                                    palette.mint,
                                );
                            }
                            AppUpdateStatus::Checking => {
                                macaron_pill_badge(
                                    ui,
                                    if i18n.is_zh() {
                                        "正在检查发布清单"
                                    } else {
                                        "Checking releases"
                                    },
                                    palette.sky,
                                );
                            }
                            AppUpdateStatus::Available => {
                                macaron_pill_badge(
                                    ui,
                                    if i18n.is_zh() {
                                        "发现新版本"
                                    } else {
                                        "Update available"
                                    },
                                    palette.lavender,
                                );
                            }
                            _ => {}
                        }
                    });

                    match upd.status {
                        AppUpdateStatus::Idle => {
                            dismissible_notice_banner(
                                ui,
                                "cp_settings_app_notice",
                                &mut self.app_notice_tracker,
                                VectorIcon::Info,
                                upd.status_message.as_deref(),
                                palette.sky,
                                Some(6.0),
                                snap.app_config.disable_animations,
                            );
                        }
                        AppUpdateStatus::Checking => {
                            self.app_notice_tracker.reset();
                            if let Some(ref msg) = upd.status_message {
                                ui.label(
                                    RichText::new(msg)
                                        .size(FONT_CAPTION)
                                        .color(palette.text_muted),
                                );
                            }
                        }
                        AppUpdateStatus::UpToDate => {
                            dismissible_notice_banner(
                                ui,
                                "cp_settings_app_notice",
                                &mut self.app_notice_tracker,
                                VectorIcon::CheckCircle,
                                upd.status_message.as_deref(),
                                palette.mint,
                                Some(6.0),
                                snap.app_config.disable_animations,
                            );
                        }
                        AppUpdateStatus::Available => {
                            self.app_notice_tracker.reset();
                            let next_ver = upd
                                .latest_version
                                .as_deref()
                                .map(format_display_version)
                                .unwrap_or_else(|| "new".to_string());
                            let dl_lbl = if i18n.is_zh() {
                                "下载并安装更新"
                            } else {
                                "Download & Install"
                            };

                            Frame::new()
                                .fill(palette.lavender.wash)
                                .stroke(Stroke::new(1.0_f32, palette.lavender.border))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(Margin::symmetric(14, 12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 8.0;

                                    let cta_w = measure_btn_width(ui, true, dl_lbl, true) + 2.0;
                                    split_row(
                                        ui,
                                        "cp_settings_app_avail_panel",
                                        CONTROL_HEIGHT,
                                        cta_w,
                                        440.0,
                                        |ui, left_w| {
                                            ui.vertical(|ui| {
                                                ui.set_max_width(left_w);
                                                ui.spacing_mut().item_spacing.y = 3.0;
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                                                    ui.label(
                                                        RichText::new(if i18n.is_zh() {
                                                            format!("可更新至 {next_ver}")
                                                        } else {
                                                            format!("Update available: {next_ver}")
                                                        })
                                                        .size(FONT_BODY)
                                                        .strong()
                                                        .color(palette.lavender.ink),
                                                    );
                                                    if let Some(ref dt) = upd.release_date {
                                                        if !dt.trim().is_empty() {
                                                            macaron_pill_badge(
                                                                ui,
                                                                dt.trim(),
                                                                palette.mint,
                                                            );
                                                        }
                                                    }
                                                });

                                                if let Some(ref asset) = upd.asset_name {
                                                    let asset_line = if upd.asset_size > 0 {
                                                        format!(
                                                            "{asset} ({})",
                                                            format_bytes(upd.asset_size)
                                                        )
                                                    } else {
                                                        asset.clone()
                                                    };
                                                    ui.label(
                                                        RichText::new(asset_line)
                                                            .size(FONT_MICRO)
                                                            .monospace()
                                                            .color(palette.text_secondary),
                                                    );
                                                }
                                            });
                                        },
                                        |ui| {
                                            if icon_primary_button(
                                                ui,
                                                Some(VectorIcon::Download),
                                                dl_lbl,
                                                palette,
                                            )
                                            .clicked()
                                            {
                                                self.app_notice_tracker.reset();
                                                let _ = cmd_tx
                                                    .send(CoreCommand::DownloadAndInstallAppUpdate);
                                            }
                                        },
                                    );
                                });
                        }
                        AppUpdateStatus::Downloading
                        | AppUpdateStatus::Verifying
                        | AppUpdateStatus::Installing => {
                            self.app_notice_tracker.reset();
                            let ratio = if upd.asset_size > 0 {
                                (upd.downloaded_bytes as f32 / upd.asset_size as f32)
                                    .clamp(0.0, 1.0)
                            } else if upd.status == AppUpdateStatus::Downloading {
                                0.0
                            } else {
                                1.0
                            };

                            let default_stage = match upd.status {
                                AppUpdateStatus::Downloading => {
                                    if i18n.is_zh() {
                                        "正在下载安装包..."
                                    } else {
                                        "Downloading update package..."
                                    }
                                }
                                AppUpdateStatus::Verifying => {
                                    if i18n.is_zh() {
                                        "正在校验 SHA-256 完整性..."
                                    } else {
                                        "Verifying SHA-256 checksum..."
                                    }
                                }
                                _ => {
                                    if i18n.is_zh() {
                                        "正在准备安装更新..."
                                    } else {
                                        "Preparing installer..."
                                    }
                                }
                            };
                            let status_txt = upd
                                .status_message
                                .as_deref()
                                .filter(|m| !m.trim().is_empty())
                                .unwrap_or(default_stage);

                            Frame::new()
                                .fill(palette.sky.wash)
                                .stroke(Stroke::new(1.0_f32, palette.sky.border))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(Margin::symmetric(14, 10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 6.0;

                                    let bytes_txt = if upd.asset_size > 0 {
                                        format!(
                                            "{} / {} ({:.0}%)",
                                            format_bytes(upd.downloaded_bytes),
                                            format_bytes(upd.asset_size),
                                            ratio * 100.0
                                        )
                                    } else if upd.downloaded_bytes > 0 {
                                        format_bytes(upd.downloaded_bytes)
                                    } else {
                                        String::new()
                                    };
                                    let right_w = if bytes_txt.is_empty() {
                                        0.0
                                    } else {
                                        measure_mono_text_width(ui, &bytes_txt, FONT_MICRO) + 4.0
                                    };

                                    if right_w > 0.0 {
                                        split_row(
                                            ui,
                                            "cp_settings_app_progress_hdr",
                                            20.0,
                                            right_w,
                                            320.0,
                                            |ui, left_w| {
                                                ui.vertical(|ui| {
                                                    ui.set_max_width(left_w);
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(status_txt)
                                                                .size(FONT_CAPTION)
                                                                .strong()
                                                                .color(palette.sky.ink),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                            },
                                            |ui| {
                                                ui.label(
                                                    RichText::new(&bytes_txt)
                                                        .size(FONT_MICRO)
                                                        .monospace()
                                                        .color(palette.sky.ink),
                                                );
                                            },
                                        );
                                    } else {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(status_txt)
                                                    .size(FONT_CAPTION)
                                                    .strong()
                                                    .color(palette.sky.ink),
                                            )
                                            .wrap(),
                                        );
                                    }

                                    let bar_w = ui.available_width();
                                    let (bar_rect, _) =
                                        ui.allocate_exact_size(vec2(bar_w, 8.0), Sense::hover());
                                    ui.painter().rect_filled(
                                        bar_rect,
                                        CornerRadius::same(4),
                                        palette.bg_card,
                                    );
                                    if ratio > 0.0 {
                                        let mut fill_rect = bar_rect;
                                        fill_rect.set_width((bar_rect.width() * ratio).max(8.0));
                                        ui.painter().rect_filled(
                                            fill_rect,
                                            CornerRadius::same(4),
                                            palette.mint.ink,
                                        );
                                    }
                                });
                        }
                        AppUpdateStatus::ReadyManual => {
                            self.app_notice_tracker.reset();
                            let has_installer = upd.downloaded_path.is_some();
                            let open_lbl = if has_installer {
                                if i18n.is_zh() {
                                    "打开安装包"
                                } else {
                                    "Open Installer"
                                }
                            } else if i18n.is_zh() {
                                "打开更新目录"
                            } else {
                                "Open Updates Folder"
                            };
                            let has_err = upd
                                .last_error
                                .as_deref()
                                .is_some_and(|e| !e.trim().is_empty());
                            let card_triad = if has_err || !has_installer {
                                palette.peach
                            } else {
                                palette.mint
                            };
                            let hdr_icon = if has_err || !has_installer {
                                VectorIcon::AlertTriangle
                            } else {
                                VectorIcon::CheckCircle
                            };
                            Frame::new()
                                .fill(card_triad.wash)
                                .stroke(Stroke::new(1.0_f32, card_triad.border))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(Margin::symmetric(14, 12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 6.0;

                                    let btn_w = measure_btn_width(ui, true, open_lbl, true) + 2.0;
                                    split_row(
                                        ui,
                                        "cp_settings_app_ready_manual",
                                        CONTROL_HEIGHT,
                                        btn_w,
                                        440.0,
                                        |ui, left_w| {
                                            ui.vertical(|ui| {
                                                ui.set_max_width(left_w);
                                                ui.spacing_mut().item_spacing.y = 3.0;
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    ui_icon(
                                                        ui,
                                                        hdr_icon,
                                                        14.0,
                                                        card_triad.ink,
                                                    );
                                                    let hdr_msg = if !has_installer {
                                                        if i18n.is_zh() {
                                                            "更新安装包不存在，请重新下载或查看更新目录"
                                                        } else {
                                                            "Installer file missing; re-download or inspect updates folder"
                                                        }
                                                    } else if has_err {
                                                        if i18n.is_zh() {
                                                            "安装包已校验，需手动打开"
                                                        } else {
                                                            "Installer verified; manual open required"
                                                        }
                                                    } else if upd.sha256_verified {
                                                        if i18n.is_zh() {
                                                            "SHA-256 校验通过，安装包已就绪"
                                                        } else {
                                                            "SHA-256 verified, installer ready"
                                                        }
                                                    } else if i18n.is_zh() {
                                                        "安装包已下载就绪"
                                                    } else {
                                                        "Installer downloaded and ready"
                                                    };
                                                    ui.label(
                                                        RichText::new(hdr_msg)
                                                            .size(FONT_BODY)
                                                            .strong()
                                                            .color(card_triad.ink),
                                                    );
                                                });
                                                if let Some(msg) = upd
                                                    .status_message
                                                    .as_deref()
                                                    .filter(|m| !m.trim().is_empty())
                                                {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(msg)
                                                                .size(FONT_CAPTION)
                                                                .color(card_triad.ink),
                                                        )
                                                        .wrap(),
                                                    );
                                                }
                                                if let Some(err_detail) = upd
                                                    .last_error
                                                    .as_deref()
                                                    .filter(|e| !e.trim().is_empty())
                                                {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(err_detail)
                                                                .size(FONT_MICRO)
                                                                .color(palette.sakura.ink),
                                                        )
                                                        .wrap(),
                                                    );
                                                }
                                                if let Some(ref p) = upd.downloaded_path {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(p.display().to_string())
                                                                .size(FONT_MICRO)
                                                                .monospace()
                                                                .color(palette.text_secondary),
                                                        )
                                                        .wrap(),
                                                    );
                                                }
                                            });
                                        },
                                        |ui| {
                                            if icon_primary_button(
                                                ui,
                                                Some(VectorIcon::ExternalLink),
                                                open_lbl,
                                                palette,
                                            )
                                            .clicked()
                                            {
                                                let _ = cmd_tx
                                                    .send(CoreCommand::OpenDownloadedInstaller);
                                            }
                                        },
                                    );
                                });
                        }
                        AppUpdateStatus::Error => {
                            let err_txt = upd.last_error.as_deref().unwrap_or(if i18n.is_zh() {
                                "检查或下载更新失败，请检查网络或切换镜像代理后重试"
                            } else {
                                "Update failed. Check connectivity or try another GitHub mirror"
                            });
                            dismissible_notice_banner(
                                ui,
                                "cp_settings_app_notice",
                                &mut self.app_notice_tracker,
                                VectorIcon::AlertTriangle,
                                Some(err_txt),
                                palette.sakura,
                                Some(12.0),
                                snap.app_config.disable_animations,
                            );
                        }
                    }
                });
        });
    }

    fn render_network_ports_section(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let apply_lbl = if i18n.is_zh() {
            "应用端口配置"
        } else {
            "Apply Ports"
        };
        let apply_w = measure_btn_width(ui, false, apply_lbl, true);

        settings_section_header(
            ui,
            "sec_hdr_network_ports",
            i18n.tr(TextKey::NetworkPortsSection),
            apply_w,
            palette,
            |ui| {
                if icon_primary_button(ui, None, apply_lbl, palette).clicked() {
                    let _ = cmd_tx.send(CoreCommand::UpdatePorts {
                        mixed_port: self.mixed_port,
                        socks_port: self.socks_port,
                        http_port: self.http_port,
                        allow_lan: self.allow_lan,
                    });
                }
            },
        );

        settings_group_card(ui, palette, |ui| {
            settings_row(
                ui,
                "row_net_sysproxy",
                i18n.tr(TextKey::SysProxy),
                Some(if i18n.is_zh() {
                    "配置操作系统 HTTP / SOCKS 系统代理转发"
                } else {
                    "Configure OS system-wide HTTP and SOCKS proxy forwarding"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    let mut sys_on = snap.app_config.sys_proxy.enable;
                    if toggle_switch(ui, &mut sys_on, palette).changed() {
                        let _ = cmd_tx.send(CoreCommand::ToggleSystemProxy(sys_on));
                    }
                },
            );

            let admin_lbl = i18n.tr(TextKey::RestartAsAdmin);
            let tun_right_w = if !snap.metrics.is_elevated {
                measure_btn_width(ui, true, admin_lbl, false) + 8.0 + 36.0
            } else {
                36.0
            };
            let tun_pending_auth = snap.tun_pending_auth();
            let tun_desc = if tun_pending_auth {
                if cfg!(target_os = "macos") {
                    if i18n.is_zh() {
                        "当前配置为开启，但内核尚未授权（TUN 未启动）。请点击右侧「授权内核 TUN 权限」后自动生效"
                    } else {
                        "Enabled in config, but pending authorization (TUN is not running). Click Authorize Core (TUN) to start"
                    }
                } else if i18n.is_zh() {
                    "当前配置为开启，但缺少管理员权限（TUN 未启动）。请点击右侧「以管理员身份重启」"
                } else {
                    "Enabled in config, but requires administrator privileges (TUN is not running). Click Restart as Administrator to start"
                }
            } else if cfg!(target_os = "macos") {
                if i18n.is_zh() {
                    "通过虚拟网卡接管全局三层流量（首次授权内核后永久生效，无需以管理员重启界面）"
                } else {
                    "Capture global L3 IP traffic via virtual interface (one-time core authorization persists automatically)"
                }
            } else if i18n.is_zh() {
                "通过虚拟网卡接管全局三层流量（需管理员权限）"
            } else {
                "Capture global L3 IP traffic via virtual network interface"
            };
            settings_row(
                ui,
                "row_net_tun",
                i18n.tr(TextKey::TunMode),
                Some(tun_desc),
                tun_right_w,
                false,
                palette,
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let core_op_busy = snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.upgrading;
                    if !snap.metrics.is_elevated {
                        ui.add_enabled_ui(!core_op_busy, |ui| {
                            if icon_secondary_button(
                                ui,
                                Some(VectorIcon::Shield),
                                admin_lbl,
                                palette,
                            )
                            .clicked()
                            {
                                let _ = cmd_tx.send(CoreCommand::RequestAdminRestart);
                            }
                        });
                    }
                    let mut tun_on = snap.mihomo_config.tun.enable;
                    ui.add_enabled_ui(!core_op_busy, |ui| {
                        if toggle_switch(ui, &mut tun_on, palette).changed() {
                            let _ = cmd_tx.send(CoreCommand::ToggleTun(tun_on));
                        }
                    });
                },
            );

            let proc_opts = [
                (
                    FindProcessMode::Always,
                    if i18n.is_zh() { "开启" } else { "Always" },
                ),
                (
                    FindProcessMode::Strict,
                    if i18n.is_zh() { "按规则" } else { "Strict" },
                ),
                (
                    FindProcessMode::Off,
                    if i18n.is_zh() { "关闭" } else { "Off" },
                ),
            ];
            let supports_proc = snap.app_config.core.supports_find_process_mode();
            let proc_w =
                measure_segmented_width(ui, snap.mihomo_config.find_process_mode, &proc_opts);
            settings_row(
                ui,
                "row_net_find_process",
                if i18n.is_zh() {
                    "进程识别模式"
                } else {
                    "Process Lookup Mode"
                },
                Some(if !supports_proc {
                    if i18n.is_zh() {
                        "当前内核不支持"
                    } else {
                        "Not supported by Clash RS"
                    }
                } else if i18n.is_zh() {
                    "匹配本地连接发起进程与路径 (find-process-mode)"
                } else {
                    "Resolve local process names for active connections"
                }),
                proc_w,
                false,
                palette,
                |ui| {
                    ui.add_enabled_ui(supports_proc, |ui| {
                        if let Some(next_mode) = segmented_control(
                            ui,
                            snap.mihomo_config.find_process_mode,
                            &proc_opts,
                            palette,
                        ) {
                            if supports_proc {
                                let _ = cmd_tx.send(CoreCommand::SetFindProcessMode(next_mode));
                            }
                        }
                    });
                },
            );

            let supports_tcp_concurrent = snap.app_config.core.supports_tcp_concurrent();
            settings_row(
                ui,
                "row_tcp_concurrent",
                if i18n.is_zh() {
                    "TCP 并发拨号 (tcp-concurrent)"
                } else {
                    "TCP Concurrent Dial"
                },
                Some(if !supports_tcp_concurrent {
                    if i18n.is_zh() {
                        "Clash RS 已内置 Happy Eyeballs 并发建连"
                    } else {
                        "Clash RS uses built-in Happy Eyeballs"
                    }
                } else if i18n.is_zh() {
                    "并发尝试多个 DNS 解析 IP，解决内网域名同时返回私网与公网双 IP 时的超时问题"
                } else {
                    "Race multiple resolved IPs in parallel to avoid timeouts on dual-IP intranet hosts"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    let mut tcp_on = snap.mihomo_config.tcp_concurrent;
                    ui.add_enabled_ui(supports_tcp_concurrent, |ui| {
                        if toggle_switch(ui, &mut tcp_on, palette).changed()
                            && supports_tcp_concurrent
                        {
                            let _ = cmd_tx.send(CoreCommand::SetTcpConcurrent(tcp_on));
                        }
                    });
                },
            );

            settings_row(
                ui,
                "row_net_mixed_port",
                i18n.tr(TextKey::MixedPort),
                Some(if i18n.is_zh() {
                    "HTTP 与 SOCKS5 混合监听端口"
                } else {
                    "Unified HTTP and SOCKS5 listening port"
                }),
                96.0,
                false,
                palette,
                |ui| {
                    ui.add_sized(
                        [96.0, CONTROL_HEIGHT],
                        DragValue::new(&mut self.mixed_port).range(0..=65535),
                    );
                },
            );

            settings_row(
                ui,
                "row_net_socks_port",
                i18n.tr(TextKey::SocksPort),
                Some(if i18n.is_zh() {
                    "独立 SOCKS5 端口（0 为禁用）"
                } else {
                    "Dedicated SOCKS5 port (0 to disable)"
                }),
                96.0,
                false,
                palette,
                |ui| {
                    ui.add_sized(
                        [96.0, CONTROL_HEIGHT],
                        DragValue::new(&mut self.socks_port).range(0..=65535),
                    );
                },
            );

            settings_row(
                ui,
                "row_net_http_port",
                i18n.tr(TextKey::HttpPort),
                Some(if i18n.is_zh() {
                    "独立 HTTP 端口（0 为禁用）"
                } else {
                    "Dedicated HTTP port (0 to disable)"
                }),
                96.0,
                false,
                palette,
                |ui| {
                    ui.add_sized(
                        [96.0, CONTROL_HEIGHT],
                        DragValue::new(&mut self.http_port).range(0..=65535),
                    );
                },
            );

            settings_row(
                ui,
                "row_net_allow_lan",
                i18n.tr(TextKey::AllowLan),
                Some(if i18n.is_zh() {
                    "允许同一局域网内的其他设备连接代理端口"
                } else {
                    "Allow other devices on the local network to connect"
                }),
                36.0,
                true,
                palette,
                |ui| {
                    toggle_switch(ui, &mut self.allow_lan, palette);
                },
            );
        });
    }

    fn render_sysproxy_pac_section(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let save_lbl = if i18n.is_zh() {
            "应用系统代理配置"
        } else {
            "Apply System Proxy"
        };
        let save_w = measure_btn_width(ui, false, save_lbl, true);

        settings_section_header(
            ui,
            "sec_hdr_sysproxy_pac",
            if i18n.is_zh() {
                "系统代理与 PAC"
            } else {
                "System Proxy & PAC"
            },
            save_w,
            palette,
            |ui| {
                if icon_primary_button(ui, None, save_lbl, palette).clicked() {
                    let bypass = split_list_tokens(&self.sysproxy_bypass_text);
                    let host_trimmed = self.sysproxy_host.trim().to_string();
                    let pac_trimmed = self.sysproxy_pac_script.trim().to_string();
                    let _ = cmd_tx.send(CoreCommand::UpdateSysProxySettings {
                        enable: snap.app_config.sys_proxy.enable,
                        mode: self.sysproxy_mode.clone(),
                        host: (!host_trimmed.is_empty()).then_some(host_trimmed),
                        bypass,
                        pac_script: (!pac_trimmed.is_empty()).then_some(pac_trimmed),
                    });
                }
            },
        );

        settings_group_card(ui, palette, |ui| {
            let is_pac = self.sysproxy_mode.eq_ignore_ascii_case("auto");
            let mode_opts = [
                (false, if i18n.is_zh() { "手动" } else { "Manual" }),
                (true, "PAC"),
            ];
            let mode_w = measure_segmented_width(ui, is_pac, &mode_opts);
            settings_row(
                ui,
                "row_sp_mode",
                if i18n.is_zh() {
                    "代理模式"
                } else {
                    "Proxy Mode"
                },
                None,
                mode_w,
                false,
                palette,
                |ui| {
                    if let Some(next_pac) = segmented_control(ui, is_pac, &mode_opts, palette) {
                        self.sysproxy_mode = if next_pac {
                            "auto".to_string()
                        } else {
                            "manual".to_string()
                        };
                    }
                },
            );

            settings_row(
                ui,
                "row_sp_host",
                if i18n.is_zh() {
                    "监听主机"
                } else {
                    "Listen Host"
                },
                None,
                180.0,
                false,
                palette,
                |ui| {
                    text_input_box(ui, &mut self.sysproxy_host, "127.0.0.1", 180.0, palette);
                },
            );

            settings_multiline_row(
                ui,
                "row_sp_bypass",
                if i18n.is_zh() {
                    "代理绕过列表 (Bypass)"
                } else {
                    "Bypass Domains & Subnets"
                },
                Some(if i18n.is_zh() {
                    "逗号或换行分隔，匹配的目标地址将直接连接"
                } else {
                    "Comma or newline separated hosts and CIDR ranges bypassed from proxy"
                }),
                &mut self.sysproxy_bypass_text,
                "localhost, 127.*, 10.*, 172.16.*, 192.168.*",
                2,
                false,
                None,
                false,
                palette,
            );

            let mut reset_pac = false;
            settings_multiline_row(
                ui,
                "row_sp_pac_script",
                if i18n.is_zh() {
                    "PAC 脚本模板"
                } else {
                    "PAC Script Template"
                },
                Some(if i18n.is_zh() {
                    "%mixed-port% 将在运行时自动替换为当前混合端口"
                } else {
                    "%mixed-port% is automatically substituted with the active mixed port"
                }),
                &mut self.sysproxy_pac_script,
                "function FindProxyForURL(url, host) { ... }",
                4,
                true,
                Some((
                    if i18n.is_zh() {
                        "恢复默认"
                    } else {
                        "Reset Default"
                    },
                    &mut reset_pac,
                )),
                true,
                palette,
            );
            if reset_pac {
                self.sysproxy_pac_script = DEFAULT_PAC_SCRIPT.trim().to_string();
            }
        });
    }

    fn render_tun_section(
        &mut self,
        ui: &mut Ui,
        col_w: f32,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let apply_lbl = if i18n.is_zh() {
            "应用 TUN 配置"
        } else {
            "Apply TUN"
        };
        let apply_w = measure_btn_width(ui, false, apply_lbl, true);

        let raw_excludes = split_list_tokens(&self.tun_route_exclude_text);
        let mut normalized_excludes = Vec::new();
        let mut invalid_excludes = Vec::new();
        let mut seen_excludes = std::collections::HashSet::new();
        for tok in raw_excludes {
            if let Some(cidr) = normalize_route_exclude_cidr(&tok) {
                if seen_excludes.insert(cidr.to_ascii_lowercase()) {
                    normalized_excludes.push(cidr);
                }
            } else {
                invalid_excludes.push(tok);
            }
        }
        let tun_excludes_valid = invalid_excludes.is_empty();

        let core_op_busy = snap.core_update.installing_clash_rs
            || snap.core_update.installing_tag.is_some()
            || snap.core_update.upgrading;
        settings_section_header(
            ui,
            "sec_hdr_tun",
            if i18n.is_zh() {
                "TUN 虚拟网卡"
            } else {
                "TUN Interface"
            },
            apply_w,
            palette,
            |ui| {
                ui.add_enabled_ui(tun_excludes_valid && !core_op_busy, |ui| {
                    if icon_primary_button(ui, None, apply_lbl, palette).clicked() {
                        let dns_hijack = split_list_tokens(&self.tun_dns_hijack_text);
                        self.tun_route_exclude_text = normalized_excludes.join("\n");
                        let _ = cmd_tx.send(CoreCommand::UpdateTunSettings {
                            enable: snap.mihomo_config.tun.enable,
                            stack: self.tun_stack.clone(),
                            mtu: self.tun_mtu,
                            auto_route: self.tun_auto_route,
                            strict_route: self.tun_strict_route,
                            auto_detect_interface: self.tun_auto_detect_interface,
                            dns_hijack: if dns_hijack.is_empty() {
                                vec!["any:53".to_string()]
                            } else {
                                dns_hijack
                            },
                            route_exclude_address: normalized_excludes.clone(),
                        });
                    }
                });
            },
        );

        let has_win_fw = cfg!(target_os = "windows");

        settings_group_card(ui, palette, |ui| {
            let cur_stack = TunStackChoice::from_str_lossy(&self.tun_stack);
            let stack_opts = [
                (TunStackChoice::Mixed, "mixed"),
                (TunStackChoice::Gvisor, "gvisor"),
                (TunStackChoice::System, "system"),
            ];
            let supports_tun_stack = snap.app_config.core.supports_tun_stack_selection();
            let stack_w = measure_segmented_width(ui, cur_stack, &stack_opts);
            settings_row(
                ui,
                "row_tun_stack",
                if i18n.is_zh() {
                    "网络协议栈"
                } else {
                    "Network Stack"
                },
                Some(if !supports_tun_stack {
                    if i18n.is_zh() {
                        "Clash RS 固定使用 smoltcp"
                    } else {
                        "Clash RS uses smoltcp"
                    }
                } else if i18n.is_zh() {
                    "推荐使用 mixed（TCP system + UDP gvisor）兼顾吞吐与兼容性"
                } else {
                    "Recommended: mixed (system TCP + gVisor UDP)"
                }),
                stack_w,
                false,
                palette,
                |ui| {
                    ui.add_enabled_ui(supports_tun_stack, |ui| {
                        if let Some(next_st) =
                            segmented_control(ui, cur_stack, &stack_opts, palette)
                        {
                            if supports_tun_stack {
                                self.tun_stack = next_st.as_str().to_string();
                            }
                        }
                    });
                },
            );

            settings_row(ui, "row_tun_mtu", "MTU", None, 96.0, false, palette, |ui| {
                ui.add_sized(
                    [96.0, CONTROL_HEIGHT],
                    DragValue::new(&mut self.tun_mtu)
                        .range(576..=65535)
                        .speed(10),
                );
            });

            settings_row(
                ui,
                "row_tun_auto_route",
                if i18n.is_zh() {
                    "自动配置全局路由 (Auto Route)"
                } else {
                    "Auto Route"
                },
                None,
                36.0,
                false,
                palette,
                |ui| {
                    toggle_switch(ui, &mut self.tun_auto_route, palette);
                },
            );

            settings_row(
                ui,
                "row_tun_strict_route",
                if i18n.is_zh() {
                    "严格路由防泄漏 (Strict Route)"
                } else {
                    "Strict Route"
                },
                if snap.app_config.core.is_clash_rs() && !cfg!(windows) {
                    Some(if i18n.is_zh() {
                        "仅 Windows 生效"
                    } else {
                        "Windows only"
                    })
                } else {
                    None
                },
                36.0,
                false,
                palette,
                |ui| {
                    ui.add_enabled_ui(!snap.app_config.core.is_clash_rs() || cfg!(windows), |ui| {
                        toggle_switch(ui, &mut self.tun_strict_route, palette);
                    });
                },
            );

            settings_row(
                ui,
                "row_tun_auto_iface",
                if i18n.is_zh() {
                    "自动探测出口网卡 (Auto Detect Interface)"
                } else {
                    "Auto Detect Outbound Interface"
                },
                None,
                36.0,
                false,
                palette,
                |ui| {
                    toggle_switch(ui, &mut self.tun_auto_detect_interface, palette);
                },
            );

            let hijack_w = ((col_w - 32.0) * 0.50).clamp(240.0, 360.0);
            settings_row(
                ui,
                "row_tun_dns_hijack",
                "DNS Hijack",
                Some(if i18n.is_zh() {
                    "需要拦截接管的 DNS 目标地址与端口"
                } else {
                    "Intercepted DNS destination endpoints"
                }),
                hijack_w,
                false,
                palette,
                |ui| {
                    text_input_box(
                        ui,
                        &mut self.tun_dns_hijack_text,
                        "any:53, tcp://any:53",
                        hijack_w,
                        palette,
                    );
                },
            );

            let mut fill_private_cidrs = false;
            let fill_private_lbl = if i18n.is_zh() {
                "填入常见私网段"
            } else {
                "Fill Private CIDRs"
            };
            settings_multiline_row(
                ui,
                "row_tun_route_exclude",
                if i18n.is_zh() {
                    "排除私网/自定义网段 (route-exclude-address)"
                } else {
                    "Excluded CIDRs (route-exclude-address)"
                },
                Some(if i18n.is_zh() {
                    "绕过 TUN 路由直走系统/公司 VPN 网卡（逗号或换行分隔，支持 CIDR 或单 IP）"
                } else {
                    "Bypass TUN routing for intranet or corporate VPN CIDRs (comma or newline separated)"
                }),
                &mut self.tun_route_exclude_text,
                "10.0.0.0/8\n172.16.0.0/12\n192.168.0.0/16",
                3,
                true,
                Some((fill_private_lbl, &mut fill_private_cidrs)),
                !has_win_fw && invalid_excludes.is_empty(),
                palette,
            );
            if fill_private_cidrs {
                merge_private_route_excludes(&mut self.tun_route_exclude_text);
            }
            if !invalid_excludes.is_empty() {
                Frame::new()
                    .inner_margin(Margin {
                        left: 16,
                        right: 16,
                        top: 0,
                        bottom: 10,
                    })
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(if i18n.is_zh() {
                                format!(
                                    "无效网段格式（请使用如 172.16.0.0/12）: {}",
                                    invalid_excludes.join(", ")
                                )
                            } else {
                                format!(
                                    "Invalid CIDR entries (expected e.g. 172.16.0.0/12): {}",
                                    invalid_excludes.join(", ")
                                )
                            })
                            .size(FONT_MICRO)
                            .color(palette.sakura.ink),
                        );
                    });
            }

            if has_win_fw {
                let fw_lbl = if i18n.is_zh() {
                    "重置防火墙规则"
                } else {
                    "Reset Firewall Rules"
                };
                let fw_w = measure_btn_width(ui, true, fw_lbl, false);
                settings_row(
                    ui,
                    "row_tun_win_fw",
                    if i18n.is_zh() {
                        "Windows 内核防火墙放行"
                    } else {
                        "Windows Core Firewall Rules"
                    },
                    Some(if i18n.is_zh() {
                        "重新注册内核进程在 Windows 防火墙中的入站放行规则"
                    } else {
                        "Re-register Windows Firewall inbound rules for installed proxy cores"
                    }),
                    fw_w,
                    true,
                    palette,
                    |ui| {
                        if icon_secondary_button(ui, Some(VectorIcon::Shield), fw_lbl, palette)
                            .clicked()
                        {
                            let _ = cmd_tx.send(CoreCommand::ResetWindowsFirewall);
                        }
                    },
                );
            }
        });
    }

    fn render_dns_sniffer_section(
        &mut self,
        ui: &mut Ui,
        col_w: f32,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let is_clash_rs = snap.app_config.core.is_clash_rs();
        let supports_sniffer = snap.app_config.core.supports_sniffer();
        let save_lbl = if supports_sniffer {
            if i18n.is_zh() {
                "应用 DNS/Sniffer 配置"
            } else {
                "Apply DNS & Sniffer"
            }
        } else if i18n.is_zh() {
            "应用 DNS 配置"
        } else {
            "Apply DNS"
        };
        let save_w = measure_btn_width(ui, false, save_lbl, true);

        let parsed_ns_policy = parse_nameserver_policy_text(&self.dns_nameserver_policy_text);
        let has_doq_token = |tokens: &[String]| {
            tokens
                .iter()
                .any(|s| s.trim().to_ascii_lowercase().starts_with("quic://"))
        };
        let is_system_token = |tokens: &[String]| {
            tokens
                .iter()
                .any(|s| s.trim().eq_ignore_ascii_case("system"))
        };
        let primary_tokens = split_list_tokens(&self.dns_nameserver_text);
        let bootstrap_tokens = split_list_tokens(&self.dns_default_ns_text);

        let clash_rs_primary_has_doq = is_clash_rs
            && self.control_dns
            && (has_doq_token(&primary_tokens) || has_doq_token(&bootstrap_tokens));
        let clash_rs_policy_has_doq = is_clash_rs
            && self.use_nameserver_policy
            && parsed_ns_policy
                .as_ref()
                .is_ok_and(|m| m.values().any(|vals| has_doq_token(vals)));
        let clash_rs_has_doq = clash_rs_primary_has_doq || clash_rs_policy_has_doq;

        let clash_rs_primary_has_system = is_clash_rs
            && self.control_dns
            && (is_system_token(&primary_tokens) || is_system_token(&bootstrap_tokens));
        let clash_rs_policy_has_system_only = is_clash_rs
            && self.use_nameserver_policy
            && parsed_ns_policy
                .as_ref()
                .is_ok_and(|m| m.values().any(|vals| is_system_token(vals)));
        let clash_rs_policy_has_system =
            clash_rs_primary_has_system || clash_rs_policy_has_system_only;

        let ns_policy_valid = (!self.use_nameserver_policy || parsed_ns_policy.is_ok())
            && !clash_rs_has_doq
            && !clash_rs_policy_has_system;

        settings_section_header(
            ui,
            "sec_hdr_dns_sniffer",
            if supports_sniffer {
                if i18n.is_zh() {
                    "DNS 与域名嗅探"
                } else {
                    "DNS & Sniffer"
                }
            } else {
                "DNS"
            },
            save_w,
            palette,
            |ui| {
                ui.add_enabled_ui(ns_policy_valid, |ui| {
                    if icon_primary_button(ui, None, save_lbl, palette).clicked() {
                        let dns_fake_ip_bypass: Vec<String> =
                            split_list_tokens(&self.dns_fake_ip_bypass_text)
                                .into_iter()
                                .filter(|t| !is_wildcard_all_token(t))
                                .collect();
                        if filter_text_contains_wildcard_all(&self.dns_fake_ip_bypass_text) {
                            remove_wildcard_all_from_filter_text(&mut self.dns_fake_ip_bypass_text);
                        }

                        let mut next_dns = snap.mihomo_config.dns.clone().unwrap_or_default();
                        next_dns.enable = true;
                        if self.control_dns {
                            let normalized_em = if is_clash_rs
                                && self.dns_enhanced_mode.eq_ignore_ascii_case("redir-host")
                            {
                                "normal".to_string()
                            } else if !is_clash_rs
                                && self.dns_enhanced_mode.eq_ignore_ascii_case("normal")
                            {
                                "fake-ip".to_string()
                            } else {
                                self.dns_enhanced_mode.clone()
                            };
                            self.dns_enhanced_mode = normalized_em.clone();
                            next_dns.enhanced_mode = normalized_em;
                            next_dns.ipv6 = self.dns_ipv6;
                            if !self.dns_fake_ip_range.trim().is_empty() {
                                next_dns.fake_ip_range = self.dns_fake_ip_range.trim().to_string();
                            }
                            next_dns.fake_ip_filter =
                                split_list_tokens(&self.dns_fake_ip_filter_text);
                            let boot_ns = split_list_tokens(&self.dns_default_ns_text);
                            if !boot_ns.is_empty() {
                                next_dns.default_nameserver = boot_ns;
                            }
                            let main_ns = split_list_tokens(&self.dns_nameserver_text);
                            if !main_ns.is_empty() {
                                next_dns.nameserver = main_ns;
                            }
                        }
                        if let Ok(ref policy_map) = parsed_ns_policy {
                            next_dns.nameserver_policy = policy_map.clone();
                        }

                        let mut next_sniffer =
                            snap.mihomo_config.sniffer.clone().unwrap_or_default();
                        next_sniffer.enable = self.control_sniff;
                        next_sniffer.parse_pure_ip = self.sniff_parse_pure_ip;
                        next_sniffer.override_destination = self.sniff_override_destination;

                        let _ = cmd_tx.send(CoreCommand::UpdateDnsSnifferSettings {
                            control_dns: self.control_dns,
                            use_nameserver_policy: self.use_nameserver_policy,
                            dns_fake_ip_bypass,
                            dns: Box::new(next_dns),
                            control_sniff: self.control_sniff,
                            sniffer: next_sniffer,
                        });
                    }
                });
            },
        );

        settings_group_card(ui, palette, |ui| {
            // Part 1: Always-merged additive intranet DNS settings
            let part1_hdr = Frame::new()
                .inner_margin(Margin {
                    left: 16,
                    right: 16,
                    top: 12,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                        macaron_pill_badge(
                            ui,
                            if i18n.is_zh() {
                                "始终合并生效"
                            } else {
                                "Always Merged"
                            },
                            palette.mint,
                        );
                        ui.label(
                            RichText::new(if i18n.is_zh() {
                                "以下内网域名设置会自动合并到生效 DNS 中，无需接管订阅主 DNS，不影响订阅自带的 DoH"
                            } else {
                                "Merged additively into active DNS without overriding your subscription's primary DoH resolvers"
                            })
                            .size(FONT_CAPTION)
                            .color(palette.text_secondary),
                        );
                    });
                });
            paint_row_hairline(ui, part1_hdr.response.rect, palette);

            let bypass_has_wildcard =
                filter_text_contains_wildcard_all(&self.dns_fake_ip_bypass_text);
            settings_multiline_row(
                ui,
                "row_dns_intranet_bypass",
                if i18n.is_zh() {
                    "内网域名 Fake-IP 豁免 (返回真实 IP)"
                } else {
                    "Intranet Fake-IP Bypass Domains"
                },
                Some(if i18n.is_zh() {
                    "匹配的域名跳过 Fake-IP 返回真实 IP，配合上方 TUN 排除私网段直连公司内网（逗号或换行分隔）"
                } else {
                    "Return real IPs instead of Fake-IP for intranet domains (comma or newline separated)"
                }),
                &mut self.dns_fake_ip_bypass_text,
                "+.corp.local, +.intranet.example",
                2,
                false,
                None,
                bypass_has_wildcard,
                palette,
            );
            if bypass_has_wildcard {
                render_fake_ip_wildcard_warning(
                    ui,
                    &mut self.dns_fake_ip_bypass_text,
                    true,
                    i18n,
                    palette,
                );
            }

            let show_policy_editor =
                self.use_nameserver_policy || !self.dns_nameserver_policy_text.trim().is_empty();
            settings_row(
                ui,
                "row_dns_use_ns_policy",
                if i18n.is_zh() {
                    "按域名指定内网 DNS (nameserver-policy)"
                } else {
                    "Per-Domain Intranet DNS (nameserver-policy)"
                },
                Some(if is_clash_rs {
                    if i18n.is_zh() {
                        "可选：为指定内网域名指定内网 DNS IP / DoH / DoT（不支持 system），与订阅主 DNS 并存"
                    } else {
                        "Optional: route intranet domains to private DNS IP / DoH / DoT (no 'system'), merged with subscription DNS"
                    }
                } else if i18n.is_zh() {
                    "可选：为指定内网域名指定系统 DNS (system) 或内网 DNS IP，与订阅主 DNS 并存"
                } else {
                    "Optional: route intranet domains to 'system' or private DNS, merged with subscription DNS"
                }),
                36.0,
                show_policy_editor,
                palette,
                |ui| {
                    toggle_switch(ui, &mut self.use_nameserver_policy, palette);
                },
            );

            if show_policy_editor {
                Frame::new()
                    .inner_margin(Margin {
                        left: 16,
                        right: 16,
                        top: 4,
                        bottom: 4,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                            let dom_w = ((col_w - 64.0) * 0.38).clamp(150.0, 240.0);
                            let dns_w = ((col_w - 64.0) * 0.36).clamp(140.0, 220.0);
                            text_input_box(
                                ui,
                                &mut self.dns_policy_draft_domain,
                                if i18n.is_zh() {
                                    "域名模式如 +.corp.local"
                                } else {
                                    "Domain e.g. +.corp.local"
                                },
                                dom_w,
                                palette,
                            );
                            text_input_box(
                                ui,
                                &mut self.dns_policy_draft_servers,
                                if is_clash_rs {
                                    if i18n.is_zh() {
                                        "DNS 如 172.16.0.1 或 https://..."
                                    } else {
                                        "DNS e.g. 172.16.0.1 or https://..."
                                    }
                                } else if i18n.is_zh() {
                                    "DNS 如 system 或 172.16.0.1"
                                } else {
                                    "DNS e.g. system or 172.16.0.1"
                                },
                                dns_w,
                                palette,
                            );
                            let add_lbl = if i18n.is_zh() {
                                "添加策略"
                            } else {
                                "Add Policy"
                            };
                            let can_add = !self.dns_policy_draft_domain.trim().is_empty()
                                && !self.dns_policy_draft_servers.trim().is_empty();
                            ui.add_enabled_ui(can_add, |ui| {
                                if compact_secondary_button(
                                    ui,
                                    Some(VectorIcon::Plus),
                                    add_lbl,
                                    palette,
                                )
                                .clicked()
                                {
                                    let dom = self.dns_policy_draft_domain.trim().to_string();
                                    let srv = self.dns_policy_draft_servers.trim().to_string();
                                    append_nameserver_policy_entry(
                                        &mut self.dns_nameserver_policy_text,
                                        &dom,
                                        &srv,
                                    );
                                    self.use_nameserver_policy = true;
                                    sync_policy_domains_to_fake_ip_filter(
                                        &format!("{dom} = {srv}"),
                                        &mut self.dns_fake_ip_bypass_text,
                                    );
                                    self.dns_policy_draft_domain.clear();
                                }
                            });
                        });
                    });

                let mut sync_policy_to_fakeip = false;
                let sync_fakeip_lbl = if i18n.is_zh() {
                    "同步域名至 Fake-IP 豁免"
                } else {
                    "Sync to Fake-IP Filter"
                };
                let has_policy_err = parsed_ns_policy.is_err()
                    || clash_rs_policy_has_doq
                    || clash_rs_policy_has_system_only;
                settings_multiline_row(
                    ui,
                    "row_dns_ns_policy",
                    if i18n.is_zh() {
                        "域名分流解析列表"
                    } else {
                        "Domain Resolver Rules"
                    },
                    Some(if is_clash_rs {
                        if i18n.is_zh() {
                            "每行一条：域名模式 = DNS（不支持 system，请填 IP / DoH / DoT，例如 +.corp.local = 172.16.0.1）"
                        } else {
                            "One rule per line: domain = resolver (no 'system'; use IP / DoH / DoT e.g. +.corp.local = 172.16.0.1)"
                        }
                    } else if i18n.is_zh() {
                        "每行一条：域名模式 = DNS（多台逗号分隔，例如 +.corp.local = system）"
                    } else {
                        "One rule per line: domain = resolver1, resolver2 (e.g. +.corp.local = system)"
                    }),
                    &mut self.dns_nameserver_policy_text,
                    if is_clash_rs {
                        "+.intranet.example = 172.16.0.1\n+.corp.local = 172.16.0.1, https://doh.pub/dns-query"
                    } else {
                        "+.intranet.example = system\n+.corp.local = 172.16.0.1, system"
                    },
                    3,
                    true,
                    Some((sync_fakeip_lbl, &mut sync_policy_to_fakeip)),
                    has_policy_err,
                    palette,
                );
                if sync_policy_to_fakeip {
                    sync_policy_domains_to_fake_ip_filter(
                        &self.dns_nameserver_policy_text,
                        &mut self.dns_fake_ip_bypass_text,
                    );
                }
                if has_policy_err {
                    let err_resp = Frame::new()
                        .inner_margin(Margin {
                            left: 16,
                            right: 16,
                            top: 0,
                            bottom: 8,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if let Err(ref err_msg) = parsed_ns_policy {
                                ui.label(
                                    RichText::new(err_msg)
                                        .size(FONT_MICRO)
                                        .color(palette.sakura.ink),
                                );
                            }
                            if clash_rs_policy_has_doq {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "Clash RS 不支持在分流策略中使用 quic:// (DoQ)，请改用 UDP / TCP / tls:// / https://"
                                    } else {
                                        "Clash RS does not support quic:// (DoQ) in nameserver-policy; use UDP / TCP / tls:// / https://"
                                    })
                                    .size(FONT_MICRO)
                                    .color(palette.danger),
                                );
                            }
                            if clash_rs_policy_has_system_only {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "Clash RS 不支持在分流策略中使用 system，请替换为具体 IP 或 DoH/DoT 地址"
                                    } else {
                                        "Clash RS does not support 'system' in nameserver-policy; replace with an IP or DoH/DoT resolver"
                                    })
                                    .size(FONT_MICRO)
                                    .color(palette.danger),
                                );
                            }
                        });
                    paint_row_hairline(ui, err_resp.response.rect, palette);
                }
            }

            // Part 2: Advanced subscription primary DNS override (collapsed when OFF)
            settings_row(
                ui,
                "row_dns_control",
                if i18n.is_zh() {
                    "覆写订阅主 DNS (高级)"
                } else {
                    "Override Subscription Primary DNS (Advanced)"
                },
                Some(if self.control_dns {
                    if i18n.is_zh() {
                        "已接管：使用下方参数替换订阅自带的全局 DNS 配置（上方内网豁免仍会自动合并）"
                    } else {
                        "Overriding subscription global DNS with the settings below (intranet bypasses still merge)"
                    }
                } else if i18n.is_zh() {
                    "当前沿用订阅自带的主 DNS（推荐）；开启后可自定义全局增强模式、引导 DNS 与主 DNS 服务器"
                } else {
                    "Using subscription primary DNS (recommended); enable to replace global DNS parameters"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    toggle_switch(ui, &mut self.control_dns, palette);
                },
            );

            if self.control_dns {
                let raw_em = DnsEnhancedChoice::from_str_lossy(&self.dns_enhanced_mode);
                let (cur_em, em_opts): (DnsEnhancedChoice, [(DnsEnhancedChoice, &str); 2]) =
                    if is_clash_rs {
                        let normalized = if raw_em == DnsEnhancedChoice::RedirHost {
                            DnsEnhancedChoice::Normal
                        } else {
                            raw_em
                        };
                        (
                            normalized,
                            [
                                (DnsEnhancedChoice::FakeIp, "fake-ip"),
                                (DnsEnhancedChoice::Normal, "normal"),
                            ],
                        )
                    } else {
                        let normalized = if raw_em == DnsEnhancedChoice::Normal {
                            DnsEnhancedChoice::FakeIp
                        } else {
                            raw_em
                        };
                        (
                            normalized,
                            [
                                (DnsEnhancedChoice::FakeIp, "fake-ip"),
                                (DnsEnhancedChoice::RedirHost, "redir-host"),
                            ],
                        )
                    };
                let em_w = measure_segmented_width(ui, cur_em, &em_opts);
                settings_row(
                    ui,
                    "row_dns_enhanced",
                    if i18n.is_zh() {
                        "增强模式"
                    } else {
                        "Enhanced Mode"
                    },
                    if is_clash_rs {
                        Some(if i18n.is_zh() {
                            "Clash RS 支持 fake-ip（TUN 推荐）与 normal 模式，不支持 redir-host"
                        } else {
                            "Clash RS supports fake-ip (recommended for TUN) and normal mode (no redir-host)"
                        })
                    } else {
                        None
                    },
                    em_w,
                    false,
                    palette,
                    |ui| {
                        if let Some(next_em) = segmented_control(ui, cur_em, &em_opts, palette) {
                            self.dns_enhanced_mode = next_em.as_str().to_string();
                        }
                    },
                );

                settings_row(
                    ui,
                    "row_dns_ipv6",
                    if i18n.is_zh() {
                        "IPv6 域名解析"
                    } else {
                        "IPv6 DNS Resolution"
                    },
                    None,
                    36.0,
                    false,
                    palette,
                    |ui| {
                        toggle_switch(ui, &mut self.dns_ipv6, palette);
                    },
                );

                settings_row(
                    ui,
                    "row_dns_fakeip_range",
                    if i18n.is_zh() {
                        "Fake-IP 网段"
                    } else {
                        "Fake-IP Range"
                    },
                    None,
                    210.0,
                    false,
                    palette,
                    |ui| {
                        text_input_box(
                            ui,
                            &mut self.dns_fake_ip_range,
                            "198.18.0.1/16",
                            210.0,
                            palette,
                        );
                    },
                );

                let boot_w = ((col_w - 32.0) * 0.50).clamp(240.0, 360.0);
                settings_row(
                    ui,
                    "row_dns_bootstrap",
                    if i18n.is_zh() {
                        "引导 DNS (Bootstrap)"
                    } else {
                        "Bootstrap DNS"
                    },
                    Some(if is_clash_rs {
                        if i18n.is_zh() {
                            "解析加密 DNS 域名用的纯 IP（不支持 quic:// 与 system）"
                        } else {
                            "Plain-IP bootstrap resolvers (no quic:// or system)"
                        }
                    } else if i18n.is_zh() {
                        "用于解析加密 DNS 服务器域名的纯 IP 地址"
                    } else {
                        "Plain-IP resolvers used to bootstrap encrypted DoH / DoT servers"
                    }),
                    boot_w,
                    false,
                    palette,
                    |ui| {
                        text_input_box(
                            ui,
                            &mut self.dns_default_ns_text,
                            "223.5.5.5, 119.29.29.29",
                            boot_w,
                            palette,
                        );
                    },
                );

                let has_primary_err = clash_rs_primary_has_doq || clash_rs_primary_has_system;
                settings_multiline_row(
                    ui,
                    "row_dns_nameservers",
                    if i18n.is_zh() {
                        "主 DNS 服务器 (nameserver)"
                    } else {
                        "Primary Nameservers"
                    },
                    Some(if is_clash_rs {
                        if i18n.is_zh() {
                            "逗号或换行分隔，支持 UDP / TCP / DoT / DoH（不支持 quic:// 与 system）"
                        } else {
                            "Comma or newline separated (UDP / TCP / DoT / DoH; no quic:// or system)"
                        }
                    } else if i18n.is_zh() {
                        "逗号或换行分隔，支持 UDP / TCP / DoT / DoH / DoQ"
                    } else {
                        "Comma or newline separated (UDP / TCP / DoT / DoH / DoQ)"
                    }),
                    &mut self.dns_nameserver_text,
                    "https://dns.alidns.com/dns-query\nhttps://doh.pub/dns-query",
                    3,
                    true,
                    None,
                    has_primary_err,
                    palette,
                );
                if has_primary_err {
                    let err_resp = Frame::new()
                        .inner_margin(Margin {
                            left: 16,
                            right: 16,
                            top: 0,
                            bottom: 8,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if clash_rs_primary_has_doq {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "Clash RS 不支持 quic:// (DoQ) 上游 DNS（含引导 DNS 与主 DNS），请改用 UDP / TCP / tls:// / https://"
                                    } else {
                                        "Clash RS does not support quic:// (DoQ) upstreams (primary or bootstrap); use UDP / TCP / tls:// / https://"
                                    })
                                    .size(FONT_MICRO)
                                    .color(palette.danger),
                                );
                            }
                            if clash_rs_primary_has_system {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "Clash RS 不支持 system 上游 DNS（含引导 DNS 与主 DNS），请替换为具体 IP 或 DoH/DoT 地址"
                                    } else {
                                        "Clash RS does not support 'system' DNS (primary or bootstrap); replace with an IP or DoH/DoT resolver"
                                    })
                                    .size(FONT_MICRO)
                                    .color(palette.danger),
                                );
                            }
                        });
                    paint_row_hairline(ui, err_resp.response.rect, palette);
                }

                let filter_has_wildcard =
                    filter_text_contains_wildcard_all(&self.dns_fake_ip_filter_text);
                settings_multiline_row(
                    ui,
                    "row_dns_fakeip_filter",
                    if i18n.is_zh() {
                        "全局 Fake-IP 豁免列表 (fake-ip-filter)"
                    } else {
                        "Global Fake-IP Filter (fake-ip-filter)"
                    },
                    Some(if i18n.is_zh() {
                        "完整覆写全局 fake-ip-filter，上方内网域名仍会自动追加合并（逗号或换行分隔）"
                    } else {
                        "Replaces global fake-ip-filter; intranet bypass domains above still merge automatically"
                    }),
                    &mut self.dns_fake_ip_filter_text,
                    "*.lan, *.local, +.msftconnecttest.com",
                    2,
                    false,
                    None,
                    filter_has_wildcard,
                    palette,
                );
                if filter_has_wildcard {
                    render_fake_ip_wildcard_warning(
                        ui,
                        &mut self.dns_fake_ip_filter_text,
                        false,
                        i18n,
                        palette,
                    );
                }
            }

            // Part 3: Sniffer
            let supports_sniffer = snap.app_config.core.supports_sniffer();
            settings_row(
                ui,
                "row_sniff_enable",
                if i18n.is_zh() {
                    "启用域名嗅探"
                } else {
                    "Enable Domain Sniffer"
                },
                Some(if !supports_sniffer {
                    if i18n.is_zh() {
                        "当前内核不支持"
                    } else {
                        "Not supported by Clash RS"
                    }
                } else if i18n.is_zh() {
                    "从 TLS SNI 与 HTTP Host 提取目标域名"
                } else {
                    "Extract target hostnames from TLS SNI and HTTP Host headers"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    ui.add_enabled_ui(supports_sniffer, |ui| {
                        toggle_switch(ui, &mut self.control_sniff, palette);
                    });
                },
            );

            settings_row(
                ui,
                "row_sniff_pure_ip",
                if i18n.is_zh() {
                    "纯 IP 连接嗅探还原 (parse-pure-ip)"
                } else {
                    "Sniff Pure-IP Connections"
                },
                (!supports_sniffer).then_some(if i18n.is_zh() {
                    "当前内核不支持"
                } else {
                    "Not supported by Clash RS"
                }),
                36.0,
                false,
                palette,
                |ui| {
                    ui.add_enabled_ui(supports_sniffer, |ui| {
                        toggle_switch(ui, &mut self.sniff_parse_pure_ip, palette);
                    });
                },
            );

            settings_row(
                ui,
                "row_sniff_override_dest",
                if i18n.is_zh() {
                    "强制覆盖目标地址 (override-destination)"
                } else {
                    "Override Connection Destination"
                },
                (!supports_sniffer).then_some(if i18n.is_zh() {
                    "当前内核不支持"
                } else {
                    "Not supported by Clash RS"
                }),
                36.0,
                true,
                palette,
                |ui| {
                    ui.add_enabled_ui(supports_sniffer, |ui| {
                        toggle_switch(ui, &mut self.sniff_override_destination, palette);
                    });
                },
            );
        });
    }

    fn render_about_directories_section(
        &self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        settings_section_header(
            ui,
            "sec_hdr_about_dirs",
            i18n.tr(TextKey::NativeHudTitle),
            0.0,
            palette,
            |_| {},
        );

        settings_group_card(ui, palette, |ui| {
            // Read-only IPC endpoint row
            let ipc_txt = if snap.metrics.ipc_endpoint.is_empty() {
                "local-ipc"
            } else {
                snap.metrics.ipc_endpoint.as_str()
            };
            let copy_lbl = i18n.tr(TextKey::CopyText);
            let ipc_tag_w = measure_neutral_tag_width(ui, ipc_txt);
            let ipc_copy_w = measure_compact_btn_width(ui, true, copy_lbl);
            settings_row(
                ui,
                "row_about_ipc",
                i18n.tr(TextKey::IpcEndpointLabel),
                None,
                ipc_tag_w + 8.0 + ipc_copy_w,
                false,
                palette,
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    neutral_tag(ui, None, ipc_txt, palette);
                    if compact_ghost_button(ui, Some(VectorIcon::Copy), copy_lbl, palette).clicked()
                    {
                        ui.ctx().copy_text(ipc_txt.to_string());
                    }
                },
            );

            // Resolved Core Directory row displaying active core parent path (or <data_dir>/cores)
            let resolved_core_dir = resolved_core_dir_display(snap);
            let open_core_lbl = if i18n.is_zh() {
                "打开内核目录"
            } else {
                "Open Core Dir"
            };
            let open_core_w = measure_btn_width(ui, true, open_core_lbl, false);
            settings_row(
                ui,
                "row_about_core_dir",
                if i18n.is_zh() {
                    "内核目录"
                } else {
                    "Core Directory"
                },
                Some(resolved_core_dir.as_str()),
                open_core_w,
                false,
                palette,
                |ui| {
                    if icon_secondary_button(ui, Some(VectorIcon::Folder), open_core_lbl, palette)
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::OpenDirectory(OpenDirTarget::Core));
                    }
                },
            );

            // Remaining VectorIcon::Folder directory quick-open buttons
            Frame::new()
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    ui.horizontal_wrapped(|ui| {
                        let dirs: &[(OpenDirTarget, &str, &str)] = &[
                            (OpenDirTarget::Data, "数据目录", "Data Directory"),
                            (OpenDirTarget::Work, "工作目录", "Work Directory"),
                            (OpenDirTarget::Logs, "日志目录", "Logs Directory"),
                        ];
                        for &(target, zh_lbl, en_lbl) in dirs {
                            let lbl = if i18n.is_zh() { zh_lbl } else { en_lbl };
                            if icon_secondary_button(ui, Some(VectorIcon::Folder), lbl, palette)
                                .clicked()
                            {
                                let _ = cmd_tx.send(CoreCommand::OpenDirectory(target));
                            }
                        }
                    });
                });
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoreSourceKind {
    BundledSidecar,
    UserCores,
    CustomPath,
}

fn classify_core_source(
    active_core_path: Option<&Path>,
    data_dir: &Path,
) -> Option<CoreSourceKind> {
    let path = active_core_path?;
    let parent_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());
    if (!data_dir.as_os_str().is_empty() && path.starts_with(data_dir.join("cores")))
        || parent_name.is_some_and(|n| n.eq_ignore_ascii_case("cores"))
    {
        Some(CoreSourceKind::UserCores)
    } else if parent_name.is_some_and(|n| n.eq_ignore_ascii_case("sidecar")) {
        Some(CoreSourceKind::BundledSidecar)
    } else {
        Some(CoreSourceKind::CustomPath)
    }
}

fn resolved_core_dir_display(snap: &UiSnapshot) -> String {
    if let Some(parent) = snap.active_core_path.as_deref().and_then(Path::parent) {
        let s = parent.display().to_string();
        if !s.trim().is_empty() {
            return s;
        }
    }
    if !snap.data_dir.as_os_str().is_empty() {
        snap.data_dir.join("cores").display().to_string()
    } else {
        "<data_dir>/cores".to_string()
    }
}

fn format_display_version(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "v2.0.5.6".to_string()
    } else if trimmed.starts_with('v') {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    }
}

fn effective_release_repo(snap: &UiSnapshot) -> &str {
    let trimmed = snap.release_repo.trim();
    if trimmed.is_empty() {
        "nix18/clash-macaron"
    } else {
        trimmed
    }
}

fn normalize_proxy_compare(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn macaron_preset_chip(
    ui: &mut Ui,
    label: &str,
    active: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let init_fg = if active {
        palette.lavender.ink
    } else {
        palette.text_secondary
    };
    let build_galley = |ui: &Ui, fg: egui::Color32| {
        let rt = if active {
            RichText::new(label).size(FONT_MICRO).strong().color(fg)
        } else {
            RichText::new(label).size(FONT_MICRO).color(fg)
        };
        WidgetText::from(rt).into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Button,
        )
    };
    let mut galley = build_galley(ui, init_fg);
    let desired_w = (galley.size().x + 18.0).ceil().max(48.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(desired_w, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, border, fg) = if active {
            (
                palette.lavender.wash,
                palette.lavender.border,
                palette.lavender.ink,
            )
        } else if resp.hovered() {
            (
                palette.bg_card_hover,
                palette.border_strong,
                palette.text_primary,
            )
        } else {
            (
                palette.bg_panel,
                palette.border_subtle,
                palette.text_secondary,
            )
        };
        if fg != init_fg {
            galley = build_galley(ui, fg);
        }
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            fill,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, fg);
    }
    resp
}

fn settings_section_header(
    ui: &mut Ui,
    id_salt: impl Hash,
    title: &str,
    right_width: f32,
    palette: &ThemePalette,
    add_right: impl FnOnce(&mut Ui),
) {
    if right_width <= 0.0 {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(title)
                        .size(FONT_BODY)
                        .strong()
                        .color(palette.text_secondary),
                );
            },
        );
    } else {
        split_row(
            ui,
            id_salt,
            CONTROL_HEIGHT,
            right_width + 2.0,
            280.0,
            |ui, _| {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(title)
                        .size(FONT_BODY)
                        .strong()
                        .color(palette.text_secondary),
                );
            },
            add_right,
        );
    }
    ui.add_space(6.0);
}

fn settings_group_card(ui: &mut Ui, palette: &ThemePalette, add_contents: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add_contents(ui);
        });
}

#[allow(clippy::too_many_arguments)]
fn settings_row(
    ui: &mut Ui,
    id_salt: impl Hash,
    title: &str,
    subtitle: Option<&str>,
    right_width: f32,
    is_last: bool,
    palette: &ThemePalette,
    add_right: impl FnOnce(&mut Ui),
) {
    let row_resp = Frame::new()
        .inner_margin(Margin::symmetric(16, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            split_row(
                ui,
                id_salt,
                CONTROL_HEIGHT,
                right_width + 2.0,
                320.0,
                |ui, left_w| {
                    if let Some(sub) = subtitle {
                        ui.vertical(|ui| {
                            ui.set_max_width(left_w);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                RichText::new(title)
                                    .size(FONT_BODY)
                                    .color(palette.text_primary),
                            );
                            ui.label(
                                RichText::new(sub)
                                    .size(FONT_CAPTION)
                                    .color(palette.text_muted),
                            );
                        });
                    } else {
                        ui.label(
                            RichText::new(title)
                                .size(FONT_BODY)
                                .color(palette.text_primary),
                        );
                    }
                },
                add_right,
            );
        });

    if !is_last {
        paint_row_hairline(ui, row_resp.response.rect, palette);
    }
}

#[allow(clippy::too_many_arguments)]
fn settings_multiline_row(
    ui: &mut Ui,
    id_salt: impl Hash,
    title: &str,
    subtitle: Option<&str>,
    value: &mut String,
    hint: &str,
    rows: usize,
    code_editor: bool,
    reset_action: Option<(&str, &mut bool)>,
    is_last: bool,
    palette: &ThemePalette,
) {
    let row_resp = Frame::new()
        .inner_margin(Margin::symmetric(16, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;

            if let Some((reset_lbl, triggered)) = reset_action {
                let btn_w = measure_compact_btn_width(ui, true, reset_lbl) + 2.0;
                split_row(
                    ui,
                    (&id_salt, "hdr"),
                    24.0,
                    btn_w,
                    280.0,
                    |ui, left_w| {
                        render_title_and_subtitle(ui, title, subtitle, left_w, palette);
                    },
                    |ui| {
                        if compact_ghost_button(ui, Some(VectorIcon::Refresh), reset_lbl, palette)
                            .clicked()
                        {
                            *triggered = true;
                        }
                    },
                );
            } else {
                let avail_w = ui.available_width();
                render_title_and_subtitle(ui, title, subtitle, avail_w, palette);
            }

            let box_w = ui.available_width();
            let bg_idx = ui.painter().add(Shape::Noop);
            let inner_resp = Frame::new()
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width((box_w - 20.0).max(120.0));
                    let mut edit = TextEdit::multiline(value)
                        .hint_text(hint)
                        .desired_rows(rows)
                        .desired_width(f32::INFINITY)
                        .font(TextStyle::Monospace)
                        .frame(false);
                    if code_editor {
                        edit = edit.code_editor();
                    }
                    ui.add(edit)
                });

            let rect = inner_resp.response.rect;
            let edit_resp = &inner_resp.inner;
            let border_col = if edit_resp.has_focus() {
                palette.accent_primary
            } else if edit_resp.hovered() {
                palette.border_strong
            } else {
                palette.border
            };

            ui.painter().set(
                bg_idx,
                Shape::rect_filled(rect, CornerRadius::same(10), palette.bg_input),
            );
            if edit_resp.has_focus() {
                ui.painter().rect_stroke(
                    rect.expand(1.5),
                    CornerRadius::same(11),
                    Stroke::new(1.5_f32, tint_fill(palette.accent_primary, 0.22)),
                    StrokeKind::Outside,
                );
            }
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(10),
                Stroke::new(1.0_f32, border_col),
                StrokeKind::Inside,
            );
        });

    if !is_last {
        paint_row_hairline(ui, row_resp.response.rect, palette);
    }
}

fn render_title_and_subtitle(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    max_w: f32,
    palette: &ThemePalette,
) {
    ui.vertical(|ui| {
        ui.set_max_width(max_w);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(
            RichText::new(title)
                .size(FONT_BODY)
                .color(palette.text_primary),
        );
        if let Some(sub) = subtitle {
            ui.label(
                RichText::new(sub)
                    .size(FONT_CAPTION)
                    .color(palette.text_muted),
            );
        }
    });
}

fn paint_row_hairline(ui: &mut Ui, row_rect: egui::Rect, palette: &ThemePalette) {
    ui.painter().line_segment(
        [
            pos2(row_rect.left() + 16.0, row_rect.bottom()),
            pos2(row_rect.right() - 16.0, row_rect.bottom()),
        ],
        Stroke::new(1.0_f32, palette.border_subtle),
    );
}

fn paint_inner_hairline(ui: &mut Ui, palette: &ThemePalette) {
    let width = ui.available_width().max(16.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 5.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let y = rect.center().y;
        ui.painter().line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.0_f32, palette.border_subtle),
        );
    }
}

fn render_mihomo_remote_badge(
    ui: &mut Ui,
    remote: &str,
    active_version: &str,
    can_compare_active: bool,
    palette: &ThemePalette,
    i18n: I18n,
) {
    let active_ver = active_version.trim();
    let active_known = !active_ver.is_empty() && !active_ver.eq_ignore_ascii_case("unknown");
    if can_compare_active && active_known {
        if is_core_version_up_to_date(active_ver, remote, true) {
            macaron_pill_badge(
                ui,
                if i18n.is_zh() {
                    "已是最新"
                } else {
                    "Up to date"
                },
                palette.mint,
            );
        } else {
            let upg_badge = if i18n.is_zh() {
                format!("可升级至 {remote}")
            } else {
                format!("Upgrade to {remote}")
            };
            macaron_pill_badge(ui, &upg_badge, palette.peach);
        }
    } else {
        let latest_badge = if i18n.is_zh() {
            format!("最新: {remote}")
        } else {
            format!("Latest: {remote}")
        };
        macaron_pill_badge(ui, &latest_badge, palette.sky);
    }
}

fn measure_btn_width(ui: &Ui, has_icon: bool, label: &str, strong: bool) -> f32 {
    let rt = if strong {
        RichText::new(label).size(FONT_CAPTION).strong()
    } else {
        RichText::new(label).size(FONT_CAPTION)
    };
    let galley = WidgetText::from(rt).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_sz = (FONT_CAPTION + 1.5).clamp(12.0, 14.5);
    let icon_w = if has_icon { icon_sz + 5.5 } else { 0.0 };
    (22.0 + icon_w + galley.size().x).ceil().max(32.0)
}

fn measure_compact_btn_width(ui: &Ui, has_icon: bool, label: &str) -> f32 {
    let font_size = FONT_MICRO;
    let galley = WidgetText::from(RichText::new(label).size(font_size)).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_sz = (font_size + 1.5).clamp(12.0, 14.5);
    let icon_w = if has_icon { icon_sz + 5.5 } else { 0.0 };
    (15.0 + icon_w + galley.size().x).ceil().max(32.0)
}

fn measure_neutral_tag_width(ui: &Ui, text: &str) -> f32 {
    let galley = WidgetText::from(RichText::new(text).size(FONT_MICRO).monospace()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Monospace,
    );
    (14.0 + galley.size().x).ceil()
}

fn measure_mono_text_width(ui: &Ui, text: &str, font_size: f32) -> f32 {
    WidgetText::from(RichText::new(text).size(font_size).monospace())
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Monospace,
        )
        .size()
        .x
        .ceil()
}

fn measure_segmented_width<T: Copy + PartialEq>(ui: &Ui, current: T, options: &[(T, &str)]) -> f32 {
    let mut total = 6.0_f32;
    for (idx, &(val, label)) in options.iter().enumerate() {
        if idx > 0 {
            total += 2.0;
        }
        let rt = if current == val {
            RichText::new(label).size(FONT_CAPTION).strong()
        } else {
            RichText::new(label).size(FONT_CAPTION)
        };
        let galley = WidgetText::from(rt).into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Button,
        );
        total += (galley.size().x + 20.0).ceil().max(48.0);
    }
    total
}

fn split_list_tokens(raw: &str) -> Vec<String> {
    raw.split([',', '\n', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn merge_private_route_excludes(target_text: &mut String) {
    let mut existing = split_list_tokens(target_text);
    let mut seen: std::collections::HashSet<String> = existing
        .iter()
        .map(|s| {
            normalize_route_exclude_cidr(s)
                .unwrap_or_else(|| s.clone())
                .to_ascii_lowercase()
        })
        .collect();
    for cidr in DEFAULT_PRIVATE_ROUTE_EXCLUDES {
        if seen.insert(cidr.to_ascii_lowercase()) {
            existing.push((*cidr).to_string());
        }
    }
    *target_text = existing.join("\n");
}

fn append_nameserver_policy_entry(target_text: &mut String, domain: &str, servers: &str) {
    let clean_dom = domain.trim();
    let clean_srv = servers.trim();
    if clean_dom.is_empty() || clean_srv.is_empty() {
        return;
    }
    if let Ok(mut map) = parse_nameserver_policy_text(target_text) {
        let resolvers: Vec<String> = clean_srv
            .split([',', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if !resolvers.is_empty() {
            map.insert(clean_dom.to_string(), resolvers);
            *target_text = format_nameserver_policy_text(&map);
            return;
        }
    }
    if !target_text.trim().is_empty() && !target_text.ends_with('\n') {
        target_text.push('\n');
    }
    target_text.push_str(&format!("{clean_dom} = {clean_srv}"));
}

fn is_wildcard_all_token(token: &str) -> bool {
    cp_types::is_wildcard_all_dns_token(token)
}

fn filter_text_contains_wildcard_all(raw: &str) -> bool {
    split_list_tokens(raw)
        .iter()
        .any(|token| is_wildcard_all_token(token))
}

fn remove_wildcard_all_from_filter_text(target_text: &mut String) {
    let kept: Vec<String> = split_list_tokens(target_text)
        .into_iter()
        .filter(|token| !is_wildcard_all_token(token))
        .collect();
    *target_text = kept.join(", ");
}

fn render_fake_ip_wildcard_warning(
    ui: &mut Ui,
    target_text: &mut String,
    is_intranet_bypass: bool,
    i18n: I18n,
    palette: &ThemePalette,
) {
    let warn_resp = Frame::new()
        .inner_margin(Margin {
            left: 16,
            right: 16,
            top: 0,
            bottom: 10,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                let msg = match (is_intranet_bypass, i18n.is_zh()) {
                    (true, true) => {
                        "检测到通配符 '*'：会让所有域名绕过 Fake-IP 并影响 TUN 分流，应用时将自动忽略，建议移除。"
                    }
                    (true, false) => {
                        "Wildcard '*' bypasses Fake-IP for all domains and breaks TUN routing; ignored on apply."
                    }
                    (false, true) => {
                        "检测到通配符 '*'：会让全部域名绕过 Fake-IP，可能导致 TUN 域名规则与代理分流异常。"
                    }
                    (false, false) => {
                        "Wildcard '*' disables Fake-IP for all domains and may break TUN domain routing."
                    }
                };
                ui.label(
                    RichText::new(msg)
                        .size(FONT_MICRO)
                        .color(palette.peach.ink),
                );
                let remove_lbl = if i18n.is_zh() {
                    "移除 '*'"
                } else {
                    "Remove '*'"
                };
                if compact_secondary_button(ui, Some(VectorIcon::Close), remove_lbl, palette)
                    .clicked()
                {
                    remove_wildcard_all_from_filter_text(target_text);
                }
            });
        });
    paint_row_hairline(ui, warn_resp.response.rect, palette);
}

fn sync_policy_domains_to_fake_ip_filter(policy_text: &str, fake_ip_filter_text: &mut String) {
    let Ok(policy) = parse_nameserver_policy_text(policy_text) else {
        return;
    };
    let mut filters = split_list_tokens(fake_ip_filter_text);
    let mut seen: std::collections::HashSet<String> =
        filters.iter().map(|s| s.to_ascii_lowercase()).collect();
    for domain in policy.keys() {
        // Skip Mihomo rule-set / geosite selectors (e.g. `geosite:cn`) and catch-all `*`
        if domain.contains(':') || is_wildcard_all_token(domain) {
            continue;
        }
        if seen.insert(domain.to_ascii_lowercase()) {
            filters.push(domain.clone());
        }
    }
    *fake_ip_filter_text = filters.join(", ");
}

fn dispatch_updated_prefs(
    snap: &UiSnapshot,
    snapshot_lock: &Arc<RwLock<UiSnapshot>>,
    cmd_tx: &UnboundedSender<CoreCommand>,
    mutate: impl FnOnce(&mut cp_types::AppConfig),
) {
    let mut next_cfg = snap.app_config.clone();
    mutate(&mut next_cfg);

    if let Some(mut w) = snapshot_lock.try_write() {
        w.app_config = next_cfg.clone();
    }
    let _ = cmd_tx.send(crate::views::prefs_command_from_config(&next_cfg));
}

pub(crate) fn is_valid_delay_test_url(raw: &str) -> bool {
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"));
    matches!(
        rest,
        Some(tail) if !tail.is_empty() && !tail.starts_with('/') && !tail.chars().any(char::is_whitespace)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Rect;
    use std::path::PathBuf;

    #[test]
    fn settings_source_has_zero_ai_hype_zero_emoji_and_zero_rtl() {
        let src = include_str!("settings.rs");
        let needle_rtl = ["right", "to", "left"].join("_");
        let needle_electron = ["vs", "Electron"].join(" ");
        let needle_native_boot = ["Instant", "Native", "Boot"].join(" ");
        let needle_rust_hud = ["Rust", "Native"].join(" ");
        let needle_chromium = ["Chromium", "/", "Node.js"].join(" ");

        assert!(!src.contains(&needle_rtl));
        assert!(!src.contains(&needle_electron));
        assert!(!src.contains(&needle_native_boot));
        assert!(!src.contains(&needle_rust_hud));
        assert!(!src.contains(&needle_chromium));

        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(
                !forbidden,
                "forbidden symbol U+{cp:04X} ('{ch}') in settings.rs"
            );
        }
    }

    #[test]
    fn headless_egui_renders_all_settings_sections_and_updater_states() {
        let ctx = egui::Context::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "v1.19.10".to_string(),
            ..Default::default()
        };
        snap.metrics.startup_ms = 48;
        snap.core_update.latest_stable = Some("v1.19.10".to_string());
        snap.core_update.latest_alpha = Some("alpha-20261201".to_string());
        snap.core_update.latest_smart = Some("smart-v1.19.10".to_string());
        snap.core_update.available_tags = vec!["v1.19.10".to_string(), "v1.19.9".to_string()];
        snap.core_update.specific_version = Some("v1.19.9".to_string());
        snap.core_update.status_message = Some("Core tags loaded".to_string());

        let states = [
            AppUpdateStatus::UpToDate,
            AppUpdateStatus::Available,
            AppUpdateStatus::Downloading,
            AppUpdateStatus::ReadyManual,
            AppUpdateStatus::Error,
        ];

        for (idx, status) in states.into_iter().enumerate() {
            snap.app_update.status = status;
            snap.app_update.latest_version = Some("2.0.5.5".to_string());
            snap.app_update.release_date = Some("2026-12-17".to_string());
            snap.app_update.asset_name = Some("clash-macaron-2.0.5.5-x64-setup.exe".to_string());
            snap.app_update.asset_size = 12 * 1024 * 1024;
            snap.app_update.downloaded_bytes = 5 * 1024 * 1024;
            snap.app_update.downloaded_path = Some(PathBuf::from("C:/Temp/setup.exe"));
            snap.app_update.sha256_verified = true;
            snap.app_update.status_message = Some("Downloading update".to_string());
            snap.app_update.last_error = Some("Network timeout".to_string());

            let snap_lock = Arc::new(RwLock::new(snap.clone()));
            let mut view = SettingsViewState::default();
            let width = if idx % 2 == 0 { 580.0_f32 } else { 1080.0_f32 };
            let is_dark = idx % 2 == 0;
            let lang = if idx % 2 == 0 {
                AppLanguage::ZhCn
            } else {
                AppLanguage::EnUs
            };

            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 900.0))),
                ..Default::default()
            };
            let palette = ThemePalette::for_dark_flag(is_dark);
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    view.show(ui, &snap, &snap_lock, &palette, I18n::new(lang), &cmd_tx);
                });
            });
        }
    }

    fn collect_shapes_flat<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
        match shape {
            Shape::Vec(children) => {
                for ch in children {
                    collect_shapes_flat(ch, out);
                }
            }
            other => out.push(other),
        }
    }

    fn collect_rendered_texts(out: &egui::FullOutput) -> Vec<String> {
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            collect_shapes_flat(&clipped.shape, &mut flat);
        }
        flat.into_iter()
            .filter_map(|s| match s {
                Shape::Text(ts) => Some(ts.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    fn find_text_rect(out: &egui::FullOutput, exact: &str) -> Option<Rect> {
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            collect_shapes_flat(&clipped.shape, &mut flat);
        }
        flat.into_iter().find_map(|s| match s {
            Shape::Text(ts) if ts.galley.text() == exact => {
                Some(Rect::from_min_size(ts.pos, ts.galley.size()))
            }
            _ => None,
        })
    }

    fn run_settings_frame(
        ctx: &egui::Context,
        view: &mut SettingsViewState,
        snap: &UiSnapshot,
        snap_lock: &Arc<RwLock<UiSnapshot>>,
        cmd_tx: &UnboundedSender<CoreCommand>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1040.0, 5600.0))),
            events,
            ..Default::default()
        };
        let palette = ThemePalette::studio_cream_light();
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                view.show(
                    ui,
                    snap,
                    snap_lock,
                    &palette,
                    I18n::new(AppLanguage::ZhCn),
                    cmd_tx,
                );
            });
        })
    }

    fn click_text_in_settings_frame(
        ctx: &egui::Context,
        view: &mut SettingsViewState,
        snap: &UiSnapshot,
        snap_lock: &Arc<RwLock<UiSnapshot>>,
        cmd_tx: &UnboundedSender<CoreCommand>,
        out: &egui::FullOutput,
        exact: &str,
    ) {
        let rect = find_text_rect(out, exact).unwrap_or_else(|| panic!("expected label '{exact}'"));
        let click_pos = rect.center();
        for pressed in [true, false] {
            let _ = run_settings_frame(
                ctx,
                view,
                snap,
                snap_lock,
                cmd_tx,
                vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    #[test]
    fn stable_mode_hides_historical_picker_and_smart_controls_and_shows_source_and_dir() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "v1.19.10".to_string(),
            active_core_path: Some(PathBuf::from("C:/App/resources/sidecar/mihomo.exe")),
            data_dir: PathBuf::from("C:/Data"),
            ..Default::default()
        };
        snap.app_config.core = CoreVariant::Mihomo;
        snap.core_update.latest_stable = Some("v1.19.10".to_string());
        snap.core_update.latest_clash_rs = Some("0.13.0.4".to_string());
        snap.core_update.latest_alpha = Some("alpha-20261201".to_string());
        snap.core_update.latest_smart = Some("smart-v1.19.10".to_string());

        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();
        let out = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts = collect_rendered_texts(&out);

        // 4-channel segmented bar (no 5th Specific tab)
        assert!(texts.iter().any(|t| t == "Mihomo 稳定版"));
        assert!(texts.iter().any(|t| t == "Mihomo Alpha"));
        assert!(texts.iter().any(|t| t == "Mihomo Smart"));
        assert!(texts.iter().any(|t| t == "Clash RS"));
        assert!(
            !texts.iter().any(|t| t.contains("指定历史版本 (Specific)")),
            "5th Specific top tab must not be rendered"
        );

        assert!(texts.iter().any(|t| t == "启动与窗口行为"));
        assert!(texts.iter().any(|t| t == "外观与桌面悬浮窗"));
        assert!(texts.iter().any(|t| t == "代理与测速偏好"));
        assert!(texts.iter().any(|t| t == "燕麦奶霜"));
        assert!(texts.iter().any(|t| t == "午夜可可"));
        assert!(texts.iter().any(|t| t == "运行中"));
        assert!(texts.iter().any(|t| t == "已是最新"));
        assert!(texts.iter().any(|t| t == "在线升级内核"));
        assert!(texts.iter().any(|t| t == "检查版本"));
        assert!(texts.iter().any(|t| t == "内置 sidecar"));
        assert!(texts.iter().any(|t| t.contains("resources/sidecar")));
        assert!(texts.iter().any(|t| t.contains("route-exclude-address")));
        assert!(texts.iter().any(|t| t == "填入常见私网段"));
        assert!(texts.iter().any(|t| t.contains("nameserver-policy")));

        // Zero cross-tab version pill bar leakage
        assert!(!texts.iter().any(|t| t.starts_with("Stable:")));
        assert!(!texts.iter().any(|t| t.starts_with("Clash RS:")));
        assert!(!texts.iter().any(|t| t.starts_with("Alpha:")));
        assert!(!texts.iter().any(|t| t.starts_with("Smart:")));

        // Mihomo historical version sub-panel is collapsed by default
        assert!(texts.iter().any(|t| t == "指定历史版本 (MetaCubeX/mihomo)"));
        assert!(texts.iter().any(|t| t == "展开"));
        assert!(
            !texts.iter().any(|t| t == "获取版本列表"),
            "Stable mode must collapse historical tag fetch button by default"
        );
        assert!(
            !texts.iter().any(|t| t == "Smart 智能选路参数"),
            "Stable mode must hide Smart parameters"
        );
        assert!(
            !texts
                .iter()
                .any(|t| t == I18n::new(AppLanguage::ZhCn).tr(TextKey::FlushSmartCache)),
            "Stable mode must hide Flush Smart Cache button"
        );

        // Channel-scoped version check button dispatches CheckCoreVersionFor(Mihomo)
        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out,
            "检查版本",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::CheckCoreVersionFor(CoreVariant::Mihomo))
        ));

        // Upgrade available + user cores path classification
        snap.core_update.latest_stable = Some("v1.19.11".to_string());
        snap.active_core_path = Some(PathBuf::from("C:/Data/cores/mihomo.exe"));
        let out2 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts2 = collect_rendered_texts(&out2);
        assert!(texts2.iter().any(|t| t == "可升级至 v1.19.11"));
        assert!(texts2.iter().any(|t| t == "用户 cores"));
        assert!(texts2.iter().any(|t| t.contains("Data/cores")));
    }

    #[test]
    fn specific_mode_expands_picker_without_blind_switch_when_uninstalled() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "v1.19.10".to_string(),
            ..Default::default()
        };
        snap.app_config.core = CoreVariant::Mihomo;
        snap.core_update.specific_version = None;
        snap.app_config.specific_core_version = None;
        snap.core_update.latest_stable = Some("v1.19.10".to_string());

        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();

        // Collapsed by default under Mihomo Stable; clicking "展开" expands inline without blind switch
        let out1 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts1 = collect_rendered_texts(&out1);
        assert!(!texts1.iter().any(|t| t == "获取版本列表"));
        assert!(!texts1.iter().any(|t| t.contains("指定历史版本 (Specific)")));

        click_text_in_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, &out1, "展开");
        assert!(
            view.show_mihomo_history,
            "clicking expand must toggle show_mihomo_history locally"
        );
        assert!(
            cmd_rx.try_recv().is_err(),
            "expanding Mihomo historical picker must NOT blindly dispatch SwitchCoreVariant"
        );

        let out2 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts2 = collect_rendered_texts(&out2);
        assert!(texts2
            .iter()
            .any(|t| t == "指定历史版本 (MetaCubeX/mihomo)"));
        assert!(texts2.iter().any(|t| t == "获取版本列表"));
        assert!(texts2.iter().any(|t| t == "下载并切换"));
        assert!(texts2.iter().any(|t| t == "收起"));
        assert!(!texts2.iter().any(|t| t == "Smart 智能选路参数"));

        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out2,
            "获取版本列表",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::FetchMihomoTags)
        ));

        // When an installed historical version exists while active core is still Stable, offer quick activate button
        snap.core_update.specific_version = Some("v1.19.9".to_string());
        let out3 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts3 = collect_rendered_texts(&out3);
        assert!(texts3.iter().any(|t| t == "启用已装历史版"));

        // When MihomoSpecific is active, historical picker auto-expands even when show_mihomo_history=false,
        // shows pinned badge + Restore Stable CTA, and displays neutral latest badge instead of comparing
        view.show_mihomo_history = false;
        snap.app_config.core = CoreVariant::MihomoSpecific;
        snap.core_version = "v1.19.9".to_string();
        let out4 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts4 = collect_rendered_texts(&out4);
        assert!(texts4.iter().any(|t| t == "已锁定: v1.19.9"));
        assert!(texts4.iter().any(|t| t == "恢复最新稳定版"));
        assert!(texts4.iter().any(|t| t == "获取版本列表"));
        assert!(texts4.iter().any(|t| t == "最新: v1.19.10"));
        assert!(!texts4.iter().any(|t| t == "已是最新"));
        assert!(!texts4.iter().any(|t| t == "可升级至 v1.19.10"));
        assert!(!texts4.iter().any(|t| t == "启用已装历史版"));

        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out4,
            "恢复最新稳定版",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::SwitchCoreVariant(CoreVariant::Mihomo))
        ));
    }

    #[test]
    fn smart_mode_expands_smart_parameters_and_flush_cache() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "smart-v1.19.10".to_string(),
            ..Default::default()
        };
        snap.app_config.core = CoreVariant::MihomoSmart;
        snap.core_update.latest_smart = Some("v1.19.10".to_string());
        snap.core_update.latest_stable = Some("v1.19.10".to_string());
        snap.core_update.latest_clash_rs = Some("0.13.0.4".to_string());

        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();
        let out = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts = collect_rendered_texts(&out);

        assert!(texts.iter().any(|t| t == "Mihomo Smart"));
        assert!(texts.iter().any(|t| t == "运行中"));
        assert!(texts.iter().any(|t| t == "已是最新"));
        assert!(texts.iter().any(|t| t == "在线升级内核"));
        assert!(texts.iter().any(|t| t == "Smart 智能选路参数"));
        assert!(texts
            .iter()
            .any(|t| t == I18n::new(AppLanguage::ZhCn).tr(TextKey::FlushSmartCache)));
        assert!(texts
            .iter()
            .any(|t| t == I18n::new(AppLanguage::ZhCn).tr(TextKey::SmartOverrideLabel)));
        assert!(!texts.iter().any(|t| t.contains("MetaCubeX/mihomo")));
        assert!(!texts.iter().any(|t| t == "获取版本列表"));
        assert!(!texts.iter().any(|t| t.starts_with("Stable:")));
        assert!(!texts.iter().any(|t| t.starts_with("Clash RS:")));

        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out,
            "检查版本",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::CheckCoreVersionFor(CoreVariant::MihomoSmart))
        ));
    }

    #[test]
    fn silent_start_toggle_dispatches_update_app_preferences_with_silent_start_true() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        snap.app_config.silent_start = false;

        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();

        let out1 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let label_rect = find_text_rect(&out1, "启动时隐藏主窗口（静默启动至托盘）")
            .expect("silent_start label must be rendered");

        // Locate the right-aligned 36x20 toggle switch on the same row:
        // col_w = 880, centered in 1040 -> left margin ~76, card right edge ~956,
        // inner right margin 16 -> switch spans ~[902..938], vertically aligned with row center.
        let mut flat = Vec::new();
        for clipped in &out1.shapes {
            collect_shapes_flat(&clipped.shape, &mut flat);
        }
        let toggle_rect = flat
            .iter()
            .find_map(|s| match s {
                Shape::Rect(rs)
                    if (rs.rect.width() - 36.0).abs() < 1.5
                        && (rs.rect.height() - 20.0).abs() < 1.5
                        && (rs.rect.center().y - (label_rect.top() + 16.0)).abs() < 22.0 =>
                {
                    Some(rs.rect)
                }
                _ => None,
            })
            .expect("silent_start toggle switch rect must exist on the same row");

        let click_pos = toggle_rect.center();
        for pressed in [true, false] {
            let _ = run_settings_frame(
                &ctx,
                &mut view,
                &snap,
                &snap_lock,
                &cmd_tx,
                vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }

        match cmd_rx
            .try_recv()
            .expect("toggling silent_start must emit UpdateAppPreferences")
        {
            CoreCommand::UpdateAppPreferences { silent_start, .. } => {
                assert!(silent_start, "silent_start must be true after toggling");
            }
            other => panic!("expected UpdateAppPreferences, got {other:?}"),
        }
        assert!(snap_lock.read().app_config.silent_start);
    }

    #[test]
    fn desktop_widget_settings_size_selector_dispatches_update_app_preferences() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        snap.app_config.desktop_widget_size = DesktopWidgetSize::Medium;

        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();

        let out1 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts = collect_rendered_texts(&out1);
        assert!(texts
            .iter()
            .any(|t| t == "桌面小组件（Shadowrocket × 马卡龙风格）"));
        assert!(texts.iter().any(|t| t == "全局悬浮置顶"));
        assert!(texts.iter().any(|t| t == "锁定小组件位置"));

        let large_rect =
            find_text_rect(&out1, "大 364×364").expect("Large size segment must be rendered");
        let click_pos = large_rect.center();
        for pressed in [true, false] {
            let _ = run_settings_frame(
                &ctx,
                &mut view,
                &snap,
                &snap_lock,
                &cmd_tx,
                vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }

        match cmd_rx
            .try_recv()
            .expect("clicking Large widget size must emit UpdateAppPreferences")
        {
            CoreCommand::UpdateAppPreferences {
                desktop_widget_size,
                ..
            } => {
                assert_eq!(desktop_widget_size, DesktopWidgetSize::Large);
            }
            other => panic!("expected UpdateAppPreferences, got {other:?}"),
        }
        assert_eq!(
            snap_lock.read().app_config.desktop_widget_size,
            DesktopWidgetSize::Large
        );
        assert!(
            !snap_lock.read().app_config.desktop_widget_pin_desktop,
            "Always on Top must default to enabled (desktop_widget_pin_desktop == false)"
        );

        // Toggle the inverted "全局悬浮置顶" switch OFF -> desktop_widget_pin_desktop must flip to true
        snap.app_config.desktop_widget_size = DesktopWidgetSize::Large;
        let out2 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let top_lbl_rect =
            find_text_rect(&out2, "全局悬浮置顶").expect("Always on Top row must be rendered");
        let mut flat_shapes = Vec::new();
        for clipped in &out2.shapes {
            collect_shapes_flat(&clipped.shape, &mut flat_shapes);
        }
        let toggle_rect = flat_shapes
            .iter()
            .find_map(|s| match s {
                Shape::Rect(rs)
                    if (rs.rect.width() - 36.0).abs() < 1.5
                        && (rs.rect.height() - 20.0).abs() < 1.5
                        && (rs.rect.center().y - (top_lbl_rect.top() + 16.0)).abs() < 22.0 =>
                {
                    Some(rs.rect)
                }
                _ => None,
            })
            .expect("Always on Top 36x20 toggle switch rect must exist on the same row");
        let toggle_pos = toggle_rect.center();
        for pressed in [true, false] {
            let _ = run_settings_frame(
                &ctx,
                &mut view,
                &snap,
                &snap_lock,
                &cmd_tx,
                vec![
                    egui::Event::PointerMoved(toggle_pos),
                    egui::Event::PointerButton {
                        pos: toggle_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        match cmd_rx
            .try_recv()
            .expect("toggling Always on Top switch must emit UpdateAppPreferences")
        {
            CoreCommand::UpdateAppPreferences {
                desktop_widget_pin_desktop,
                ..
            } => {
                assert!(
                    desktop_widget_pin_desktop,
                    "turning off Always on Top must set desktop_widget_pin_desktop = true"
                );
            }
            other => panic!("expected UpdateAppPreferences, got {other:?}"),
        }
        assert!(snap_lock.read().app_config.desktop_widget_pin_desktop);
    }

    #[test]
    fn tun_private_excludes_and_dns_policy_helpers_merge_and_sync_fake_ip_cleanly() {
        let mut excludes = "172.16.0.0/12\n203.0.113.8".to_string();
        merge_private_route_excludes(&mut excludes);
        let tokens = split_list_tokens(&excludes);
        for expected in DEFAULT_PRIVATE_ROUTE_EXCLUDES {
            assert!(
                tokens.iter().any(|t| t.eq_ignore_ascii_case(expected)),
                "merged excludes must contain {expected}, got {tokens:?}"
            );
        }
        assert!(tokens.contains(&"203.0.113.8".to_string()));
        assert_eq!(
            tokens
                .iter()
                .filter(|t| t.eq_ignore_ascii_case("172.16.0.0/12"))
                .count(),
            1,
            "merging private CIDRs must deduplicate existing 172.16.0.0/12"
        );

        let mut policy_text = String::new();
        append_nameserver_policy_entry(&mut policy_text, "+.intranet.example", "system");
        append_nameserver_policy_entry(&mut policy_text, "+.corp.local", "172.16.0.1, system");
        append_nameserver_policy_entry(&mut policy_text, "geosite:cn", "223.5.5.5");
        assert!(policy_text.contains("+.intranet.example = system"));
        assert!(policy_text.contains("+.corp.local = 172.16.0.1, system"));

        let mut fake_ip_filter = "*.lan, *.local, +.INTRANET.EXAMPLE".to_string();
        sync_policy_domains_to_fake_ip_filter(&policy_text, &mut fake_ip_filter);
        let filters = split_list_tokens(&fake_ip_filter);
        assert!(filters.contains(&"*.lan".to_string()));
        assert!(filters.contains(&"*.local".to_string()));
        assert_eq!(
            filters
                .iter()
                .filter(|f| f.eq_ignore_ascii_case("+.intranet.example"))
                .count(),
            1,
            "sync must deduplicate domain filters case-insensitively"
        );
        assert!(filters.contains(&"+.corp.local".to_string()));
        assert!(
            !filters.contains(&"geosite:cn".to_string()),
            "geosite selectors must not be injected into fake-ip-filter"
        );

        let mut wildcard_filter =
            "*, '*.lan', +.corp.local, '*', \"*\", +.intranet.example".to_string();
        assert!(filter_text_contains_wildcard_all(&wildcard_filter));
        remove_wildcard_all_from_filter_text(&mut wildcard_filter);
        assert!(!filter_text_contains_wildcard_all(&wildcard_filter));
        let cleaned = split_list_tokens(&wildcard_filter);
        assert_eq!(
            cleaned,
            vec![
                "'*.lan'".to_string(),
                "+.corp.local".to_string(),
                "+.intranet.example".to_string()
            ]
        );

        // Headless render test: expanded `nameserver-policy` panel & invalid CIDR/policy hints
        let ctx = egui::Context::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        snap.app_config.control_dns = true;
        snap.app_config.use_nameserver_policy = true;
        let mut dns = MihomoDnsConfig::default();
        dns.nameserver_policy
            .insert("+.intranet.example".to_string(), vec!["system".to_string()]);
        snap.mihomo_config.dns = Some(dns);
        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();

        let out = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts = collect_rendered_texts(&out);
        assert!(texts.iter().any(|t| t == "添加策略"));
        assert!(texts.iter().any(|t| t == "域名分流解析列表"));
        assert!(texts.iter().any(|t| t == "同步域名至 Fake-IP 豁免"));

        // Invalid CIDR and invalid policy line render inline sakura error warnings
        view.tun_route_exclude_text = "bad-cidr/99".to_string();
        view.dns_nameserver_policy_text = "invalid-line".to_string();
        let out_err = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let err_texts = collect_rendered_texts(&out_err);
        assert!(err_texts.iter().any(|t| t.contains("bad-cidr/99")));
        assert!(err_texts.iter().any(|t| t.contains("invalid-line")));
    }

    #[test]
    fn clash_rs_panel_source_switcher_and_disabled_controls() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "v1.19.10".to_string(),
            ..Default::default()
        };
        snap.app_config.core = CoreVariant::Mihomo;
        snap.core_update.clash_rs_installed = false;

        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();

        // Click "Clash RS" when uninstalled -> expand panel locally, do NOT dispatch SwitchCoreVariant
        let out1 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let rect = find_text_rect(&out1, "Clash RS").expect("Clash RS segment must render");
        let click_pos = rect.center();
        for pressed in [true, false] {
            let _ = run_settings_frame(
                &ctx,
                &mut view,
                &snap,
                &snap_lock,
                &cmd_tx,
                vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(view.selected_core_panel, Some(CoreVariant::ClashRs));
        assert!(cmd_rx.try_recv().is_err());

        let out2 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts2 = collect_rendered_texts(&out2);
        assert!(texts2.iter().any(|t| t == "Fork (nix18)"));
        assert!(texts2.iter().any(|t| t == "官方 (oxi-proxy)"));
        assert!(texts2.iter().any(|t| t == "下载内核"));
        assert!(!texts2.iter().any(|t| t.contains("第二优先可选")));

        // Click "官方 (oxi-proxy)" -> dispatches SetClashRsSource(Official)
        let official_rect =
            find_text_rect(&out2, "官方 (oxi-proxy)").expect("official source segment must render");
        let official_pos = official_rect.center();
        for pressed in [true, false] {
            let _ = run_settings_frame(
                &ctx,
                &mut view,
                &snap,
                &snap_lock,
                &cmd_tx,
                vec![
                    egui::Event::PointerMoved(official_pos),
                    egui::Event::PointerButton {
                        pos: official_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::SetClashRsSource(ClashRsRepoSource::Official))
        ));

        // Click "弱网自适应" -> dispatches SetClashRsQuicCc(Adaptive)
        let adaptive_rect =
            find_text_rect(&out2, "弱网自适应").expect("QUIC BBRv3 adaptive segment must render");
        let adaptive_pos = adaptive_rect.center();
        for pressed in [true, false] {
            let _ = run_settings_frame(
                &ctx,
                &mut view,
                &snap,
                &snap_lock,
                &cmd_tx,
                vec![
                    egui::Event::PointerMoved(adaptive_pos),
                    egui::Event::PointerButton {
                        pos: adaptive_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::SetClashRsQuicCc(
                cp_types::ClashRsQuicCcPreset::Adaptive
            ))
        ));

        // When Clash RS is active, control_dns=false hides advanced primary DNS override controls
        // while still showing additive intranet bypass & per-domain policy rows
        snap.app_config.core = CoreVariant::ClashRs;
        snap.app_config.control_dns = false;
        snap.core_version = "clash-rs 0.13.0.1".to_string();
        snap.core_update.clash_rs_installed = true;
        snap.core_update.latest_clash_rs = Some("v0.13.0.1".to_string());
        view.selected_core_panel = None;

        let out3 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts3 = collect_rendered_texts(&out3);
        assert!(texts3.iter().any(|t| t == "已是最新"));
        assert!(texts3.iter().any(|t| t == "当前内核不支持"));
        assert!(texts3.iter().any(|t| t == "Clash RS 固定使用 smoltcp"));
        assert!(texts3
            .iter()
            .any(|t| t == "Clash RS 已内置 Happy Eyeballs 并发建连"));
        assert!(texts3
            .iter()
            .any(|t| t == "内网域名 Fake-IP 豁免 (返回真实 IP)"));
        assert!(texts3
            .iter()
            .any(|t| t == "按域名指定内网 DNS (nameserver-policy)"));
        assert!(
            !texts3.iter().any(|t| t == "增强模式"),
            "control_dns=false must collapse advanced primary DNS override controls"
        );
        assert!(
            !texts3.iter().any(|t| t == "主 DNS 服务器 (nameserver)"),
            "control_dns=false must hide primary nameservers editor"
        );
        assert!(!texts3.iter().any(|t| t.contains("已置灰")));
        assert!(!texts3.iter().any(|t| t == "Smart 智能选路参数"));

        // When control_dns=true under Clash RS, enhanced mode shows enabled fake-ip / normal choice (no redir-host)
        snap.app_config.control_dns = true;
        let out3b = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts3b = collect_rendered_texts(&out3b);
        assert!(texts3b
            .iter()
            .any(|t| t == "Clash RS 支持 fake-ip（TUN 推荐）与 normal 模式，不支持 redir-host"));
        assert!(texts3b
            .iter()
            .any(|t| t == "Clash RS 已内置 Happy Eyeballs 并发建连"));
        assert!(texts3b.iter().any(|t| t == "增强模式"));
        assert!(texts3b.iter().any(|t| t == "fake-ip"));
        assert!(texts3b.iter().any(|t| t == "normal"));
        assert!(!texts3b.iter().any(|t| t == "redir-host"));

        // Clash RS with control_dns=false && use_nameserver_policy=true still validates `system` / `quic://`
        snap.app_config.control_dns = false;
        snap.app_config.use_nameserver_policy = true;
        let _ = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        view.dns_nameserver_policy_text = "+.corp.local = system".to_string();
        let out3c = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts3c = collect_rendered_texts(&out3c);
        assert!(texts3c
            .iter()
            .any(|t| t.contains("Clash RS 不支持在分流策略中使用 system")));

        // Restore clean state for remaining assertions
        view.use_nameserver_policy = false;
        view.dns_nameserver_policy_text.clear();
        snap.app_config.use_nameserver_policy = false;

        // Running Fork 0.13.0.1 while viewing Official 0.13.0 must say "可切换至", not "可升级至"
        snap.app_config.clash_rs_source = ClashRsRepoSource::Official;
        snap.core_version = "clash-rs 0.13.0.1".to_string();
        snap.core_update.latest_clash_rs = Some("0.13.0".to_string());
        let out4 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts4 = collect_rendered_texts(&out4);
        assert!(texts4.iter().any(|t| t == "可切换至 0.13.0"));
        assert!(!texts4.iter().any(|t| t == "可升级至 0.13.0"));

        // Running Official 0.13.0 while viewing Fork 0.13.0.1 must say "可升级至 0.13.0.1"
        snap.app_config.clash_rs_source = ClashRsRepoSource::Fork;
        snap.core_version = "clash-rs 0.13.0".to_string();
        snap.core_update.latest_clash_rs = Some("0.13.0.1".to_string());
        let out5 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts5 = collect_rendered_texts(&out5);
        assert!(texts5.iter().any(|t| t == "可升级至 0.13.0.1"));
        assert!(texts5.iter().any(|t| t == "指定历史版本 (nix18/clash-rs)"));
        assert!(!texts5.iter().any(|t| t == "获取版本列表"));

        // Clicking "检查版本" dispatches CheckCoreVersionFor(ClashRs)
        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out5,
            "检查版本",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::CheckCoreVersionFor(CoreVariant::ClashRs))
        ));

        // Expand Clash RS historical version sub-panel under Fork & fetch tags
        click_text_in_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, &out5, "展开");
        assert!(view.show_clash_rs_history);
        let out6 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts6 = collect_rendered_texts(&out6);
        assert!(texts6.iter().any(|t| t == "获取版本列表"));
        assert!(texts6.iter().any(|t| t == "下载并切换"));

        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out6,
            "获取版本列表",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::FetchClashRsTags {
                source: ClashRsRepoSource::Fork
            })
        ));

        // Switching clash_rs_source to Official clears tag draft/filter and targets oxi-proxy/clash-rs
        view.selected_clash_rs_tag = "v0.13.0.1".to_string();
        view.clash_rs_tag_filter = "0.13".to_string();
        snap.app_config.clash_rs_source = ClashRsRepoSource::Official;
        let out7 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts7 = collect_rendered_texts(&out7);
        assert!(view.selected_clash_rs_tag.is_empty());
        assert!(view.clash_rs_tag_filter.is_empty());
        assert!(texts7
            .iter()
            .any(|t| t == "指定历史版本 (oxi-proxy/clash-rs)"));

        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out7,
            "获取版本列表",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::FetchClashRsTags {
                source: ClashRsRepoSource::Official
            })
        ));

        // When clash_rs_pinned_version is set, sub-panel auto-expands, primary CTA becomes "恢复最新版",
        // and remote version displays neutrally instead of comparing active version
        view.show_clash_rs_history = false;
        snap.core_update.clash_rs_pinned_version = Some("v0.13.0".to_string());
        snap.core_update.latest_clash_rs = Some("0.13.0.1".to_string());
        // Stale Fork tags must be hidden when clash_rs_source == Official
        snap.core_update.clash_rs_tags_source = Some(ClashRsRepoSource::Fork);
        snap.core_update.clash_rs_available_tags = vec!["v0.13.0.4".to_string()];
        let out8 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts8 = collect_rendered_texts(&out8);
        assert!(texts8.iter().any(|t| t == "已锁定: v0.13.0"));
        assert!(texts8.iter().any(|t| t == "恢复最新版"));
        assert!(texts8.iter().any(|t| t == "获取版本列表"));
        assert!(texts8.iter().any(|t| t == "最新: 0.13.0.1"));
        assert!(!texts8.iter().any(|t| t == "可升级至 0.13.0.1"));
        assert!(!texts8.iter().any(|t| t == "已是最新"));
        assert!(
            !texts8.iter().any(|t| t == "1 个可选版本"),
            "stale Fork tag list must not be displayed when Official source is selected"
        );

        // Clicking "恢复最新版" dispatches InstallClashRsCore (which unpins and tracks latest)
        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out8,
            "恢复最新版",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::InstallClashRsCore)
        ));

        // When tags match the active source, auto-selected tag + "下载并切换" dispatches InstallClashRsTag
        snap.core_update.clash_rs_tags_source = Some(ClashRsRepoSource::Official);
        snap.core_update.clash_rs_available_tags = vec![
            "latest".to_string(),
            "v0.13.0".to_string(),
            "v0.12.2".to_string(),
        ];
        view.selected_clash_rs_tag = "v0.12.2".to_string();
        let out9 = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts9 = collect_rendered_texts(&out9);
        assert!(texts9.iter().any(|t| t == "3 个可选版本"));
        click_text_in_settings_frame(
            &ctx,
            &mut view,
            &snap,
            &snap_lock,
            &cmd_tx,
            &out9,
            "下载并切换",
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(CoreCommand::InstallClashRsTag {
                source: ClashRsRepoSource::Official,
                ref tag,
            }) if tag == "v0.12.2"
        ));
    }

    #[test]
    fn core_tabs_isolate_status_banners_and_remote_version_comparison() {
        let ctx = egui::Context::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "clash-rs 0.13.0.4".to_string(),
            ..Default::default()
        };
        snap.app_config.core = CoreVariant::ClashRs;
        snap.core_update.clash_rs_installed = true;
        snap.core_update.latest_clash_rs = Some("0.13.0.4".to_string());
        snap.core_update.latest_stable = Some("v1.19.10".to_string());
        snap.core_update.status_channel = Some(CoreVariant::ClashRs);
        snap.core_update.status_message = Some("Clash RS 0.13.0.4 检查完成".to_string());

        let snap_lock = Arc::new(RwLock::new(snap.clone()));
        let mut view = SettingsViewState::default();

        // On Clash RS tab: Clash RS status banner and up-to-date badge display normally
        let out_clash = run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts_clash = collect_rendered_texts(&out_clash);
        assert!(texts_clash
            .iter()
            .any(|t| t == "Clash RS 0.13.0.4 检查完成"));
        assert!(texts_clash.iter().any(|t| t == "已是最新"));
        assert!(!texts_clash.iter().any(|t| t.contains("v1.19.10")));

        // Viewing Mihomo Stable while Clash RS is active:
        // - Clash RS status banner MUST NOT leak onto Mihomo tab
        // - Clash RS version pill MUST NOT leak onto Mihomo tab
        // - Clash RS core_version MUST NOT be compared against Mihomo latest_stable
        view.selected_core_panel = Some(CoreVariant::Mihomo);
        let out_mihomo =
            run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts_mihomo = collect_rendered_texts(&out_mihomo);
        assert!(
            !texts_mihomo
                .iter()
                .any(|t| t == "Clash RS 0.13.0.4 检查完成"),
            "Clash RS status banner must not leak onto Mihomo Stable tab"
        );
        assert!(
            !texts_mihomo.iter().any(|t| t.starts_with("Clash RS:")),
            "Clash RS remote version pill must not leak onto Mihomo Stable tab"
        );
        assert!(
            texts_mihomo.iter().any(|t| t == "最新: v1.19.10"),
            "inactive Mihomo Stable tab must render neutral Latest pill"
        );
        assert!(
            !texts_mihomo.iter().any(|t| t == "已是最新"),
            "inactive Mihomo Stable tab must not compare Clash RS version as up-to-date"
        );
        assert!(
            !texts_mihomo.iter().any(|t| t == "可升级至 v1.19.10"),
            "inactive Mihomo Stable tab must not compare Clash RS version as upgradeable"
        );

        // Clash RS errors must also stay isolated to the Clash RS tab
        snap.core_update.last_error = Some("Clash RS 下载超时".to_string());
        let out_mihomo_err =
            run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts_mihomo_err = collect_rendered_texts(&out_mihomo_err);
        assert!(!texts_mihomo_err.iter().any(|t| t == "Clash RS 下载超时"));

        // MihomoSpecific notices map via ui_channel() onto the Mihomo Stable tab
        snap.core_update.last_error = None;
        snap.core_update.status_channel = Some(CoreVariant::MihomoSpecific);
        snap.core_update.status_message = Some("Mihomo v1.19.9 校验通过".to_string());
        let out_mihomo_spec =
            run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts_mihomo_spec = collect_rendered_texts(&out_mihomo_spec);
        assert!(texts_mihomo_spec
            .iter()
            .any(|t| t == "Mihomo v1.19.9 校验通过"));

        // And MihomoSpecific notices MUST NOT leak onto Clash RS tab
        view.selected_core_panel = None;
        let out_clash_clean =
            run_settings_frame(&ctx, &mut view, &snap, &snap_lock, &cmd_tx, Vec::new());
        let texts_clash_clean = collect_rendered_texts(&out_clash_clean);
        assert!(!texts_clash_clean
            .iter()
            .any(|t| t == "Mihomo v1.19.9 校验通过"));
    }
}
