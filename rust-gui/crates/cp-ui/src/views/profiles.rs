use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{accent_button, pill_badge, tinted_button};
use chrono::{Local, TimeZone};
use cp_types::{format_bytes, CoreCommand, ProfileItem, UiSnapshot};
use egui::{
    vec2, Align, Color32, Context, CornerRadius, Id, Layout, Margin, Order, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui,
};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Default)]
pub struct ProfilesViewState {
    pub input_name: String,
    pub input_url: String,
    pub pending_delete_id: Option<String>,
    pub editor_profile_id: Option<String>,
    pub editor_profile_name: String,
    pub editor_yaml_draft: String,
    pub last_synced_revision: Option<u64>,
    pub pending_save_base_rev: Option<u64>,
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
        // Close YAML editor automatically once an asynchronous SaveProfileRawYaml succeeds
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

        // Synchronize incoming raw YAML payload from cp-core into editor draft (only when not holding an unsaved draft)
        if let Some(ref open_id) = self.editor_profile_id {
            if self.pending_save_base_rev.is_none()
                && !snap.editing_profile_loading
                && snap.editing_profile_id.as_deref() == Some(open_id.as_str())
                && Some(snap.editing_profile_revision) != self.last_synced_revision
            {
                self.editor_yaml_draft = snap.editing_profile_yaml.clone();
                self.last_synced_revision = Some(snap.editing_profile_revision);
            }
        }

        // Top import bar
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.input_name)
                        .hint_text(i18n.tr(TextKey::ProfileNameHint))
                        .desired_width(150.0),
                );

                ui.add(
                    TextEdit::singleline(&mut self.input_url)
                        .hint_text(i18n.tr(TextKey::ProfileUrlHint))
                        .desired_width((ui.available_width() - 335.0).max(180.0)),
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
                    let cols = if avail >= 660.0 { 2usize } else { 1usize };
                    let card_w =
                        ((avail - gap * (cols.saturating_sub(1) as f32)) / (cols as f32)).floor();

                    for row_items in snap.profiles.items.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for item in row_items {
                                let is_current =
                                    snap.profiles.current.as_deref() == Some(item.id.as_str());
                                self.render_profile_card(
                                    ui, item, is_current, card_w, palette, i18n, cmd_tx,
                                );
                            }
                        });
                        ui.add_space(10.0);
                    }
                });
        }

        // Built-in YAML Config Viewer / Hot-Reload Editor Modal
        self.render_yaml_editor_modal(ctx, snap, palette, i18n, cmd_tx);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_profile_card(
        &mut self,
        ui: &mut Ui,
        item: &ProfileItem,
        is_current: bool,
        card_w: f32,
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
                ui.set_width((card_w - 30.0).max(220.0));

                // Title & type/active badges
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&item.name)
                            .size(15.0)
                            .strong()
                            .color(palette.text_primary),
                    );
                    pill_badge(
                        ui,
                        &item.profile_type.to_uppercase(),
                        palette.accent_cyan,
                        tint_fill(palette.accent_cyan, 0.15),
                    );
                    if is_current {
                        pill_badge(
                            ui,
                            i18n.tr(TextKey::ProfileActiveBadge),
                            palette.success,
                            tint_fill(palette.success, 0.18),
                        );
                    }
                });

                ui.add_space(4.0);

                // URL or ID summary + Updated timestamp
                ui.horizontal_wrapped(|ui| {
                    if let Some(ref url) = item.url {
                        ui.label(
                            RichText::new(shorten_url(url))
                                .size(11.5)
                                .monospace()
                                .color(palette.text_muted),
                        );
                    }
                    if let Some(ts) = item.updated {
                        if let Some(fmt_ts) = format_epoch_ts(ts) {
                            ui.label(
                                RichText::new(format!(
                                    "· {} {fmt_ts}",
                                    i18n.tr(TextKey::UpdatedAt)
                                ))
                                .size(11.5)
                                .color(palette.text_secondary),
                            );
                        }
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

                    ui.horizontal(|ui| {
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
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{}: {exp_str}",
                                            i18n.tr(TextKey::ExpiresAt)
                                        ))
                                        .size(11.0)
                                        .color(palette.text_muted),
                                    );
                                });
                            }
                        }
                    });

                    let (bar_rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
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

                // Action buttons row
                ui.horizontal(|ui| {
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

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let confirming =
                            self.pending_delete_id.as_deref() == Some(item.id.as_str());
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
            });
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
    if url.chars().count() <= 48 {
        return url.to_string();
    }
    let prefix: String = url.chars().take(45).collect();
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
