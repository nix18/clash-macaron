use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{accent_button, pill_badge, tinted_button, toggle_switch};
use chrono::{Local, TimeZone};
use cp_types::{
    format_bytes, CoreCommand, ProfileCustomRules, ProfileInterval, ProfileItem, UiSnapshot,
};
use egui::{
    vec2, Align, Color32, ComboBox, Context, CornerRadius, Id, Layout, Margin, Order, RichText,
    ScrollArea, Sense, Stroke, TextEdit, Ui,
};
use tokio::sync::mpsc::UnboundedSender;

pub struct ProfilesViewState {
    pub input_name: String,
    pub input_url: String,
    pub pending_delete_id: Option<String>,
    // Raw YAML editor modal
    pub editor_profile_id: Option<String>,
    pub editor_profile_name: String,
    pub editor_yaml_draft: String,
    pub last_synced_revision: Option<u64>,
    pub pending_save_base_rev: Option<u64>,
    // Runtime synthesized config preview modal
    pub runtime_preview_open: bool,
    // Metadata settings modal
    pub meta_profile_id: Option<String>,
    pub meta_name: String,
    pub meta_url: String,
    pub meta_auto_update: bool,
    pub meta_interval_raw: String,
    pub meta_overrides: Vec<String>,
    // Per-profile custom rules modal
    pub rules_profile_id: Option<String>,
    pub rules_profile_name: String,
    pub rules_draft: ProfileCustomRules,
    pub rules_open_base_rev: Option<u64>,
    pub rules_last_synced_rev: Option<u64>,
    pub rules_tab_append: bool,
    pub new_rule_type: String,
    pub new_rule_payload: String,
    pub new_rule_target: String,
}

impl Default for ProfilesViewState {
    fn default() -> Self {
        Self {
            input_name: String::new(),
            input_url: String::new(),
            pending_delete_id: None,
            editor_profile_id: None,
            editor_profile_name: String::new(),
            editor_yaml_draft: String::new(),
            last_synced_revision: None,
            pending_save_base_rev: None,
            runtime_preview_open: false,
            meta_profile_id: None,
            meta_name: String::new(),
            meta_url: String::new(),
            meta_auto_update: false,
            meta_interval_raw: String::new(),
            meta_overrides: Vec::new(),
            rules_profile_id: None,
            rules_profile_name: String::new(),
            rules_draft: ProfileCustomRules::default(),
            rules_open_base_rev: None,
            rules_last_synced_rev: None,
            rules_tab_append: false,
            new_rule_type: "DOMAIN-SUFFIX".to_string(),
            new_rule_payload: String::new(),
            new_rule_target: "PROXY".to_string(),
        }
    }
}

