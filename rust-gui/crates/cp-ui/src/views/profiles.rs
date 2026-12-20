use crate::i18n::{I18n, TextKey};
use crate::icons::{
    compact_danger_button, compact_ghost_button, compact_secondary_button, icon_ghost_button,
    icon_primary_button, icon_secondary_button, icon_title, neutral_tag, VectorIcon,
};
use crate::macaron_art::paint_cloud_network_spot;
use crate::primitives::{
    equal_height_card_grid, macaron_pill_badge, segmented_control, split_row, text_input_box,
    wavy_divider, GridCardSurface,
};
use crate::theme::{ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_MICRO, FONT_TITLE};
use crate::views::{measure_macaron_pill_width, toggle_switch};
use chrono::{Local, TimeZone};
use cp_types::{
    format_bytes, CoreCommand, ProfileCustomRules, ProfileInterval, ProfileItem, UiSnapshot,
};
use egui::{
    pos2, vec2, Align, Color32, ComboBox, Context, CornerRadius, FontId, Id, Label, Layout, Margin,
    Order, RichText, ScrollArea, Sense, Stroke, TextEdit, TextStyle, TextWrapMode, Ui, WidgetText,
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
    pub fn clear_caches(&mut self) {
        if self.editor_profile_id.is_none() {
            self.editor_yaml_draft.clear();
            self.editor_yaml_draft.shrink_to_fit();
        }
    }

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

        // Top import & merged config preview card (crisp two-row 30.0px structure, zero truncation)
        self.render_import_card(ui, palette, i18n, cmd_tx);

        ui.add_space(12.0);

        if snap.profiles.items.is_empty() {
            palette.card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    let (spot_rect, _) = ui.allocate_exact_size(vec2(210.0, 105.0), Sense::hover());
                    paint_cloud_network_spot(ui.painter(), spot_rect, palette);
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(i18n.tr(TextKey::NoProfiles))
                            .size(FONT_BODY)
                            .color(palette.text_secondary),
                    );
                    ui.add_space(28.0);
                });
            });
        } else {
            ScrollArea::vertical()
                .id_salt("cp_profiles_scroll")
                .drag_to_scroll(false)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(2.0);
                    equal_height_card_grid(
                        ui,
                        "cp_profiles_equal_grid",
                        &snap.profiles.items,
                        340.0,
                        2,
                        12.0,
                        12.0,
                        vec2(16.0, 14.0),
                        |cell_ui, _idx, item, inner_w| {
                            let is_current =
                                snap.profiles.current.as_deref() == Some(item.id.as_str());
                            self.render_profile_card_body(
                                cell_ui, item, is_current, inner_w, snap, palette, i18n, cmd_tx,
                            );
                            GridCardSurface::standard(palette, is_current)
                        },
                    );
                    ui.add_space(12.0);
                });
        }

        // Modals
        self.render_yaml_editor_modal(ctx, snap, palette, i18n, cmd_tx);
        self.render_runtime_yaml_modal(ctx, snap, palette, i18n);
        self.render_meta_editor_modal(ctx, snap, palette, i18n, cmd_tx);
        self.render_custom_rules_modal(ctx, snap, palette, i18n, cmd_tx);
    }

    fn render_import_card(
        &mut self,
        ui: &mut Ui,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            let full_w = ui.available_width();
            ui.set_width(full_w);

            // Row 1: Name (170.0px) + Subscription URL (elastic remaining full width)
            let mut submit_remote = false;
            ui.allocate_ui_with_layout(
                vec2(full_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    text_input_box(
                        ui,
                        &mut self.input_name,
                        i18n.tr(TextKey::ProfileNameHint),
                        170.0,
                        palette,
                    );

                    let url_w = ui.available_width().max(120.0);
                    let url_resp = text_input_box(
                        ui,
                        &mut self.input_url,
                        i18n.tr(TextKey::ProfileUrlHint),
                        url_w,
                        palette,
                    );
                    if url_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_remote = true;
                    }
                },
            );

            ui.add_space(2.0);

            // Row 2: split_row — Primary Import URL + Secondary Import File + Update All | Ghost Merged Config
            let preview_lbl = if i18n.is_zh() {
                "合成预览"
            } else {
                "Merged Config"
            };
            let right_w =
                measure_icon_btn_width(ui, true, preview_lbl, FONT_CAPTION, false, CONTROL_HEIGHT)
                    + 2.0;

            split_row(
                ui,
                "cp_profiles_import_actions",
                CONTROL_HEIGHT,
                right_w,
                540.0,
                |ui, _left_w| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    if icon_primary_button(
                        ui,
                        Some(VectorIcon::Plus),
                        i18n.tr(TextKey::ImportRemoteProfile),
                        palette,
                    )
                    .clicked()
                    {
                        submit_remote = true;
                    }

                    if icon_secondary_button(
                        ui,
                        Some(VectorIcon::Folder),
                        i18n.tr(TextKey::ImportLocalYaml),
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

                    if icon_secondary_button(
                        ui,
                        Some(VectorIcon::Refresh),
                        i18n.tr(TextKey::UpdateAllProfiles),
                        palette,
                    )
                    .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::UpdateAllProfiles);
                    }
                },
                |ui| {
                    if icon_ghost_button(ui, Some(VectorIcon::Eye), preview_lbl, palette)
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
                },
            );

            if submit_remote {
                if let Some((name, url)) =
                    resolve_remote_profile_submission(&self.input_name, &self.input_url)
                {
                    let _ = cmd_tx.send(CoreCommand::AddRemoteProfile { name, url });
                    self.input_name.clear();
                    self.input_url.clear();
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_profile_card_body(
        &mut self,
        ui: &mut Ui,
        item: &ProfileItem,
        is_current: bool,
        inner_w: f32,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        ui.spacing_mut().item_spacing.y = 6.0;

        let is_remote = item.profile_type.eq_ignore_ascii_case("remote")
            || item.url.as_deref().is_some_and(|u| !u.is_empty());
        let kind_tag = if is_remote { "REMOTE" } else { "LOCAL" };

        // 1. Top Row: Subscription Name (truncated) on left; Active Mint pill + REMOTE/LOCAL Macaron pill on right
        let kind_triad = if is_remote {
            palette.sky
        } else {
            palette.lavender
        };
        let kind_tag_w = measure_macaron_pill_width(ui, kind_tag);
        let active_badge_w = if is_current {
            measure_macaron_pill_width(ui, i18n.tr(TextKey::ProfileActiveBadge)) + 6.0
        } else {
            0.0
        };
        let top_right_w = active_badge_w + kind_tag_w;
        let title_max_w = (inner_w - top_right_w - 8.0).max(60.0);

        ui.allocate_ui_with_layout(
            vec2(inner_w, 22.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                ui.allocate_ui_with_layout(
                    vec2(title_max_w, 22.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(&item.name)
                                    .size(FONT_TITLE)
                                    .strong()
                                    .color(palette.text_primary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&item.name);
                    },
                );

                let rem = (ui.available_width() - top_right_w).max(0.0);
                if rem > 0.0 {
                    ui.add_space(rem);
                }

                if is_current {
                    macaron_pill_badge(ui, i18n.tr(TextKey::ProfileActiveBadge), palette.mint);
                }
                macaron_pill_badge(ui, kind_tag, kind_triad);
            },
        );

        // 2. Middle Zone — Row 1: Domain/Filename + Updated At + Optional AutoUpdate & Override neutral_tags
        let auto_tag_txt = item.auto_update_enabled().then(|| match &item.interval {
            Some(ProfileInterval::Minutes(m)) => format!("{m}m"),
            Some(ProfileInterval::Cron(c)) => c.clone(),
            None => "Auto".to_string(),
        });
        let ov_tag_txt = (!item.overrides.is_empty()).then(|| {
            if i18n.is_zh() {
                format!("覆写×{}", item.overrides.len())
            } else {
                format!("Ov×{}", item.overrides.len())
            }
        });

        let mut meta_tags_w = 0.0;
        if let Some(ref iv) = auto_tag_txt {
            meta_tags_w += measure_neutral_tag_width(ui, true, iv) + 6.0;
        }
        if let Some(ref ov) = ov_tag_txt {
            meta_tags_w += measure_neutral_tag_width(ui, true, ov) + 6.0;
        }

        let source_str = match item.url.as_deref() {
            Some(u) if !u.trim().is_empty() => extract_domain_or_short(u),
            _ => format!("{}.yaml", item.id),
        };
        let meta_line = match item.updated.and_then(format_epoch_ts) {
            Some(fmt_ts) => format!("{source_str} · {} {fmt_ts}", i18n.tr(TextKey::UpdatedAt)),
            None => source_str,
        };
        let full_hover_source = match item.url.as_deref() {
            Some(u) if !u.trim().is_empty() => format!("{u}\n{meta_line}"),
            _ => meta_line.clone(),
        };

        ui.allocate_ui_with_layout(
            vec2(inner_w, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let text_max_w = (inner_w - meta_tags_w).max(56.0);
                ui.allocate_ui_with_layout(
                    vec2(text_max_w, 20.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(&meta_line)
                                    .size(FONT_CAPTION)
                                    .monospace()
                                    .color(palette.text_muted),
                            )
                            .truncate(),
                        )
                        .on_hover_text(full_hover_source);
                    },
                );

                if let Some(ref iv) = auto_tag_txt {
                    neutral_tag(ui, Some(VectorIcon::Clock), iv, palette);
                }
                if let Some(ref ov) = ov_tag_txt {
                    neutral_tag(ui, Some(VectorIcon::Layers), ov, palette);
                }
            },
        );

        // 2. Middle Zone — Row 2 + Fixed-Height 4.0px Quota Slot (keeps horizontal divider aligned across cards!)
        if let Some(sub) = item.effective_sub_info() {
            let used = sub.upload.saturating_add(sub.download);
            let ratio = if sub.total > 0 {
                (used as f32 / sub.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bar_color = if ratio > 0.90 {
                palette.sakura.ink
            } else if ratio > 0.72 {
                palette.peach.ink
            } else {
                palette.mint.ink
            };

            let usage_txt = if sub.total > 0 {
                if i18n.is_zh() {
                    format!(
                        "已用 {} / {} ({:.0}%)",
                        format_bytes(used),
                        format_bytes(sub.total),
                        ratio * 100.0
                    )
                } else {
                    format!(
                        "Used {} / {} ({:.0}%)",
                        format_bytes(used),
                        format_bytes(sub.total),
                        ratio * 100.0
                    )
                }
            } else {
                format!(
                    "{}: UL {} / DL {}",
                    i18n.tr(TextKey::TrafficUsed),
                    format_bytes(sub.upload),
                    format_bytes(sub.download)
                )
            };

            let exp_opt = sub
                .expire
                .and_then(format_epoch_date)
                .map(|d| format!("{} {d}", i18n.tr(TextKey::ExpiresAt)));
            let exp_w = exp_opt
                .as_deref()
                .map(|s| measure_text_width(ui, s, FONT_MICRO, false) + 6.0)
                .unwrap_or(0.0);

            ui.allocate_ui_with_layout(
                vec2(inner_w, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let usage_max_w = (inner_w - exp_w).max(60.0);
                    ui.allocate_ui_with_layout(
                        vec2(usage_max_w, 18.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(&usage_txt)
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_secondary),
                                )
                                .truncate(),
                            );
                        },
                    );

                    if let Some(ref exp_txt) = exp_opt {
                        let rem = (ui.available_width() - (exp_w - 6.0)).max(0.0);
                        if rem > 0.0 {
                            ui.add_space(rem);
                        }
                        ui.label(
                            RichText::new(exp_txt)
                                .size(FONT_MICRO)
                                .color(palette.text_muted),
                        );
                    }
                },
            );

            let (bar_rect, _) = ui.allocate_exact_size(vec2(inner_w, 5.0), Sense::hover());
            ui.painter()
                .rect_filled(bar_rect, CornerRadius::same(3), palette.bg_panel);
            if ratio > 0.0 {
                let mut fill_rect = bar_rect;
                fill_rect.set_width((bar_rect.width() * ratio).max(5.0));
                ui.painter()
                    .rect_filled(fill_rect, CornerRadius::same(3), bar_color);
            }
        } else {
            let static_lbl = if is_remote {
                if i18n.is_zh() {
                    "远程订阅配置"
                } else {
                    "Remote subscription"
                }
            } else if i18n.is_zh() {
                "本地静态配置"
            } else {
                "Local static config"
            };
            ui.allocate_ui_with_layout(
                vec2(inner_w, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new(static_lbl)
                            .size(FONT_MICRO)
                            .color(palette.text_muted),
                    );
                },
            );
            let (bar_rect, _) = ui.allocate_exact_size(vec2(inner_w, 5.0), Sense::hover());
            ui.painter()
                .rect_filled(bar_rect, CornerRadius::same(3), palette.bg_panel);
        }

        ui.add_space(2.0);

        // 3. Footer: 1px border_subtle horizontal hairline + restrained compact action row
        paint_hairline_divider(ui, inner_w, palette.border_subtle);

        ui.add_space(2.0);

        let act_lbl = i18n.tr(TextKey::ActivateProfile);
        let upd_lbl = i18n.tr(TextKey::UpdateProfile);
        let edit_lbl = i18n.tr(TextKey::EditYaml);
        let rules_lbl = if i18n.is_zh() { "规则" } else { "Rules" };
        let settings_lbl = if i18n.is_zh() { "设置" } else { "Settings" };

        let confirming = self.pending_delete_id.as_deref() == Some(item.id.as_str());
        let del_full_lbl = if confirming {
            i18n.tr(TextKey::ConfirmDelete)
        } else {
            i18n.tr(TextKey::DeleteProfile)
        };

        let btn_gap = 4.0;
        let mut primary_left_w = 0.0;
        let mut primary_cnt = 0usize;
        if !is_current {
            primary_left_w += measure_icon_btn_width(ui, true, act_lbl, FONT_MICRO, false, 24.0);
            primary_cnt += 1;
        }
        if is_remote {
            primary_left_w += measure_icon_btn_width(ui, true, upd_lbl, FONT_MICRO, false, 24.0);
            primary_cnt += 1;
        }
        let ghost_full_w = measure_icon_btn_width(ui, true, edit_lbl, FONT_MICRO, false, 24.0)
            + measure_icon_btn_width(ui, true, rules_lbl, FONT_MICRO, false, 24.0)
            + measure_icon_btn_width(ui, true, settings_lbl, FONT_MICRO, false, 24.0);
        let left_total_cnt = primary_cnt + 3;
        let left_gaps = (left_total_cnt.saturating_sub(1) as f32) * btn_gap;
        let left_full_w = primary_left_w + ghost_full_w + left_gaps;

        let del_full_w =
            measure_icon_btn_width(ui, true, del_full_lbl, FONT_MICRO, confirming, 24.0);
        let del_icon_only = !confirming && (left_full_w + 8.0 + del_full_w > inner_w);
        let eff_del_lbl = if del_icon_only { "" } else { del_full_lbl };
        let eff_del_w = if del_icon_only { 24.0 } else { del_full_w };

        let compact_ghost_icons_only = left_full_w + 8.0 + eff_del_w > inner_w;
        let eff_edit_lbl = if compact_ghost_icons_only {
            ""
        } else {
            edit_lbl
        };
        let eff_rules_lbl = if compact_ghost_icons_only {
            ""
        } else {
            rules_lbl
        };
        let eff_settings_lbl = if compact_ghost_icons_only {
            ""
        } else {
            settings_lbl
        };

        ui.allocate_ui_with_layout(
            vec2(inner_w, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = btn_gap;

                if !is_current
                    && compact_secondary_button(ui, Some(VectorIcon::Check), act_lbl, palette)
                        .clicked()
                {
                    let _ = cmd_tx.send(CoreCommand::ActivateProfile {
                        id: item.id.clone(),
                    });
                }

                if is_remote
                    && compact_secondary_button(ui, Some(VectorIcon::Refresh), upd_lbl, palette)
                        .clicked()
                {
                    let _ = cmd_tx.send(CoreCommand::UpdateProfile {
                        id: item.id.clone(),
                    });
                }

                let edit_resp =
                    compact_ghost_button(ui, Some(VectorIcon::Edit), eff_edit_lbl, palette);
                let edit_clicked = if compact_ghost_icons_only {
                    edit_resp.on_hover_text(edit_lbl).clicked()
                } else {
                    edit_resp.clicked()
                };
                if edit_clicked {
                    self.editor_profile_id = Some(item.id.clone());
                    self.editor_profile_name = item.name.clone();
                    self.editor_yaml_draft.clear();
                    self.editor_yaml_draft.shrink_to_fit();
                    self.last_synced_revision = None;
                    self.pending_save_base_rev = None;
                    let _ = cmd_tx.send(CoreCommand::LoadProfileRawYaml {
                        id: item.id.clone(),
                    });
                }

                let rules_resp =
                    compact_ghost_button(ui, Some(VectorIcon::GitBranch), eff_rules_lbl, palette);
                let rules_clicked = if compact_ghost_icons_only {
                    rules_resp.on_hover_text(rules_lbl).clicked()
                } else {
                    rules_resp.clicked()
                };
                if rules_clicked {
                    self.rules_profile_id = Some(item.id.clone());
                    self.rules_profile_name = item.name.clone();
                    self.rules_draft = ProfileCustomRules::default();
                    self.rules_open_base_rev = Some(snap.custom_rules_revision);
                    self.rules_last_synced_rev = None;
                    let _ = cmd_tx.send(CoreCommand::LoadProfileCustomRules {
                        id: item.id.clone(),
                    });
                }

                let set_resp =
                    compact_ghost_button(ui, Some(VectorIcon::Sliders), eff_settings_lbl, palette);
                let set_clicked = if compact_ghost_icons_only {
                    set_resp.on_hover_text(settings_lbl).clicked()
                } else {
                    set_resp.clicked()
                };
                if set_clicked {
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

                let spacer = (ui.available_width() - eff_del_w - btn_gap).max(0.0);
                if spacer > 0.0 {
                    ui.add_space(spacer);
                }

                let del_resp = compact_danger_button(
                    ui,
                    Some(VectorIcon::Trash),
                    eff_del_lbl,
                    confirming,
                    palette,
                );
                let del_clicked = if del_icon_only {
                    del_resp
                        .on_hover_text(i18n.tr(TextKey::DeleteProfile))
                        .clicked()
                } else {
                    del_resp.clicked()
                };
                if del_clicked {
                    if confirming {
                        let _ = cmd_tx.send(CoreCommand::DeleteProfile {
                            id: item.id.clone(),
                        });
                        self.pending_delete_id = None;
                    } else {
                        self.pending_delete_id = Some(item.id.clone());
                    }
                }
            },
        );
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
        let pos = pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        egui::Area::new(Id::new("cp_runtime_yaml_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    let body_w = modal_w - 36.0;
                    ui.set_width(body_w);

                    let (badge_txt, badge_triad) = if snap.runtime_config_loading {
                        (if i18n.is_zh() { "合成中" } else { "LOADING" }, palette.sky)
                    } else {
                        ("READ-ONLY", palette.lavender)
                    };
                    let hdr_right_w = measure_macaron_pill_width(ui, badge_txt);

                    split_row(
                        ui,
                        "cp_runtime_yaml_hdr",
                        26.0,
                        hdr_right_w,
                        320.0,
                        |ui, _w| {
                            icon_title(
                                ui,
                                VectorIcon::Eye,
                                palette.accent_primary,
                                if i18n.is_zh() {
                                    "合成配置预览 (work/config.yaml)"
                                } else {
                                    "Merged Runtime Config (work/config.yaml)"
                                },
                                FONT_TITLE,
                                palette.text_primary,
                            );
                        },
                        |ui| {
                            macaron_pill_badge(ui, badge_txt, badge_triad);
                        },
                    );

                    ui.add_space(8.0);

                    let raw_text: &str = snap.runtime_config_yaml.as_str();
                    ScrollArea::vertical()
                        .id_salt("cp_runtime_yaml_scroll")
                        .drag_to_scroll(false)
                        .max_height(modal_h - 120.0)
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

                    let close_lbl = if i18n.is_zh() { "关闭" } else { "Close" };
                    let ftr_right_w = measure_icon_btn_width(
                        ui,
                        false,
                        close_lbl,
                        FONT_CAPTION,
                        true,
                        CONTROL_HEIGHT,
                    ) + 2.0;

                    split_row(
                        ui,
                        "cp_runtime_yaml_ftr",
                        CONTROL_HEIGHT,
                        ftr_right_w,
                        300.0,
                        |ui, _w| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.add_enabled_ui(!raw_text.is_empty(), |ui| {
                                if icon_secondary_button(
                                    ui,
                                    Some(VectorIcon::Copy),
                                    i18n.tr(TextKey::CopyText),
                                    palette,
                                )
                                .clicked()
                                {
                                    ctx.copy_text(raw_text.to_string());
                                }
                            });
                            ui.label(
                                RichText::new(format!(
                                    "{} lines · {}",
                                    raw_text.lines().count(),
                                    format_bytes(raw_text.len() as u64)
                                ))
                                .size(FONT_MICRO)
                                .monospace()
                                .color(palette.text_muted),
                            );
                        },
                        |ui| {
                            if icon_primary_button(ui, None, close_lbl, palette).clicked() {
                                should_close = true;
                            }
                        },
                    );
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
        let modal_h = (screen.height() - 100.0).clamp(320.0, 500.0);
        let pos = pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let parsed_interval = parse_interval_input(&self.meta_interval_raw);

        egui::Area::new(Id::new("cp_profile_meta_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    let body_w = modal_w - 36.0;
                    ui.set_width(body_w);

                    icon_title(
                        ui,
                        VectorIcon::Sliders,
                        palette.accent,
                        if i18n.is_zh() {
                            "订阅设置与局部覆写"
                        } else {
                            "Profile Settings & Overrides"
                        },
                        FONT_TITLE,
                        palette.text_primary,
                    );

                    ui.add_space(10.0);

                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "订阅名称"
                        } else {
                            "Profile Name"
                        })
                        .size(FONT_CAPTION)
                        .color(palette.text_secondary),
                    );
                    text_input_box(ui, &mut self.meta_name, "", body_w, palette);

                    ui.add_space(6.0);

                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "远程订阅链接（本地配置可留空）"
                        } else {
                            "Remote URL (leave empty for local)"
                        })
                        .size(FONT_CAPTION)
                        .color(palette.text_secondary),
                    );
                    text_input_box(ui, &mut self.meta_url, "https://...", body_w, palette);

                    ui.add_space(8.0);

                    ui.allocate_ui_with_layout(
                        vec2(body_w, CONTROL_HEIGHT),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            toggle_switch(ui, &mut self.meta_auto_update, palette);
                            ui.label(
                                RichText::new(if i18n.is_zh() {
                                    "定时自动更新"
                                } else {
                                    "Scheduled Auto-Update"
                                })
                                .size(FONT_BODY)
                                .color(palette.text_primary),
                            );

                            let iv_w = 185.0;
                            let rem = (ui.available_width() - iv_w - 8.0).max(0.0);
                            if rem > 0.0 {
                                ui.add_space(rem);
                            }
                            text_input_box(
                                ui,
                                &mut self.meta_interval_raw,
                                if i18n.is_zh() {
                                    "分钟数 或 Cron (如 60)"
                                } else {
                                    "Minutes or Cron (e.g. 60)"
                                },
                                iv_w,
                                palette,
                            );
                        },
                    );

                    if let Err(err_hint) = &parsed_interval {
                        ui.label(
                            RichText::new(*err_hint)
                                .size(FONT_MICRO)
                                .color(palette.danger),
                        );
                    }

                    ui.add_space(6.0);
                    wavy_divider(ui, palette);
                    ui.add_space(4.0);

                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "局部覆写绑定"
                        } else {
                            "Bound Overrides"
                        })
                        .size(FONT_CAPTION)
                        .strong()
                        .color(palette.text_secondary),
                    );
                    ui.add_space(4.0);

                    ScrollArea::vertical()
                        .id_salt("cp_meta_overrides_scroll")
                        .drag_to_scroll(false)
                        .max_height(130.0)
                        .show(ui, |ui| {
                            if snap.overrides.items.is_empty() {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "暂无可选覆写，可在「覆写与资源」页新建。"
                                    } else {
                                        "No overrides available yet."
                                    })
                                    .size(FONT_CAPTION)
                                    .color(palette.text_muted),
                                );
                            } else {
                                for ov in &snap.overrides.items {
                                    let mut checked =
                                        self.meta_overrides.iter().any(|id| id == &ov.id);
                                    let label = if ov.global {
                                        format!("{} (GLOBAL)", ov.name)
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

                    let cancel_lbl = i18n.tr(TextKey::Cancel);
                    let save_lbl = if i18n.is_zh() { "保存" } else { "Save" };
                    let ftr_right_w = measure_icon_btn_width(
                        ui,
                        false,
                        cancel_lbl,
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    ) + 8.0
                        + measure_icon_btn_width(
                            ui,
                            true,
                            save_lbl,
                            FONT_CAPTION,
                            true,
                            CONTROL_HEIGHT,
                        )
                        + 2.0;
                    let can_save = !self.meta_name.trim().is_empty() && parsed_interval.is_ok();

                    split_row(
                        ui,
                        "cp_profile_meta_ftr",
                        CONTROL_HEIGHT,
                        ftr_right_w,
                        280.0,
                        |ui, _w| {
                            let bound_cnt = self.meta_overrides.len();
                            if bound_cnt > 0 {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        format!("已勾选 {bound_cnt} 项覆写")
                                    } else {
                                        format!("{bound_cnt} overrides bound")
                                    })
                                    .size(FONT_MICRO)
                                    .color(palette.text_muted),
                                );
                            }
                        },
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if icon_ghost_button(ui, None, cancel_lbl, palette).clicked() {
                                should_close = true;
                            }
                            ui.add_enabled_ui(can_save, |ui| {
                                if icon_primary_button(
                                    ui,
                                    Some(VectorIcon::Check),
                                    save_lbl,
                                    palette,
                                )
                                .clicked()
                                {
                                    let resolved_url = unwrap_remote_profile_url(&self.meta_url);
                                    let _ = cmd_tx.send(CoreCommand::UpdateProfileMeta {
                                        id: profile_id.clone(),
                                        name: self.meta_name.trim().to_string(),
                                        url: resolved_url,
                                        auto_update: self.meta_auto_update,
                                        interval: parsed_interval.unwrap_or(None),
                                        overrides: self.meta_overrides.clone(),
                                    });
                                    should_close = true;
                                }
                            });
                        },
                    );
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

        let modal_w = (screen.width() - 80.0).clamp(480.0, 740.0);
        let modal_h = (screen.height() - 90.0).clamp(340.0, 540.0);
        let pos = pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let is_loading = snap.custom_rules_loading || self.rules_last_synced_rev.is_none();

        egui::Area::new(Id::new("cp_custom_rules_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    let body_w = modal_w - 36.0;
                    ui.set_width(body_w);

                    let prepend_lbl = if i18n.is_zh() {
                        format!("前置 ({})", self.rules_draft.prepend.len())
                    } else {
                        format!("Prepend ({})", self.rules_draft.prepend.len())
                    };
                    let append_lbl = if i18n.is_zh() {
                        format!("后置 ({})", self.rules_draft.append.len())
                    } else {
                        format!("Append ({})", self.rules_draft.append.len())
                    };
                    let tab_options = [(false, prepend_lbl.as_str()), (true, append_lbl.as_str())];
                    let seg_w =
                        measure_segmented_width(ui, self.rules_tab_append, &tab_options) + 2.0;

                    split_row(
                        ui,
                        "cp_custom_rules_hdr",
                        CONTROL_HEIGHT,
                        seg_w,
                        420.0,
                        |ui, _w| {
                            let hdr_txt = format!(
                                "{} — {}",
                                if i18n.is_zh() {
                                    "自定义分流规则"
                                } else {
                                    "Custom Rules"
                                },
                                self.rules_profile_name
                            );
                            icon_title(
                                ui,
                                VectorIcon::GitBranch,
                                palette.accent,
                                &hdr_txt,
                                FONT_TITLE,
                                palette.text_primary,
                            );
                        },
                        |ui| {
                            if let Some(next_tab) =
                                segmented_control(ui, self.rules_tab_append, &tab_options, palette)
                            {
                                self.rules_tab_append = next_tab;
                            }
                        },
                    );

                    ui.add_space(8.0);

                    // Pure left-to-right quick-add bar
                    let add_lbl = if i18n.is_zh() { "添加" } else { "Add" };
                    let add_btn_w = measure_icon_btn_width(
                        ui,
                        true,
                        add_lbl,
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    );

                    ui.add_enabled_ui(!is_loading, |ui| {
                        ui.allocate_ui_with_layout(
                            vec2(body_w, CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;

                                ComboBox::from_id_salt("cp_prof_custom_rule_type")
                                    .width(136.0)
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

                                let target_combo_w = 132.0;
                                let payload_w = (ui.available_width()
                                    - target_combo_w
                                    - add_btn_w
                                    - 16.0
                                    - 2.0)
                                    .max(96.0);
                                let mut submit_rule = false;
                                let payload_resp = text_input_box(
                                    ui,
                                    &mut self.new_rule_payload,
                                    "example.com / 1.1.1.0/24",
                                    payload_w,
                                    palette,
                                );
                                if payload_resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    submit_rule = true;
                                }

                                ComboBox::from_id_salt("cp_prof_custom_rule_target")
                                    .width(target_combo_w)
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

                                if icon_secondary_button(
                                    ui,
                                    Some(VectorIcon::Plus),
                                    add_lbl,
                                    palette,
                                )
                                .clicked()
                                {
                                    submit_rule = true;
                                }

                                if submit_rule {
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
                            },
                        );
                    });

                    ui.add_space(6.0);
                    wavy_divider(ui, palette);
                    ui.add_space(4.0);

                    let active_vec = if self.rules_tab_append {
                        &mut self.rules_draft.append
                    } else {
                        &mut self.rules_draft.prepend
                    };

                    let mut remove_idx: Option<usize> = None;
                    ScrollArea::vertical()
                        .id_salt("cp_custom_rules_list_scroll")
                        .drag_to_scroll(false)
                        .max_height(modal_h - 175.0)
                        .show(ui, |ui| {
                            if is_loading {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(28.0);
                                    ui.label(
                                        RichText::new(if i18n.is_zh() {
                                            "正在读取规则..."
                                        } else {
                                            "Loading custom rules..."
                                        })
                                        .size(FONT_CAPTION)
                                        .color(palette.text_secondary),
                                    );
                                    ui.add_space(28.0);
                                });
                            } else if active_vec.is_empty() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(24.0);
                                    ui.label(
                                        RichText::new(if i18n.is_zh() {
                                            "当前列表暂无自定义规则。"
                                        } else {
                                            "No custom rules in this list."
                                        })
                                        .size(FONT_CAPTION)
                                        .color(palette.text_muted),
                                    );
                                    ui.add_space(24.0);
                                });
                            } else {
                                for (idx, line) in active_vec.iter().enumerate() {
                                    let row_fill = if idx % 2 == 1 {
                                        palette.bg_table_stripe
                                    } else {
                                        palette.bg_panel
                                    };
                                    egui::Frame::new()
                                        .fill(row_fill)
                                        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                                        .corner_radius(CornerRadius::same(10))
                                        .inner_margin(Margin::symmetric(10, 4))
                                        .show(ui, |ui| {
                                            let row_w = ui.available_width();
                                            ui.set_width(row_w);
                                            split_row(
                                                ui,
                                                ("cp_custom_rule_row", idx),
                                                24.0,
                                                26.0,
                                                0.0,
                                                |ui, left_w| {
                                                    ui.spacing_mut().item_spacing.x = 8.0;
                                                    ui.label(
                                                        RichText::new(format!("#{}", idx + 1))
                                                            .size(FONT_MICRO)
                                                            .monospace()
                                                            .color(palette.text_muted),
                                                    );
                                                    let line_w = (left_w - 38.0).max(60.0);
                                                    ui.allocate_ui_with_layout(
                                                        vec2(line_w, 20.0),
                                                        Layout::left_to_right(Align::Center),
                                                        |ui| {
                                                            ui.add(
                                                                Label::new(
                                                                    RichText::new(line)
                                                                        .size(FONT_CAPTION)
                                                                        .monospace()
                                                                        .color(
                                                                            palette.text_primary,
                                                                        ),
                                                                )
                                                                .truncate(),
                                                            )
                                                            .on_hover_text(line);
                                                        },
                                                    );
                                                },
                                                |ui| {
                                                    if compact_danger_button(
                                                        ui,
                                                        Some(VectorIcon::Close),
                                                        "",
                                                        false,
                                                        palette,
                                                    )
                                                    .clicked()
                                                    {
                                                        remove_idx = Some(idx);
                                                    }
                                                },
                                            );
                                        });
                                    ui.add_space(4.0);
                                }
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

                    let cancel_lbl = i18n.tr(TextKey::Cancel);
                    let save_lbl = i18n.tr(TextKey::SaveAndReload);
                    let ftr_right_w = measure_icon_btn_width(
                        ui,
                        false,
                        cancel_lbl,
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    ) + 8.0
                        + measure_icon_btn_width(
                            ui,
                            true,
                            save_lbl,
                            FONT_CAPTION,
                            true,
                            CONTROL_HEIGHT,
                        )
                        + 2.0;

                    split_row(
                        ui,
                        "cp_custom_rules_ftr",
                        CONTROL_HEIGHT,
                        ftr_right_w,
                        300.0,
                        |ui, _w| {
                            let total_rules =
                                self.rules_draft.prepend.len() + self.rules_draft.append.len();
                            ui.label(
                                RichText::new(if i18n.is_zh() {
                                    format!("共 {total_rules} 条自定义规则")
                                } else {
                                    format!("{total_rules} custom rules total")
                                })
                                .size(FONT_MICRO)
                                .color(palette.text_muted),
                            );
                        },
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if icon_ghost_button(ui, None, cancel_lbl, palette).clicked() {
                                should_close = true;
                            }
                            ui.add_enabled_ui(!is_loading, |ui| {
                                if icon_primary_button(
                                    ui,
                                    Some(VectorIcon::Check),
                                    save_lbl,
                                    palette,
                                )
                                .clicked()
                                {
                                    let _ = cmd_tx.send(CoreCommand::SaveProfileCustomRules {
                                        id: profile_id.clone(),
                                        rules: self.rules_draft.clone(),
                                    });
                                    should_close = true;
                                }
                            });
                        },
                    );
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
        let pos = pos2(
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
                    let body_w = modal_w - 36.0;
                    ui.set_width(body_w);

                    let (status_txt, status_triad) = if is_loading {
                        (if i18n.is_zh() { "加载中" } else { "Loading" }, palette.sky)
                    } else if is_valid_mapping {
                        (i18n.tr(TextKey::YamlValid), palette.mint)
                    } else {
                        (i18n.tr(TextKey::YamlInvalid), palette.sakura)
                    };
                    let hdr_right_w = measure_macaron_pill_width(ui, status_txt);

                    split_row(
                        ui,
                        "cp_yaml_editor_hdr",
                        26.0,
                        hdr_right_w,
                        360.0,
                        |ui, _w| {
                            let title = format!(
                                "{} — {}",
                                i18n.tr(TextKey::YamlEditorTitle),
                                self.editor_profile_name
                            );
                            icon_title(
                                ui,
                                VectorIcon::Edit,
                                palette.accent_primary,
                                &title,
                                FONT_TITLE,
                                palette.text_primary,
                            );
                        },
                        |ui| {
                            macaron_pill_badge(ui, status_txt, status_triad);
                        },
                    );

                    if !is_loading {
                        if let Err(ref err) = yaml_check {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(err.to_string())
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.danger),
                            );
                        } else if !is_valid_mapping {
                            ui.add_space(4.0);
                            let msg = if i18n.is_zh() {
                                "配置根节点必须为非空 YAML 映射 (Mapping)"
                            } else {
                                "Root YAML document must be a non-empty mapping"
                            };
                            ui.label(
                                RichText::new(msg)
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.warning),
                            );
                        }
                    }

                    ui.add_space(8.0);

                    ScrollArea::vertical()
                        .id_salt("cp_yaml_editor_scroll")
                        .drag_to_scroll(false)
                        .max_height(modal_h - 130.0)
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

                    let is_saving = snap.editing_profile_saving;
                    let can_save = !snap.editing_profile_loading
                        && !is_saving
                        && self.last_synced_revision.is_some()
                        && is_valid_mapping;
                    let cancel_lbl = i18n.tr(TextKey::Cancel);
                    let save_label = if is_saving {
                        if i18n.is_zh() {
                            "保存中..."
                        } else {
                            "Saving..."
                        }
                    } else {
                        i18n.tr(TextKey::SaveAndReload)
                    };
                    let ftr_right_w = measure_icon_btn_width(
                        ui,
                        false,
                        cancel_lbl,
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    ) + 8.0
                        + measure_icon_btn_width(
                            ui,
                            true,
                            save_label,
                            FONT_CAPTION,
                            true,
                            CONTROL_HEIGHT,
                        )
                        + 2.0;

                    split_row(
                        ui,
                        "cp_yaml_editor_ftr",
                        CONTROL_HEIGHT,
                        ftr_right_w,
                        360.0,
                        |ui, _w| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.add_enabled_ui(!is_loading && !is_saving, |ui| {
                                if icon_secondary_button(
                                    ui,
                                    Some(VectorIcon::Copy),
                                    i18n.tr(TextKey::CopyText),
                                    palette,
                                )
                                .clicked()
                                {
                                    ctx.copy_text(self.editor_yaml_draft.clone());
                                }
                            });
                            ui.label(
                                RichText::new(format!(
                                    "{} lines · {}",
                                    self.editor_yaml_draft.lines().count(),
                                    format_bytes(self.editor_yaml_draft.len() as u64)
                                ))
                                .size(FONT_MICRO)
                                .monospace()
                                .color(palette.text_muted),
                            );
                        },
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.add_enabled_ui(!is_saving, |ui| {
                                if icon_ghost_button(ui, None, cancel_lbl, palette).clicked() {
                                    should_close = true;
                                }
                            });
                            ui.add_enabled_ui(can_save, |ui| {
                                if icon_primary_button(
                                    ui,
                                    Some(VectorIcon::Check),
                                    save_label,
                                    palette,
                                )
                                .clicked()
                                {
                                    self.pending_save_base_rev =
                                        Some(snap.editing_profile_revision);
                                    let _ = cmd_tx.send(CoreCommand::SaveProfileRawYaml {
                                        id: profile_id.clone(),
                                        yaml_content: self.editor_yaml_draft.clone(),
                                    });
                                }
                            });
                        },
                    );
                });
            });

        if should_close && !snap.editing_profile_saving {
            self.editor_profile_id = None;
            self.last_synced_revision = None;
            self.pending_save_base_rev = None;
        }
    }
}

