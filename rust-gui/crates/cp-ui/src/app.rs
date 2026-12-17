use crate::command_palette::{CommandPaletteState, PaletteOutcome};
use crate::floating_pill::{apply_pill_action, show_floating_pill};
use crate::i18n::{I18n, TextKey};
use crate::theme::{apply_theme, install_system_fonts, resolve_is_dark, tint_fill, ThemePalette};
use crate::tray::load_app_icon_rgba;
use crate::views::{
    connections::ConnectionsViewState, network::NetworkViewState, overrides::OverridesViewState,
    pill_badge, prefs_command_from_config, profiles::ProfilesViewState, proxies::ProxiesViewState,
    rules::RulesViewState, settings::SettingsViewState, toggle_switch,
    traffic_logs::TrafficLogsViewState,
};
use cp_types::{
    format_speed, AppLanguage, CoreCommand, NavPage, ThemeMode, ToastLevel, ToastMessage,
    UiSnapshot, WindowController,
};
use egui::{
    pos2, vec2, Align, Align2, ColorImage, CornerRadius, FontId, Frame, Id, Key, Layout, Margin,
    Modifiers, Order, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions, Ui,
    ViewportCommand,
};
use parking_lot::RwLock;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::UnboundedSender;

struct LocalUiToast {
    text: String,
    expires_unix_ms: u64,
}

/// Pure-Rust native GPU desktop GUI for Clash Party (`egui` / `eframe` 0.31).
pub struct ClashPartyNativeApp {
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    data_dir: PathBuf,
    current_page: NavPage,
    palette: ThemePalette,
    applied_theme_key: Option<(ThemeMode, bool)>,
    brand_logo: Option<TextureHandle>,
    tray_available: bool,
    hidden_to_tray: bool,
    ui_hibernating: Arc<AtomicBool>,
    win_ctrl: Arc<dyn WindowController>,
    shutdown_dispatched: bool,
    command_palette: CommandPaletteState,
    proxies_view: ProxiesViewState,
    profiles_view: ProfilesViewState,
    overrides_view: OverridesViewState,
    connections_view: ConnectionsViewState,
    rules_view: RulesViewState,
    network_view: NetworkViewState,
    traffic_logs_view: TrafficLogsViewState,
    settings_view: SettingsViewState,
    dismissed_toast_ids: HashSet<u64>,
    local_toast: Option<LocalUiToast>,
}

