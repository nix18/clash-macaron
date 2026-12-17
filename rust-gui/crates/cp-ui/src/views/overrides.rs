use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{
    accent_button, pill_badge, profiles::normalize_epoch_secs, tinted_button, toggle_switch,
};
use chrono::{Local, TimeZone};
use cp_types::{
    format_bytes, CoreCommand, OverrideItem, ProxyProviderView, RuleProviderView, UiSnapshot,
};
use egui::{
    vec2, Align, Color32, Context, CornerRadius, Id, Layout, Margin, Order, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui,
};
use tokio::sync::mpsc::UnboundedSender;

const DEFAULT_LOCAL_OVERRIDE_TEMPLATE: &str = "# Clash Party Local YAML Override\n# Any fields defined here merge cleanly onto active subscriptions.\n# Example:\n# ipv6: false\n";

#[derive(Debug, Default)]
pub struct OverridesViewState {
    pub input_name: String,
    pub input_url: String,
    pub pending_delete_id: Option<String>,
    pub editor_override_id: Option<String>,
    pub editor_override_name: String,
    pub editor_override_ext: String,
    pub editor_yaml_draft: String,
    pub last_synced_revision: Option<u64>,
    pub pending_save_base_rev: Option<u64>,
}

impl OverridesViewState {
    pub fn show(
        &mut self,
        ctx: &Context,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        // Auto-close Override YAML editor once SaveOverrideContent completes
        if let (Some(ref open_id), Some(base_rev)) =
            (&self.editor_override_id, self.pending_save_base_rev)
        {
            if !snap.editing_override_saving
                && snap.editing_override_id.as_deref() == Some(open_id.as_str())
                && snap.editing_override_revision != base_rev
            {
                self.editor_override_id = None;
                self.last_synced_revision = None;
                self.pending_save_base_rev = None;
            }
        }

        // Sync loaded override content into draft
        if let Some(ref open_id) = self.editor_override_id {
            if self.pending_save_base_rev.is_none()
                && !snap.editing_override_loading
                && snap.editing_override_id.as_deref() == Some(open_id.as_str())
                && Some(snap.editing_override_revision) != self.last_synced_revision
            {
                self.editor_yaml_draft = (*snap.editing_override_yaml).clone();
                self.last_synced_revision = Some(snap.editing_override_revision);
            }
        }

        ScrollArea::vertical()
            .id_salt("cp_overrides_providers_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Upper Zone: Overrides Management
                self.render_overrides_creation_bar(ui, palette, i18n, cmd_tx);
                ui.add_space(10.0);
                self.render_overrides_grid(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(14.0);

                // Lower Zone: External Proxy/Rule Providers & GeoData Hot-Update
                self.render_providers_and_geodata_section(ui, snap, palette, i18n, cmd_tx);
                ui.add_space(16.0);
            });

        self.render_override_yaml_modal(ctx, snap, palette, i18n, cmd_tx);
    }

