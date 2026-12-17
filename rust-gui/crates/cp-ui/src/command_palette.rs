use crate::fuzzy::fuzzy_score;
use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{is_group_visible_for_mode, is_manual_selectable_group};
use cp_types::{
    AppConfig, CoreCommand, FindProcessMode, NavPage, OutboundMode, ShellEnvKind, UiSnapshot,
};
use egui::{
    Align, Color32, Context, CornerRadius, FontFamily, FontId, Id, Key, Layout, Margin, Order,
    RichText, ScrollArea, Sense, Stroke, TextEdit, Ui,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    SetOutboundMode(OutboundMode),
    ToggleSystemProxy(bool),
    ToggleTun(bool),
    ToggleFloatingPill(bool),
    ToggleLightweightTrayMode(bool),
    QuitWithoutCore,
    AutoSelectBestInAllGroups,
    RestartCore,
    UpdateAllProfiles,
    UpdateAllProviders,
    UpdateGeoData,
    EnableFullProcessLookup,
    FlushSmartCache,
    CopyShellProxyEnv {
        shell: ShellEnvKind,
        host: String,
        mixed_port: u16,
    },
    Navigate(NavPage),
    SelectProxy {
        group: String,
        proxy: String,
    },
}

#[derive(Debug, Clone)]
pub struct PaletteEntry {
    pub is_command: bool,
    pub title: String,
    pub subtitle: String,
    pub badge: Option<String>,
    pub delay_ms: Option<u32>,
    pub alive: bool,
    pub is_active: bool,
    pub search_blob: String,
    pub score: i32,
    pub action: PaletteAction,
}

pub enum PaletteOutcome {
    None,
    DispatchCommand(Box<CoreCommand>),
    DispatchBatch(Vec<CoreCommand>),
    Navigate(NavPage),
    CopiedText(String),
}

struct RawCommandSpec {
    title: String,
    subtitle: String,
    badge: Option<String>,
    is_active: bool,
    keywords: &'static str,
    action: PaletteAction,
}

impl RawCommandSpec {
    fn new(
        title: String,
        subtitle: String,
        badge: Option<&str>,
        is_active: bool,
        keywords: &'static str,
        action: PaletteAction,
    ) -> Self {
        Self {
            title,
            subtitle,
            badge: badge.map(str::to_string),
            is_active,
            keywords,
            action,
        }
    }
}