impl ClashPartyNativeApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        tray_available: bool,
        initial_hidden: bool,
        ui_hibernating: Arc<AtomicBool>,
        win_ctrl: Arc<dyn WindowController>,
    ) -> Self {
        install_system_fonts(&cc.egui_ctx);

        let initial_theme_mode = snapshot.read().app_config.app_theme;
        let is_dark = resolve_is_dark(initial_theme_mode, cc.egui_ctx.system_theme());
        let palette = apply_theme(&cc.egui_ctx, initial_theme_mode);

        let brand_logo = load_app_icon_rgba().map(|(rgba, w, h)| {
            let color_img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            cc.egui_ctx
                .load_texture("cp_brand_logo", color_img, TextureOptions::LINEAR)
        });

        let effective_hidden = initial_hidden && tray_available;
        ui_hibernating.store(effective_hidden, Ordering::Release);

        Self {
            snapshot,
            cmd_tx,
            data_dir,
            current_page: NavPage::Proxies,
            palette,
            applied_theme_key: Some((initial_theme_mode, is_dark)),
            brand_logo,
            tray_available,
            hidden_to_tray: effective_hidden,
            ui_hibernating,
            win_ctrl,
            shutdown_dispatched: false,
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
        }
    }

    fn sync_theme_if_needed(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        let is_dark = resolve_is_dark(mode, ctx.system_theme());
        let key = (mode, is_dark);
        if self.applied_theme_key != Some(key) {
            self.palette = apply_theme(ctx, mode);
            self.applied_theme_key = Some(key);
        }
    }

    fn wake_main_window(&mut self) {
        // Restore OS window visibility & focus first, then clear wake request flags so
        // `WindowController::show_and_focus` setting `show_window_requested = true` is consumed once.
        self.win_ctrl.show_and_focus();
        {
            let mut w = self.snapshot.write();
            w.show_window_requested = false;
            w.open_command_palette_requested = false;
        }
        self.hidden_to_tray = false;
        self.ui_hibernating.store(false, Ordering::Release);
    }

    fn handle_window_lifecycle(&mut self, ctx: &egui::Context, snap: &mut UiSnapshot) -> bool {
        // 1. Check tray/IPC wakeup or command palette requests
        if snap.show_window_requested || snap.open_command_palette_requested {
            let open_palette = snap.open_command_palette_requested;
            snap.show_window_requested = false;
            snap.open_command_palette_requested = false;

            self.wake_main_window();
            if open_palette {
                self.command_palette.open_fresh();
            }
        }

        // 2. Check explicit quit request from tray / QuitWithoutCore / RestartApp
        if snap.quit_requested {
            if !self.shutdown_dispatched {
                self.shutdown_dispatched = true;
                let _ = self.cmd_tx.send(CoreCommand::Shutdown);
            }
            self.win_ctrl.request_close();
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return false;
        }

        // 3. Intercept OS window close button -> Close-to-tray zero-repaint hibernation
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested {
            if self.tray_available && !snap.app_config.disable_tray {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.hidden_to_tray = true;
                self.command_palette.close();
                self.win_ctrl
                    .hide_to_tray(snap.app_config.release_window_on_close);
                if cfg!(windows) || !snap.app_config.show_floating_window {
                    self.ui_hibernating.store(true, Ordering::Release);
                }
            } else if !self.shutdown_dispatched {
                self.shutdown_dispatched = true;
                let _ = self.cmd_tx.send(CoreCommand::Shutdown);
            }
        }

        true
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context) {
        let mut toggle_palette = false;
        let mut refresh_all = false;

        ctx.input_mut(|input| {
            if input.consume_key(Modifiers::COMMAND, Key::K)
                || input.consume_key(Modifiers::CTRL, Key::K)
            {
                toggle_palette = true;
            }
            if input.consume_key(Modifiers::NONE, Key::F5) {
                refresh_all = true;
            }
        });

        if toggle_palette {
            self.command_palette.toggle();
        }
        if refresh_all {
            let _ = self.cmd_tx.send(CoreCommand::RefreshAll);
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, snap: &UiSnapshot, i18n: I18n) {
        let palette = self.palette;
        let sidebar_w = snap.app_config.sider_width.clamp(190.0, 250.0);

        egui::SidePanel::left("cp_left_navigation_sidebar")
            .exact_width(sidebar_w)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(palette.bg_sidebar)
                    .inner_margin(Margin::symmetric(12, 12)),
            )
            .show(ctx, |ui| {
                // Brand header locked to fixed height 34.0 with vertical center alignment
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 34.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        if let Some(ref tex) = self.brand_logo {
                            let (logo_rect, _) =
                                ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                            ui.painter().image(
                                tex.id(),
                                logo_rect,
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                egui::Color32::WHITE,
                            );
                        } else {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_rect.center(), 11.0, palette.accent);
                        }

                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 32.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(
                                    RichText::new(i18n.tr(TextKey::AppTitle))
                                        .size(15.0)
                                        .strong()
                                        .color(palette.text_primary),
                                );
                                let ver = if snap.display_version.is_empty() {
                                    "Rust v2.0.5.2".to_string()
                                } else {
                                    format!(
                                        "Rust v{}",
                                        snap.display_version.trim_start_matches('v')
                                    )
                                };
                                ui.label(
                                    RichText::new(ver)
                                        .size(10.5)
                                        .monospace()
                                        .color(palette.accent_cyan),
                                );
                            },
                        );
                    },
                );

                ui.add_space(12.0);

                // 8 clear primary navigation pages
                let nav_items: &[(NavPage, &str, Option<usize>)] = &[
                    (NavPage::Proxies, "🌐", None),
                    (NavPage::Profiles, "📦", Some(snap.profiles.items.len())),
                    (NavPage::Overrides, "🧩", None),
                    (
                        NavPage::Connections,
                        "🔗",
                        Some(snap.connections.connections.len()),
                    ),
                    (NavPage::Rules, "🧭", None),
                    (NavPage::Network, "📡", None),
                    (NavPage::TrafficLogs, "📈", None),
                    (NavPage::Settings, "⚙", None),
                ];

                for &(page, icon, count_badge) in nav_items {
                    let active = self.current_page == page;
                    if render_sidebar_nav_button(
                        ui,
                        icon,
                        i18n.nav_label(page),
                        count_badge,
                        active,
                        &palette,
                    )
                    .clicked()
                    {
                        self.current_page = page;
                    }
                    ui.add_space(2.5);
                }

                // Bottom pinned telemetry & core status card
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    Frame::new()
                        .fill(palette.bg_panel)
                        .stroke(Stroke::new(1.0_f32, palette.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;

                                ui.horizontal(|ui| {
                                    let dot_col = if snap.core_running {
                                        palette.success
                                    } else {
                                        palette.danger
                                    };
                                    let (d_rect, _) =
                                        ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                                    ui.painter().circle_filled(d_rect.center(), 3.8, dot_col);
                                    let status_txt = if snap.core_running {
                                        format!(
                                            "{} :{}",
                                            i18n.tr(TextKey::CoreRunning),
                                            snap.mihomo_config.mixed_port
                                        )
                                    } else {
                                        i18n.tr(TextKey::CoreStopped).to_string()
                                    };
                                    ui.label(
                                        RichText::new(status_txt)
                                            .size(11.5)
                                            .strong()
                                            .color(palette.text_primary),
                                    )
                                    .on_hover_text(format!(
                                        "Data Dir: {}",
                                        self.data_dir.display()
                                    ));
                                });

                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "↓ {}",
                                            format_speed(snap.traffic_current.down)
                                        ))
                                        .size(11.5)
                                        .monospace()
                                        .color(palette.accent_cyan),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "↑ {}",
                                                format_speed(snap.traffic_current.up)
                                            ))
                                            .size(11.5)
                                            .monospace()
                                            .color(palette.success),
                                        );
                                    });
                                });
                            });
                        });
                });
            });
    }

    fn render_top_header(&mut self, ctx: &egui::Context, snap: &UiSnapshot, i18n: I18n) {
        let palette = self.palette;

        egui::TopBottomPanel::top("cp_top_status_header")
            .exact_height(52.0)
            .frame(
                Frame::new()
                    .fill(palette.bg_base)
                    .inner_margin(Margin::symmetric(16, 8)),
            )
            .show(ctx, |ui| {
                // Strictly lock every top-header widget to the exact horizontal center axis
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), ui.available_height()),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new(i18n.nav_label(self.current_page))
                                .size(16.5)
                                .strong()
                                .color(palette.text_primary),
                        );

                        ui.add_space(12.0);

                        // Raycast-style Ctrl+K Command Palette trigger capsule (exact 28.0px height)
                        let search_btn = egui::Button::new(
                            RichText::new(format!("🔍  {}", i18n.tr(TextKey::SearchCommandHint)))
                                .size(12.5)
                                .color(palette.text_secondary),
                        )
                        .fill(palette.bg_panel)
                        .stroke(Stroke::new(1.0_f32, palette.border))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(vec2(230.0, 28.0));

                        if ui.add(search_btn).clicked() {
                            self.command_palette.open_fresh();
                        }

                        // Right-aligned quick toggles & status pills
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            // Quick Language switch pill
                            let lang_tag = match snap.app_config.language {
                                AppLanguage::ZhCn => "EN",
                                AppLanguage::EnUs => "中",
                            };
                            if ui
                                .button(
                                    RichText::new(lang_tag)
                                        .size(11.5)
                                        .strong()
                                        .color(palette.text_secondary),
                                )
                                .clicked()
                            {
                                let mut cfg = snap.app_config.clone();
                                cfg.language = match cfg.language {
                                    AppLanguage::ZhCn => AppLanguage::EnUs,
                                    AppLanguage::EnUs => AppLanguage::ZhCn,
                                };
                                if let Some(mut w) = self.snapshot.try_write() {
                                    w.app_config.language = cfg.language;
                                }
                                let _ = self.cmd_tx.send(prefs_command_from_config(&cfg));
                            }

                            // Quick Theme cycle button
                            let theme_icon = match snap.app_config.app_theme {
                                ThemeMode::System => "◐",
                                ThemeMode::Dark => "🌙",
                                ThemeMode::Light => "☀",
                            };
                            if ui
                                .button(RichText::new(theme_icon).size(13.0))
                                .on_hover_text(i18n.theme_label(snap.app_config.app_theme))
                                .clicked()
                            {
                                let mut cfg = snap.app_config.clone();
                                cfg.app_theme = match cfg.app_theme {
                                    ThemeMode::System => ThemeMode::Dark,
                                    ThemeMode::Dark => ThemeMode::Light,
                                    ThemeMode::Light => ThemeMode::System,
                                };
                                if let Some(mut w) = self.snapshot.try_write() {
                                    w.app_config.app_theme = cfg.app_theme;
                                }
                                let _ = self.cmd_tx.send(prefs_command_from_config(&cfg));
                            }

                            ui.separator();

                            // Quick TUN toggle
                            let mut tun_on = snap.mihomo_config.tun.enable;
                            if toggle_switch(ui, &mut tun_on, &palette).changed() {
                                let _ = self.cmd_tx.send(CoreCommand::ToggleTun(tun_on));
                            }
                            ui.label(RichText::new("TUN").size(12.0).strong().color(if tun_on {
                                palette.success
                            } else {
                                palette.text_secondary
                            }));

                            ui.add_space(6.0);

                            // Quick System Proxy toggle
                            let mut sys_on = snap.app_config.sys_proxy.enable;
                            if toggle_switch(ui, &mut sys_on, &palette).changed() {
                                let _ = self.cmd_tx.send(CoreCommand::ToggleSystemProxy(sys_on));
                            }
                            ui.label(
                                RichText::new(i18n.tr(TextKey::SysProxy))
                                    .size(12.0)
                                    .strong()
                                    .color(if sys_on {
                                        palette.accent
                                    } else {
                                        palette.text_secondary
                                    }),
                            );

                            ui.add_space(6.0);

                            // Active Outbound Mode pill
                            let mode_col = palette.outbound_mode_color(snap.mihomo_config.mode);
                            pill_badge(
                                ui,
                                i18n.mode_label(snap.mihomo_config.mode),
                                mode_col,
                                tint_fill(mode_col, 0.16),
                            );
                        });
                    },
                );
            });
    }

    fn render_toasts(&mut self, ctx: &egui::Context, snap: &UiSnapshot) {
        let now_ms = current_unix_ms();
        let palette = self.palette;

        // Auto-expire local toast
        if let Some(ref local) = self.local_toast {
            if now_ms >= local.expires_unix_ms {
                self.local_toast = None;
            }
        }

        // Prune dismissed IDs no longer in snapshot
        self.dismissed_toast_ids
            .retain(|id| snap.toasts.iter().any(|t| &t.id == id));

        // Auto-dismiss snapshot toasts older than 4.5s
        let mut active_toasts: Vec<&ToastMessage> = Vec::new();
        for toast in &snap.toasts {
            if self.dismissed_toast_ids.contains(&toast.id) {
                continue;
            }
            if toast.created_unix_ms > 0 && now_ms.saturating_sub(toast.created_unix_ms) > 4500 {
                self.dismissed_toast_ids.insert(toast.id);
                let _ = self.cmd_tx.send(CoreCommand::DismissToast(toast.id));
                continue;
            }
            active_toasts.push(toast);
        }

        if active_toasts.is_empty() && self.local_toast.is_none() {
            return;
        }

        let mut manual_dismiss: Vec<u64> = Vec::new();
        let mut clear_local = false;

        egui::Area::new(Id::new("cp_toast_notification_stack"))
            .order(Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -18.0))
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    if let Some(ref local) = self.local_toast {
                        if render_single_toast_card(ui, ToastLevel::Success, &local.text, &palette)
                        {
                            clear_local = true;
                        }
                    }

                    for toast in active_toasts.iter().rev().take(4) {
                        if render_single_toast_card(ui, toast.level, &toast.text, &palette) {
                            manual_dismiss.push(toast.id);
                        }
                    }
                });
            });

        if clear_local {
            self.local_toast = None;
        }
        for id in manual_dismiss {
            self.dismissed_toast_ids.insert(id);
            let _ = self.cmd_tx.send(CoreCommand::DismissToast(id));
        }
    }
}

