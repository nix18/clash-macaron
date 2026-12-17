use crate::i18n::I18n;
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{accent_button, pill_badge, tinted_button};
use cp_types::{
    default_builtin_latency_targets, format_bytes, format_speed, ConnectionItem, CoreCommand,
    IpGeoInfo, IpProviderKind, NetworkLatencyTarget, RoutePreviewOutcome, RoutePreviewQuery,
    UiSnapshot, WindowController,
};
use egui::{
    vec2, Align, Color32, CornerRadius, DragValue, Layout, Margin, RichText, ScrollArea, Sense,
    Stroke, TextEdit, Ui,
};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetworkSubTab {
    #[default]
    All,
    RouteDns,
    Connectivity,
    ExitIp,
    Topology,
}

pub struct NetworkViewState {
    pub active_tab: NetworkSubTab,
    pub route_query: RoutePreviewQuery,
    pub auto_latency_probed: bool,
    pub auto_ip_probed: bool,
    pub new_target_name: String,
    pub new_target_url: String,
    pub mask_exit_ip: bool,
    pub topology_paused: bool,
    pub frozen_topology_conns: Vec<ConnectionItem>,
    pub collapsed_topo_keys: HashSet<String>,
}

impl Default for NetworkViewState {
    fn default() -> Self {
        Self {
            active_tab: NetworkSubTab::All,
            route_query: RoutePreviewQuery {
                host_or_ip: "www.google.com".to_string(),
                dst_port: 443,
                network: "tcp".to_string(),
                process_name: String::new(),
            },
            auto_latency_probed: false,
            auto_ip_probed: false,
            new_target_name: String::new(),
            new_target_url: String::new(),
            mask_exit_ip: false,
            topology_paused: false,
            frozen_topology_conns: Vec::new(),
            collapsed_topo_keys: HashSet::new(),
        }
    }
}

struct RuleLeafAgg {
    conn_count: usize,
    total_bytes: u64,
    total_speed: u64,
    sample_hosts: Vec<String>,
}

struct ExitNodeAgg {
    conn_count: usize,
    total_bytes: u64,
    total_speed: u64,
    rules: BTreeMap<String, RuleLeafAgg>,
}

struct TopGroupAgg {
    conn_count: usize,
    total_bytes: u64,
    total_speed: u64,
    exits: BTreeMap<String, ExitNodeAgg>,
}

