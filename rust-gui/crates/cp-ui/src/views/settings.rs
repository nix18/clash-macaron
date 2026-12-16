use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{accent_button, pill_badge, stat_metric_tile, tinted_button, toggle_switch};
use cp_types::{
    format_bytes, AppLanguage, CoreCommand, CoreVariant, SmartCoreStrategy, ThemeMode, UiSnapshot,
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
    last_ext_ports: (u16, u16, u16, bool),
    pub mixed_port: u16,
    pub socks_port: u16,
    pub http_port: u16,
    pub allow_lan: bool,
    last_ext_bench: (String, u32, usize),
    pub delay_test_url: String,
    pub delay_test_timeout: u32,
    pub delay_test_concurrency: usize,
}

impl Default for SettingsViewState {
    fn default() -> Self {
        Self {
            initialized: false,
            last_ext_ports: (7890, 0, 0, false),
            mixed_port: 7890,
            socks_port: 0,
            http_port: 0,
            allow_lan: false,
            last_ext_bench: (String::new(), 5000, 16),
            delay_test_url: "https://www.gstatic.com/generate_204".to_string(),
            delay_test_timeout: 5000,
            delay_test_concurrency: 16,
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

                // 2. Network Interception & Listening Ports Card
                self.render_network_ports_card(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 3. Core Binary Variant & Smart Core AI Routing Card
                self.render_core_smart_card(ui, snap, snapshot_lock, palette, i18n, cmd_tx);

                ui.add_space(12.0);

                // 4. Appearance, Benchmark & Memory Optimization Card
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
                        "v2.0.5.1".to_string()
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

                ui.horizontal_wrapped(|ui| {
                    let gui_mem = if snap.metrics.gui_rss_bytes > 0 {
                        format_bytes(snap.metrics.gui_rss_bytes)
                    } else {
                        "~18.0 MB".to_string()
                    };
                    stat_metric_tile(
                        ui,
                        i18n.tr(TextKey::GuiMemoryLabel),
                        &gui_mem,
                        Some("vs Electron ~280 MB"),
                        palette.success,
                        palette,
                        155.0,
                    );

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
                        175.0,
                    );
                });

                ui.add_space(10.0);

                // Visual RAM footprint comparison bar (Rust Native vs Electron baseline 280 MB)
                let baseline_bytes = 280.0 * 1024.0 * 1024.0_f32;
                let actual_gui = if snap.metrics.gui_rss_bytes > 0 {
                    snap.metrics.gui_rss_bytes as f32
                } else {
                    18.0 * 1024.0 * 1024.0
                };
                let ratio = (actual_gui / baseline_bytes).clamp(0.03, 1.0);
                let (bar_rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
                ui.painter()
                    .rect_filled(bar_rect, CornerRadius::same(4), palette.bg_input);
                let mut rust_rect = bar_rect;
                rust_rect.set_width(bar_rect.width() * ratio);
                ui.painter()
                    .rect_filled(rust_rect, CornerRadius::same(4), palette.success);

                ui.add_space(8.0);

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

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if tinted_button(ui, i18n.tr(TextKey::OpenDataDir), palette.accent, palette)
                            .clicked()
                        {
                            let _ = cmd_tx.send(CoreCommand::OpenDataDir);
                        }
                    });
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

fn dispatch_updated_prefs(
    snap: &UiSnapshot,
    snapshot_lock: &Arc<RwLock<UiSnapshot>>,
    cmd_tx: &UnboundedSender<CoreCommand>,
    mutate: impl FnOnce(&mut cp_types::AppConfig),
) {
    let mut next_cfg = snap.app_config.clone();
    mutate(&mut next_cfg);

    // Optimistic UI update so theme, language, and pill respond instantaneously on the very next frame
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