impl eframe::App for ClashPartyNativeApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(self.palette.bg_base).to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (show_window_req, open_palette_req, quit_req, show_floating_window, disable_tray) = {
            let s = self.snapshot.read();
            (
                s.show_window_requested,
                s.open_command_palette_requested,
                s.quit_requested,
                s.app_config.show_floating_window,
                s.app_config.disable_tray,
            )
        };
        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let mut woke_this_frame = show_window_req || open_palette_req;

        if woke_this_frame {
            self.wake_main_window();
            if open_palette_req {
                self.command_palette.open_fresh();
            }
        } else if self.tray_available && !disable_tray {
            // Keep `hidden_to_tray` synchronized if Tray / Floating Capsule toggled visibility directly
            self.hidden_to_tray = !self.win_ctrl.is_visible();
        }

        let needs_egui_pill = !cfg!(windows) && show_floating_window;
        if !woke_this_frame
            && (self.hidden_to_tray || is_minimized)
            && !needs_egui_pill
            && !quit_req
        {
            self.ui_hibernating.store(true, Ordering::Release);
            return;
        }
        self.ui_hibernating.store(false, Ordering::Release);

        let mut snap = self.snapshot.read().clone();
        if snap.show_window_requested || snap.open_command_palette_requested {
            woke_this_frame = true;
        }

        if !self.handle_window_lifecycle(ctx, &mut snap) {
            return;
        }

        self.sync_theme_if_needed(ctx, snap.app_config.app_theme);
        let i18n = I18n::new(snap.app_config.language);

        // Fallback floating pill viewport for non-Windows (no-op on Windows where native Win32 capsule runs)
        let pill_action = show_floating_pill(ctx, &snap, &self.palette, i18n, &self.cmd_tx);
        if pill_action.closed {
            snap.app_config.show_floating_window = false;
            if let Some(mut w) = self.snapshot.try_write() {
                w.app_config.show_floating_window = false;
            }
        }
        if apply_pill_action(pill_action, &self.cmd_tx) {
            self.wake_main_window();
            woke_this_frame = true;
        }

        // Zero-repaint hibernation when main window is closed to tray or minimized
        if !woke_this_frame && (self.hidden_to_tray || is_minimized) {
            if !cfg!(windows) && snap.app_config.show_floating_window {
                ctx.request_repaint_after(Duration::from_millis(1000));
            } else {
                self.ui_hibernating.store(true, Ordering::Release);
            }
            return;
        }

        self.handle_global_shortcuts(ctx);

        self.render_sidebar(ctx, &snap, i18n);
        self.render_top_header(ctx, &snap, i18n);

        let palette = self.palette;
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(palette.bg_base)
                    .inner_margin(Margin::symmetric(16, 12)),
            )
            .show(ctx, |ui| match self.current_page {
                NavPage::Proxies => {
                    self.proxies_view
                        .show(ui, &snap, &palette, i18n, &self.cmd_tx);
                }
                NavPage::Profiles => {
                    self.profiles_view
                        .show(ctx, ui, &snap, &palette, i18n, &self.cmd_tx);
                }
                NavPage::Overrides => {
                    self.overrides_view
                        .show(ctx, ui, &snap, &palette, i18n, &self.cmd_tx);
                }
                NavPage::Connections => {
                    self.connections_view
                        .show(ctx, ui, &snap, &palette, i18n, &self.cmd_tx);
                }
                NavPage::Rules => {
                    self.rules_view
                        .show(ui, &snap, &palette, i18n, &self.cmd_tx);
                }
                NavPage::Network => {
                    self.network_view
                        .show(ui, &snap, &palette, i18n, &self.cmd_tx, &self.win_ctrl);
                }
                NavPage::TrafficLogs => {
                    self.traffic_logs_view
                        .show(ui, &snap, &palette, i18n, &self.cmd_tx);
                }
                NavPage::Settings => {
                    self.settings_view.show(
                        ui,
                        &snap,
                        &self.snapshot,
                        &palette,
                        i18n,
                        &self.cmd_tx,
                    );
                }
            });

        // Global Ctrl+K Command Palette modal
        match self.command_palette.show(ctx, &snap, &palette, i18n) {
            PaletteOutcome::None => {}
            PaletteOutcome::DispatchCommand(cmd) => {
                let _ = self.cmd_tx.send(*cmd);
            }
            PaletteOutcome::DispatchBatch(cmds) => {
                for cmd in cmds {
                    let _ = self.cmd_tx.send(cmd);
                }
            }
            PaletteOutcome::Navigate(page) => {
                self.current_page = page;
            }
            PaletteOutcome::CopiedText(ref copied) => {
                let _ = self.win_ctrl.copy_to_clipboard(copied);
                self.local_toast = Some(LocalUiToast {
                    text: i18n.tr(TextKey::CopiedToClipboard).to_string(),
                    expires_unix_ms: current_unix_ms() + 3000,
                });
            }
        }

        // Bottom-right auto-dismissing Toast notification stack
        self.render_toasts(ctx, &snap);

        // Gentle 1s heartbeat only while live-telemetry pages or toasts are active
        let has_toasts = !snap.toasts.is_empty() || self.local_toast.is_some();
        if has_toasts
            || matches!(
                self.current_page,
                NavPage::Connections | NavPage::Network | NavPage::TrafficLogs | NavPage::Settings
            )
            || (!cfg!(windows) && snap.app_config.show_floating_window)
        {
            ctx.request_repaint_after(Duration::from_millis(1000));
        }
    }
}