impl ProfilesViewState {
    pub fn show(
        &mut self,
        ctx: &Context,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        // Close YAML editor automatically once SaveProfileRawYaml succeeds
        if let (Some(ref open_id), Some(base_rev)) =
            (&self.editor_profile_id, self.pending_save_base_rev)
        {
            if !snap.editing_profile_saving
                && snap.editing_profile_id.as_deref() == Some(open_id.as_str())
                && snap.editing_profile_revision != base_rev
            {
                self.editor_profile_id = None;
                self.last_synced_revision = None;
                self.pending_save_base_rev = None;
            }
        }

        // Sync incoming raw YAML payload from cp-core into editor draft
        if let Some(ref open_id) = self.editor_profile_id {
            if self.pending_save_base_rev.is_none()
                && !snap.editing_profile_loading
                && snap.editing_profile_id.as_deref() == Some(open_id.as_str())
                && Some(snap.editing_profile_revision) != self.last_synced_revision
            {
                self.editor_yaml_draft = (*snap.editing_profile_yaml).clone();
                self.last_synced_revision = Some(snap.editing_profile_revision);
            }
        }

        // Sync incoming custom rules payload from cp-core into rules_draft
        // Only synchronize once LoadProfileCustomRules finishes and advances custom_rules_revision past rules_open_base_rev
        if let Some(ref open_rules_id) = self.rules_profile_id {
            if !snap.custom_rules_loading
                && snap.custom_rules_profile_id.as_deref() == Some(open_rules_id.as_str())
                && self.rules_open_base_rev != Some(snap.custom_rules_revision)
                && self.rules_last_synced_rev != Some(snap.custom_rules_revision)
            {
                self.rules_draft = snap.custom_rules.clone();
                self.rules_last_synced_rev = Some(snap.custom_rules_revision);
            }
        }

        // Top import & runtime YAML preview bar
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.input_name)
                        .hint_text(i18n.tr(TextKey::ProfileNameHint))
                        .desired_width(135.0),
                );

                let url_w = (ui.available_width() - 485.0).max(170.0);
                ui.add(
                    TextEdit::singleline(&mut self.input_url)
                        .hint_text(i18n.tr(TextKey::ProfileUrlHint))
                        .desired_width(url_w),
                );

                if accent_button(ui, i18n.tr(TextKey::ImportRemoteProfile), palette).clicked() {
                    let url = self.input_url.trim().to_string();
                    if !url.is_empty() {
                        let name = if self.input_name.trim().is_empty() {
                            derive_name_from_url(&url)
                        } else {
                            self.input_name.trim().to_string()
                        };
                        let _ = cmd_tx.send(CoreCommand::AddRemoteProfile { name, url });
                        self.input_name.clear();
                        self.input_url.clear();
                    }
                }

                if tinted_button(
                    ui,
                    i18n.tr(TextKey::ImportLocalYaml),
                    palette.accent_cyan,
                    palette,
                )
                .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Clash / Mihomo YAML", &["yaml", "yml"])
                        .pick_file()
                    {
                        let name = if !self.input_name.trim().is_empty() {
                            self.input_name.trim().to_string()
                        } else {
                            path.file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Local Profile")
                                .to_string()
                        };
                        let _ = cmd_tx.send(CoreCommand::ImportLocalProfile {
                            name,
                            source_path: path,
                        });
                        self.input_name.clear();
                    }
                }

                if tinted_button(
                    ui,
                    i18n.tr(TextKey::UpdateAllProfiles),
                    palette.success,
                    palette,
                )
                .clicked()
                {
                    let _ = cmd_tx.send(CoreCommand::UpdateAllProfiles);
                }

                let preview_lbl = if i18n.is_zh() {
                    "👁 预览合成配置"
                } else {
                    "👁 Runtime YAML"
                };
                if tinted_button(ui, preview_lbl, palette.accent, palette)
                    .on_hover_text(if i18n.is_zh() {
                        "查看最终生效的 work/config.yaml 合成配置"
                    } else {
                        "Inspect final synthesized work/config.yaml"
                    })
                    .clicked()
                {
                    self.runtime_preview_open = true;
                    let _ = cmd_tx.send(CoreCommand::LoadRuntimeConfigYaml);
                }
            });
        });

        ui.add_space(10.0);

        if snap.profiles.items.is_empty() {
            palette.card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(36.0);
                    ui.label(
                        RichText::new(i18n.tr(TextKey::NoProfiles))
                            .size(14.0)
                            .color(palette.text_secondary),
                    );
                    ui.add_space(36.0);
                });
            });
        } else {
            ScrollArea::vertical()
                .id_salt("cp_profiles_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let avail = ui.available_width();
                    let gap = 12.0;
                    let cols = if avail >= 740.0 { 2usize } else { 1usize };
                    let card_w = ((avail - gap * (cols.saturating_sub(1) as f32)) / (cols as f32))
                        .floor()
                        .max(260.0);

                    for row_items in snap.profiles.items.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for item in row_items {
                                let is_current =
                                    snap.profiles.current.as_deref() == Some(item.id.as_str());
                                // CRITICAL: Reset child layout back to top_down inside horizontal row
                                // so internal widgets stack vertically and never overflow rightwards!
                                ui.allocate_ui_with_layout(
                                    vec2(card_w, 0.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        self.render_profile_card(
                                            ui, item, is_current, card_w, snap, palette, i18n,
                                            cmd_tx,
                                        );
                                    },
                                );
                            }
                        });
                        ui.add_space(10.0);
                    }
                });
        }

        // Modals
        self.render_yaml_editor_modal(ctx, snap, palette, i18n, cmd_tx);
        self.render_runtime_yaml_modal(ctx, snap, palette, i18n);
        self.render_meta_editor_modal(ctx, snap, palette, i18n, cmd_tx);
        self.render_custom_rules_modal(ctx, snap, palette, i18n, cmd_tx);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_profile_card(
        &mut self,
        ui: &mut Ui,
        item: &ProfileItem,
        is_current: bool,
        card_w: f32,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let border = if is_current {
            Stroke::new(1.6_f32, palette.accent)
        } else {
            Stroke::new(1.0_f32, palette.border)
        };
        let fill = if is_current {
            palette.accent_soft_bg
        } else {
            palette.bg_card
        };

        egui::Frame::new()
            .fill(fill)
            .stroke(border)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                let inner_w = (card_w - 30.0).max(220.0);
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);

                // Title & type/active badges (strictly bounded so long names truncate cleanly)
                ui.horizontal(|ui| {
                    let badge_reserve = if is_current { 146.0 } else { 76.0 };
                    let title_max_w = (inner_w - badge_reserve).max(75.0);
                    ui.allocate_ui_with_layout(
                        vec2(title_max_w, 20.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.name)
                                        .size(15.0)
                                        .strong()
                                        .color(palette.text_primary),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&item.name);
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if is_current {
                            pill_badge(
                                ui,
                                i18n.tr(TextKey::ProfileActiveBadge),
                                palette.success,
                                tint_fill(palette.success, 0.18),
                            );
                        }
                        pill_badge(
                            ui,
                            &item.profile_type.to_uppercase(),
                            palette.accent_cyan,
                            tint_fill(palette.accent_cyan, 0.15),
                        );
                    });
                });

                ui.add_space(4.0);

                // URL + Updated timestamp + AutoUpdate / Override tags
                ui.horizontal_wrapped(|ui| {
                    if let Some(ref url) = item.url {
                        if !url.is_empty() {
                            ui.label(
                                RichText::new(shorten_url(url))
                                    .size(11.0)
                                    .monospace()
                                    .color(palette.text_muted),
                            )
                            .on_hover_text(url);
                        }
                    }
                    if let Some(ts) = item.updated {
                        if let Some(fmt_ts) = format_epoch_ts(ts) {
                            ui.label(
                                RichText::new(format!(
                                    "· {} {fmt_ts}",
                                    i18n.tr(TextKey::UpdatedAt)
                                ))
                                .size(11.0)
                                .color(palette.text_secondary),
                            );
                        }
                    }
                    if item.auto_update_enabled() {
                        let iv_txt = match &item.interval {
                            Some(ProfileInterval::Minutes(m)) => format!("⏰ {m}m"),
                            Some(ProfileInterval::Cron(c)) => format!("⏰ {c}"),
                            None => "⏰ Auto".to_string(),
                        };
                        pill_badge(ui, &iv_txt, palette.accent, tint_fill(palette.accent, 0.14));
                    }
                    if !item.overrides.is_empty() {
                        let ov_lbl = if i18n.is_zh() {
                            format!("🧩 覆写×{}", item.overrides.len())
                        } else {
                            format!("🧩 Ov×{}", item.overrides.len())
                        };
                        pill_badge(
                            ui,
                            &ov_lbl,
                            palette.accent_cyan,
                            tint_fill(palette.accent_cyan, 0.14),
                        );
                    }
                });

                // Subscription traffic progress bar
                if let Some(sub) = item.effective_sub_info() {
                    ui.add_space(8.0);
                    let used = sub.upload.saturating_add(sub.download);
                    let ratio = if sub.total > 0 {
                        (used as f32 / sub.total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let bar_color = if ratio > 0.90 {
                        palette.danger
                    } else if ratio > 0.75 {
                        palette.warning
                    } else {
                        palette.accent
                    };

                    ui.horizontal_wrapped(|ui| {
                        let usage_txt = if sub.total > 0 {
                            format!(
                                "{}: {} / {} ({:.1}%)",
                                i18n.tr(TextKey::TrafficUsed),
                                format_bytes(used),
                                format_bytes(sub.total),
                                ratio * 100.0
                            )
                        } else {
                            format!(
                                "{}: ↑ {} / ↓ {}",
                                i18n.tr(TextKey::TrafficUsed),
                                format_bytes(sub.upload),
                                format_bytes(sub.download)
                            )
                        };
                        ui.label(
                            RichText::new(usage_txt)
                                .size(11.5)
                                .monospace()
                                .color(palette.text_secondary),
                        );

                        if let Some(exp) = sub.expire {
                            if let Some(exp_str) = format_epoch_date(exp) {
                                ui.label(
                                    RichText::new(format!(
                                        "· {}: {exp_str}",
                                        i18n.tr(TextKey::ExpiresAt)
                                    ))
                                    .size(11.0)
                                    .color(palette.text_muted),
                                );
                            }
                        }
                    });

                    ui.add_space(3.0);
                    let (bar_rect, _) = ui.allocate_exact_size(vec2(inner_w, 6.0), Sense::hover());
                    ui.painter()
                        .rect_filled(bar_rect, CornerRadius::same(3), palette.bg_input);
                    if ratio > 0.0 {
                        let mut fill_rect = bar_rect;
                        fill_rect.set_width((bar_rect.width() * ratio).max(4.0));
                        ui.painter()
                            .rect_filled(fill_rect, CornerRadius::same(3), bar_color);
                    }
                }

                ui.add_space(10.0);

                // Action buttons row (pure horizontal_wrapped so buttons wrap cleanly without overlapping)
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

                    if !is_current
                        && tinted_button(
                            ui,
                            i18n.tr(TextKey::ActivateProfile),
                            palette.accent,
                            palette,
                        )
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::ActivateProfile {
                            id: item.id.clone(),
                        });
                    }

                    let is_remote = item.profile_type.eq_ignore_ascii_case("remote")
                        || item.url.as_deref().is_some_and(|u| !u.is_empty());
                    if is_remote
                        && tinted_button(
                            ui,
                            i18n.tr(TextKey::UpdateProfile),
                            palette.success,
                            palette,
                        )
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::UpdateProfile {
                            id: item.id.clone(),
                        });
                    }

                    if ui
                        .button(
                            RichText::new(i18n.tr(TextKey::EditYaml))
                                .size(12.0)
                                .color(palette.text_primary),
                        )
                        .clicked()
                    {
                        self.editor_profile_id = Some(item.id.clone());
                        self.editor_profile_name = item.name.clone();
                        self.editor_yaml_draft.clear();
                        self.last_synced_revision = None;
                        self.pending_save_base_rev = None;
                        let _ = cmd_tx.send(CoreCommand::LoadProfileRawYaml {
                            id: item.id.clone(),
                        });
                    }

                    let settings_lbl = if i18n.is_zh() { "设置" } else { "Settings" };
                    if ui
                        .button(
                            RichText::new(settings_lbl)
                                .size(12.0)
                                .color(palette.text_primary),
                        )
                        .clicked()
                    {
                        self.meta_profile_id = Some(item.id.clone());
                        self.meta_name = item.name.clone();
                        self.meta_url = item.url.clone().unwrap_or_default();
                        self.meta_auto_update = item.auto_update_enabled();
                        self.meta_interval_raw = match &item.interval {
                            Some(ProfileInterval::Minutes(m)) => m.to_string(),
                            Some(ProfileInterval::Cron(c)) => c.clone(),
                            None => String::new(),
                        };
                        self.meta_overrides = item.overrides.clone();
                    }

                    let rules_lbl = if i18n.is_zh() {
                        "自定义规则"
                    } else {
                        "Custom Rules"
                    };
                    if ui
                        .button(
                            RichText::new(rules_lbl)
                                .size(12.0)
                                .color(palette.text_primary),
                        )
                        .clicked()
                    {
                        self.rules_profile_id = Some(item.id.clone());
                        self.rules_profile_name = item.name.clone();
                        self.rules_draft = ProfileCustomRules::default();
                        self.rules_open_base_rev = Some(snap.custom_rules_revision);
                        self.rules_last_synced_rev = None;
                        let _ = cmd_tx.send(CoreCommand::LoadProfileCustomRules {
                            id: item.id.clone(),
                        });
                    }

                    let confirming = self.pending_delete_id.as_deref() == Some(item.id.as_str());
                    let del_label = if confirming {
                        i18n.tr(TextKey::ConfirmDelete)
                    } else {
                        i18n.tr(TextKey::DeleteProfile)
                    };
                    if tinted_button(ui, del_label, palette.danger, palette).clicked() {
                        if confirming {
                            let _ = cmd_tx.send(CoreCommand::DeleteProfile {
                                id: item.id.clone(),
                            });
                            self.pending_delete_id = None;
                        } else {
                            self.pending_delete_id = Some(item.id.clone());
                        }
                    }
                });
            });
    }

    fn render_runtime_yaml_modal(
        &mut self,
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
    ) {
        if !self.runtime_preview_open {
            return;
        }

        let screen = ctx.screen_rect();
        let mut should_close = false;
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            should_close = true;
        }

        egui::Area::new(Id::new("cp_runtime_yaml_backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(140));
                if resp.clicked() {
                    should_close = true;
                }
            });

        let modal_w = (screen.width() - 80.0).clamp(440.0, 860.0);
        let modal_h = (screen.height() - 90.0).clamp(320.0, 600.0);
        let pos = egui::pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        egui::Area::new(Id::new("cp_runtime_yaml_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if i18n.is_zh() {
                                "最终生效合成配置预览 (work/config.yaml — 只读)"
                            } else {
                                "Synthesized Runtime Configuration Preview (work/config.yaml)"
                            })
                            .size(15.5)
                            .strong()
                            .color(palette.text_primary),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if snap.runtime_config_loading {
                                pill_badge(
                                    ui,
                                    if i18n.is_zh() {
                                        "正在合成..."
                                    } else {
                                        "Synthesizing..."
                                    },
                                    palette.accent_cyan,
                                    tint_fill(palette.accent_cyan, 0.16),
                                );
                            } else {
                                pill_badge(
                                    ui,
                                    "READ-ONLY",
                                    palette.success,
                                    tint_fill(palette.success, 0.16),
                                );
                            }
                        });
                    });

                    ui.add_space(8.0);

                    let raw_text: &str = snap.runtime_config_yaml.as_str();
                    ScrollArea::vertical()
                        .id_salt("cp_runtime_yaml_scroll")
                        .max_height(modal_h - 115.0)
                        .show(ui, |ui| {
                            let mut readonly_view: &str = raw_text;
                            ui.add(
                                TextEdit::multiline(&mut readonly_view)
                                    .code_editor()
                                    .desired_rows(22)
                                    .desired_width(f32::INFINITY),
                            );
                        });

                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !raw_text.is_empty(),
                                egui::Button::new(i18n.tr(TextKey::CopyText)),
                            )
                            .clicked()
                        {
                            ctx.copy_text(raw_text.to_string());
                        }

                        ui.label(
                            RichText::new(format!(
                                "{} lines · {}",
                                raw_text.lines().count(),
                                format_bytes(raw_text.len() as u64)
                            ))
                            .size(11.5)
                            .monospace()
                            .color(palette.text_muted),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let close_lbl = if i18n.is_zh() { "关闭" } else { "Close" };
                            if accent_button(ui, close_lbl, palette).clicked() {
                                should_close = true;
                            }
                        });
                    });
                });
            });

        if should_close {
            self.runtime_preview_open = false;
        }
    }

    fn render_meta_editor_modal(
        &mut self,
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let Some(profile_id) = self.meta_profile_id.clone() else {
            return;
        };

        let screen = ctx.screen_rect();
        let mut should_close = false;
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            should_close = true;
        }

        egui::Area::new(Id::new("cp_profile_meta_backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(140));
                if resp.clicked() {
                    should_close = true;
                }
            });

        let modal_w = (screen.width() - 80.0).clamp(380.0, 560.0);
        let modal_h = (screen.height() - 100.0).clamp(300.0, 480.0);
        let pos = egui::pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let parsed_interval = parse_interval_input(&self.meta_interval_raw);

        egui::Area::new(Id::new("cp_profile_meta_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);

                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "⚙ 编辑订阅元信息与局部覆写绑定"
                        } else {
                            "⚙ Edit Subscription Metadata & Bound Overrides"
                        })
                        .size(15.5)
                        .strong()
                        .color(palette.text_primary),
                    );

                    ui.add_space(10.0);

                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "订阅名称"
                        } else {
                            "Profile Name"
                        })
                        .size(12.0)
                        .color(palette.text_secondary),
                    );
                    ui.add(
                        TextEdit::singleline(&mut self.meta_name)
                            .desired_width(f32::INFINITY),
                    );

                    ui.add_space(6.0);

                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "远程订阅链接 (本地订阅可留空)"
                        } else {
                            "Remote Subscription URL (leave empty for local)"
                        })
                        .size(12.0)
                        .color(palette.text_secondary),
                    );
                    ui.add(
                        TextEdit::singleline(&mut self.meta_url)
                            .hint_text("https://...")
                            .desired_width(f32::INFINITY),
                    );

                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        toggle_switch(ui, &mut self.meta_auto_update, palette);
                        ui.label(
                            RichText::new(if i18n.is_zh() {
                                "开启定时自动更新 (autoUpdate)"
                            } else {
                                "Enable Scheduled Auto-Update"
                            })
                            .size(12.5)
                            .strong()
                            .color(palette.text_primary),
                        );
                    });

                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if i18n.is_zh() {
                                "更新周期 (分钟数 或 5字段 Cron):"
                            } else {
                                "Interval (minutes or 5-field Cron):"
                            })
                            .size(12.0)
                            .color(palette.text_secondary),
                        );
                        ui.add(
                            TextEdit::singleline(&mut self.meta_interval_raw)
                                .hint_text("120 / 0 */6 * * *")
                                .desired_width(180.0),
                        );
                    });

                    if let Err(err_hint) = &parsed_interval {
                        ui.label(RichText::new(*err_hint).size(11.0).color(palette.danger));
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "绑定局部覆写规则 (仅对当前订阅生效):"
                        } else {
                            "Bind Per-Profile Overrides:"
                        })
                        .size(12.0)
                        .strong()
                        .color(palette.text_secondary),
                    );
                    ui.add_space(4.0);

                    ScrollArea::vertical()
                        .id_salt("cp_meta_overrides_scroll")
                        .max_height(130.0)
                        .show(ui, |ui| {
                            if snap.overrides.items.is_empty() {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "暂无可选覆写，可在「覆写与资源」页新建。"
                                    } else {
                                        "No overrides available. Create one in Overrides & Providers."
                                    })
                                    .size(11.5)
                                    .color(palette.text_muted),
                                );
                            } else {
                                for ov in &snap.overrides.items {
                                    let mut checked =
                                        self.meta_overrides.iter().any(|id| id == &ov.id);
                                    let label = if ov.global {
                                        format!("{}  [GLOBAL]", ov.name)
                                    } else {
                                        ov.name.clone()
                                    };
                                    if ui.checkbox(&mut checked, label).changed() {
                                        if checked {
                                            if !self.meta_overrides.contains(&ov.id) {
                                                self.meta_overrides.push(ov.id.clone());
                                            }
                                        } else {
                                            self.meta_overrides.retain(|id| id != &ov.id);
                                        }
                                    }
                                }
                            }
                        });

                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let can_save =
                                !self.meta_name.trim().is_empty() && parsed_interval.is_ok();
                            let save_lbl = if i18n.is_zh() {
                                "保存元信息"
                            } else {
                                "Save Metadata"
                            };
                            ui.add_enabled_ui(can_save, |ui| {
                                if accent_button(ui, save_lbl, palette).clicked() {
                                    let clean_url = self.meta_url.trim().to_string();
                                    let _ = cmd_tx.send(CoreCommand::UpdateProfileMeta {
                                        id: profile_id.clone(),
                                        name: self.meta_name.trim().to_string(),
                                        url: (!clean_url.is_empty()).then_some(clean_url),
                                        auto_update: self.meta_auto_update,
                                        interval: parsed_interval.unwrap_or(None),
                                        overrides: self.meta_overrides.clone(),
                                    });
                                    should_close = true;
                                }
                            });

                            if ui.button(i18n.tr(TextKey::Cancel)).clicked() {
                                should_close = true;
                            }
                        });
                    });
                });
            });

        if should_close {
            self.meta_profile_id = None;
        }
    }

    fn render_custom_rules_modal(
        &mut self,
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let Some(profile_id) = self.rules_profile_id.clone() else {
            return;
        };

        let screen = ctx.screen_rect();
        let mut should_close = false;
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            should_close = true;
        }

        egui::Area::new(Id::new("cp_custom_rules_backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(140));
                if resp.clicked() {
                    should_close = true;
                }
            });

        let modal_w = (screen.width() - 80.0).clamp(440.0, 740.0);
        let modal_h = (screen.height() - 90.0).clamp(340.0, 540.0);
        let pos = egui::pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let is_loading = snap.custom_rules_loading || self.rules_last_synced_rev.is_none();

        egui::Area::new(Id::new("cp_custom_rules_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} — {}",
                                if i18n.is_zh() {
                                    "自定义分流规则 (rules/{id}.yaml)"
                                } else {
                                    "Profile Custom Rules"
                                },
                                self.rules_profile_name
                            ))
                            .size(15.5)
                            .strong()
                            .color(palette.text_primary),
                        );

                        if is_loading {
                            pill_badge(
                                ui,
                                if i18n.is_zh() {
                                    "正在加载规则..."
                                } else {
                                    "Loading rules..."
                                },
                                palette.accent_cyan,
                                tint_fill(palette.accent_cyan, 0.16),
                            );
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            for (is_app, lbl) in [
                                (
                                    true,
                                    if i18n.is_zh() {
                                        format!("后置规则 Append ({})", self.rules_draft.append.len())
                                    } else {
                                        format!("Append ({})", self.rules_draft.append.len())
                                    },
                                ),
                                (
                                    false,
                                    if i18n.is_zh() {
                                        format!(
                                            "前置高优 Prepend ({})",
                                            self.rules_draft.prepend.len()
                                        )
                                    } else {
                                        format!("Prepend ({})", self.rules_draft.prepend.len())
                                    },
                                ),
                            ] {
                                let selected = self.rules_tab_append == is_app;
                                let btn = egui::Button::new(
                                    RichText::new(lbl).size(11.5).strong().color(if selected {
                                        palette.accent
                                    } else {
                                        palette.text_secondary
                                    }),
                                )
                                .fill(if selected {
                                    tint_fill(palette.accent, 0.20)
                                } else {
                                    palette.bg_panel
                                })
                                .stroke(Stroke::new(
                                    1.0_f32,
                                    if selected {
                                        palette.accent
                                    } else {
                                        palette.border
                                    },
                                ))
                                .corner_radius(CornerRadius::same(7));
                                if ui.add(btn).clicked() {
                                    self.rules_tab_append = is_app;
                                }
                            }
                        });
                    });

                    ui.add_space(8.0);

                    // Quick add bar (disabled while custom rules are loading from disk)
                    ui.add_enabled_ui(!is_loading, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ComboBox::from_id_salt("cp_prof_custom_rule_type")
                                .width(135.0)
                                .selected_text(&self.new_rule_type)
                                .show_ui(ui, |ui| {
                                    for rt in [
                                        "DOMAIN-SUFFIX",
                                        "DOMAIN",
                                        "DOMAIN-KEYWORD",
                                        "IP-CIDR",
                                        "IP-CIDR6",
                                        "PROCESS-NAME",
                                        "GEOIP",
                                        "GEOSITE",
                                    ] {
                                        ui.selectable_value(
                                            &mut self.new_rule_type,
                                            rt.to_string(),
                                            rt,
                                        );
                                    }
                                });

                            let pw = (ui.available_width() - 255.0).max(120.0);
                            ui.add(
                                TextEdit::singleline(&mut self.new_rule_payload)
                                    .hint_text("example.com / 1.1.1.0/24")
                                    .desired_width(pw),
                            );

                            ComboBox::from_id_salt("cp_prof_custom_rule_target")
                                .width(135.0)
                                .selected_text(&self.new_rule_target)
                                .show_ui(ui, |ui| {
                                    for builtin in ["DIRECT", "PROXY", "REJECT"] {
                                        ui.selectable_value(
                                            &mut self.new_rule_target,
                                            builtin.to_string(),
                                            builtin,
                                        );
                                    }
                                    for g in snap.groups.iter() {
                                        if !g.hidden {
                                            ui.selectable_value(
                                                &mut self.new_rule_target,
                                                g.name.clone(),
                                                &g.name,
                                            );
                                        }
                                    }
                                });

                            let add_lbl = if i18n.is_zh() { "+ 添加" } else { "+ Add" };
                            if tinted_button(ui, add_lbl, palette.accent, palette).clicked() {
                                let raw = self.new_rule_payload.trim();
                                if !raw.is_empty() {
                                    let formatted = if raw.split(',').count() >= 3 {
                                        raw.to_string()
                                    } else {
                                        format!(
                                            "{},{raw},{}",
                                            self.new_rule_type, self.new_rule_target
                                        )
                                    };
                                    if self.rules_tab_append {
                                        self.rules_draft.append.push(formatted);
                                    } else {
                                        self.rules_draft.prepend.insert(0, formatted);
                                    }
                                    self.new_rule_payload.clear();
                                }
                            }
                        });
                    });

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    let active_vec = if self.rules_tab_append {
                        &mut self.rules_draft.append
                    } else {
                        &mut self.rules_draft.prepend
                    };

                    let mut remove_idx: Option<usize> = None;
                    ScrollArea::vertical()
                        .id_salt("cp_custom_rules_list_scroll")
                        .max_height(modal_h - 165.0)
                        .show(ui, |ui| {
                            if is_loading {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(28.0);
                                    ui.label(
                                        RichText::new(if i18n.is_zh() {
                                            "正在读取该订阅的自定义规则文件..."
                                        } else {
                                            "Loading custom rules from disk..."
                                        })
                                        .size(12.5)
                                        .color(palette.accent_cyan),
                                    );
                                    ui.add_space(28.0);
                                });
                            } else if active_vec.is_empty() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(24.0);
                                    ui.label(
                                        RichText::new(if i18n.is_zh() {
                                            "当前列表暂无规则，可在上方输入域名/IP/进程并点击「+ 添加」。"
                                        } else {
                                            "No custom rules in this list yet. Add entries above."
                                        })
                                        .size(12.5)
                                        .color(palette.text_muted),
                                    );
                                    ui.add_space(24.0);
                                });
                            } else {
                                ui.add_enabled_ui(!is_loading, |ui| {
                                    for (idx, line) in active_vec.iter().enumerate() {
                                        egui::Frame::new()
                                            .fill(palette.bg_panel)
                                            .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                                            .corner_radius(CornerRadius::same(7))
                                            .inner_margin(Margin::symmetric(10, 5))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(format!("#{}", idx + 1))
                                                            .size(11.0)
                                                            .monospace()
                                                            .color(palette.text_muted),
                                                    );
                                                    ui.label(
                                                        RichText::new(line)
                                                            .size(12.0)
                                                            .monospace()
                                                            .color(palette.text_primary),
                                                    );
                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            if ui
                                                                .small_button(
                                                                    RichText::new("✕")
                                                                        .size(11.0)
                                                                        .color(palette.danger),
                                                                )
                                                                .clicked()
                                                            {
                                                                remove_idx = Some(idx);
                                                            }
                                                        },
                                                    );
                                                });
                                            });
                                        ui.add_space(4.0);
                                    }
                                });
                            }
                        });

                    if !is_loading {
                        if let Some(i) = remove_idx {
                            if i < active_vec.len() {
                                active_vec.remove(i);
                            }
                        }
                    }

                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let save_lbl = if i18n.is_zh() {
                                "保存并热重载规则"
                            } else {
                                "Save Custom Rules"
                            };
                            ui.add_enabled_ui(!is_loading, |ui| {
                                if accent_button(ui, save_lbl, palette).clicked() {
                                    let _ = cmd_tx.send(CoreCommand::SaveProfileCustomRules {
                                        id: profile_id.clone(),
                                        rules: self.rules_draft.clone(),
                                    });
                                    should_close = true;
                                }
                            });

                            if ui.button(i18n.tr(TextKey::Cancel)).clicked() {
                                should_close = true;
                            }
                        });
                    });
                });
            });

        if should_close {
            self.rules_profile_id = None;
            self.rules_open_base_rev = None;
            self.rules_last_synced_rev = None;
        }
    }

    fn render_yaml_editor_modal(
        &mut self,
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let Some(profile_id) = self.editor_profile_id.clone() else {
            return;
        };

        let screen = ctx.screen_rect();
        let mut should_close = false;

        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            should_close = true;
        }

        egui::Area::new(Id::new("cp_yaml_editor_backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(140));
                if resp.clicked() {
                    should_close = true;
                }
            });

        let modal_w = (screen.width() - 80.0).clamp(420.0, 820.0);
        let modal_h = (screen.height() - 90.0).clamp(320.0, 580.0);
        let pos = egui::pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let is_loading = snap.editing_profile_loading || self.last_synced_revision.is_none();
        let yaml_check = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&self.editor_yaml_draft);
        let is_valid_mapping = matches!(yaml_check, Ok(ref v) if v.is_mapping());

        egui::Area::new(Id::new("cp_yaml_editor_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} — {}",
                                i18n.tr(TextKey::YamlEditorTitle),
                                self.editor_profile_name
                            ))
                            .size(15.5)
                            .strong()
                            .color(palette.text_primary),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if is_loading {
                                let loading_txt = if i18n.is_zh() {
                                    "正在加载配置..."
                                } else {
                                    "Loading configuration..."
                                };
                                pill_badge(
                                    ui,
                                    loading_txt,
                                    palette.accent_cyan,
                                    tint_fill(palette.accent_cyan, 0.16),
                                );
                            } else if is_valid_mapping {
                                pill_badge(
                                    ui,
                                    i18n.tr(TextKey::YamlValid),
                                    palette.success,
                                    tint_fill(palette.success, 0.16),
                                );
                            } else {
                                pill_badge(
                                    ui,
                                    i18n.tr(TextKey::YamlInvalid),
                                    palette.danger,
                                    tint_fill(palette.danger, 0.16),
                                );
                            }
                        });
                    });

                    if !is_loading {
                        if let Err(ref err) = yaml_check {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(err.to_string())
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.danger),
                            );
                        } else if !is_valid_mapping {
                            ui.add_space(4.0);
                            let msg = if i18n.is_zh() {
                                "配置根节点必须为非空 YAML 映射 (Mapping)，禁止提交空文件或纯注释"
                            } else {
                                "Root YAML document must be a non-empty mapping"
                            };
                            ui.label(
                                RichText::new(msg)
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.warning),
                            );
                        }
                    }

                    ui.add_space(8.0);

                    ScrollArea::vertical()
                        .id_salt("cp_yaml_editor_scroll")
                        .max_height(modal_h - 125.0)
                        .show(ui, |ui| {
                            let hint = if is_loading {
                                if i18n.is_zh() {
                                    "正在加载配置..."
                                } else {
                                    "Loading configuration..."
                                }
                            } else {
                                ""
                            };
                            ui.add_enabled(
                                !is_loading && !snap.editing_profile_saving,
                                TextEdit::multiline(&mut self.editor_yaml_draft)
                                    .hint_text(hint)
                                    .code_editor()
                                    .desired_rows(20)
                                    .desired_width(f32::INFINITY),
                            );
                        });

                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !is_loading && !snap.editing_profile_saving,
                                egui::Button::new(i18n.tr(TextKey::CopyText)),
                            )
                            .clicked()
                        {
                            ctx.copy_text(self.editor_yaml_draft.clone());
                        }

                        ui.label(
                            RichText::new(format!(
                                "{} lines · {}",
                                self.editor_yaml_draft.lines().count(),
                                format_bytes(self.editor_yaml_draft.len() as u64)
                            ))
                            .size(11.5)
                            .monospace()
                            .color(palette.text_muted),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let is_saving = snap.editing_profile_saving;
                            let can_save = !snap.editing_profile_loading
                                && !is_saving
                                && self.last_synced_revision.is_some()
                                && matches!(yaml_check, Ok(ref v) if v.is_mapping());
                            let save_label = if is_saving {
                                if i18n.is_zh() {
                                    "校验保存中..."
                                } else {
                                    "Validating..."
                                }
                            } else {
                                i18n.tr(TextKey::SaveAndReload)
                            };
                            ui.add_enabled_ui(can_save, |ui| {
                                if accent_button(ui, save_label, palette).clicked() {
                                    self.pending_save_base_rev =
                                        Some(snap.editing_profile_revision);
                                    let _ = cmd_tx.send(CoreCommand::SaveProfileRawYaml {
                                        id: profile_id.clone(),
                                        yaml_content: self.editor_yaml_draft.clone(),
                                    });
                                }
                            });

                            if ui
                                .add_enabled(
                                    !is_saving,
                                    egui::Button::new(i18n.tr(TextKey::Cancel)),
                                )
                                .clicked()
                            {
                                should_close = true;
                            }
                        });
                    });
                });
            });

        if should_close && !snap.editing_profile_saving {
            self.editor_profile_id = None;
            self.last_synced_revision = None;
            self.pending_save_base_rev = None;
        }
    }
}