impl NetworkViewState {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
        win_ctrl: &Arc<dyn WindowController>,
    ) {
        // Trigger initial website latency probe once upon entering page if results are empty
        if !self.auto_latency_probed
            && snap.network_probe.latency_results.is_empty()
            && !snap.network_probe.latency_testing
        {
            self.auto_latency_probed = true;
            let _ = cmd_tx.send(CoreCommand::RunNetworkLatencyProbe);
        }

        // Trigger initial exit IP probe once upon entering page if not yet inspected
        if !self.auto_ip_probed
            && snap.network_probe.ip_info.is_none()
            && snap.network_probe.ip_error.is_none()
            && !snap.network_probe.ip_loading
        {
            self.auto_ip_probed = true;
            let _ = cmd_tx.send(CoreCommand::RunExitIpProbe(None));
        }

        if !self.topology_paused {
            self.frozen_topology_conns.clear();
        }

        // Top sub-view selector bar
        palette.toolbar_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let tabs: &[(NetworkSubTab, &str, &str)] = &[
                    (NetworkSubTab::All, "❖ 全部面板", "❖ All Panels"),
                    (
                        NetworkSubTab::RouteDns,
                        "🧭 路由推演 & DNS",
                        "🧭 Route & DNS",
                    ),
                    (
                        NetworkSubTab::Connectivity,
                        "⚡ 网站连通测速",
                        "⚡ Connectivity",
                    ),
                    (NetworkSubTab::ExitIp, "🌍 出口 IP 纯净度", "🌍 Exit IP"),
                    (NetworkSubTab::Topology, "🕸 实时路由拓扑", "🕸 Live Topology"),
                ];

                for &(tab, zh_lbl, en_lbl) in tabs {
                    let selected = self.active_tab == tab;
                    let lbl = if i18n.is_zh() { zh_lbl } else { en_lbl };
                    let fill = if selected {
                        tint_fill(palette.accent, if palette.is_dark { 0.24 } else { 0.15 })
                    } else {
                        palette.bg_card
                    };
                    let fg = if selected {
                        palette.accent
                    } else {
                        palette.text_secondary
                    };
                    let stroke = Stroke::new(
                        1.0_f32,
                        if selected {
                            palette.accent
                        } else {
                            palette.border
                        },
                    );
                    if ui
                        .add(
                            egui::Button::new(RichText::new(lbl).size(12.0).strong().color(fg))
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(CornerRadius::same(8)),
                        )
                        .clicked()
                    {
                        self.active_tab = tab;
                    }
                }
            });
        });

        ui.add_space(8.0);

        ScrollArea::vertical()
            .id_salt("cp_network_diagnostics_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if matches!(
                    self.active_tab,
                    NetworkSubTab::All | NetworkSubTab::RouteDns
                ) {
                    self.render_route_preview_card(ui, snap, palette, i18n, cmd_tx, win_ctrl);
                    ui.add_space(12.0);
                }

                if matches!(
                    self.active_tab,
                    NetworkSubTab::All | NetworkSubTab::Connectivity
                ) {
                    self.render_connectivity_card(ui, snap, palette, i18n, cmd_tx);
                    ui.add_space(12.0);
                }

                if matches!(self.active_tab, NetworkSubTab::All | NetworkSubTab::ExitIp) {
                    self.render_exit_ip_card(ui, snap, palette, i18n, cmd_tx, win_ctrl);
                    ui.add_space(12.0);
                }

                if matches!(
                    self.active_tab,
                    NetworkSubTab::All | NetworkSubTab::Topology
                ) {
                    self.render_live_topology_card(ui, snap, palette, i18n);
                    ui.add_space(14.0);
                }
            });
    }

    fn render_route_preview_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
        win_ctrl: &Arc<dyn WindowController>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "🧭 交互式路由预览与 DNS 查询"
                    } else {
                        "🧭 Interactive Route Match Preview & DNS Query"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );
                let mode_col = palette.outbound_mode_color(snap.mihomo_config.mode);
                pill_badge(
                    ui,
                    &format!(
                        "{}: {}",
                        if i18n.is_zh() { "当前模式" } else { "Mode" },
                        i18n.mode_label(snap.mihomo_config.mode)
                    ),
                    mode_col,
                    tint_fill(mode_col, 0.16),
                );
            });

            ui.add_space(8.0);

            // Input controls row
            let mut trigger_preview = false;
            ui.horizontal_wrapped(|ui| {
                let host_hint = if i18n.is_zh() {
                    "目标域名或 IP (如 www.google.com / 1.1.1.1)"
                } else {
                    "Target domain or IP (e.g. www.google.com / 1.1.1.1)"
                };
                let host_resp = ui.add(
                    TextEdit::singleline(&mut self.route_query.host_or_ip)
                        .hint_text(host_hint)
                        .desired_width(230.0),
                );
                if host_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    trigger_preview = true;
                }

                ui.label(
                    RichText::new(if i18n.is_zh() { "端口:" } else { "Port:" })
                        .size(12.0)
                        .color(palette.text_secondary),
                );
                ui.add(
                    DragValue::new(&mut self.route_query.dst_port)
                        .range(1..=65535)
                        .speed(1),
                );

                // TCP / UDP segmented switch
                for proto in ["tcp", "udp"] {
                    let active = self.route_query.network.eq_ignore_ascii_case(proto);
                    let btn = egui::Button::new(
                        RichText::new(proto.to_uppercase())
                            .size(11.5)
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
                    .corner_radius(CornerRadius::same(7));
                    if ui.add(btn).clicked() {
                        self.route_query.network = proto.to_string();
                    }
                }

                let proc_hint = if i18n.is_zh() {
                    "可选进程名 (如 chrome.exe)"
                } else {
                    "Optional process (e.g. chrome.exe)"
                };
                let proc_resp = ui.add(
                    TextEdit::singleline(&mut self.route_query.process_name)
                        .hint_text(proc_hint)
                        .desired_width(165.0),
                );
                if proc_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    trigger_preview = true;
                }

                let is_loading = snap.network_probe.route_preview_loading;
                let btn_label = if is_loading {
                    if i18n.is_zh() {
                        "推演中..."
                    } else {
                        "Simulating..."
                    }
                } else if i18n.is_zh() {
                    "开始路由推演"
                } else {
                    "Preview Route"
                };
                ui.add_enabled_ui(
                    !is_loading && !self.route_query.host_or_ip.trim().is_empty(),
                    |ui| {
                        if accent_button(ui, btn_label, palette).clicked() {
                            trigger_preview = true;
                        }
                    },
                );
            });

            ui.add_space(6.0);

            // Quick test chips
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "快捷推演:"
                    } else {
                        "Quick Targets:"
                    })
                    .size(11.5)
                    .color(palette.text_muted),
                );
                let presets: &[(&str, &str, u16, &str)] = &[
                    ("Google", "www.google.com", 443, "tcp"),
                    ("GitHub", "api.github.com", 443, "tcp"),
                    ("Apple", "www.apple.com", 443, "tcp"),
                    ("Bilibili", "www.bilibili.com", 443, "tcp"),
                    ("OpenAI", "api.openai.com", 443, "tcp"),
                ];
                for &(label, host, port, net) in presets {
                    let is_cur = self.route_query.host_or_ip.trim() == host
                        && self.route_query.dst_port == port;
                    let chip =
                        egui::Button::new(RichText::new(format!("⚡ {label}")).size(11.5).color(
                            if is_cur {
                                palette.accent_cyan
                            } else {
                                palette.text_secondary
                            },
                        ))
                        .fill(if is_cur {
                            tint_fill(palette.accent_cyan, 0.16)
                        } else {
                            palette.bg_panel
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if is_cur {
                                palette.accent_cyan
                            } else {
                                palette.border_subtle
                            },
                        ))
                        .corner_radius(CornerRadius::same(6));
                    if ui.add(chip).clicked() {
                        self.route_query.host_or_ip = host.to_string();
                        self.route_query.dst_port = port;
                        self.route_query.network = net.to_string();
                        trigger_preview = true;
                    }
                }
            });

            if trigger_preview && !self.route_query.host_or_ip.trim().is_empty() {
                let mut clean_q = self.route_query.clone();
                clean_q.host_or_ip = clean_q.host_or_ip.trim().to_string();
                clean_q.process_name = clean_q.process_name.trim().to_string();
                let _ = cmd_tx.send(CoreCommand::PreviewRoute(clean_q));
            }

            if let Some(ref err) = snap.network_probe.route_preview_error {
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(tint_fill(palette.danger, 0.12))
                    .stroke(Stroke::new(1.0_f32, tint_fill(palette.danger, 0.45)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(err).size(12.0).color(palette.danger));
                    });
            }

            if let Some(ref outcome) = snap.network_probe.route_preview {
                ui.add_space(10.0);
                render_route_preview_outcome(ui, outcome, palette, i18n, win_ctrl);
            }
        });
    }

    fn render_connectivity_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let builtins = default_builtin_latency_targets();
            let mut all_targets: Vec<(NetworkLatencyTarget, bool)> =
                builtins.into_iter().map(|t| (t, false)).collect();
            for custom in &snap.app_config.network_latency_targets {
                if !all_targets
                    .iter()
                    .any(|(existing, _)| existing.url.eq_ignore_ascii_case(&custom.url))
                {
                    all_targets.push((custom.clone(), true));
                }
            }

            let mut sum_ms = 0u64;
            let mut ok_cnt = 0usize;
            for (t, _) in &all_targets {
                if let Some(Some(ms)) = lookup_target_latency(snap, t) {
                    if ms > 0 {
                        sum_ms += ms as u64;
                        ok_cnt += 1;
                    }
                }
            }

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "⚡ 网站连通性与并发延迟测试"
                    } else {
                        "⚡ Website Connectivity & Latency Benchmark"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );

                if ok_cnt > 0 {
                    let avg = (sum_ms / (ok_cnt as u64)) as u32;
                    let avg_col = latency_bar_color(Some(avg), palette);
                    let avg_lbl = if i18n.is_zh() {
                        format!("平均: {avg} ms ({ok_cnt}/{})", all_targets.len())
                    } else {
                        format!("Avg: {avg} ms ({ok_cnt}/{})", all_targets.len())
                    };
                    pill_badge(ui, &avg_lbl, avg_col, tint_fill(avg_col, 0.16));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let testing = snap.network_probe.latency_testing;
                    let lbl = if testing {
                        if i18n.is_zh() {
                            "测速中..."
                        } else {
                            "Testing..."
                        }
                    } else if i18n.is_zh() {
                        "⚡ 并发测速"
                    } else {
                        "⚡ Benchmark"
                    };
                    if tinted_button(ui, lbl, palette.success, palette).clicked() && !testing {
                        let _ = cmd_tx.send(CoreCommand::RunNetworkLatencyProbe);
                    }
                });
            });

            ui.add_space(10.0);

            for (target, is_custom) in &all_targets {
                let measured = lookup_target_latency(snap, target);
                egui::Frame::new()
                    .fill(palette.bg_panel)
                    .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                vec2(230.0_f32.min(ui.available_width() * 0.42), 20.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(&target.name)
                                            .size(13.0)
                                            .strong()
                                            .color(palette.text_primary),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&target.url)
                                                .size(11.0)
                                                .monospace()
                                                .color(palette.text_muted),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&target.url);
                                },
                            );

                            // Right-side badge & custom delete button reserve
                            let right_reserve = if *is_custom { 112.0 } else { 82.0 };
                            let bar_w = (ui.available_width() - right_reserve).max(70.0);
                            let (bar_rect, _) =
                                ui.allocate_exact_size(vec2(bar_w, 8.0), Sense::hover());
                            ui.painter().rect_filled(
                                bar_rect,
                                CornerRadius::same(4),
                                palette.bg_input,
                            );

                            match measured {
                                Some(Some(ms)) if ms > 0 => {
                                    let col = latency_bar_color(Some(ms), palette);
                                    let ratio = (ms as f32 / 600.0).clamp(0.05, 1.0);
                                    let mut fill_r = bar_rect;
                                    fill_r.set_width(bar_rect.width() * ratio);
                                    ui.painter().rect_filled(fill_r, CornerRadius::same(4), col);
                                }
                                Some(None) | Some(Some(0)) => {
                                    ui.painter().rect_filled(
                                        bar_rect,
                                        CornerRadius::same(4),
                                        tint_fill(palette.danger, 0.28),
                                    );
                                }
                                _ => {}
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if *is_custom
                                    && ui
                                        .small_button(
                                            RichText::new("✕").size(11.0).color(palette.danger),
                                        )
                                        .on_hover_text(if i18n.is_zh() {
                                            "移除自定义测试站点"
                                        } else {
                                            "Remove target"
                                        })
                                        .clicked()
                                {
                                    let _ = cmd_tx.send(CoreCommand::RemoveNetworkLatencyTarget {
                                        url: target.url.clone(),
                                    });
                                }

                                match measured {
                                    Some(Some(ms)) if ms > 0 => {
                                        let col = latency_bar_color(Some(ms), palette);
                                        pill_badge(
                                            ui,
                                            &format!("{ms} ms"),
                                            col,
                                            tint_fill(col, 0.16),
                                        );
                                    }
                                    Some(None) | Some(Some(0)) => {
                                        let timeout_txt =
                                            if i18n.is_zh() { "超时" } else { "Timeout" };
                                        pill_badge(
                                            ui,
                                            timeout_txt,
                                            palette.danger,
                                            tint_fill(palette.danger, 0.16),
                                        );
                                    }
                                    _ => {
                                        let wait_txt = if snap.network_probe.latency_testing {
                                            "..."
                                        } else {
                                            "--"
                                        };
                                        ui.label(
                                            RichText::new(wait_txt)
                                                .size(11.5)
                                                .monospace()
                                                .color(palette.text_muted),
                                        );
                                    }
                                }
                            });
                        });
                    });
                ui.add_space(5.0);
            }

            ui.add_space(4.0);

            // Inline + Add custom latency target
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.new_target_name)
                        .hint_text(if i18n.is_zh() {
                            "站点名称 (如 OpenAI)"
                        } else {
                            "Site Name (e.g. OpenAI)"
                        })
                        .desired_width(145.0),
                );
                let url_w = (ui.available_width() - 145.0).clamp(160.0, 340.0);
                ui.add(
                    TextEdit::singleline(&mut self.new_target_url)
                        .hint_text("https://example.com/generate_204")
                        .desired_width(url_w),
                );
                let valid_url = self.new_target_url.trim().starts_with("https://")
                    || self.new_target_url.trim().starts_with("http://");
                ui.add_enabled_ui(valid_url, |ui| {
                    let add_lbl = if i18n.is_zh() {
                        "+ 添加测试站点"
                    } else {
                        "+ Add Target"
                    };
                    if tinted_button(ui, add_lbl, palette.accent, palette).clicked() {
                        let url = self.new_target_url.trim().to_string();
                        let name = if self.new_target_name.trim().is_empty() {
                            derive_site_label(&url)
                        } else {
                            self.new_target_name.trim().to_string()
                        };
                        let _ = cmd_tx.send(CoreCommand::AddNetworkLatencyTarget(
                            NetworkLatencyTarget { name, url },
                        ));
                        let _ = cmd_tx.send(CoreCommand::RunNetworkLatencyProbe);
                        self.new_target_name.clear();
                        self.new_target_url.clear();
                    }
                });
            });
        });
    }

    fn render_exit_ip_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
        win_ctrl: &Arc<dyn WindowController>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let active_provider = snap
                .network_probe
                .ip_info
                .as_ref()
                .map(|i| i.provider)
                .unwrap_or(snap.app_config.network_ip_provider);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "🌍 出口 IP 与纯净度检测"
                    } else {
                        "🌍 Exit IP & Purity Inspector"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );

                for kind in IpProviderKind::ALL {
                    let selected = active_provider == kind;
                    let btn = egui::Button::new(
                        RichText::new(kind.display_name())
                            .size(11.5)
                            .strong()
                            .color(if selected {
                                palette.accent_cyan
                            } else {
                                palette.text_secondary
                            }),
                    )
                    .fill(if selected {
                        tint_fill(palette.accent_cyan, 0.18)
                    } else {
                        palette.bg_panel
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if selected {
                            palette.accent_cyan
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(7));
                    if ui.add(btn).on_hover_text(kind.endpoint_url()).clicked() {
                        let _ = cmd_tx.send(CoreCommand::RunExitIpProbe(Some(kind)));
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let loading = snap.network_probe.ip_loading;
                    let lbl = if loading {
                        if i18n.is_zh() {
                            "检测中..."
                        } else {
                            "Probing..."
                        }
                    } else if i18n.is_zh() {
                        "🔄 刷新检测"
                    } else {
                        "🔄 Refresh"
                    };
                    if tinted_button(ui, lbl, palette.accent, palette).clicked() && !loading {
                        let _ = cmd_tx.send(CoreCommand::RunExitIpProbe(Some(active_provider)));
                    }
                });
            });

            if let Some(ref err) = snap.network_probe.ip_error {
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(tint_fill(palette.danger, 0.12))
                    .stroke(Stroke::new(1.0_f32, tint_fill(palette.danger, 0.45)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(err).size(12.0).color(palette.danger));
                    });
            }

            ui.add_space(10.0);

            if let Some(ref info) = snap.network_probe.ip_info {
                render_ip_geo_panel(ui, info, &mut self.mask_exit_ip, palette, i18n, win_ctrl);
            } else if snap.network_probe.ip_loading {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "正在通过代理出口查询 IP 地理位置与 ASN 风险特征..."
                    } else {
                        "Querying exit IP geolocation and ASN purity via outbound proxy..."
                    })
                    .size(12.5)
                    .color(palette.text_secondary),
                );
            } else {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "点击上方数据源或「刷新检测」按钮获取当前代理出口 IP 信息。"
                    } else {
                        "Select a provider or click Refresh above to inspect your exit IP."
                    })
                    .size(12.5)
                    .color(palette.text_muted),
                );
            }
        });
    }

    fn render_live_topology_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let shown_cnt = if self.topology_paused {
                self.frozen_topology_conns.len()
            } else {
                snap.connections.connections.len()
            };

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "🕸 实时活跃路由拓扑流向"
                    } else {
                        "🕸 Live Traffic Route Topology"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );
                pill_badge(
                    ui,
                    &format!(
                        "{shown_cnt} {}",
                        if i18n.is_zh() { "活跃连接" } else { "Active" }
                    ),
                    palette.accent,
                    tint_fill(palette.accent, 0.16),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let pause_lbl = if self.topology_paused {
                        if i18n.is_zh() {
                            "▶ 恢复拓扑刷新"
                        } else {
                            "▶ Resume Topology"
                        }
                    } else if i18n.is_zh() {
                        "⏸ 暂停拓扑刷新"
                    } else {
                        "⏸ Freeze Topology"
                    };
                    let tone = if self.topology_paused {
                        palette.warning
                    } else {
                        palette.accent
                    };
                    if tinted_button(ui, pause_lbl, tone, palette).clicked() {
                        self.topology_paused = !self.topology_paused;
                        if self.topology_paused {
                            self.frozen_topology_conns = snap.connections.connections.clone();
                        }
                    }

                    if !self.collapsed_topo_keys.is_empty()
                        && ui
                            .button(
                                RichText::new(if i18n.is_zh() {
                                    "全部展开"
                                } else {
                                    "Expand All"
                                })
                                .size(11.5)
                                .color(palette.text_secondary),
                            )
                            .clicked()
                    {
                        self.collapsed_topo_keys.clear();
                    }
                });
            });

            ui.add_space(10.0);

            let source_conns: &[ConnectionItem] = if self.topology_paused {
                &self.frozen_topology_conns
            } else {
                &snap.connections.connections
            };

            if source_conns.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "当前无活跃代理连接，产生网络流量后将在此实时呈现「策略组 ➔ 落地节点 ➔ 命中规则与目标」三级路由树。"
                        } else {
                            "No active proxy connections right now. Live 3-tier traffic topology will appear automatically as traffic flows."
                        })
                        .size(12.5)
                        .color(palette.text_muted),
                    );
                    ui.add_space(18.0);
                });
                return;
            }

            let tree = build_topology_tree(source_conns);
            let mut sorted_groups: Vec<(&String, &TopGroupAgg)> = tree.iter().collect();
            sorted_groups.sort_by(|(ka, a), (kb, b)| {
                b.total_speed
                    .cmp(&a.total_speed)
                    .then_with(|| b.conn_count.cmp(&a.conn_count))
                    .then_with(|| b.total_bytes.cmp(&a.total_bytes))
                    .then_with(|| ka.cmp(kb))
            });

            for (group_name, group_agg) in sorted_groups {
                let g_key = format!("G:{group_name}");
                let g_collapsed = self.collapsed_topo_keys.contains(&g_key);

                egui::Frame::new()
                    .fill(palette.bg_panel)
                    .stroke(Stroke::new(1.0_f32, palette.border))
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());

                        ui.horizontal_wrapped(|ui| {
                            let arrow = if g_collapsed { "▸" } else { "▾" };
                            let g_tone = if group_name.eq_ignore_ascii_case("DIRECT") {
                                palette.success
                            } else if group_name.to_ascii_uppercase().contains("REJECT") {
                                palette.danger
                            } else {
                                palette.accent
                            };
                            let btn = egui::Button::new(
                                RichText::new(format!("{arrow}  🔀 {group_name}"))
                                    .size(13.5)
                                    .strong()
                                    .color(palette.text_primary),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE);
                            if ui.add(btn).clicked() {
                                if g_collapsed {
                                    self.collapsed_topo_keys.remove(&g_key);
                                } else {
                                    self.collapsed_topo_keys.insert(g_key.clone());
                                }
                            }

                            pill_badge(
                                ui,
                                &format!(
                                    "{} {}",
                                    group_agg.conn_count,
                                    if i18n.is_zh() { "连接" } else { "conns" }
                                ),
                                g_tone,
                                tint_fill(g_tone, 0.16),
                            );
                            pill_badge(
                                ui,
                                &format!("⚡ {}", format_speed(group_agg.total_speed)),
                                palette.accent_cyan,
                                tint_fill(palette.accent_cyan, 0.15),
                            );
                            ui.label(
                                RichText::new(format!("Σ {}", format_bytes(group_agg.total_bytes)))
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.text_secondary),
                            );
                        });

                        if g_collapsed {
                            return;
                        }

                        let mut sorted_exits: Vec<(&String, &ExitNodeAgg)> =
                            group_agg.exits.iter().collect();
                        sorted_exits.sort_by(|(ka, a), (kb, b)| {
                            b.total_speed
                                .cmp(&a.total_speed)
                                .then_with(|| b.conn_count.cmp(&a.conn_count))
                                .then_with(|| b.total_bytes.cmp(&a.total_bytes))
                                .then_with(|| ka.cmp(kb))
                        });

                        ui.add_space(6.0);
                        for (exit_name, exit_agg) in sorted_exits {
                            let e_key = format!("E:{group_name}->{exit_name}");
                            let e_collapsed = self.collapsed_topo_keys.contains(&e_key);

                            ui.horizontal(|ui| {
                                ui.add_space(14.0);
                                let (bar_r, _) =
                                    ui.allocate_exact_size(vec2(3.0, 22.0), Sense::hover());
                                ui.painter().rect_filled(
                                    bar_r,
                                    CornerRadius::same(2),
                                    palette.accent_cyan,
                                );

                                ui.allocate_ui_with_layout(
                                    vec2(ui.available_width(), 0.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            let arrow = if e_collapsed { "▸" } else { "▾" };
                                            let e_btn = egui::Button::new(
                                                RichText::new(format!("{arrow} 🚀 {exit_name}"))
                                                    .size(12.5)
                                                    .strong()
                                                    .color(palette.accent_cyan),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE);
                                            if ui.add(e_btn).clicked() {
                                                if e_collapsed {
                                                    self.collapsed_topo_keys.remove(&e_key);
                                                } else {
                                                    self.collapsed_topo_keys.insert(e_key.clone());
                                                }
                                            }

                                            ui.label(
                                                RichText::new(format!(
                                                    "({} · ⚡ {} · Σ {})",
                                                    exit_agg.conn_count,
                                                    format_speed(exit_agg.total_speed),
                                                    format_bytes(exit_agg.total_bytes)
                                                ))
                                                .size(11.0)
                                                .monospace()
                                                .color(palette.text_secondary),
                                            );
                                        });

                                        if !e_collapsed {
                                            let mut sorted_rules: Vec<(&String, &RuleLeafAgg)> =
                                                exit_agg.rules.iter().collect();
                                            sorted_rules.sort_by(|(ka, a), (kb, b)| {
                                                b.conn_count
                                                    .cmp(&a.conn_count)
                                                    .then_with(|| b.total_bytes.cmp(&a.total_bytes))
                                                    .then_with(|| ka.cmp(kb))
                                            });

                                            for (rule_label, leaf) in sorted_rules.into_iter().take(12)
                                            {
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.add_space(18.0);
                                                    pill_badge(
                                                        ui,
                                                        rule_label,
                                                        palette.text_primary,
                                                        palette.bg_card,
                                                    );
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "×{} ({})",
                                                            leaf.conn_count,
                                                            format_bytes(leaf.total_bytes)
                                                        ))
                                                        .size(11.0)
                                                        .monospace()
                                                        .color(palette.text_muted),
                                                    );
                                                    let hosts_str = leaf.sample_hosts.join(", ");
                                                    ui.label(
                                                        RichText::new(format!("➔ {hosts_str}"))
                                                            .size(11.0)
                                                            .monospace()
                                                            .color(palette.text_secondary),
                                                    );
                                                });
                                            }
                                        }
                                    },
                                );
                            });
                            ui.add_space(4.0);
                        }
                    });
                ui.add_space(8.0);
            }
        });
    }
}