fn render_sidebar_nav_button(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    badge_count: Option<usize>,
    active: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let desired = vec2(ui.available_width(), 35.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());

    let fill = if active {
        palette.accent_soft_bg
    } else if resp.hovered() {
        palette.bg_card_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if active {
        Stroke::new(1.0_f32, tint_fill(palette.accent, 0.55))
    } else {
        Stroke::NONE
    };

    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(8),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );

    if active {
        let bar = Rect::from_min_max(
            pos2(rect.left() + 2.5, rect.top() + 7.5),
            pos2(rect.left() + 5.5, rect.bottom() - 7.5),
        );
        painter.rect_filled(bar, CornerRadius::same(2), palette.accent);
    }

    let text_col = if active || resp.hovered() {
        palette.text_primary
    } else {
        palette.text_secondary
    };

    painter.text(
        pos2(rect.left() + 13.5, rect.center().y),
        Align2::LEFT_CENTER,
        icon,
        FontId::proportional(13.5),
        if active { palette.accent } else { text_col },
    );

    painter.text(
        pos2(rect.left() + 37.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.2),
        text_col,
    );

    if let Some(cnt) = badge_count {
        if cnt > 0 {
            let cnt_str = if cnt > 999 {
                "999+".to_string()
            } else {
                cnt.to_string()
            };
            let badge_w = (cnt_str.len() as f32 * 6.5 + 10.0).max(22.0);
            let b_rect = Rect::from_min_size(
                pos2(rect.right() - badge_w - 8.0, rect.center().y - 9.0),
                vec2(badge_w, 18.0),
            );
            painter.rect_filled(
                b_rect,
                CornerRadius::same(6),
                if active {
                    tint_fill(palette.accent, 0.28)
                } else {
                    palette.bg_panel
                },
            );
            painter.text(
                b_rect.center(),
                Align2::CENTER_CENTER,
                cnt_str,
                FontId::monospace(10.5),
                if active {
                    palette.accent
                } else {
                    palette.text_muted
                },
            );
        }
    }

    resp
}

/// Renders a single toast card and returns `true` if the user clicked dismiss.
fn render_single_toast_card(
    ui: &mut Ui,
    level: ToastLevel,
    text: &str,
    palette: &ThemePalette,
) -> bool {
    let mut dismissed = false;
    let tone = palette.toast_color(level);
    let icon = match level {
        ToastLevel::Info => "ℹ",
        ToastLevel::Success => "✓",
        ToastLevel::Warning => "⚠",
        ToastLevel::Error => "✕",
    };

    Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.2_f32, tone))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_max_width(340.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).size(13.5).strong().color(tone));
                ui.label(RichText::new(text).size(12.5).color(palette.text_primary));
                if ui
                    .small_button(RichText::new("✕").size(10.5).color(palette.text_muted))
                    .clicked()
                {
                    dismissed = true;
                }
            });
        });

    dismissed
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
