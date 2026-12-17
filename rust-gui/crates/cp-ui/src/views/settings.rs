use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{accent_button, pill_badge, stat_metric_tile, tinted_button, toggle_switch};
use cp_types::{
    format_bytes, AppLanguage, CoreCommand, CoreVariant, FindProcessMode, MihomoDnsConfig,
    MihomoSnifferConfig, OpenDirTarget, SmartCoreStrategy, SysProxyConfig, ThemeMode, TunConfig,
    UiSnapshot, DEFAULT_PAC_SCRIPT,
};
use egui::{
    vec2, Align, CornerRadius, DragValue, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui,
};
use parking_lot::RwLock;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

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
    // DNS & Sniffer
    last_ext_dns_sniff_sig: String,
    pub control_dns: bool,
    pub dns_enhanced_mode: String,
    pub dns_ipv6: bool,
    pub dns_fake_ip_range: String,
    pub dns_fake_ip_filter_text: String,
    pub dns_default_ns_text: String,
    pub dns_nameserver_text: String,
    pub control_sniff: bool,
    pub sniff_parse_pure_ip: bool,
    pub sniff_override_destination: bool,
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
            last_ext_dns_sniff_sig: String::new(),
            control_dns: false,
            dns_enhanced_mode: def_dns.enhanced_mode,
            dns_ipv6: def_dns.ipv6,
            dns_fake_ip_range: def_dns.fake_ip_range,
            dns_fake_ip_filter_text: def_dns.fake_ip_filter.join(", "),
            dns_default_ns_text: def_dns.default_nameserver.join(", "),
            dns_nameserver_text: def_dns.nameserver.join("\n"),
            control_sniff: true,
            sniff_parse_pure_ip: def_sniff.parse_pure_ip,
            sniff_override_destination: def_sniff.override_destination,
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
            "{}|{}|{}|{}|{}|{:?}",
            tun.stack,
            tun.mtu,
            tun.auto_route,
            tun.strict_route,
            tun.auto_detect_interface,
            tun.dns_hijack
        );
        if !self.initialized || self.last_ext_tun_sig != tun_sig {
            self.tun_stack = tun.stack.to_ascii_lowercase();
            self.tun_mtu = tun.mtu;
            self.tun_auto_route = tun.auto_route;
            self.tun_strict_route = tun.strict_route;
            self.tun_auto_detect_interface = tun.auto_detect_interface;
            self.tun_dns_hijack_text = tun.dns_hijack.join(", ");
            self.last_ext_tun_sig = tun_sig;
        }

        let eff_dns = snap.mihomo_config.dns.clone().unwrap_or_default();
        let eff_sniff = snap.mihomo_config.sniffer.clone().unwrap_or_default();
        let dns_sig = format!(
            "{}|{}|{}|{}|{:?}|{:?}|{:?}|{}|{}|{}",
            snap.app_config.control_dns,
            eff_dns.enhanced_mode,
            eff_dns.ipv6,
            eff_dns.fake_ip_range,
            eff_dns.fake_ip_filter,
            eff_dns.default_nameserver,
            eff_dns.nameserver,
            snap.app_config.control_sniff,
            eff_sniff.parse_pure_ip,
            eff_sniff.override_destination
        );
        if !self.initialized || self.last_ext_dns_sniff_sig != dns_sig {
            self.control_dns = snap.app_config.control_dns;
            self.dns_enhanced_mode = eff_dns.enhanced_mode;
            self.dns_ipv6 = eff_dns.ipv6;
            self.dns_fake_ip_range = eff_dns.fake_ip_range;
            self.dns_fake_ip_filter_text = eff_dns.fake_ip_filter.join(", ");
            self.dns_default_ns_text = eff_dns.default_nameserver.join(", ");
            self.dns_nameserver_text = eff_dns.nameserver.join("\n");
            self.control_sniff = snap.app_config.control_sniff;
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
            .id_salt("cp_settings_hud_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // 1. Rust Native Resource & Telemetry Comparison HUD Card
                self.render_native_hud_card(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 2. Network Interception, Process Lookup & Listening Ports Card
                self.render_network_ports_card(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 3. System Proxy & PAC Advanced Settings Card
                self.render_sysproxy_pac_card(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 4. TUN Virtual NIC Advanced Settings Card
                self.render_tun_advanced_card(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 5. DNS Override & Domain Sniffer Card
                self.render_dns_sniffer_card(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 6. Core Binary Variant & Smart Core AI Routing Card
                self.render_core_smart_card(ui, snap, snapshot_lock, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 7. Appearance, Benchmark & Memory Optimization Card
                self.render_preferences_card(ui, snap, snapshot_lock, palette, i18n, cmd_tx);

                ui.add_space(16.0);
            });
    }

    fn render_native_hud_card(
        &self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        egui::Frame::new()
            .fill(palette.bg_card)
            .stroke(Stroke::new(1.4_f32, palette.accent))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("⚡ {}", i18n.tr(TextKey::NativeHudTitle)))
                            .size(16.0)
                            .strong()
                            .color(palette.text_primary),
                    );
                    let ver = if snap.display_version.is_empty() {
                        "v2.0.5.2".to_string()
                    } else if snap.display_version.starts_with('v') {
                        snap.display_version.clone()
                    } else {
                        format!("v{}", snap.display_version)
                    };
                    pill_badge(ui, &ver, palette.accent, tint_fill(palette.accent, 0.18));

                    if !snap.core_version.is_empty() {
                        pill_badge(
                            ui,
                            &format!(
                                "{} {}",
                                snap.app_config.core.executable_stem(),
                                snap.core_version
                            ),
                            palette.accent_cyan,
                            tint_fill(palette.accent_cyan, 0.15),
                        );
                    }
                });

                ui.label(
                    RichText::new(i18n.tr(TextKey::NativeHudSubtitle))
                        .size(12.0)
                        .color(palette.text_secondary),
                );

                ui.add_space(10.0);

                let (gui_title, gui_val, gui_sub, gui_tip, effective_gui_bytes) =
                    if snap.metrics.gui_private_bytes > 0 {
                        let priv_str = format_bytes(snap.metrics.gui_private_bytes);
                        let rss_str = format_bytes(snap.metrics.gui_rss_bytes);
                        let title = if i18n.is_zh() {
                            "GUI 专用内存"
                        } else {
                            "GUI Private RAM"
                        };
                        let sub = if snap.metrics.gui_rss_bytes > 0 {
                            if i18n.is_zh() {
                                format!("共享工作集 {rss_str} | vs Electron ~280 MB")
                            } else {
                                format!("Working Set {rss_str} | vs Electron ~280 MB")
                            }
                        } else {
                            "vs Electron ~280 MB".to_string()
                        };
                        let tip = if i18n.is_zh() {
                            format!(
                                "GUI 专用工作集 (对齐任务管理器内存列): {priv_str}\n含系统/显卡驱动共享工作集: {rss_str} | vs Electron ~280 MB"
                            )
                        } else {
                            format!(
                                "Dedicated Private Working Set: {priv_str}\nTotal Working Set (incl. OS/GPU driver DLLs): {rss_str} | vs Electron ~280 MB"
                            )
                        };
                        (
                            title,
                            priv_str,
                            sub,
                            tip,
                            snap.metrics.gui_private_bytes as f32,
                        )
                    } else if snap.metrics.gui_rss_bytes > 0 {
                        let rss_str = format_bytes(snap.metrics.gui_rss_bytes);
                        (
                            i18n.tr(TextKey::GuiMemoryLabel),
                            rss_str.clone(),
                            "vs Electron ~280 MB".to_string(),
                            format!("Working Set: {rss_str} | vs Electron ~280 MB"),
                            snap.metrics.gui_rss_bytes as f32,
                        )
                    } else {
                        (
                            i18n.tr(TextKey::GuiMemoryLabel),
                            "~14.0 MB".to_string(),
                            "vs Electron ~280 MB".to_string(),
                            "vs Electron ~280 MB".to_string(),
                            14.0 * 1024.0 * 1024.0,
                        )
                    };

                ui.horizontal_wrapped(|ui| {
                    ui.scope(|ui| {
                        stat_metric_tile(
                            ui,
                            gui_title,
                            &gui_val,
                            Some(&gui_sub),
                            palette.success,
                            palette,
                            180.0,
                        );
                    })
                    .response
                    .on_hover_text(gui_tip);

                    stat_metric_tile(
                        ui,
                        i18n.tr(TextKey::CoreMemoryLabel),
                        &format_bytes(snap.metrics.core_inuse_bytes),
                        Some(snap.app_config.core.executable_stem()),
                        palette.accent_cyan,
                        palette,
                        155.0,
                    );

                    stat_metric_tile(
                        ui,
                        i18n.tr(TextKey::ColdStartupLabel),
                        &format!("{} ms", snap.metrics.startup_ms),
                        Some("Instant Native Boot"),
                        palette.accent,
                        palette,
                        140.0,
                    );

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
                    stat_metric_tile(
                        ui,
                        i18n.tr(TextKey::RuntimeModeLabel),
                        mode_txt,
                        Some(priv_txt),
                        if snap.metrics.is_elevated {
                            palette.success
                        } else {
                            palette.warning
                        },
                        palette,
                        170.0,
                    );
                });

                ui.add_space(10.0);

                // Visual RAM footprint comparison bar (Rust Native Private RAM vs Electron baseline 280 MB)
                let baseline_bytes = 280.0 * 1024.0 * 1024.0_f32;
                let ratio = (effective_gui_bytes / baseline_bytes).clamp(0.03, 1.0);
                let (bar_rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
                ui.painter()
                    .rect_filled(bar_rect, CornerRadius::same(4), palette.bg_input);
                let mut rust_rect = bar_rect;
                rust_rect.set_width(bar_rect.width() * ratio);
                ui.painter()
                    .rect_filled(rust_rect, CornerRadius::same(4), palette.success);

                ui.add_space(10.0);

                // Active IPC & 4 Directory Quick-Open Buttons
                ui.horizontal_wrapped(|ui| {
                    let ipc_txt = if snap.metrics.ipc_endpoint.is_empty() {
                        "Named Pipe / Local Controller"
                    } else {
                        snap.metrics.ipc_endpoint.as_str()
                    };
                    ui.label(
                        RichText::new(format!("{}: ", i18n.tr(TextKey::IpcEndpointLabel)))
                            .size(12.0)
                            .color(palette.text_secondary),
                    );
                    pill_badge(ui, ipc_txt, palette.text_primary, palette.bg_input);

                    ui.add_space(8.0);

                    let dirs: &[(OpenDirTarget, &str, &str)] = &[
                        (OpenDirTarget::Data, "📂 数据目录", "📂 Data Dir"),
                        (OpenDirTarget::Work, "📂 工作目录", "📂 Work Dir"),
                        (OpenDirTarget::Core, "📂 内核目录", "📂 Core Dir"),
                        (OpenDirTarget::Logs, "📂 日志目录", "📂 Logs Dir"),
                    ];
                    for &(target, zh_lbl, en_lbl) in dirs {
                        let lbl = if i18n.is_zh() { zh_lbl } else { en_lbl };
                        if tinted_button(ui, lbl, palette.accent, palette).clicked() {
                            let _ = cmd_tx.send(CoreCommand::OpenDirectory(target));
                        }
                    }
                });
            });
    }

    fn render_network_ports_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(i18n.tr(TextKey::NetworkPortsSection))
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
            );
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                let mut sys_on = snap.app_config.sys_proxy.enable;
                if toggle_switch(ui, &mut sys_on, palette).changed() {
                    let _ = cmd_tx.send(CoreCommand::ToggleSystemProxy(sys_on));
                }
                ui.label(
                    RichText::new(i18n.tr(TextKey::SysProxy))
                        .size(13.0)
                        .strong()
                        .color(palette.text_primary),
                );

                ui.add_space(18.0);

                let mut tun_on = snap.mihomo_config.tun.enable;
                if toggle_switch(ui, &mut tun_on, palette).changed() {
                    let _ = cmd_tx.send(CoreCommand::ToggleTun(tun_on));
                }
                ui.label(
                    RichText::new(i18n.tr(TextKey::TunMode))
                        .size(13.0)
                        .strong()
                        .color(palette.text_primary),
                );

                if !snap.metrics.is_elevated {
                    ui.add_space(8.0);
                    if tinted_button(
                        ui,
                        i18n.tr(TextKey::RestartAsAdmin),
                        palette.warning,
                        palette,
                    )
                    .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::RequestAdminRestart);
                    }
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            // Process Identification Mode (`find-process-mode`) 3-way Switcher
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "进程识别模式 (find-process-mode):"
                    } else {
                        "Process Lookup Mode:"
                    })
                    .size(12.5)
                    .color(palette.text_secondary),
                );

                for (mode, zh_lbl, en_lbl) in [
                    (FindProcessMode::Always, "开启 (always)", "Always"),
                    (FindProcessMode::Strict, "按规则自动 (strict)", "Strict"),
                    (FindProcessMode::Off, "关闭 (off)", "Off"),
                ] {
                    let active = snap.mihomo_config.find_process_mode == mode;
                    let lbl = if i18n.is_zh() { zh_lbl } else { en_lbl };
                    let btn = egui::Button::new(RichText::new(lbl).size(12.0).strong().color(
                        if active {
                            palette.accent
                        } else {
                            palette.text_secondary
                        },
                    ))
                    .fill(if active {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() && !active {
                        let _ = cmd_tx.send(CoreCommand::SetFindProcessMode(mode));
                    }
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(i18n.tr(TextKey::MixedPort))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.add(DragValue::new(&mut self.mixed_port).range(0..=65535));

                ui.add_space(10.0);
                ui.label(
                    RichText::new(i18n.tr(TextKey::SocksPort))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.add(DragValue::new(&mut self.socks_port).range(0..=65535));

                ui.add_space(10.0);
                ui.label(
                    RichText::new(i18n.tr(TextKey::HttpPort))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.add(DragValue::new(&mut self.http_port).range(0..=65535));

                ui.add_space(12.0);
                toggle_switch(ui, &mut self.allow_lan, palette);
                ui.label(
                    RichText::new(i18n.tr(TextKey::AllowLan))
                        .size(12.5)
                        .color(palette.text_secondary),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if accent_button(ui, i18n.tr(TextKey::ApplyPorts), palette).clicked() {
                        let _ = cmd_tx.send(CoreCommand::UpdatePorts {
                            mixed_port: self.mixed_port,
                            socks_port: self.socks_port,
                            http_port: self.http_port,
                            allow_lan: self.allow_lan,
                        });
                    }
                });
            });
        });
    }

    fn render_sysproxy_pac_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "系统代理与 PAC 高级设置"
                    } else {
                        "System Proxy & PAC Advanced Settings"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let save_lbl = if i18n.is_zh() {
                        "保存系统代理配置"
                    } else {
                        "Save System Proxy Settings"
                    };
                    if accent_button(ui, save_lbl, palette).clicked() {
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
                });
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "代理模式:"
                    } else {
                        "Proxy Mode:"
                    })
                    .size(12.5)
                    .color(palette.text_secondary),
                );

                for (mode_val, zh_lbl, en_lbl) in [
                    ("manual", "手动代理 (manual)", "Manual Proxy"),
                    ("auto", "PAC 自动代理 (auto)", "PAC Auto Proxy"),
                ] {
                    let active = self.sysproxy_mode.eq_ignore_ascii_case(mode_val);
                    let lbl = if i18n.is_zh() { zh_lbl } else { en_lbl };
                    let btn = egui::Button::new(RichText::new(lbl).size(12.0).strong().color(
                        if active {
                            palette.accent
                        } else {
                            palette.text_secondary
                        },
                    ))
                    .fill(if active {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() {
                        self.sysproxy_mode = mode_val.to_string();
                    }
                }

                ui.add_space(12.0);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "监听主机 (Host):"
                    } else {
                        "Listen Host:"
                    })
                    .size(12.5)
                    .color(palette.text_secondary),
                );
                ui.add(
                    TextEdit::singleline(&mut self.sysproxy_host)
                        .hint_text("127.0.0.1")
                        .desired_width(135.0),
                );
            });

            ui.add_space(8.0);

            ui.label(
                RichText::new(if i18n.is_zh() {
                    "代理绕过列表 Bypass (逗号或换行分隔):"
                } else {
                    "Bypass Domains / Subnets (comma or newline separated):"
                })
                .size(12.0)
                .color(palette.text_secondary),
            );
            ui.add(
                TextEdit::singleline(&mut self.sysproxy_bypass_text)
                    .hint_text("localhost, 127.*, 10.*, 192.168.*")
                    .desired_width(f32::INFINITY),
            );

            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "PAC 脚本模板 (%mixed-port% 将自动替换为当前端口):"
                    } else {
                        "PAC Script Template (%mixed-port% auto-substituted):"
                    })
                    .size(12.0)
                    .color(palette.text_secondary),
                );
                if ui
                    .small_button(if i18n.is_zh() {
                        "恢复默认模板"
                    } else {
                        "Reset Default"
                    })
                    .clicked()
                {
                    self.sysproxy_pac_script = DEFAULT_PAC_SCRIPT.trim().to_string();
                }
            });
            ui.add(
                TextEdit::multiline(&mut self.sysproxy_pac_script)
                    .code_editor()
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
        });
    }

    fn render_tun_advanced_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "TUN 虚拟网卡高级设置"
                    } else {
                        "TUN Virtual NIC Advanced Settings"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let apply_lbl = if i18n.is_zh() {
                        "应用 TUN 配置"
                    } else {
                        "Apply TUN Settings"
                    };
                    if accent_button(ui, apply_lbl, palette).clicked() {
                        let dns_hijack = split_list_tokens(&self.tun_dns_hijack_text);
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
                        });
                    }

                    if cfg!(target_os = "windows") {
                        let fw_lbl = if i18n.is_zh() {
                            "🛡 重设内核防火墙放行规则"
                        } else {
                            "🛡 Reset Core Firewall Rules"
                        };
                        if tinted_button(ui, fw_lbl, palette.warning, palette).clicked() {
                            let _ = cmd_tx.send(CoreCommand::ResetWindowsFirewall);
                        }
                    }
                });
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "网络协议栈 (Stack):"
                    } else {
                        "TUN Stack:"
                    })
                    .size(12.5)
                    .color(palette.text_secondary),
                );

                for stack_opt in ["mixed", "gvisor", "system"] {
                    let active = self.tun_stack.eq_ignore_ascii_case(stack_opt);
                    let btn = egui::Button::new(
                        RichText::new(stack_opt)
                            .size(12.0)
                            .strong()
                            .monospace()
                            .color(if active {
                                palette.accent
                            } else {
                                palette.text_secondary
                            }),
                    )
                    .fill(if active {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() {
                        self.tun_stack = stack_opt.to_string();
                    }
                }

                ui.add_space(12.0);
                ui.label(
                    RichText::new("MTU:")
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.add(
                    DragValue::new(&mut self.tun_mtu)
                        .range(576..=65535)
                        .speed(10),
                );
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                toggle_switch(ui, &mut self.tun_auto_route, palette);
                ui.label(
                    RichText::new("Auto Route")
                        .size(12.5)
                        .color(palette.text_primary),
                );

                ui.add_space(14.0);
                toggle_switch(ui, &mut self.tun_strict_route, palette);
                ui.label(
                    RichText::new("Strict Route")
                        .size(12.5)
                        .color(palette.text_primary),
                );

                ui.add_space(14.0);
                toggle_switch(ui, &mut self.tun_auto_detect_interface, palette);
                ui.label(
                    RichText::new("Auto Detect Interface")
                        .size(12.5)
                        .color(palette.text_primary),
                );
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("DNS Hijack:")
                        .size(12.0)
                        .color(palette.text_secondary),
                );
                let w = (ui.available_width() - 10.0).max(160.0);
                ui.add(
                    TextEdit::singleline(&mut self.tun_dns_hijack_text)
                        .hint_text("any:53, tcp://any:53")
                        .desired_width(w),
                );
            });
        });
    }

    fn render_dns_sniffer_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "DNS 覆写与域名嗅探 (Sniffer)"
                    } else {
                        "DNS Override & Domain Sniffer"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let save_lbl = if i18n.is_zh() {
                        "保存 DNS 与嗅探配置"
                    } else {
                        "Save DNS & Sniffer Settings"
                    };
                    if accent_button(ui, save_lbl, palette).clicked() {
                        let mut next_dns = snap.mihomo_config.dns.clone().unwrap_or_default();
                        next_dns.enable = true;
                        next_dns.enhanced_mode = self.dns_enhanced_mode.clone();
                        next_dns.ipv6 = self.dns_ipv6;
                        if !self.dns_fake_ip_range.trim().is_empty() {
                            next_dns.fake_ip_range = self.dns_fake_ip_range.trim().to_string();
                        }
                        let filters = split_list_tokens(&self.dns_fake_ip_filter_text);
                        if !filters.is_empty() {
                            next_dns.fake_ip_filter = filters;
                        }
                        let boot_ns = split_list_tokens(&self.dns_default_ns_text);
                        if !boot_ns.is_empty() {
                            next_dns.default_nameserver = boot_ns;
                        }
                        let main_ns = split_list_tokens(&self.dns_nameserver_text);
                        if !main_ns.is_empty() {
                            next_dns.nameserver = main_ns;
                        }

                        let mut next_sniffer =
                            snap.mihomo_config.sniffer.clone().unwrap_or_default();
                        next_sniffer.enable = self.control_sniff;
                        next_sniffer.parse_pure_ip = self.sniff_parse_pure_ip;
                        next_sniffer.override_destination = self.sniff_override_destination;

                        let _ = cmd_tx.send(CoreCommand::UpdateDnsSnifferSettings {
                            control_dns: self.control_dns,
                            dns: next_dns,
                            control_sniff: self.control_sniff,
                            sniffer: next_sniffer,
                        });
                    }
                });
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                toggle_switch(ui, &mut self.control_dns, palette);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "接管 DNS 配置 (controlDns)"
                    } else {
                        "Take Over DNS Config (controlDns)"
                    })
                    .size(12.5)
                    .strong()
                    .color(palette.text_primary),
                );

                ui.add_space(14.0);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "增强模式:"
                    } else {
                        "Enhanced Mode:"
                    })
                    .size(12.5)
                    .color(palette.text_secondary),
                );

                for em in ["fake-ip", "redir-host"] {
                    let active = self.dns_enhanced_mode.eq_ignore_ascii_case(em);
                    let btn =
                        egui::Button::new(RichText::new(em).size(12.0).strong().monospace().color(
                            if active {
                                palette.accent
                            } else {
                                palette.text_secondary
                            },
                        ))
                        .fill(if active {
                            tint_fill(palette.accent, 0.20)
                        } else {
                            palette.bg_panel
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if active {
                                palette.accent
                            } else {
                                palette.border
                            },
                        ))
                        .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() {
                        self.dns_enhanced_mode = em.to_string();
                    }
                }

                ui.add_space(12.0);
                toggle_switch(ui, &mut self.dns_ipv6, palette);
                ui.label(
                    RichText::new("IPv6 DNS")
                        .size(12.5)
                        .color(palette.text_primary),
                );
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "Fake-IP 网段:"
                    } else {
                        "Fake-IP Range:"
                    })
                    .size(12.0)
                    .color(palette.text_secondary),
                );
                ui.add(
                    TextEdit::singleline(&mut self.dns_fake_ip_range)
                        .hint_text("198.18.0.1/16")
                        .desired_width(145.0),
                );

                ui.add_space(8.0);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "引导 DNS (Bootstrap):"
                    } else {
                        "Bootstrap DNS:"
                    })
                    .size(12.0)
                    .color(palette.text_secondary),
                );
                let bw = (ui.available_width() - 10.0).max(150.0);
                ui.add(
                    TextEdit::singleline(&mut self.dns_default_ns_text)
                        .hint_text("223.5.5.5, 119.29.29.29")
                        .desired_width(bw),
                );
            });

            ui.add_space(6.0);

            ui.label(
                RichText::new(if i18n.is_zh() {
                    "Fake-IP 豁免过滤 (fake-ip-filter):"
                } else {
                    "Fake-IP Filter:"
                })
                .size(12.0)
                .color(palette.text_secondary),
            );
            ui.add(
                TextEdit::singleline(&mut self.dns_fake_ip_filter_text)
                    .hint_text("*.lan, *.local, +.msftconnecttest.com")
                    .desired_width(f32::INFINITY),
            );

            ui.add_space(6.0);

            ui.label(
                RichText::new(if i18n.is_zh() {
                    "主 DNS 服务器列表 (nameserver — 逗号或换行分隔，支持 DoH / DoT / DoQ):"
                } else {
                    "Primary Nameservers (comma or newline separated):"
                })
                .size(12.0)
                .color(palette.text_secondary),
            );
            ui.add(
                TextEdit::multiline(&mut self.dns_nameserver_text)
                    .code_editor()
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                toggle_switch(ui, &mut self.control_sniff, palette);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "启用域名嗅探 (controlSniff)"
                    } else {
                        "Enable Domain Sniffer"
                    })
                    .size(12.5)
                    .strong()
                    .color(palette.text_primary),
                );

                ui.add_space(14.0);
                toggle_switch(ui, &mut self.sniff_parse_pure_ip, palette);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "纯 IP 嗅探还原 (parse-pure-ip)"
                    } else {
                        "Parse Pure IP"
                    })
                    .size(12.5)
                    .color(palette.text_primary),
                );

                ui.add_space(14.0);
                toggle_switch(ui, &mut self.sniff_override_destination, palette);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "覆盖目标地址 (override-destination)"
                    } else {
                        "Override Destination"
                    })
                    .size(12.5)
                    .color(palette.text_primary),
                );
            });
        });
    }

    fn render_core_smart_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(i18n.tr(TextKey::CoreSmartSection))
                        .size(15.0)
                        .strong()
                        .color(palette.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tinted_button(
                        ui,
                        i18n.tr(TextKey::FlushSmartCache),
                        palette.warning,
                        palette,
                    )
                    .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::FlushSmartCache);
                    }
                    if tinted_button(
                        ui,
                        i18n.tr(TextKey::ReloadCore),
                        palette.accent_cyan,
                        palette,
                    )
                    .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::RestartCore);
                    }
                });
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(i18n.tr(TextKey::CoreVariantLabel))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                for variant in [
                    CoreVariant::Mihomo,
                    CoreVariant::MihomoSmart,
                    CoreVariant::MihomoAlpha,
                ] {
                    let active = snap.app_config.core == variant;
                    let btn = egui::Button::new(
                        RichText::new(i18n.core_variant_label(variant))
                            .size(12.0)
                            .strong()
                            .color(if active {
                                palette.accent
                            } else {
                                palette.text_secondary
                            }),
                    )
                    .fill(if active {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() && !active {
                        let _ = cmd_tx.send(CoreCommand::SwitchCoreVariant(variant));
                    }
                }
                if snap.app_config.core == CoreVariant::MihomoSpecific {
                    pill_badge(
                        ui,
                        i18n.core_variant_label(CoreVariant::MihomoSpecific),
                        palette.accent,
                        tint_fill(palette.accent, 0.20),
                    );
                }
            });

            ui.add_space(8.0);

            let mut smart_override = snap.app_config.enable_smart_override;
            let mut light_gbm = snap.app_config.smart_core_use_light_gbm;
            let mut collect_data = snap.app_config.smart_core_collect_data;
            let mut strategy = snap.app_config.smart_core_strategy;
            let mut changed = false;

            ui.horizontal_wrapped(|ui| {
                if toggle_switch(ui, &mut smart_override, palette).changed() {
                    changed = true;
                }
                ui.label(
                    RichText::new(i18n.tr(TextKey::SmartOverrideLabel))
                        .size(12.5)
                        .color(palette.text_primary),
                );

                ui.add_space(14.0);
                if toggle_switch(ui, &mut light_gbm, palette).changed() {
                    changed = true;
                }
                ui.label(
                    RichText::new(i18n.tr(TextKey::SmartLightGbmLabel))
                        .size(12.5)
                        .color(palette.text_primary),
                );

                ui.add_space(14.0);
                if toggle_switch(ui, &mut collect_data, palette).changed() {
                    changed = true;
                }
                ui.label(
                    RichText::new(i18n.tr(TextKey::SmartCollectDataLabel))
                        .size(12.5)
                        .color(palette.text_primary),
                );
            });

            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(i18n.tr(TextKey::SmartStrategyLabel))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                for st in [
                    SmartCoreStrategy::StickySessions,
                    SmartCoreStrategy::RoundRobin,
                ] {
                    let active = strategy == st;
                    let btn = egui::Button::new(
                        RichText::new(i18n.smart_strategy_label(st))
                            .size(12.0)
                            .color(if active {
                                palette.accent
                            } else {
                                palette.text_secondary
                            }),
                    )
                    .fill(if active {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() && !active {
                        strategy = st;
                        changed = true;
                    }
                }
            });

            if changed {
                dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                    cfg.enable_smart_override = smart_override;
                    cfg.smart_core_use_light_gbm = light_gbm;
                    cfg.smart_core_collect_data = collect_data;
                    cfg.smart_core_strategy = strategy;
                });
            }
        });
    }

    fn render_preferences_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        snapshot_lock: &Arc<RwLock<UiSnapshot>>,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(i18n.tr(TextKey::PreferencesSection))
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
            );
            ui.add_space(8.0);

            let mut next_theme = snap.app_config.app_theme;
            let mut next_lang = snap.app_config.language;
            let mut show_float = snap.app_config.show_floating_window;
            let mut release_on_close = snap.app_config.release_window_on_close;
            let mut instant_changed = false;

            // Theme & Language row
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(i18n.tr(TextKey::ThemeLabel))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                for th in [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light] {
                    let active = next_theme == th;
                    let btn = egui::Button::new(
                        RichText::new(i18n.theme_label(th))
                            .size(12.0)
                            .strong()
                            .color(if active {
                                palette.accent
                            } else {
                                palette.text_secondary
                            }),
                    )
                    .fill(if active {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() && !active {
                        next_theme = th;
                        instant_changed = true;
                    }
                }

                ui.add_space(16.0);

                ui.label(
                    RichText::new(i18n.tr(TextKey::LanguageLabel))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                for (lang, text) in [
                    (AppLanguage::ZhCn, "简体中文"),
                    (AppLanguage::EnUs, "English"),
                ] {
                    let active = next_lang == lang;
                    let btn = egui::Button::new(RichText::new(text).size(12.0).strong().color(
                        if active {
                            palette.accent
                        } else {
                            palette.text_secondary
                        },
                    ))
                    .fill(if active {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() && !active {
                        next_lang = lang;
                        instant_changed = true;
                    }
                }
            });

            ui.add_space(8.0);

            // Floating Pill & Release Window on Close toggles
            ui.horizontal_wrapped(|ui| {
                if toggle_switch(ui, &mut show_float, palette).changed() {
                    instant_changed = true;
                }
                ui.label(
                    RichText::new(i18n.tr(TextKey::FloatingPill))
                        .size(12.5)
                        .color(palette.text_primary),
                );

                ui.add_space(18.0);

                if toggle_switch(ui, &mut release_on_close, palette).changed() {
                    instant_changed = true;
                }
                ui.label(
                    RichText::new(i18n.tr(TextKey::ReleaseWindowOnCloseLabel))
                        .size(12.5)
                        .color(palette.text_primary),
                );
            });

            if instant_changed {
                dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                    cfg.app_theme = next_theme;
                    cfg.language = next_lang;
                    cfg.show_floating_window = show_float;
                    cfg.release_window_on_close = release_on_close;
                });
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            // Latency benchmark URL / timeout / concurrency
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(i18n.tr(TextKey::DelayTestUrlLabel))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.add(TextEdit::singleline(&mut self.delay_test_url).desired_width(240.0));

                ui.add_space(8.0);
                ui.label(
                    RichText::new(i18n.tr(TextKey::DelayTestTimeoutLabel))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.add(
                    DragValue::new(&mut self.delay_test_timeout)
                        .range(500..=30_000)
                        .speed(100),
                );

                ui.add_space(8.0);
                ui.label(
                    RichText::new(i18n.tr(TextKey::DelayTestConcurrencyLabel))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.add(DragValue::new(&mut self.delay_test_concurrency).range(1..=64));

                let trimmed_url = self.delay_test_url.trim().to_string();
                let url_valid = is_valid_delay_test_url(&trimmed_url);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(url_valid, |ui| {
                        if accent_button(ui, i18n.tr(TextKey::SavePreferences), palette).clicked() {
                            let timeout = self.delay_test_timeout.clamp(500, 30_000);
                            let concurrency = self.delay_test_concurrency.clamp(1, 64);
                            self.delay_test_url = trimmed_url.clone();
                            self.delay_test_timeout = timeout;
                            self.delay_test_concurrency = concurrency;
                            self.last_ext_bench = (trimmed_url.clone(), timeout, concurrency);
                            dispatch_updated_prefs(snap, snapshot_lock, cmd_tx, |cfg| {
                                cfg.delay_test_url = trimmed_url;
                                cfg.delay_test_timeout = timeout;
                                cfg.delay_test_concurrency = concurrency;
                            });
                        }
                    });
                });
            });
        });
    }
}

fn split_list_tokens(raw: &str) -> Vec<String> {
    raw.split([',', '\n', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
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