fn paint_hairline_divider(ui: &mut Ui, width: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().line_segment(
            [
                pos2(rect.left(), rect.center().y),
                pos2(rect.right(), rect.center().y),
            ],
            Stroke::new(1.0_f32, color),
        );
    }
}

fn measure_text_width(ui: &Ui, text: &str, font_size: f32, strong: bool) -> f32 {
    let rt = if strong {
        RichText::new(text).size(font_size).strong()
    } else {
        RichText::new(text).size(font_size)
    };
    WidgetText::from(rt)
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Body,
        )
        .size()
        .x
        .ceil()
}

fn measure_neutral_tag_width(ui: &Ui, has_icon: bool, text: &str) -> f32 {
    let text_w = ui.fonts(|f| {
        f.layout_no_wrap(
            text.to_string(),
            FontId::monospace(FONT_MICRO),
            Color32::WHITE,
        )
        .size()
        .x
        .ceil()
    });
    let icon_w = if has_icon { 11.0 + 3.5 } else { 0.0 };
    14.0 + icon_w + text_w + 2.0
}

fn measure_segmented_width<T: Copy + PartialEq>(ui: &Ui, current: T, options: &[(T, &str)]) -> f32 {
    let segs_w: f32 = options
        .iter()
        .map(|&(val, label)| {
            let rt = if current == val {
                RichText::new(label).size(FONT_CAPTION).strong()
            } else {
                RichText::new(label).size(FONT_CAPTION)
            };
            let g = WidgetText::from(rt).into_galley(
                ui,
                Some(TextWrapMode::Extend),
                f32::INFINITY,
                TextStyle::Button,
            );
            (g.size().x + 20.0).ceil().max(48.0)
        })
        .sum();
    let gaps = (options.len().saturating_sub(1) as f32) * 2.0;
    segs_w + gaps + 6.0
}

