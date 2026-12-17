use crate::command_palette::{CommandPaletteState, PaletteOutcome};
use crate::floating_pill::{apply_pill_action, show_floating_pill};
use crate::i18n::{I18n, TextKey};
use crate::icons::{icon_ghost_button, paint_icon, ui_icon, VectorIcon};
use crate::theme::{
    apply_theme, install_system_fonts, resolve_is_dark, ThemePalette, CONTROL_HEIGHT, FONT_BODY,
    FONT_CAPTION, FONT_MICRO, FONT_TITLE,
};
use crate::tray::load_app_icon_rgba;
use crate::views::{
    connections::ConnectionsViewState, network::NetworkViewState, overrides::OverridesViewState,
    prefs_command_from_config, profiles::ProfilesViewState, proxies::ProxiesViewState,
    rules::RulesViewState, settings::SettingsViewState, toggle_switch,
    traffic_logs::TrafficLogsViewState,
};
use cp_types::{
    format_speed, AppLanguage, CoreCommand, NavPage, ThemeMode, ToastLevel, ToastMessage,
    UiSnapshot, WindowController,
};
use egui::{
    pos2, vec2, Align, Align2, Color32, ColorImage, CornerRadius, Frame, Id, Key, Label, Layout,
    Margin, Modifiers, Order, Rect, RichText, Sense, Stroke, StrokeKind, TextStyle, TextWrapMode,
    TextureHandle, TextureOptions, Ui, UiBuilder, ViewportCommand, WidgetText,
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

    fn wake_main_window(&mut self, ctx: &egui::Context) {
        // Restore OS window visibility & focus first, then clear wake request flags so
        // `WindowController::show_and_focus` setting `show_window_requested = true` is consumed once.
        self.win_ctrl.show_and_focus();
        {
            let mut w = self.snapshot.write();
            w.show_window_requested = false;
            w.hide_window_requested = false;
            w.open_command_palette_requested = false;
        }
        self.hidden_to_tray = false;
        self.ui_hibernating.store(false, Ordering::Release);
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn apply_external_hide_to_tray(&mut self, ctx: &egui::Context) {
        self.snapshot.write().hide_window_requested = false;
        self.hidden_to_tray = true;
        self.command_palette.close();
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn handle_window_lifecycle(&mut self, ctx: &egui::Context, snap: &mut UiSnapshot) -> bool {
        // 1. Check tray/IPC wakeup or command palette requests
        if snap.show_window_requested || snap.open_command_palette_requested {
            let open_palette = snap.open_command_palette_requested;
            snap.show_window_requested = false;
            snap.hide_window_requested = false;
            snap.open_command_palette_requested = false;

            self.wake_main_window(ctx);
            if open_palette {
                self.command_palette.open_fresh();
            }
        } else if snap.hide_window_requested && self.tray_available && !snap.app_config.disable_tray
        {
            snap.hide_window_requested = false;
            self.apply_external_hide_to_tray(ctx);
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
                self.snapshot.write().hide_window_requested = false;
                snap.hide_window_requested = false;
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
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(palette.bg_sidebar)
                    .inner_margin(Margin::symmetric(12, 12)),
            )
            .show(ctx, |ui| {
                let inner_max = ui.max_rect();
                let panel_outer = Rect::from_min_max(
                    pos2(inner_max.left() - 12.0, inner_max.top() - 12.0),
                    pos2(inner_max.right() + 12.0, inner_max.bottom() + 12.0),
                );
                let border_x = panel_outer.right() - 0.5;
                ui.painter().line_segment(
                    [
                        pos2(border_x, panel_outer.top()),
                        pos2(border_x, panel_outer.bottom()),
                    ],
                    Stroke::new(1.0_f32, palette.border),
                );

                // Fixed-height bottom telemetry & core status footer (eliminates bottom_up stretching bug)
                egui::TopBottomPanel::bottom("cp_sidebar_status_footer")
                    .resizable(false)
                    .show_separator_line(false)
                    .exact_height(68.0)
                    .frame(Frame::NONE.inner_margin(Margin {
                        left: 0,
                        right: 0,
                        top: 6,
                        bottom: 0,
                    }))
                    .show_inside(ui, |ui| {
                        let (card_rect, card_resp) = ui
                            .allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::hover());
                        if ui.is_rect_visible(card_rect) {
                            ui.painter().rect(
                                card_rect,
                                CornerRadius::same(8),
                                palette.bg_card,
                                Stroke::new(1.0_f32, palette.border),
                                StrokeKind::Inside,
                            );

                            let inner = card_rect.shrink2(vec2(10.0, 8.0));
                            let row1_rect = Rect::from_min_max(
                                inner.min,
                                pos2(inner.right(), inner.top() + 20.0),
                            );
                            let row2_rect = Rect::from_min_max(
                                pos2(inner.left(), inner.bottom() - 20.0),
                                inner.max,
                            );

                            // Row 1: 5.5px status dot + Core :port on left, mode micro-label on right
                            let dot_col = if snap.core_running {
                                palette.success
                            } else {
                                palette.danger
                            };
                            ui.painter().circle_filled(
                                pos2(row1_rect.left() + 3.0, row1_rect.center().y),
                                2.75,
                                dot_col,
                            );

                            let mode_txt = i18n.mode_label(snap.mihomo_config.mode);
                            let mode_galley = WidgetText::from(
                                RichText::new(mode_txt)
                                    .size(FONT_MICRO)
                                    .color(palette.text_muted),
                            )
                            .into_galley(
                                ui,
                                Some(TextWrapMode::Extend),
                                f32::INFINITY,
                                TextStyle::Small,
                            );
                            let mode_w = mode_galley.size().x;
                            ui.painter().galley(
                                pos2(
                                    row1_rect.right() - mode_w,
                                    row1_rect.center().y - mode_galley.size().y * 0.5,
                                ),
                                mode_galley,
                                palette.text_muted,
                            );

                            let status_txt = if snap.core_running {
                                format!(
                                    "{} :{}",
                                    i18n.tr(TextKey::CoreRunning),
                                    snap.mihomo_config.mixed_port
                                )
                            } else {
                                i18n.tr(TextKey::CoreStopped).to_string()
                            };
                            let status_rect = Rect::from_min_max(
                                pos2(row1_rect.left() + 11.5, row1_rect.top()),
                                pos2(
                                    (row1_rect.right() - mode_w - 6.0).max(row1_rect.left() + 24.0),
                                    row1_rect.bottom(),
                                ),
                            );
                            let mut status_ui = ui.new_child(
                                UiBuilder::new()
                                    .id_salt("cp_sidebar_core_status_lbl")
                                    .max_rect(status_rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            status_ui.add(
                                Label::new(
                                    RichText::new(status_txt)
                                        .size(FONT_CAPTION)
                                        .strong()
                                        .color(palette.text_primary),
                                )
                                .truncate(),
                            );

                            // Row 2: Pure left_to_right dual-zone speed telemetry with vector arrows
                            let down_txt = format_speed(snap.traffic_current.down);
                            let up_txt = format_speed(snap.traffic_current.up);
                            let half_gap = 4.0;
                            let mid_x = row2_rect.center().x;

                            let down_rect = Rect::from_min_max(
                                row2_rect.min,
                                pos2(mid_x - half_gap * 0.5, row2_rect.bottom()),
                            );
                            let up_rect = Rect::from_min_max(
                                pos2(mid_x + half_gap * 0.5, row2_rect.top()),
                                row2_rect.max,
                            );

                            let mut down_ui = ui.new_child(
                                UiBuilder::new()
                                    .id_salt("cp_sidebar_speed_down")
                                    .max_rect(down_rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            down_ui.spacing_mut().item_spacing.x = 3.0;
                            ui_icon(&mut down_ui, VectorIcon::ArrowDown, 10.5, palette.accent);
                            down_ui.add(
                                Label::new(
                                    RichText::new(down_txt)
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_primary),
                                )
                                .truncate(),
                            );

                            let up_galley = WidgetText::from(
                                RichText::new(&up_txt)
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.text_secondary),
                            )
                            .into_galley(
                                ui,
                                Some(TextWrapMode::Extend),
                                f32::INFINITY,
                                TextStyle::Monospace,
                            );
                            let up_cluster_w = 10.5 + 3.0 + up_galley.size().x;
                            let up_lead = (up_rect.width() - up_cluster_w).max(0.0);
                            let mut up_ui = ui.new_child(
                                UiBuilder::new()
                                    .id_salt("cp_sidebar_speed_up")
                                    .max_rect(up_rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            up_ui.spacing_mut().item_spacing.x = 0.0;
                            if up_lead > 0.0 {
                                up_ui.add_space(up_lead);
                            }
                            ui_icon(
                                &mut up_ui,
                                VectorIcon::ArrowUp,
                                10.5,
                                palette.text_secondary,
                            );
                            up_ui.add_space(3.0);
                            up_ui.add(
                                Label::new(
                                    RichText::new(up_txt)
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_secondary),
                                )
                                .truncate(),
                            );
                        }
                        card_resp.on_hover_text(format!("Data Dir: {}", self.data_dir.display()));
                    });

                // Top brand header: 24x24 icon + Clash Party + restrained muted version
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 32.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        if let Some(ref tex) = self.brand_logo {
                            let (logo_rect, _) =
                                ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                            ui.painter().image(
                                tex.id(),
                                logo_rect,
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                            paint_icon(ui.painter(), icon_rect, VectorIcon::Shield, palette.accent);
                        }

                        ui.label(
                            RichText::new(i18n.tr(TextKey::AppTitle))
                                .size(FONT_TITLE)
                                .strong()
                                .color(palette.text_primary),
                        );

                        let raw_ver = snap.display_version.trim().trim_start_matches('v');
                        let ver = if raw_ver.is_empty() {
                            "v2.0.5.3".to_string()
                        } else {
                            format!("v{raw_ver}")
                        };
                        ui.add(
                            Label::new(
                                RichText::new(ver)
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.text_muted),
                            )
                            .truncate(),
                        );
                    },
                );

                ui.add_space(10.0);

                // 8 primary navigation items with crisp 32px rows and 2px rhythm
                let nav_items: &[(NavPage, VectorIcon, Option<usize>)] = &[
                    (NavPage::Proxies, VectorIcon::Globe, None),
                    (
                        NavPage::Profiles,
                        VectorIcon::Package,
                        Some(snap.profiles.items.len()),
                    ),
                    (NavPage::Overrides, VectorIcon::Layers, None),
                    (
                        NavPage::Connections,
                        VectorIcon::Activity,
                        Some(snap.connections.connections.len()),
                    ),
                    (NavPage::Rules, VectorIcon::GitBranch, None),
                    (NavPage::Network, VectorIcon::Radar, None),
                    (NavPage::TrafficLogs, VectorIcon::BarChart, None),
                    (NavPage::Settings, VectorIcon::Sliders, None),
                ];

                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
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
                    }
                });
            });
    }

    fn render_top_header(&mut self, ctx: &egui::Context, snap: &UiSnapshot, i18n: I18n) {
        let palette = self.palette;

        egui::TopBottomPanel::top("cp_top_status_header")
            .exact_height(48.0)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(palette.bg_base)
                    .inner_margin(Margin::symmetric(20, 9)),
            )
            .show(ctx, |ui| {
                let inner_max = ui.max_rect();
                let header_outer = Rect::from_min_max(
                    pos2(inner_max.left() - 20.0, inner_max.top() - 9.0),
                    pos2(inner_max.right() + 20.0, inner_max.bottom() + 9.0),
                );
                let border_y = header_outer.bottom() - 0.5;
                ui.painter().line_segment(
                    [
                        pos2(header_outer.left(), border_y),
                        pos2(header_outer.right(), border_y),
                    ],
                    Stroke::new(1.0_f32, palette.border_subtle),
                );

                let sys_text = i18n.tr(TextKey::SysProxy);
                let lang_tag = match snap.app_config.language {
                    AppLanguage::ZhCn => "EN",
                    AppLanguage::EnUs => "中",
                };

                let sys_w = WidgetText::from(RichText::new(sys_text).size(FONT_CAPTION))
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Body,
                    )
                    .size()
                    .x
                    .ceil();
                let tun_w = WidgetText::from(RichText::new("TUN").size(FONT_CAPTION))
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Body,
                    )
                    .size()
                    .x
                    .ceil();
                let lang_txt_w = WidgetText::from(RichText::new(lang_tag).size(FONT_CAPTION))
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Button,
                    )
                    .size()
                    .x;
                let lang_btn_w = (22.0 + lang_txt_w).ceil().max(32.0);

                // Exact right control cluster width:
                // sys_label + 6 + 36(toggle) + 10 + tun_label + 6 + 36(toggle) + 10 + 1(div) + 6 + 30(theme) + 4 + lang_btn
                let right_w = sys_w
                    + 6.0
                    + 36.0
                    + 10.0
                    + tun_w
                    + 6.0
                    + 36.0
                    + 10.0
                    + 1.0
                    + 6.0
                    + 30.0
                    + 4.0
                    + lang_btn_w;

                let avail_w = ui.available_width();
                let origin = ui.cursor().min;
                let zone_gap = 12.0;
                let left_w = (avail_w - right_w - zone_gap).floor().max(120.0);

                let left_rect = Rect::from_min_size(origin, vec2(left_w, CONTROL_HEIGHT));
                let right_rect = Rect::from_min_size(
                    pos2(
                        (origin.x + avail_w - right_w).max(left_rect.right()),
                        origin.y,
                    ),
                    vec2(right_w, CONTROL_HEIGHT),
                );

                // Left zone: Current page title + 12px gap + Command Palette trigger capsule
                let mut left_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt("cp_top_header_left")
                        .max_rect(left_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                left_ui.set_clip_rect(ui.clip_rect().intersect(left_rect.expand(2.0)));
                left_ui.spacing_mut().item_spacing.x = 0.0;

                left_ui.add(
                    Label::new(
                        RichText::new(i18n.nav_label(self.current_page))
                            .size(FONT_TITLE)
                            .strong()
                            .color(palette.text_primary),
                    )
                    .truncate(),
                );

                let left_avail = left_ui.available_width();
                if left_avail > 64.0 {
                    let trigger_w = (left_avail - 12.0)
                        .clamp(148.0, 248.0)
                        .min((left_avail - 12.0).max(52.0));
                    left_ui.add_space(12.0);
                    if render_command_palette_trigger(
                        &mut left_ui,
                        trigger_w,
                        i18n.tr(TextKey::SearchCommandHint),
                        &palette,
                    )
                    .clicked()
                    {
                        self.command_palette.open_fresh();
                    }
                }

                // Right zone: Pure left_to_right control cluster (zero right_to_left)
                let mut right_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt("cp_top_header_right")
                        .max_rect(right_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                right_ui.spacing_mut().item_spacing.x = 0.0;

                // System Proxy label + switch
                let mut sys_on = snap.app_config.sys_proxy.enable;
                right_ui.label(RichText::new(sys_text).size(FONT_CAPTION).color(if sys_on {
                    palette.text_primary
                } else {
                    palette.text_secondary
                }));
                right_ui.add_space(6.0);
                if toggle_switch(&mut right_ui, &mut sys_on, &palette).changed() {
                    let _ = self.cmd_tx.send(CoreCommand::ToggleSystemProxy(sys_on));
                }

                right_ui.add_space(10.0);

                // TUN label + switch
                let mut tun_on = snap.mihomo_config.tun.enable;
                right_ui.label(RichText::new("TUN").size(FONT_CAPTION).color(if tun_on {
                    palette.text_primary
                } else {
                    palette.text_secondary
                }));
                right_ui.add_space(6.0);
                if toggle_switch(&mut right_ui, &mut tun_on, &palette).changed() {
                    let _ = self.cmd_tx.send(CoreCommand::ToggleTun(tun_on));
                }

                right_ui.add_space(10.0);

                // 1px x 16px hairline vertical divider
                let (div_rect, _) = right_ui.allocate_exact_size(vec2(1.0, 16.0), Sense::hover());
                right_ui.painter().line_segment(
                    [
                        pos2(div_rect.center().x, div_rect.center().y - 8.0),
                        pos2(div_rect.center().x, div_rect.center().y + 8.0),
                    ],
                    Stroke::new(1.0_f32, palette.border),
                );

                right_ui.add_space(6.0);

                // 30x30 Theme mode icon ghost button
                let theme_icon = match snap.app_config.app_theme {
                    ThemeMode::System => VectorIcon::Contrast,
                    ThemeMode::Dark => VectorIcon::Moon,
                    ThemeMode::Light => VectorIcon::Sun,
                };
                if icon_ghost_button(&mut right_ui, Some(theme_icon), "", &palette)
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

                right_ui.add_space(4.0);

                // 30x30 Language switch ghost button
                if icon_ghost_button(&mut right_ui, None, lang_tag, &palette).clicked() {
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

                ui.allocate_rect(
                    Rect::from_min_size(origin, vec2(avail_w, CONTROL_HEIGHT)),
                    Sense::hover(),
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
        let (
            show_window_req,
            hide_window_req,
            open_palette_req,
            quit_req,
            show_floating_window,
            disable_tray,
        ) = {
            let s = self.snapshot.read();
            (
                s.show_window_requested,
                s.hide_window_requested,
                s.open_command_palette_requested,
                s.quit_requested,
                s.app_config.show_floating_window,
                s.app_config.disable_tray,
            )
        };
        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let mut woke_this_frame = show_window_req || open_palette_req;

        if woke_this_frame {
            self.wake_main_window(ctx);
            if open_palette_req {
                self.command_palette.open_fresh();
            }
        } else if hide_window_req && self.tray_available && !disable_tray {
            self.apply_external_hide_to_tray(ctx);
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
            self.wake_main_window(ctx);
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
                    .inner_margin(Margin::symmetric(20, 14)),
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

fn render_command_palette_trigger(
    ui: &mut Ui,
    width: f32,
    hint: &str,
    palette: &ThemePalette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::click());
    if ui.is_rect_visible(rect) {
        let border_col = if resp.hovered() {
            palette.border_strong
        } else {
            palette.border
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            palette.bg_input,
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );

        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + 9.0, rect.center().y - 6.75),
            vec2(13.5, 13.5),
        );
        paint_icon(
            ui.painter(),
            icon_rect,
            VectorIcon::Search,
            if resp.hovered() {
                palette.text_secondary
            } else {
                palette.text_muted
            },
        );

        // Embedded "Ctrl K" keycap micro-badge on the right
        let kbd_galley = WidgetText::from(
            RichText::new("Ctrl K")
                .size(FONT_MICRO)
                .monospace()
                .color(palette.text_muted),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Monospace,
        );
        let kbd_w = (kbd_galley.size().x + 10.0).ceil();
        let kbd_h = 19.0;
        let show_kbd = rect.width() >= kbd_w + 56.0;
        let hint_right_limit = if show_kbd {
            let kbd_rect = Rect::from_min_size(
                pos2(rect.right() - kbd_w - 6.0, rect.center().y - kbd_h * 0.5),
                vec2(kbd_w, kbd_h),
            );
            ui.painter().rect(
                kbd_rect,
                CornerRadius::same(4),
                palette.bg_card,
                Stroke::new(1.0_f32, palette.border_subtle),
                StrokeKind::Inside,
            );
            ui.painter().galley(
                pos2(
                    kbd_rect.center().x - kbd_galley.size().x * 0.5,
                    kbd_rect.center().y - kbd_galley.size().y * 0.5,
                ),
                kbd_galley,
                palette.text_muted,
            );
            kbd_rect.left() - 6.0
        } else {
            rect.right() - 8.0
        };

        let text_left = icon_rect.right() + 6.5;
        let max_hint_w = (hint_right_limit - text_left).max(16.0);
        let hint_galley = WidgetText::from(
            RichText::new(hint)
                .size(FONT_CAPTION)
                .color(palette.text_muted),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_hint_w,
            TextStyle::Body,
        );
        ui.painter().galley(
            pos2(text_left, rect.center().y - hint_galley.size().y * 0.5),
            hint_galley,
            if resp.hovered() {
                palette.text_secondary
            } else {
                palette.text_muted
            },
        );
    }
    resp
}

fn render_sidebar_nav_button(
    ui: &mut Ui,
    icon: VectorIcon,
    label: &str,
    badge_count: Option<usize>,
    active: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let desired = vec2(ui.available_width(), 32.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let (fill, stroke) = if active {
            (palette.bg_card, Stroke::new(1.0_f32, palette.border))
        } else if resp.hovered() {
            (palette.bg_card_hover, Stroke::NONE)
        } else {
            (Color32::TRANSPARENT, Stroke::NONE)
        };

        let painter = ui.painter_at(rect);
        painter.rect(
            rect,
            CornerRadius::same(6),
            fill,
            stroke,
            StrokeKind::Inside,
        );

        if active {
            let bar = Rect::from_min_max(
                pos2(rect.left() + 3.5, rect.center().y - 7.0),
                pos2(rect.left() + 6.5, rect.center().y + 7.0),
            );
            painter.rect_filled(bar, CornerRadius::same(2), palette.accent);
        }

        let text_col = if active || resp.hovered() {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        let icon_col = if active { palette.accent } else { text_col };

        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + 11.5, rect.center().y - 7.5),
            vec2(15.0, 15.0),
        );
        paint_icon(&painter, icon_rect, icon, icon_col);

        let mut label_right_limit = rect.right() - 8.0;
        if let Some(cnt) = badge_count {
            if cnt > 0 {
                let cnt_str = if cnt > 999 {
                    "999+".to_string()
                } else {
                    cnt.to_string()
                };
                let cnt_galley = WidgetText::from(
                    RichText::new(cnt_str)
                        .size(FONT_MICRO)
                        .monospace()
                        .color(palette.text_secondary),
                )
                .into_galley(
                    ui,
                    Some(TextWrapMode::Extend),
                    f32::INFINITY,
                    TextStyle::Monospace,
                );
                let badge_w = (cnt_galley.size().x + 10.0).ceil().max(20.0);
                let badge_h = 18.0;
                let b_rect = Rect::from_min_size(
                    pos2(
                        rect.right() - badge_w - 7.0,
                        rect.center().y - badge_h * 0.5,
                    ),
                    vec2(badge_w, badge_h),
                );
                painter.rect(
                    b_rect,
                    CornerRadius::same(4),
                    palette.bg_panel,
                    Stroke::new(1.0_f32, palette.border_subtle),
                    StrokeKind::Inside,
                );
                painter.galley(
                    pos2(
                        b_rect.center().x - cnt_galley.size().x * 0.5,
                        b_rect.center().y - cnt_galley.size().y * 0.5,
                    ),
                    cnt_galley,
                    palette.text_secondary,
                );
                label_right_limit = b_rect.left() - 6.0;
            }
        }

        let label_left = icon_rect.right() + 8.5;
        let max_label_w = (label_right_limit - label_left).max(24.0);
        let label_rt = if active {
            RichText::new(label).size(FONT_BODY).strong()
        } else {
            RichText::new(label).size(FONT_BODY)
        };
        let label_galley = WidgetText::from(label_rt).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_label_w,
            TextStyle::Body,
        );
        painter.galley(
            pos2(label_left, rect.center().y - label_galley.size().y * 0.5),
            label_galley,
            text_col,
        );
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
        ToastLevel::Info => VectorIcon::Info,
        ToastLevel::Success => VectorIcon::Check,
        ToastLevel::Warning => VectorIcon::AlertTriangle,
        ToastLevel::Error => VectorIcon::Close,
    };

    Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_max_width(340.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui_icon(ui, icon, 15.0, tone);
                ui.scope(|ui| {
                    ui.set_max_width(268.0);
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .size(FONT_CAPTION)
                                .color(palette.text_primary),
                        )
                        .wrap(),
                    );
                });
                let (close_rect, close_resp) =
                    ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                if close_resp.hovered() {
                    ui.painter().rect_filled(
                        close_rect,
                        CornerRadius::same(4),
                        palette.bg_card_hover,
                    );
                }
                paint_icon(
                    ui.painter(),
                    close_rect.shrink(4.2),
                    VectorIcon::Close,
                    if close_resp.hovered() {
                        palette.text_primary
                    } else {
                        palette.text_muted
                    },
                );
                if close_resp.clicked() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{
        ConnectionItem, ConnectionMetadata, ConnectionSnapshot, LogEntry, LogLevel, OverrideConfig,
        ProfileConfig, ProxyGroupView, ProxyNodeView, RuleItem, ToastMessage,
    };
    use std::collections::VecDeque;

    struct HeadlessWinCtrl {
        visible: AtomicBool,
    }

    impl WindowController for HeadlessWinCtrl {
        fn show_and_focus(&self) {
            self.visible.store(true, Ordering::Release);
        }
        fn hide_to_tray(&self, _trim_working_set: bool) {
            self.visible.store(false, Ordering::Release);
        }
        fn toggle_visibility(&self, trim_working_set: bool) {
            if self.is_visible() {
                self.hide_to_tray(trim_working_set);
            } else {
                self.show_and_focus();
            }
        }
        fn is_visible(&self) -> bool {
            self.visible.load(Ordering::Acquire)
        }
        fn request_repaint(&self) {}
        fn request_close(&self) {}
        fn copy_to_clipboard(&self, _text: &str) -> bool {
            true
        }
    }

    fn build_rich_test_snapshot() -> UiSnapshot {
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "v1.19.3".to_string(),
            profiles: serde_yaml_ng::from_str::<ProfileConfig>(
                r#"
current: p1
items:
  - id: p1
    name: MESL Premium
    type: remote
    url: https://example.com/sub.yaml
    interval: 60
    updated: 1730000000
    override: [ov1]
    extra:
      upload: 1073741824
      download: 4294967296
      total: 107374182400
      expire: 1893456000
  - id: p2
    name: local_split.yaml
    type: local
    updated: 1725000000
"#,
            )
            .expect("parse test ProfileConfig"),
            overrides: serde_yaml_ng::from_str::<OverrideConfig>(
                r#"
items:
  - id: ov1
    name: Direct Override
    type: local
    ext: yaml
    global: true
    updated: 1730000000
"#,
            )
            .expect("parse test OverrideConfig"),
            ..Default::default()
        };
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "Tokyo-01".to_string(),
            all: vec![
                ProxyNodeView {
                    name: "Tokyo-01".to_string(),
                    proxy_type: "VLESS".to_string(),
                    alive: true,
                    delay_ms: Some(42),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "Offline-02".to_string(),
                    proxy_type: "Trojan".to_string(),
                    alive: false,
                    delay_ms: None,
                    udp: false,
                    smart_weight: None,
                    provider_name: None,
                },
            ],
            hidden: false,
            testing: false,
        });
        let conn_snap = ConnectionSnapshot {
            download_total: 12_582_912,
            upload_total: 3_145_728,
            connections: vec![ConnectionItem {
                id: "c1".to_string(),
                metadata: ConnectionMetadata {
                    network: "tcp".to_string(),
                    host: "api.github.com".to_string(),
                    source_ip: "127.0.0.1".to_string(),
                    source_port: "54321".to_string(),
                    destination_port: "443".to_string(),
                    process: "git.exe".to_string(),
                    ..Default::default()
                },
                upload: 4096,
                download: 65536,
                upload_speed: 512,
                download_speed: 8192,
                start: "2026-12-17T06:00:00Z".to_string(),
                chains: vec!["Tokyo-01".to_string(), "Proxy".to_string()],
                rule: "DomainSuffix".to_string(),
                rule_payload: "github.com".to_string(),
            }],
        };
        snap.connections = Arc::new(conn_snap);
        Arc::make_mut(&mut snap.rules).push(RuleItem {
            index: 1,
            rule_type: "DomainSuffix".to_string(),
            payload: "github.com".to_string(),
            proxy: "Proxy".to_string(),
            ..Default::default()
        });
        let mut logs = VecDeque::new();
        logs.push_back(LogEntry {
            time: "14:00:01".to_string(),
            level: LogLevel::Info,
            payload: "[TCP] 127.0.0.1:54321 --> api.github.com:443 match DomainSuffix(github.com)"
                .to_string(),
        });
        snap.logs = Arc::new(logs);
        snap.toasts.push(ToastMessage {
            id: 1,
            level: ToastLevel::Info,
            text: "Long notification toast message verifying 340px wrap boundary without pushing close button off card".to_string(),
            created_unix_ms: current_unix_ms(),
        });
        snap
    }

    #[test]
    fn headless_all_pages_render_at_min_and_desktop_resolutions_and_handle_tray_toggle() {
        let ctx = egui::Context::default();
        install_system_fonts(&ctx);
        let palette = apply_theme(&ctx, ThemeMode::Dark);
        let snapshot = Arc::new(RwLock::new(build_rich_test_snapshot()));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let win_ctrl: Arc<dyn WindowController> = Arc::new(HeadlessWinCtrl {
            visible: AtomicBool::new(true),
        });

        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette,
            applied_theme_key: Some((ThemeMode::Dark, true)),
            brand_logo: None,
            tray_available: true,
            hidden_to_tray: false,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl: Arc::clone(&win_ctrl),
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
        };

        let pages = [
            NavPage::Proxies,
            NavPage::Profiles,
            NavPage::Overrides,
            NavPage::Connections,
            NavPage::Rules,
            NavPage::Network,
            NavPage::TrafficLogs,
            NavPage::Settings,
        ];

        for &(w, h) in &[(840.0_f32, 560.0_f32), (1280.0_f32, 820.0_f32)] {
            for &page in &pages {
                app.current_page = page;
                // Run 2 frames per page so single-frame deferred equal-height card measurements converge
                for _ in 0..2 {
                    let raw_input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))),
                        ..Default::default()
                    };
                    let _ = ctx.run(raw_input, |ctx| {
                        let mut snap = app.snapshot.read().clone();
                        app.sync_theme_if_needed(ctx, snap.app_config.app_theme);
                        let i18n = I18n::new(snap.app_config.language);
                        let _ = app.handle_window_lifecycle(ctx, &mut snap);
                        app.render_sidebar(ctx, &snap, i18n);
                        app.render_top_header(ctx, &snap, i18n);
                        let pal = app.palette;
                        egui::CentralPanel::default()
                            .frame(
                                Frame::new()
                                    .fill(pal.bg_base)
                                    .inner_margin(Margin::symmetric(20, 14)),
                            )
                            .show(ctx, |ui| match app.current_page {
                                NavPage::Proxies => {
                                    app.proxies_view.show(ui, &snap, &pal, i18n, &app.cmd_tx)
                                }
                                NavPage::Profiles => {
                                    app.profiles_view
                                        .show(ctx, ui, &snap, &pal, i18n, &app.cmd_tx)
                                }
                                NavPage::Overrides => {
                                    app.overrides_view
                                        .show(ctx, ui, &snap, &pal, i18n, &app.cmd_tx)
                                }
                                NavPage::Connections => app.connections_view.show(
                                    ctx,
                                    ui,
                                    &snap,
                                    &pal,
                                    i18n,
                                    &app.cmd_tx,
                                ),
                                NavPage::Rules => {
                                    app.rules_view.show(ui, &snap, &pal, i18n, &app.cmd_tx)
                                }
                                NavPage::Network => app.network_view.show(
                                    ui,
                                    &snap,
                                    &pal,
                                    i18n,
                                    &app.cmd_tx,
                                    &app.win_ctrl,
                                ),
                                NavPage::TrafficLogs => {
                                    app.traffic_logs_view
                                        .show(ui, &snap, &pal, i18n, &app.cmd_tx)
                                }
                                NavPage::Settings => app.settings_view.show(
                                    ui,
                                    &snap,
                                    &app.snapshot,
                                    &pal,
                                    i18n,
                                    &app.cmd_tx,
                                ),
                            });
                        app.render_toasts(ctx, &snap);
                    });
                }
            }
        }

        // Verify external tray hide -> show round-trip
        snapshot.write().hide_window_requested = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            let _ = app.handle_window_lifecycle(ctx, &mut snap);
        });
        assert!(app.hidden_to_tray);
        assert!(!snapshot.read().hide_window_requested);

        snapshot.write().show_window_requested = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            let _ = app.handle_window_lifecycle(ctx, &mut snap);
        });
        assert!(!app.hidden_to_tray);
        assert!(!snapshot.read().show_window_requested);
        assert!(!ui_hibernating.load(Ordering::Acquire));
    }
}