/// Builds and ranks all matching Command Palette entries for the given snapshot and query.
/// Prefixing `query` with `>` filters exclusively to command actions.
pub fn build_palette_entries(snap: &UiSnapshot, raw_query: &str, i18n: I18n) -> Vec<PaletteEntry> {
    let trimmed = raw_query.trim();
    let command_only = trimmed.starts_with('>');
    let effective_query = if command_only {
        trimmed.trim_start_matches('>').trim()
    } else {
        trimmed
    };

    let mut entries = Vec::new();
    let mode = snap.mihomo_config.mode;
    let sys_on = snap.app_config.sys_proxy.enable;
    let tun_on = snap.mihomo_config.tun.enable;
    let pill_on = snap.app_config.show_floating_window;
    let light_close_on = snap.app_config.release_window_on_close;
    let host = snap.app_config.sys_proxy.resolved_host().to_string();
    let port = snap.mihomo_config.mixed_port.max(7890);

    let mut raw_commands: Vec<RawCommandSpec> = vec![
        RawCommandSpec::new(
            if i18n.is_zh() {
                "切换为 规则模式 (Rule)".to_string()
            } else {
                "Switch to Rule Mode".to_string()
            },
            "Outbound Routing".to_string(),
            Some("MODE"),
            mode == OutboundMode::Rule,
            "mode rule 规则 出站 分流",
            PaletteAction::SetOutboundMode(OutboundMode::Rule),
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "切换为 全局模式 (Global)".to_string()
            } else {
                "Switch to Global Mode".to_string()
            },
            "Outbound Routing".to_string(),
            Some("MODE"),
            mode == OutboundMode::Global,
            "mode global 全局 出站",
            PaletteAction::SetOutboundMode(OutboundMode::Global),
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "切换为 直连模式 (Direct)".to_string()
            } else {
                "Switch to Direct Mode".to_string()
            },
            "Outbound Routing".to_string(),
            Some("MODE"),
            mode == OutboundMode::Direct,
            "mode direct 直连 出站",
            PaletteAction::SetOutboundMode(OutboundMode::Direct),
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                format!(
                    "{}系统代理 (System Proxy)",
                    if sys_on { "关闭" } else { "开启" }
                )
            } else {
                format!("{} System Proxy", if sys_on { "Disable" } else { "Enable" })
            },
            format!("{host}:{port}"),
            Some(if sys_on { "ON" } else { "OFF" }),
            sys_on,
            "sysproxy system proxy 系统代理 开关",
            PaletteAction::ToggleSystemProxy(!sys_on),
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                format!("{} TUN 虚拟网卡模式", if tun_on { "关闭" } else { "开启" })
            } else {
                format!(
                    "{} TUN Virtual NIC",
                    if tun_on { "Disable" } else { "Enable" }
                )
            },
            "Mihomo TUN Stack".to_string(),
            Some(if tun_on { "ON" } else { "OFF" }),
            tun_on,
            "tun virtual nic 虚拟网卡 增强模式",
            PaletteAction::ToggleTun(!tun_on),
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "⚡ 一键优选全部策略组最低延迟节点".to_string()
            } else {
                "⚡ Auto-Select Lowest Latency Node in Groups".to_string()
            },
            "Latency Optimizer".to_string(),
            Some("FAST"),
            false,
            "best fastest auto select latency 一键优选 最低延迟 测速",
            PaletteAction::AutoSelectBestInAllGroups,
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                format!("{}迷你流量悬浮胶囊", if pill_on { "隐藏" } else { "显示" })
            } else {
                format!(
                    "{} Mini Floating Traffic Pill",
                    if pill_on { "Hide" } else { "Show" }
                )
            },
            "170x52 Topmost Capsule".to_string(),
            Some("HUD"),
            pill_on,
            "floating pill window 悬浮窗 迷你流量胶囊",
            PaletteAction::ToggleFloatingPill(!pill_on),
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "进入轻量模式（退出界面并保留后台内核运行）".to_string()
            } else {
                "Enter Lightweight Mode (Quit GUI & Keep Core Running)".to_string()
            },
            "Zero-GUI Background Proxy".to_string(),
            Some("LITE"),
            false,
            "lightweight mode quit without core 轻量模式 仅保留内核 极省内存",
            PaletteAction::QuitWithoutCore,
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                format!(
                    "{}关闭窗口极省内存休眠模式",
                    if light_close_on { "关闭" } else { "开启" }
                )
            } else {
                format!(
                    "{} Tray Working-Set Trim Mode",
                    if light_close_on { "Disable" } else { "Enable" }
                )
            },
            "Trim Working Set on Close-to-Tray".to_string(),
            Some(if light_close_on { "ON" } else { "OFF" }),
            light_close_on,
            "lightweight memory trim tray 极省内存 休眠 释放内存",
            PaletteAction::ToggleLightweightTrayMode(!light_close_on),
        ),
        RawCommandSpec::new(
            i18n.tr(TextKey::TrayReloadCore).to_string(),
            snap.app_config.core.executable_stem().to_string(),
            Some("CORE"),
            false,
            "reload restart core mihomo 重载 重启 内核",
            PaletteAction::RestartCore,
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "刷新并更新全部远程订阅".to_string()
            } else {
                "Refresh & Update All Subscriptions".to_string()
            },
            format!("{} profiles", snap.profiles.items.len()),
            Some("SUB"),
            false,
            "update refresh subscription profiles 更新 刷新 订阅",
            PaletteAction::UpdateAllProfiles,
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "热更新 GeoIP / GeoSite 数据库".to_string()
            } else {
                "Hot-Update GeoIP / GeoSite Databases".to_string()
            },
            "Mihomo GeoData Updater".to_string(),
            Some("GEO"),
            false,
            "update geo geodata geoip geosite 更新 数据库",
            PaletteAction::UpdateGeoData,
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "更新全部外部代理集合与规则集合 (Providers)".to_string()
            } else {
                "Update All Proxy & Rule Providers".to_string()
            },
            format!(
                "{} proxy / {} rule providers",
                snap.proxy_providers.len(),
                snap.rule_providers.len()
            ),
            Some("PROV"),
            false,
            "update providers proxy rule 更新 代理集合 规则集合 外部资源",
            PaletteAction::UpdateAllProviders,
        ),
        RawCommandSpec::new(
            if i18n.is_zh() {
                "开启全量连接进程名识别 (find-process-mode: always)".to_string()
            } else {
                "Enable Full Process Identification (find-process-mode: always)".to_string()
            },
            "Mihomo Process Lookup".to_string(),
            Some("PROC"),
            snap.mihomo_config.find_process_mode == FindProcessMode::Always,
            "process lookup find-process-mode 进程识别 开启",
            PaletteAction::EnableFullProcessLookup,
        ),
        RawCommandSpec::new(
            i18n.tr(TextKey::FlushSmartCache).to_string(),
            "Smart Core LightGBM".to_string(),
            Some("SMART"),
            false,
            "flush clear smart cache 清空 缓存 权重",
            PaletteAction::FlushSmartCache,
        ),
    ];

    // All 5 terminal proxy environment snippet exporters (`ShellEnvKind::ALL`)
    for shell in ShellEnvKind::ALL {
        let snippet = shell.format_env_snippet(&host, port);
        let first_line = snippet.lines().next().unwrap_or("").to_string();
        let title = if i18n.is_zh() {
            format!("复制 {} 终端代理环境变量", shell.display_name())
        } else {
            format!("Copy {} Terminal Proxy Env", shell.display_name())
        };
        let keywords = match shell {
            ShellEnvKind::PowerShell => {
                "copy powershell pwsh terminal env proxy 复制 终端 环境变量"
            }
            ShellEnvKind::Cmd => "copy cmd bat windows terminal env proxy 复制 终端 环境变量",
            ShellEnvKind::Bash => "copy bash zsh sh terminal env proxy 复制 终端 环境变量",
            ShellEnvKind::Fish => "copy fish shell terminal env proxy 复制 终端 环境变量",
            ShellEnvKind::Nushell => "copy nushell nu terminal env proxy 复制 终端 环境变量",
        };
        raw_commands.push(RawCommandSpec::new(
            title,
            first_line,
            Some(shell.as_key()),
            false,
            keywords,
            PaletteAction::CopyShellProxyEnv {
                shell,
                host: host.clone(),
                mixed_port: port,
            },
        ));
    }

    // All 8 primary pages navigation
    let nav_specs: &[(NavPage, Option<&str>, &'static str)] = &[
        (
            NavPage::Proxies,
            None,
            "goto proxies page 跳转 代理节点",
        ),
        (
            NavPage::Profiles,
            None,
            "goto profiles subscriptions 跳转 订阅配置",
        ),
        (
            NavPage::Overrides,
            Some("Overrides / Providers / GeoData"),
            "goto overrides providers geodata 跳转 覆写与资源 外部集合",
        ),
        (
            NavPage::Connections,
            None,
            "goto connections 跳转 活跃连接 已关闭连接",
        ),
        (
            NavPage::Rules,
            None,
            "goto rules 跳转 分流规则",
        ),
        (
            NavPage::Network,
            Some(if i18n.is_zh() {
                "路由预览 / 连通性测速 / 出口 IP 检测 / 实时拓扑"
            } else {
                "Route Preview / Connectivity / Exit IP / Live Topology"
            }),
            "goto network route preview dns latency exit ip topology 跳转 网络与测试 路由预览 连通性测速 IP检测 拓扑",
        ),
        (
            NavPage::TrafficLogs,
            None,
            "goto traffic logs 跳转 流量 日志",
        ),
        (
            NavPage::Settings,
            None,
            "goto settings hud tun dns pac 跳转 设置 性能",
        ),
    ];

    for &(page, custom_sub, kw) in nav_specs {
        let title = if page == NavPage::Network && i18n.is_zh() {
            "→ 网络与测试（路由预览 / 连通性测速 / IP 检测）".to_string()
        } else {
            format!("→ {}", i18n.nav_label(page))
        };
        raw_commands.push(RawCommandSpec::new(
            title,
            custom_sub.unwrap_or("Navigation").to_string(),
            Some("NAV"),
            false,
            kw,
            PaletteAction::Navigate(page),
        ));
    }

    for spec in raw_commands {
        let blob = format!("{} {} {}", spec.title, spec.subtitle, spec.keywords);
        if let Some(score) = fuzzy_score(effective_query, &blob) {
            let boosted = if command_only || effective_query.is_empty() {
                score + 120
            } else {
                score
            };
            entries.push(PaletteEntry {
                is_command: true,
                title: spec.title,
                subtitle: spec.subtitle,
                badge: spec.badge.map(|b| b.to_ascii_uppercase()),
                delay_ms: None,
                alive: true,
                is_active: spec.is_active,
                search_blob: blob,
                score: boosted,
                action: spec.action,
            });
        }
    }

    if !command_only {
        for group in snap.groups.iter() {
            if !is_group_visible_for_mode(group, mode) {
                continue;
            }
            if !is_manual_selectable_group(&group.group_type) {
                continue;
            }
            for node in &group.all {
                if snap.app_config.hide_unavailable_proxies && !node.alive {
                    continue;
                }
                let candidate = format!("{} {}", node.name, group.name);
                if let Some(mut score) = fuzzy_score(effective_query, &candidate) {
                    if !effective_query.is_empty() {
                        if let Some(node_only_score) = fuzzy_score(effective_query, &node.name) {
                            score = score.max(node_only_score + 160);
                        }
                    }
                    if let Some(ms) = node.delay_ms {
                        if node.alive && ms > 0 && ms < 150 {
                            score += 25;
                        }
                    }
                    let is_active = group.now == node.name;
                    entries.push(PaletteEntry {
                        is_command: false,
                        title: node.name.clone(),
                        subtitle: format!("{} · {}", group.name, node.proxy_type),
                        badge: Some(node.proxy_type.to_uppercase()),
                        delay_ms: node.delay_ms,
                        alive: node.alive,
                        is_active,
                        search_blob: candidate,
                        score,
                        action: PaletteAction::SelectProxy {
                            group: group.name.clone(),
                            proxy: node.name.clone(),
                        },
                    });
                }
            }
        }
    }

    if !effective_query.is_empty() {
        entries.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.is_command.cmp(&a.is_command).reverse())
                .then_with(|| a.title.cmp(&b.title))
        });
    }
    entries.truncate(90);
    entries
}