fn render_route_preview_outcome(
    ui: &mut Ui,
    outcome: &RoutePreviewOutcome,
    palette: &ThemePalette,
    i18n: I18n,
    win_ctrl: &Arc<dyn WindowController>,
) {
    egui::Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // 1. Visual Outbound Proxy Chain
            ui.label(
                RichText::new(if i18n.is_zh() {
                    "出站代理完整链路"
                } else {
                    "Full Outbound Routing Chain"
                })
                .size(11.5)
                .strong()
                .color(palette.text_secondary),
            );
            ui.add_space(4.0);

            ui.horizontal_wrapped(|ui| {
                let req_tag = format!(
                    "📥 {}:{} ({})",
                    outcome.query_target,
                    outcome.dst_port,
                    outcome.network.to_uppercase()
                );
                pill_badge(ui, &req_tag, palette.text_primary, palette.bg_card);

                ui.label(RichText::new("➔").size(13.0).color(palette.text_muted));

                let rule_tag = match outcome.matched_rule_index {
                    Some(idx) if !outcome.matched_rule_payload.is_empty() => format!(
                        "🎯 #{} {}({})",
                        idx + 1,
                        outcome.matched_rule_type,
                        outcome.matched_rule_payload
                    ),
                    Some(idx) => format!("🎯 #{} {}", idx + 1, outcome.matched_rule_type),
                    None if !outcome.matched_rule_payload.is_empty() => format!(
                        "🎯 {} ({})",
                        outcome.matched_rule_type, outcome.matched_rule_payload
                    ),
                    None => format!("🎯 {}", outcome.matched_rule_type),
                };
                pill_badge(
                    ui,
                    &rule_tag,
                    palette.accent,
                    tint_fill(palette.accent, 0.16),
                );

                for hop in &outcome.outbound_chain {
                    if hop == &outcome.final_exit_node {
                        continue;
                    }
                    ui.label(RichText::new("➔").size(13.0).color(palette.text_muted));
                    pill_badge(
                        ui,
                        &format!("🔀 {hop}"),
                        palette.accent_cyan,
                        tint_fill(palette.accent_cyan, 0.15),
                    );
                }

                if !outcome.final_exit_node.is_empty() {
                    ui.label(RichText::new("➔").size(13.0).color(palette.text_muted));
                    let upper = outcome.final_exit_node.to_ascii_uppercase();
                    let exit_col = if upper == "DIRECT" {
                        palette.success
                    } else if upper.contains("REJECT") || upper.contains("DROP") {
                        palette.danger
                    } else {
                        palette.success
                    };
                    pill_badge(
                        ui,
                        &format!("🚀 {}", outcome.final_exit_node),
                        exit_col,
                        tint_fill(exit_col, 0.20),
                    );
                }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            // 2. Matched Rule & DNS Resolution
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "命中规则:"
                    } else {
                        "Matched Rule:"
                    })
                    .size(12.0)
                    .strong()
                    .color(palette.text_secondary),
                );
                if let Some(idx) = outcome.matched_rule_index {
                    pill_badge(
                        ui,
                        &format!("#{}", idx + 1),
                        palette.accent,
                        tint_fill(palette.accent, 0.16),
                    );
                }
                pill_badge(
                    ui,
                    &outcome.matched_rule_type,
                    palette.accent_cyan,
                    tint_fill(palette.accent_cyan, 0.15),
                );
                if !outcome.matched_rule_payload.is_empty() {
                    ui.label(
                        RichText::new(&outcome.matched_rule_payload)
                            .size(12.0)
                            .monospace()
                            .color(palette.text_primary),
                    );
                }
            });

            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "DNS 解析:"
                    } else {
                        "DNS Answers:"
                    })
                    .size(12.0)
                    .strong()
                    .color(palette.text_secondary),
                );

                if !outcome.dns_answers.is_empty() {
                    for ans in &outcome.dns_answers {
                        let rtype = match ans.record_type {
                            1 => "A".to_string(),
                            5 => "CNAME".to_string(),
                            28 => "AAAA".to_string(),
                            65 => "HTTPS".to_string(),
                            n => format!("TYPE{n}"),
                        };
                        let chip_txt = format!("{rtype}: {} (TTL {}s)", ans.data, ans.ttl);
                        if ui
                            .button(
                                RichText::new(chip_txt)
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.text_primary),
                            )
                            .on_hover_text(if i18n.is_zh() {
                                "点击复制解析记录"
                            } else {
                                "Click to copy record"
                            })
                            .clicked()
                        {
                            ui.ctx().copy_text(ans.data.clone());
                            let _ = win_ctrl.copy_to_clipboard(&ans.data);
                        }
                    }
                } else if !outcome.resolved_ips.is_empty() {
                    for ip in &outcome.resolved_ips {
                        if ui
                            .button(
                                RichText::new(ip)
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.text_primary),
                            )
                            .clicked()
                        {
                            ui.ctx().copy_text(ip.clone());
                            let _ = win_ctrl.copy_to_clipboard(ip);
                        }
                    }
                } else if let Some(ref dns_err) = outcome.dns_error {
                    ui.label(RichText::new(dns_err).size(11.5).color(palette.warning));
                } else {
                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "纯 IP 目标或未触发 DNS 记录"
                        } else {
                            "Literal IP target / no DNS answers"
                        })
                        .size(11.5)
                        .color(palette.text_muted),
                    );
                }
            });
        });
}