    fn render_overrides_creation_bar(
        &mut self,
        ui: &mut Ui,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "🧩 覆写配置管理 (YAML Overrides)"
                    } else {
                        "🧩 Configuration Overrides (YAML)"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "全局启用或按订阅勾选局部覆写，无损叠加至最终生效配置"
                    } else {
                        "Apply globally or bind per-profile in subscription settings"
                    })
                    .size(11.5)
                    .color(palette.text_muted),
                );
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.input_name)
                        .hint_text(if i18n.is_zh() {
                            "覆写名称（可选）"
                        } else {
                            "Override name (optional)"
                        })
                        .desired_width(150.0),
                );

                let url_w = (ui.available_width() - 455.0).max(160.0);
                ui.add(
                    TextEdit::singleline(&mut self.input_url)
                        .hint_text(if i18n.is_zh() {
                            "远程覆写 YAML 链接 https://... (新建本地覆写可留空)"
                        } else {
                            "Remote override YAML URL https://..."
                        })
                        .desired_width(url_w),
                );

                let new_local_lbl = if i18n.is_zh() {
                    "+ 新建本地覆写"
                } else {
                    "+ New Local YAML"
                };
                if accent_button(ui, new_local_lbl, palette).clicked() {
                    let name = if self.input_name.trim().is_empty() {
                        if i18n.is_zh() {
                            "本地 YAML 覆写".to_string()
                        } else {
                            "Local YAML Override".to_string()
                        }
                    } else {
                        self.input_name.trim().to_string()
                    };
                    let _ = cmd_tx.send(CoreCommand::AddLocalOverride {
                        name,
                        content: DEFAULT_LOCAL_OVERRIDE_TEMPLATE.to_string(),
                    });
                    self.input_name.clear();
                }

                let remote_lbl = if i18n.is_zh() {
                    "导入远程链接"
                } else {
                    "Import URL"
                };
                ui.add_enabled_ui(!self.input_url.trim().is_empty(), |ui| {
                    if tinted_button(ui, remote_lbl, palette.success, palette).clicked() {
                        let url = self.input_url.trim().to_string();
                        let name = if self.input_name.trim().is_empty() {
                            derive_override_name_from_url(&url)
                        } else {
                            self.input_name.trim().to_string()
                        };
                        let _ = cmd_tx.send(CoreCommand::AddRemoteOverride { name, url });
                        self.input_name.clear();
                        self.input_url.clear();
                    }
                });

                let file_lbl = if i18n.is_zh() {
                    "导入本地文件"
                } else {
                    "Import File"
                };
                if tinted_button(ui, file_lbl, palette.accent_cyan, palette).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("YAML Override", &["yaml", "yml"])
                        .pick_file()
                    {
                        if let Ok(content) = std::fs::read_to_string(&path) {
                            let name = if !self.input_name.trim().is_empty() {
                                self.input_name.trim().to_string()
                            } else {
                                path.file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("Imported Override")
                                    .to_string()
                            };
                            let _ = cmd_tx.send(CoreCommand::AddLocalOverride { name, content });
                            self.input_name.clear();
                        }
                    }
                }
            });
        });
    }

    fn render_overrides_grid(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        if snap.overrides.items.is_empty() {
            palette.card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "暂无任何覆写规则。可在上方新建本地 YAML 覆写、导入本地文件或远程覆写链接。"
                        } else {
                            "No overrides configured yet. Create a local YAML override or import one above."
                        })
                        .size(13.0)
                        .color(palette.text_secondary),
                    );
                    ui.add_space(18.0);
                });
            });
            return;
        }

        let avail = ui.available_width();
        let gap = 12.0;
        let cols = if avail >= 740.0 { 2usize } else { 1usize };
        let card_w = ((avail - gap * (cols.saturating_sub(1) as f32)) / (cols as f32))
            .floor()
            .max(260.0);

        for row_items in snap.overrides.items.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for item in row_items {
                    ui.allocate_ui_with_layout(
                        vec2(card_w, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            self.render_single_override_card(
                                ui, item, card_w, palette, i18n, cmd_tx,
                            );
                        },
                    );
                }
            });
            ui.add_space(10.0);
        }
    }

    fn render_single_override_card(
        &mut self,
        ui: &mut Ui,
        item: &OverrideItem,
        card_w: f32,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let border = if item.global {
            Stroke::new(1.5_f32, palette.accent)
        } else {
            Stroke::new(1.0_f32, palette.border)
        };
        let fill = if item.global {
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

                ui.horizontal(|ui| {
                    let max_title_w = (inner_w - 135.0).max(80.0);
                    ui.allocate_ui_with_layout(
                        vec2(max_title_w, 20.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.name)
                                        .size(14.5)
                                        .strong()
                                        .color(palette.text_primary),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&item.name);
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if item.global {
                            pill_badge(
                                ui,
                                "GLOBAL",
                                palette.success,
                                tint_fill(palette.success, 0.18),
                            );
                        }
                        pill_badge(
                            ui,
                            &item.override_type.to_uppercase(),
                            palette.accent_cyan,
                            tint_fill(palette.accent_cyan, 0.15),
                        );
                    });
                });

                ui.add_space(4.0);

                ui.horizontal_wrapped(|ui| {
                    if let Some(ref url) = item.url {
                        if !url.is_empty() {
                            ui.label(
                                RichText::new(shorten_str(url, 44))
                                    .size(11.0)
                                    .monospace()
                                    .color(palette.text_muted),
                            )
                            .on_hover_text(url);
                        }
                    }
                    if let Some(ts) = item.updated {
                        if let Some(fmt_ts) = format_ts(ts) {
                            ui.label(
                                RichText::new(format!("{} {fmt_ts}", i18n.tr(TextKey::UpdatedAt)))
                                    .size(11.0)
                                    .color(palette.text_secondary),
                            );
                        }
                    }
                });

                ui.add_space(10.0);

                ui.horizontal_wrapped(|ui| {
                    let mut is_global = item.global;
                    if toggle_switch(ui, &mut is_global, palette).changed() {
                        let _ = cmd_tx.send(CoreCommand::ToggleGlobalOverride {
                            id: item.id.clone(),
                            global: is_global,
                        });
                    }
                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "全局启用"
                        } else {
                            "Global"
                        })
                        .size(12.0)
                        .strong()
                        .color(if item.global {
                            palette.accent
                        } else {
                            palette.text_secondary
                        }),
                    );

                    ui.add_space(6.0);

                    let is_remote = item.override_type.eq_ignore_ascii_case("remote")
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
                        let _ = cmd_tx.send(CoreCommand::UpdateRemoteOverride {
                            id: item.id.clone(),
                        });
                    }

                    let is_js_ext = item
                        .ext
                        .trim()
                        .trim_start_matches('.')
                        .eq_ignore_ascii_case("js");
                    let edit_btn_lbl = if is_js_ext {
                        if i18n.is_zh() {
                            "编辑脚本"
                        } else {
                            "Edit JS"
                        }
                    } else {
                        i18n.tr(TextKey::EditYaml)
                    };
                    if ui
                        .button(
                            RichText::new(edit_btn_lbl)
                                .size(12.0)
                                .color(palette.text_primary),
                        )
                        .clicked()
                    {
                        self.editor_override_id = Some(item.id.clone());
                        self.editor_override_name = item.name.clone();
                        self.editor_override_ext = item.ext.clone();
                        self.editor_yaml_draft.clear();
                        self.last_synced_revision = None;
                        self.pending_save_base_rev = None;
                        let _ = cmd_tx.send(CoreCommand::LoadOverrideContent {
                            id: item.id.clone(),
                        });
                    }

                    let confirming = self.pending_delete_id.as_deref() == Some(item.id.as_str());
                    let del_lbl = if confirming {
                        i18n.tr(TextKey::ConfirmDelete)
                    } else {
                        i18n.tr(TextKey::DeleteProfile)
                    };
                    if tinted_button(ui, del_lbl, palette.danger, palette).clicked() {
                        if confirming {
                            let _ = cmd_tx.send(CoreCommand::DeleteOverride {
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

    fn render_providers_and_geodata_section(
        &self,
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
                        "📦 外部集合与 Geo 数据库 (Providers & GeoData)"
                    } else {
                        "📦 External Providers & GeoData Resources"
                    })
                    .size(15.0)
                    .strong()
                    .color(palette.text_primary),
                );

                pill_badge(
                    ui,
                    &format!("Proxy: {}", snap.proxy_providers.len()),
                    palette.accent,
                    tint_fill(palette.accent, 0.16),
                );
                pill_badge(
                    ui,
                    &format!("Rule: {}", snap.rule_providers.len()),
                    palette.accent_cyan,
                    tint_fill(palette.accent_cyan, 0.16),
                );
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                let btn_all_proxy = if i18n.is_zh() {
                    "🔄 全部更新代理集合"
                } else {
                    "🔄 Update All Proxy Providers"
                };
                if tinted_button(ui, btn_all_proxy, palette.accent, palette).clicked() {
                    let _ = cmd_tx.send(CoreCommand::UpdateAllProxyProviders);
                }

                let btn_all_rule = if i18n.is_zh() {
                    "🔄 全部更新规则集合"
                } else {
                    "🔄 Update All Rule Providers"
                };
                if tinted_button(ui, btn_all_rule, palette.accent_cyan, palette).clicked() {
                    let _ = cmd_tx.send(CoreCommand::UpdateAllRuleProviders);
                }

                let btn_geo = if i18n.is_zh() {
                    "🌍 热更新 GeoIP / GeoSite 数据库"
                } else {
                    "🌍 Update GeoIP / GeoSite Databases"
                };
                if tinted_button(ui, btn_geo, palette.success, palette).clicked() {
                    let _ = cmd_tx.send(CoreCommand::UpdateGeoData);
                }
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);

            // Proxy Providers
            ui.label(
                RichText::new(if i18n.is_zh() {
                    format!(
                        "代理节点集合 Proxy Providers ({})",
                        snap.proxy_providers.len()
                    )
                } else {
                    format!("Proxy Providers ({})", snap.proxy_providers.len())
                })
                .size(13.5)
                .strong()
                .color(palette.text_primary),
            );
            ui.add_space(6.0);

            if snap.proxy_providers.is_empty() {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "当前生效配置未引用外部 Proxy Providers。"
                    } else {
                        "No external Proxy Providers defined in active configuration."
                    })
                    .size(12.0)
                    .color(palette.text_muted),
                );
            } else {
                for pp in snap.proxy_providers.iter() {
                    render_proxy_provider_row(ui, pp, palette, i18n, cmd_tx);
                    ui.add_space(6.0);
                }
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(10.0);

            // Rule Providers
            ui.label(
                RichText::new(if i18n.is_zh() {
                    format!(
                        "分流规则集合 Rule Providers ({})",
                        snap.rule_providers.len()
                    )
                } else {
                    format!("Rule Providers ({})", snap.rule_providers.len())
                })
                .size(13.5)
                .strong()
                .color(palette.text_primary),
            );
            ui.add_space(6.0);

            if snap.rule_providers.is_empty() {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "当前生效配置未引用外部 Rule Providers。"
                    } else {
                        "No external Rule Providers defined in active configuration."
                    })
                    .size(12.0)
                    .color(palette.text_muted),
                );
            } else {
                for rp in snap.rule_providers.iter() {
                    render_rule_provider_row(ui, rp, palette, i18n, cmd_tx);
                    ui.add_space(6.0);
                }
            }
        });
    }

    fn render_override_yaml_modal(
        &mut self,
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let Some(override_id) = self.editor_override_id.clone() else {
            return;
        };

        let screen = ctx.screen_rect();
        let mut should_close = false;
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            should_close = true;
        }

        egui::Area::new(Id::new("cp_override_editor_backdrop"))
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

        let is_loading = snap.editing_override_loading || self.last_synced_revision.is_none();
        let norm_ext = self
            .editor_override_ext
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        let is_js_script = norm_ext == "js";
        let validate_as_yaml =
            !is_js_script && (norm_ext.is_empty() || norm_ext == "yaml" || norm_ext == "yml");
        let yaml_check = validate_as_yaml
            .then(|| serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&self.editor_yaml_draft));
        let is_valid_content = match yaml_check {
            Some(Ok(ref v)) => v.is_mapping() || v.is_null(),
            Some(Err(_)) => false,
            None => true,
        };

        egui::Area::new(Id::new("cp_override_editor_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);

                    ui.horizontal(|ui| {
                        let editor_title = if is_js_script {
                            if i18n.is_zh() {
                                "覆写脚本编辑器 (JavaScript)"
                            } else {
                                "Override Script Editor (JS)"
                            }
                        } else if i18n.is_zh() {
                            "覆写 YAML 编辑器"
                        } else {
                            "Override YAML Editor"
                        };
                        ui.label(
                            RichText::new(format!(
                                "{editor_title} — {}",
                                self.editor_override_name
                            ))
                            .size(15.5)
                            .strong()
                            .color(palette.text_primary),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if is_loading {
                                pill_badge(
                                    ui,
                                    if i18n.is_zh() {
                                        "正在加载..."
                                    } else {
                                        "Loading..."
                                    },
                                    palette.accent_cyan,
                                    tint_fill(palette.accent_cyan, 0.16),
                                );
                            } else if is_js_script {
                                pill_badge(
                                    ui,
                                    "JS Script",
                                    palette.accent_cyan,
                                    tint_fill(palette.accent_cyan, 0.18),
                                );
                            } else if is_valid_content {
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
                        if let Some(Err(ref err)) = yaml_check {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(err.to_string())
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.danger),
                            );
                        }
                    }

                    ui.add_space(8.0);

                    ScrollArea::vertical()
                        .id_salt("cp_override_yaml_scroll")
                        .max_height(modal_h - 125.0)
                        .show(ui, |ui| {
                            ui.add_enabled(
                                !is_loading && !snap.editing_override_saving,
                                TextEdit::multiline(&mut self.editor_yaml_draft)
                                    .code_editor()
                                    .desired_rows(20)
                                    .desired_width(f32::INFINITY),
                            );
                        });

                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !is_loading && !snap.editing_override_saving,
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
                            let is_saving = snap.editing_override_saving;
                            let can_save = !is_loading && !is_saving && is_valid_content;
                            let save_lbl = if is_saving {
                                if i18n.is_zh() {
                                    "保存中..."
                                } else {
                                    "Saving..."
                                }
                            } else {
                                i18n.tr(TextKey::SaveAndReload)
                            };
                            ui.add_enabled_ui(can_save, |ui| {
                                if accent_button(ui, save_lbl, palette).clicked() {
                                    self.pending_save_base_rev =
                                        Some(snap.editing_override_revision);
                                    let _ = cmd_tx.send(CoreCommand::SaveOverrideContent {
                                        id: override_id.clone(),
                                        content: self.editor_yaml_draft.clone(),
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

        if should_close && !snap.editing_override_saving {
            self.editor_override_id = None;
            self.last_synced_revision = None;
            self.pending_save_base_rev = None;
        }
    }
}

fn render_proxy_provider_row(
    ui: &mut Ui,
    pp: &ProxyProviderView,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
) {
    egui::Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(&pp.name)
                        .size(13.5)
                        .strong()
                        .color(palette.text_primary),
                );
                pill_badge(
                    ui,
                    &pp.vehicle_type.to_uppercase(),
                    palette.accent_cyan,
                    tint_fill(palette.accent_cyan, 0.15),
                );
                pill_badge(
                    ui,
                    &format!(
                        "{} {}",
                        pp.node_count,
                        if i18n.is_zh() { "节点" } else { "nodes" }
                    ),
                    palette.accent,
                    tint_fill(palette.accent, 0.15),
                );

                if !pp.updated_at.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            i18n.tr(TextKey::UpdatedAt),
                            shorten_str(&pp.updated_at, 22)
                        ))
                        .size(11.0)
                        .monospace()
                        .color(palette.text_muted),
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let lbl = if pp.updating {
                        if i18n.is_zh() {
                            "更新中..."
                        } else {
                            "Updating..."
                        }
                    } else {
                        i18n.tr(TextKey::UpdateProfile)
                    };
                    if tinted_button(ui, lbl, palette.success, palette).clicked() && !pp.updating {
                        let _ = cmd_tx.send(CoreCommand::UpdateProxyProvider {
                            name: pp.name.clone(),
                        });
                    }
                });
            });

            if let Some(ref sub) = pp.sub_info {
                ui.add_space(6.0);
                let used = sub.upload.saturating_add(sub.download);
                let ratio = if sub.total > 0 {
                    (used as f32 / sub.total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let bar_col = if ratio > 0.90 {
                    palette.danger
                } else if ratio > 0.75 {
                    palette.warning
                } else {
                    palette.accent
                };
                let usage_str = if sub.total > 0 {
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
                    RichText::new(usage_str)
                        .size(11.0)
                        .monospace()
                        .color(palette.text_secondary),
                );
                let (bar_rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
                ui.painter()
                    .rect_filled(bar_rect, CornerRadius::same(2), palette.bg_input);
                if ratio > 0.0 {
                    let mut fill_r = bar_rect;
                    fill_r.set_width((bar_rect.width() * ratio).max(4.0));
                    ui.painter()
                        .rect_filled(fill_r, CornerRadius::same(2), bar_col);
                }
            }
        });
}