pub fn powershell_proxy_env_snippet(port: u16) -> String {
    format!(
        "$env:HTTP_PROXY=\"http://127.0.0.1:{port}\"; $env:HTTPS_PROXY=\"http://127.0.0.1:{port}\"; $env:ALL_PROXY=\"socks5://127.0.0.1:{port}\""
    )
}

pub fn bash_proxy_env_snippet(port: u16) -> String {
    format!(
        "export http_proxy=\"http://127.0.0.1:{port}\" https_proxy=\"http://127.0.0.1:{port}\" all_proxy=\"socks5://127.0.0.1:{port}\""
    )
}

fn build_update_prefs_cmd(
    cfg: &AppConfig,
    show_floating_window: bool,
    release_window_on_close: bool,
) -> CoreCommand {
    CoreCommand::UpdateAppPreferences {
        theme: cfg.app_theme,
        language: cfg.language,
        show_floating_window,
        release_window_on_close,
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

#[derive(Debug, Default)]
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected_idx: usize,
    just_opened: bool,
}

impl CommandPaletteState {
    pub fn open_fresh(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected_idx = 0;
        self.just_opened = true;
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.open = false;
        } else {
            self.open_fresh();
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.just_opened = false;
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
    ) -> PaletteOutcome {
        if !self.open {
            return PaletteOutcome::None;
        }

        let mut outcome = PaletteOutcome::None;
        let entries = build_palette_entries(snap, &self.query, i18n);
        if self.selected_idx >= entries.len() {
            self.selected_idx = entries.len().saturating_sub(1);
        }

        let mut close_requested = false;
        let mut execute_selected = false;
        let mut nav_delta: i32 = 0;

        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, Key::Escape) {
                close_requested = true;
            }
            if input.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                nav_delta += 1;
            }
            if input.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                nav_delta -= 1;
            }
            if input.consume_key(egui::Modifiers::NONE, Key::Enter) {
                execute_selected = true;
            }
        });

        if !entries.is_empty() && nav_delta != 0 {
            let len = entries.len() as i32;
            let next = (self.selected_idx as i32 + nav_delta).rem_euclid(len);
            self.selected_idx = next as usize;
        }

        let screen_rect = ctx.screen_rect();
        egui::Area::new(Id::new("cp_cmd_palette_backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(135));
                if resp.clicked() {
                    close_requested = true;
                }
            });

        let modal_width = (screen_rect.width() - 48.0).clamp(380.0, 620.0);
        let modal_pos = egui::pos2(
            screen_rect.center().x - modal_width * 0.5,
            (screen_rect.height() * 0.14).max(36.0),
        );

        let mut clicked_entry_idx: Option<usize> = None;

        egui::Area::new(Id::new("cp_cmd_palette_modal"))
            .order(Order::Tooltip)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_width - 32.0);

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("⌘").size(17.0).strong().color(palette.accent));
                        let prev_q = self.query.clone();
                        let edit = TextEdit::singleline(&mut self.query)
                            .hint_text(i18n.tr(TextKey::PaletteInputPlaceholder))
                            .desired_width(modal_width - 115.0)
                            .frame(false)
                            .font(FontId::new(14.5, FontFamily::Proportional));
                        let resp = ui.add(edit);
                        if self.just_opened {
                            resp.request_focus();
                            self.just_opened = false;
                        }
                        if self.query != prev_q {
                            self.selected_idx = 0;
                        }

                        egui::Frame::new()
                            .fill(palette.bg_panel)
                            .stroke(Stroke::new(1.0_f32, palette.border))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(RichText::new("ESC").size(10.5).color(palette.text_muted));
                            });
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);

                    if entries.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(18.0);
                            ui.label(
                                RichText::new(i18n.tr(TextKey::PaletteEmptyResult))
                                    .color(palette.text_muted),
                            );
                            ui.add_space(18.0);
                        });
                        return;
                    }

                    ScrollArea::vertical()
                        .id_salt("cp_palette_results_scroll")
                        .max_height(360.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (idx, item) in entries.iter().enumerate() {
                                let is_selected = idx == self.selected_idx;
                                let row_resp = render_palette_row(
                                    ui,
                                    idx,
                                    palette,
                                    i18n,
                                    item,
                                    is_selected,
                                    nav_delta != 0,
                                );
                                if row_resp.hovered() && ui.input(|i| i.pointer.is_moving()) {
                                    self.selected_idx = idx;
                                }
                                if row_resp.clicked() {
                                    clicked_entry_idx = Some(idx);
                                }
                            }
                        });
                });
            });

        let chosen_idx = if let Some(idx) = clicked_entry_idx {
            Some(idx)
        } else if execute_selected && !entries.is_empty() {
            Some(self.selected_idx)
        } else {
            None
        };

        if let Some(idx) = chosen_idx {
            if let Some(chosen) = entries.get(idx) {
                outcome = execute_palette_action(ctx, &chosen.action, snap);
                close_requested = true;
            }
        }

        if close_requested {
            self.close();
        }

        outcome
    }
}