fn render_ip_geo_panel(
    ui: &mut Ui,
    info: &IpGeoInfo,
    mask_exit_ip: &mut bool,
    palette: &ThemePalette,
    i18n: I18n,
    win_ctrl: &Arc<dyn WindowController>,
) {
    egui::Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal_wrapped(|ui| {
                let shown_ip = if *mask_exit_ip {
                    "••••••••••••"
                } else {
                    info.ip.as_str()
                };
                ui.label(
                    RichText::new(shown_ip)
                        .size(18.5)
                        .strong()
                        .monospace()
                        .color(palette.text_primary),
                );

                let mask_lbl = if *mask_exit_ip {
                    if i18n.is_zh() {
                        "👁 显示"
                    } else {
                        "👁 Reveal"
                    }
                } else if i18n.is_zh() {
                    "👁 打码"
                } else {
                    "👁 Mask"
                };
                if ui.button(RichText::new(mask_lbl).size(11.5)).clicked() {
                    *mask_exit_ip = !*mask_exit_ip;
                }

                let copy_lbl = if i18n.is_zh() {
                    "📋 复制 IP"
                } else {
                    "📋 Copy IP"
                };
                if ui.button(RichText::new(copy_lbl).size(11.5)).clicked() {
                    ui.ctx().copy_text(info.ip.clone());
                    let _ = win_ctrl.copy_to_clipboard(&info.ip);
                }

                let is_flagged = info.is_proxy.unwrap_or(false) || info.is_vpn.unwrap_or(false);
                if is_flagged {
                    let txt = if i18n.is_zh() {
                        "⚠ 检测到 Proxy / VPN 机房特征"
                    } else {
                        "⚠ Proxy / VPN Detected"
                    };
                    pill_badge(ui, txt, palette.warning, tint_fill(palette.warning, 0.18));
                } else {
                    let txt = if i18n.is_zh() {
                        "✓ 纯净住宅 / 常规 IP"
                    } else {
                        "✓ Clean Residential / Standard IP"
                    };
                    pill_badge(ui, txt, palette.success, tint_fill(palette.success, 0.18));
                }
            });

            ui.add_space(10.0);

            let location = {
                let mut parts = Vec::new();
                if let Some(ref c) = info.country {
                    if !c.trim().is_empty() {
                        if let Some(ref cc) = info.country_code {
                            parts.push(format!("{c} ({cc})"));
                        } else {
                            parts.push(c.clone());
                        }
                    }
                }
                if let Some(ref r) = info.region {
                    if !r.trim().is_empty() {
                        parts.push(r.clone());
                    }
                }
                if let Some(ref city) = info.city {
                    if !city.trim().is_empty() {
                        parts.push(city.clone());
                    }
                }
                if parts.is_empty() {
                    "-".to_string()
                } else {
                    parts.join(" · ")
                }
            };

            let tz_coord = {
                let tz = info.timezone.as_deref().unwrap_or("-");
                match (info.latitude, info.longitude) {
                    (Some(lat), Some(lon)) => format!("{tz} ({lat:.2}, {lon:.2})"),
                    _ => tz.to_string(),
                }
            };

            let asn_isp = {
                let mut parts = Vec::new();
                if let Some(asn) = info.asn {
                    parts.push(format!("AS{asn}"));
                }
                if let Some(ref isp) = info.isp {
                    if !isp.trim().is_empty() {
                        parts.push(isp.clone());
                    }
                }
                if let Some(ref org) = info.org {
                    if !org.trim().is_empty() && info.isp.as_deref() != Some(org.as_str()) {
                        parts.push(org.clone());
                    }
                }
                if parts.is_empty() {
                    "-".to_string()
                } else {
                    parts.join(" · ")
                }
            };

            let avail = ui.available_width();
            let cols = if avail >= 640.0 { 3usize } else { 1usize };
            let gap = 10.0;
            let tile_w = ((avail - gap * (cols.saturating_sub(1) as f32)) / (cols as f32)).floor();

            let fields = [
                (
                    if i18n.is_zh() {
                        "国家 / 地区 / 城市"
                    } else {
                        "Location"
                    },
                    location,
                ),
                (
                    if i18n.is_zh() {
                        "时区与经纬度"
                    } else {
                        "Timezone & Coords"
                    },
                    tz_coord,
                ),
                (
                    if i18n.is_zh() {
                        "ASN / 运营商组织"
                    } else {
                        "ASN / ISP / Org"
                    },
                    asn_isp,
                ),
            ];

            for chunk in fields.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (k, v) in chunk {
                        ui.allocate_ui_with_layout(
                            vec2(tile_w, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                egui::Frame::new()
                                    .fill(palette.bg_card)
                                    .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(10, 8))
                                    .show(ui, |ui| {
                                        let inner_w = (tile_w - 22.0).max(120.0);
                                        ui.set_min_width(inner_w);
                                        ui.set_max_width(inner_w);
                                        ui.label(
                                            RichText::new(*k).size(11.0).color(palette.text_muted),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(v)
                                                    .size(12.5)
                                                    .strong()
                                                    .color(palette.text_primary),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(v);
                                    });
                            },
                        );
                    }
                });
            }
        });
}