fn measure_icon_btn_width(
    ui: &Ui,
    has_icon: bool,
    label: &str,
    font_size: f32,
    strong: bool,
    height: f32,
) -> f32 {
    let rt = if strong {
        RichText::new(label).size(font_size).strong()
    } else {
        RichText::new(label).size(font_size)
    };
    let galley = WidgetText::from(rt).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_sz = (font_size + 1.5).clamp(12.0, 14.5);
    let icon_w = if has_icon {
        icon_sz + if label.is_empty() { 0.0 } else { 5.5 }
    } else {
        0.0
    };
    let pad_x = if height <= 25.0 {
        7.5
    } else if label.is_empty() {
        0.0
    } else {
        11.0
    };
    let text_w = if label.is_empty() {
        0.0
    } else {
        galley.size().x
    };
    (pad_x * 2.0 + icon_w + text_w)
        .ceil()
        .max(if label.is_empty() { height } else { 32.0 })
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

fn unwrap_remote_profile_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((_dl_name, unwrapped)) = cp_types::parse_subscription_deep_link(trimmed) {
        Some(unwrapped)
    } else {
        Some(trimmed.to_string())
    }
}

fn resolve_remote_profile_submission(raw_name: &str, raw_url: &str) -> Option<(String, String)> {
    let trimmed_url = raw_url.trim();
    if trimmed_url.is_empty() {
        return None;
    }
    let manual_name = raw_name.trim();
    if let Some((dl_name, unwrapped_url)) = cp_types::parse_subscription_deep_link(trimmed_url) {
        let name = if !manual_name.is_empty() {
            manual_name.to_string()
        } else if let Some(n) = dl_name.filter(|s| !s.trim().is_empty()) {
            n.trim().to_string()
        } else {
            derive_name_from_url(&unwrapped_url)
        };
        Some((name, unwrapped_url))
    } else {
        let name = if manual_name.is_empty() {
            derive_name_from_url(trimmed_url)
        } else {
            manual_name.to_string()
        };
        Some((name, trimmed_url.to_string()))
    }
}