fn render_palette_row(
    ui: &mut Ui,
    idx: usize,
    palette: &ThemePalette,
    i18n: I18n,
    item: &PaletteEntry,
    is_selected: bool,
    scroll_on_select: bool,
) -> egui::Response {
    let fill = if is_selected {
        tint_fill(palette.accent, if palette.is_dark { 0.24 } else { 0.14 })
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if is_selected {
        Stroke::new(1.0_f32, palette.accent)
    } else {
        Stroke::NONE
    };

    let inner = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let icon_str = if item.is_command { "⚡" } else { "🌐" };
                ui.label(RichText::new(icon_str).size(13.5).color(if item.is_active {
                    palette.success
                } else {
                    palette.accent
                }));

                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&item.title)
                                .size(13.5)
                                .strong()
                                .color(palette.text_primary),
                        );
                        if item.is_active {
                            ui.label(RichText::new("●").size(10.0).color(palette.success));
                        }
                    });
                    ui.label(
                        RichText::new(&item.subtitle)
                            .size(11.0)
                            .color(palette.text_secondary),
                    );
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !item.is_command {
                        let (fg, bg) = palette.delay_badge_colors(item.alive, item.delay_ms);
                        let delay_label = match (item.alive, item.delay_ms) {
                            (false, _) => i18n.tr(TextKey::TimeoutOrOffline).to_string(),
                            (true, Some(ms)) if ms > 0 => format!("{ms} ms"),
                            _ => "--".to_string(),
                        };
                        egui::Frame::new()
                            .fill(bg)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(delay_label).size(11.0).monospace().color(fg),
                                );
                            });
                    }

                    if let Some(ref badge) = item.badge {
                        egui::Frame::new()
                            .fill(palette.bg_panel)
                            .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(badge)
                                        .size(10.5)
                                        .monospace()
                                        .color(palette.text_secondary),
                                );
                            });
                    }
                });
            });
        });

    let resp = ui.interact(
        inner.response.rect,
        ui.make_persistent_id(("palette_row", idx, &item.search_blob)),
        Sense::click(),
    );
    if is_selected && scroll_on_select {
        resp.scroll_to_me(Some(Align::Center));
    }
    resp
}