fn render_rule_provider_row(
    ui: &mut Ui,
    rp: &RuleProviderView,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
) {
    egui::Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(&rp.name)
                        .size(13.0)
                        .strong()
                        .color(palette.text_primary),
                );
                pill_badge(
                    ui,
                    &rp.behavior,
                    palette.accent,
                    tint_fill(palette.accent, 0.15),
                );
                if !rp.format.is_empty() {
                    pill_badge(
                        ui,
                        &rp.format.to_uppercase(),
                        palette.accent_cyan,
                        tint_fill(palette.accent_cyan, 0.14),
                    );
                }
                pill_badge(
                    ui,
                    &format!(
                        "{} {}",
                        rp.rule_count,
                        if i18n.is_zh() { "条规则" } else { "rules" }
                    ),
                    palette.text_secondary,
                    palette.bg_card,
                );

                if !rp.updated_at.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            i18n.tr(TextKey::UpdatedAt),
                            shorten_str(&rp.updated_at, 22)
                        ))
                        .size(11.0)
                        .monospace()
                        .color(palette.text_muted),
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let lbl = if rp.updating {
                        if i18n.is_zh() {
                            "更新中..."
                        } else {
                            "Updating..."
                        }
                    } else {
                        i18n.tr(TextKey::UpdateProfile)
                    };
                    if tinted_button(ui, lbl, palette.success, palette).clicked() && !rp.updating {
                        let _ = cmd_tx.send(CoreCommand::UpdateRuleProvider {
                            name: rp.name.clone(),
                        });
                    }
                });
            });
        });
}

fn derive_override_name_from_url(url: &str) -> String {
    let stripped = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let seg = stripped
        .rsplit('/')
        .find(|s| !s.is_empty())
        .and_then(|s| s.split('?').next())
        .unwrap_or("Remote Override");
    if seg.is_empty() {
        "Remote Override".to_string()
    } else {
        seg.to_string()
    }
}

fn shorten_str(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_string();
    }
    let prefix: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn format_ts(raw_ts: u64) -> Option<String> {
    let secs = normalize_epoch_secs(raw_ts)?;
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
}