fn lookup_target_latency(snap: &UiSnapshot, target: &NetworkLatencyTarget) -> Option<Option<u32>> {
    snap.network_probe
        .latency_results
        .get(&target.url)
        .or_else(|| snap.network_probe.latency_results.get(&target.name))
        .copied()
}

fn latency_bar_color(delay_ms: Option<u32>, palette: &ThemePalette) -> Color32 {
    match delay_ms {
        Some(ms) if ms > 0 && ms < 100 => palette.success,
        Some(ms) if ms < 300 => palette.warning,
        _ => palette.danger,
    }
}

fn derive_site_label(url: &str) -> String {
    let stripped = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = stripped.split('/').next().unwrap_or("Custom Site");
    if host.is_empty() {
        "Custom Site".to_string()
    } else {
        host.to_string()
    }
}

fn build_topology_tree(conns: &[ConnectionItem]) -> BTreeMap<String, TopGroupAgg> {
    let mut tree: BTreeMap<String, TopGroupAgg> = BTreeMap::new();

    for conn in conns {
        let (top_group, exit_node) = match conn.chains.as_slice() {
            [] => ("DIRECT", "DIRECT"),
            [single] => (single.as_str(), single.as_str()),
            many => (
                many.last().map_or("PROXY", String::as_str),
                many.first().map_or("DIRECT", String::as_str),
            ),
        };

        let bytes = conn.download.saturating_add(conn.upload);
        let speed = conn.download_speed.saturating_add(conn.upload_speed);
        let rule_label = if conn.rule.is_empty() {
            "MATCH".to_string()
        } else if conn.rule_payload.is_empty() {
            conn.rule.clone()
        } else {
            format!("{}({})", conn.rule, conn.rule_payload)
        };
        let host = conn.metadata.display_target();

        let g_entry = tree
            .entry(top_group.to_string())
            .or_insert_with(|| TopGroupAgg {
                conn_count: 0,
                total_bytes: 0,
                total_speed: 0,
                exits: BTreeMap::new(),
            });
        g_entry.conn_count += 1;
        g_entry.total_bytes = g_entry.total_bytes.saturating_add(bytes);
        g_entry.total_speed = g_entry.total_speed.saturating_add(speed);

        let e_entry = g_entry
            .exits
            .entry(exit_node.to_string())
            .or_insert_with(|| ExitNodeAgg {
                conn_count: 0,
                total_bytes: 0,
                total_speed: 0,
                rules: BTreeMap::new(),
            });
        e_entry.conn_count += 1;
        e_entry.total_bytes = e_entry.total_bytes.saturating_add(bytes);
        e_entry.total_speed = e_entry.total_speed.saturating_add(speed);

        let r_entry = e_entry
            .rules
            .entry(rule_label)
            .or_insert_with(|| RuleLeafAgg {
                conn_count: 0,
                total_bytes: 0,
                total_speed: 0,
                sample_hosts: Vec::new(),
            });
        r_entry.conn_count += 1;
        r_entry.total_bytes = r_entry.total_bytes.saturating_add(bytes);
        r_entry.total_speed = r_entry.total_speed.saturating_add(speed);
        if !host.is_empty()
            && r_entry.sample_hosts.len() < 3
            && !r_entry.sample_hosts.iter().any(|h| h == &host)
        {
            r_entry.sample_hosts.push(host);
        }
    }

    tree
}