fn execute_palette_action(
    ctx: &Context,
    action: &PaletteAction,
    snap: &UiSnapshot,
) -> PaletteOutcome {
    match action {
        PaletteAction::SetOutboundMode(m) => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::SetOutboundMode(*m)))
        }
        PaletteAction::ToggleSystemProxy(on) => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::ToggleSystemProxy(*on)))
        }
        PaletteAction::ToggleTun(on) => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::ToggleTun(*on)))
        }
        PaletteAction::ToggleFloatingPill(on) => {
            PaletteOutcome::DispatchCommand(Box::new(build_update_prefs_cmd(
                &snap.app_config,
                *on,
                snap.app_config.release_window_on_close,
            )))
        }
        PaletteAction::ToggleLightweightTrayMode(on) => PaletteOutcome::DispatchCommand(Box::new(
            build_update_prefs_cmd(&snap.app_config, snap.app_config.show_floating_window, *on),
        )),
        PaletteAction::QuitWithoutCore => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::QuitWithoutCore))
        }
        PaletteAction::AutoSelectBestInAllGroups => {
            let mode = snap.mihomo_config.mode;
            let cmds: Vec<CoreCommand> = snap
                .groups
                .iter()
                .filter(|group| {
                    is_group_visible_for_mode(group, mode)
                        && is_manual_selectable_group(&group.group_type)
                })
                .map(|group| CoreCommand::AutoSelectBestInGroup {
                    group: group.name.clone(),
                })
                .collect();
            PaletteOutcome::DispatchBatch(cmds)
        }
        PaletteAction::RestartCore => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::RestartCore))
        }
        PaletteAction::UpdateAllProfiles => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::UpdateAllProfiles))
        }
        PaletteAction::UpdateAllProviders => PaletteOutcome::DispatchBatch(vec![
            CoreCommand::UpdateAllProxyProviders,
            CoreCommand::UpdateAllRuleProviders,
        ]),
        PaletteAction::UpdateGeoData => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::UpdateGeoData))
        }
        PaletteAction::EnableFullProcessLookup => PaletteOutcome::DispatchCommand(Box::new(
            CoreCommand::SetFindProcessMode(FindProcessMode::Always),
        )),
        PaletteAction::FlushSmartCache => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::FlushSmartCache))
        }
        PaletteAction::CopyShellProxyEnv {
            shell,
            host,
            mixed_port,
        } => {
            let text = shell.format_env_snippet(host, *mixed_port);
            ctx.copy_text(text.clone());
            PaletteOutcome::CopiedText(text)
        }
        PaletteAction::Navigate(page) => PaletteOutcome::Navigate(*page),
        PaletteAction::SelectProxy { group, proxy } => {
            PaletteOutcome::DispatchCommand(Box::new(CoreCommand::SelectProxy {
                group: group.clone(),
                proxy: proxy.clone(),
            }))
        }
    }
}