fn parse_interval_input(raw: &str) -> Result<Option<ProfileInterval>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Ok(mins) = trimmed.parse::<u64>() {
        if mins == 0 {
            return Err("更新间隔分钟数须大于 0 (或留空)");
        }
        return Ok(Some(ProfileInterval::Minutes(mins)));
    }
    if trimmed.split_whitespace().count() == 5 {
        return Ok(Some(ProfileInterval::Cron(trimmed.to_string())));
    }
    Err("请输入正整数分钟数（如 60）或标准 5 字段 Cron 表达式（如 0 */6 * * *）")
}

fn derive_name_from_url(url: &str) -> String {
    let stripped = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = stripped.split('/').next().unwrap_or("Remote Profile");
    if host.is_empty() {
        "Remote Profile".to_string()
    } else {
        host.to_string()
    }
}

fn shorten_url(url: &str) -> String {
    if url.chars().count() <= 40 {
        return url.to_string();
    }
    let prefix: String = url.chars().take(37).collect();
    format!("{prefix}…")
}

pub(crate) fn normalize_epoch_secs(raw_ts: u64) -> Option<i64> {
    let secs = if raw_ts >= 10_000_000_000 {
        (raw_ts / 1000) as i64
    } else {
        raw_ts as i64
    };
    (secs > 0).then_some(secs)
}

fn format_epoch_ts(raw_ts: u64) -> Option<String> {
    let secs = normalize_epoch_secs(raw_ts)?;
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
}

fn format_epoch_date(raw_ts: u64) -> Option<String> {
    let secs = normalize_epoch_secs(raw_ts)?;
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
}