fn derive_name_from_url(url: &str) -> String {
    let stripped = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = stripped
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("Remote Profile");
    if host.is_empty() {
        "Remote Profile".to_string()
    } else {
        host.to_string()
    }
}

fn extract_domain_or_short(url: &str) -> String {
    let stripped = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = stripped.split('/').next().unwrap_or(stripped);
    if !host.is_empty() && host.chars().count() <= 34 {
        return host.to_string();
    }
    if stripped.chars().count() <= 34 {
        return stripped.to_string();
    }
    let prefix: String = stripped.chars().take(33).collect();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePalette;
    use cp_types::{AppLanguage, SubscriptionUserInfo};
    use std::collections::BTreeMap;

    #[test]
    fn profiles_source_contains_zero_emoji_or_rtl_layout() {
        let src = include_str!("profiles.rs");
        let code_body = src.split("#[cfg(test)]").next().unwrap_or(src);
        assert!(
            !code_body.contains("Layout::right_to_left"),
            "profiles.rs must not use Layout::right_to_left"
        );
        for forbidden in [
            '⚡', '🧩', '⏰', '👁', '📦', '🌍', '🔄', '🟢', '🔵', '🔴', '⚙', '▸', '▾', '▴', '✓',
            '⚠', '✕', '●', '□',
        ] {
            assert!(
                !code_body.contains(forbidden),
                "forbidden symbol {forbidden:?} found in profiles.rs"
            );
        }
    }

    #[test]
    fn headless_egui_renders_equal_height_profiles_and_modals_without_panic() {
        let mut snap = UiSnapshot::default();
        let mut unknown = BTreeMap::new();
        unknown.insert("autoUpdate".to_string(), serde_yaml_ng::Value::Bool(true));

        snap.profiles.current = Some("remote-1".to_string());
        snap.profiles.items = vec![
            ProfileItem {
                id: "remote-1".to_string(),
                name: "主力远程订阅机场 Very Long Subscription Title".to_string(),
                profile_type: "remote".to_string(),
                url: Some("https://sub.example.com/api/v1/client/subscribe?token=abc".to_string()),
                interval: Some(ProfileInterval::Minutes(60)),
                updated: Some(1_735_000_000),
                extra_info: None,
                sub_info: Some(SubscriptionUserInfo {
                    upload: 10 * 1024 * 1024 * 1024,
                    download: 42 * 1024 * 1024 * 1024,
                    total: 200 * 1024 * 1024 * 1024,
                    expire: Some(1_799_000_000),
                }),
                overrides: vec!["ov-1".to_string()],
                unknown,
            },
            ProfileItem {
                id: "local-2".to_string(),
                name: "本地静态开发配置".to_string(),
                profile_type: "local".to_string(),
                url: None,
                interval: None,
                updated: Some(1_735_000_000),
                extra_info: None,
                sub_info: None,
                overrides: Vec::new(),
                unknown: BTreeMap::new(),
            },
        ];

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::obsidian_dark();
        let mut state = ProfilesViewState {
            runtime_preview_open: true,
            editor_profile_id: Some("remote-1".to_string()),
            editor_profile_name: "主力远程订阅".to_string(),
            editor_yaml_draft: "mixed-port: 7890\n".to_string(),
            last_synced_revision: Some(1),
            meta_profile_id: Some("remote-1".to_string()),
            meta_name: "主力远程订阅".to_string(),
            rules_profile_id: Some("remote-1".to_string()),
            rules_profile_name: "主力远程订阅".to_string(),
            rules_last_synced_rev: Some(1),
            ..Default::default()
        };
        state
            .rules_draft
            .prepend
            .push("DOMAIN-SUFFIX,openai.com,PROXY".to_string());

        let ctx = egui::Context::default();
        for (width, lang) in [
            (960.0_f32, AppLanguage::ZhCn),
            (720.0_f32, AppLanguage::EnUs),
        ] {
            let mut raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(width, 760.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(raw_input.take(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    state.show(ctx, ui, &snap, &palette, I18n::new(lang), &tx);
                });
            });
        }
    }

    #[test]
    fn resolve_remote_profile_submission_handles_plain_https_and_unwraps_deep_links() {
        assert_eq!(resolve_remote_profile_submission("", "   "), None);

        // Plain HTTPS URL without manual name derives hostname
        assert_eq!(
            resolve_remote_profile_submission("", "https://sub.example.com/api/v1/subscribe?t=1"),
            Some((
                "sub.example.com".to_string(),
                "https://sub.example.com/api/v1/subscribe?t=1".to_string()
            ))
        );

        // Plain HTTPS URL with explicit manual name preserves manual name
        assert_eq!(
            resolve_remote_profile_submission("主力订阅", "  https://sub.example.com/link  "),
            Some((
                "主力订阅".to_string(),
                "https://sub.example.com/link".to_string()
            ))
        );

        // clash://install-config?url=... without name derives unwrapped host (never "install-config")
        assert_eq!(
            resolve_remote_profile_submission(
                "",
                "clash://install-config?url=https%3A%2F%2Fedge.example.org%2Fsub%3Ftoken%3Dabc%2B1"
            ),
            Some((
                "edge.example.org".to_string(),
                "https://edge.example.org/sub?token=abc+1".to_string()
            ))
        );

        // Deep-link with &name= uses decoded name when manual input_name is empty
        assert_eq!(
            resolve_remote_profile_submission(
                "",
                "clash://install-config?url=https%3A%2F%2Fedge.example.org%2Fsub&name=Macaron%20Airport"
            ),
            Some((
                "Macaron Airport".to_string(),
                "https://edge.example.org/sub".to_string()
            ))
        );

        // Manual name always overrides deep-link &name= across mihomo:// and clash-macaron://
        assert_eq!(
            resolve_remote_profile_submission(
                "自定义名称",
                "mihomo://install-config?url=https%3A%2F%2Fnode.example.net%2Fyaml&name=Ignored"
            ),
            Some((
                "自定义名称".to_string(),
                "https://node.example.net/yaml".to_string()
            ))
        );
        assert_eq!(
            resolve_remote_profile_submission(
                "",
                "clash-macaron://install-config?url=https%3A%2F%2Fcdn.example.io%2Fclash&name=CDN%20Sub"
            ),
            Some((
                "CDN Sub".to_string(),
                "https://cdn.example.io/clash".to_string()
            ))
        );

        // Metadata modal URL unwrapping helper unwraps deep-links and clears empty strings
        assert_eq!(unwrap_remote_profile_url("   "), None);
        assert_eq!(
            unwrap_remote_profile_url(
                "clash://install-config?url=https%3A%2F%2Fedge.example.org%2Fsub&name=Ignored"
            ),
            Some("https://edge.example.org/sub".to_string())
        );
        assert_eq!(
            unwrap_remote_profile_url("https://direct.example.com/sub.yaml"),
            Some("https://direct.example.com/sub.yaml".to_string())
        );
    }
}
