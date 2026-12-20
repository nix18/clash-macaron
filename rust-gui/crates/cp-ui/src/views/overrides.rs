use crate::i18n::{I18n, TextKey};
use crate::icons::{
    compact_danger_button, compact_ghost_button, compact_secondary_button, icon_ghost_button,
    icon_primary_button, icon_secondary_button, icon_title, neutral_tag, VectorIcon,
};
use crate::macaron_art::paint_cloud_network_spot;
use crate::primitives::{
    equal_height_card_grid, macaron_pill_badge, split_row, text_input_box, wavy_divider,
    GridCardSurface,
};
use crate::theme::{ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_MICRO, FONT_TITLE};
use crate::views::{measure_macaron_pill_width, profiles::normalize_epoch_secs, toggle_switch};
use chrono::{Local, TimeZone};
use cp_types::{
    format_bytes, CoreCommand, OverrideItem, ProxyProviderView, RuleProviderView, UiSnapshot,
};
use egui::{
    pos2, vec2, Align, Color32, Context, CornerRadius, FontId, Frame, Id, Label, Layout, Margin,
    Order, RichText, ScrollArea, Sense, Stroke, TextEdit, TextStyle, TextWrapMode, Ui, WidgetText,
};
use tokio::sync::mpsc::UnboundedSender;

const DEFAULT_LOCAL_OVERRIDE_TEMPLATE: &str = "# Clash Macaron Local YAML Override\n# Any fields defined here merge cleanly onto active subscriptions.\n# Example:\n# ipv6: false\n";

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
    pub fn clear_caches(&mut self) {
        if self.editor_override_id.is_none() {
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
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(2.0);
                // Upper Zone: Overrides creation card + equal-height 2-col override grid
                self.render_overrides_creation_card(ui, palette, i18n, cmd_tx);
                ui.add_space(12.0);
                self.render_overrides_grid(ui, snap, palette, i18n, cmd_tx);

                ui.add_space(14.0);

                // Lower Zone: External Proxy/Rule Providers & GeoData compact divided list
                self.render_providers_and_geodata_section(ui, snap, palette, i18n, cmd_tx);
                ui.add_space(16.0);
            });

        self.render_override_yaml_modal(ctx, snap, palette, i18n, cmd_tx);
    }

    fn render_overrides_creation_card(
        &mut self,
        ui: &mut Ui,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            let full_w = ui.available_width();
            ui.set_width(full_w);

            ui.label(
                RichText::new(if i18n.is_zh() {
                    "覆写配置"
                } else {
                    "Overrides"
                })
                .size(FONT_TITLE)
                .strong()
                .color(palette.text_primary),
            );

            ui.add_space(8.0);

            // Row 1: Name (170.0px) + Remote URL (elastic remaining full width)
            let mut submit_remote = false;
            ui.allocate_ui_with_layout(
                vec2(full_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    text_input_box(
                        ui,
                        &mut self.input_name,
                        if i18n.is_zh() {
                            "覆写名称（可选）"
                        } else {
                            "Name (optional)"
                        },
                        170.0,
                        palette,
                    );

                    let url_w = ui.available_width().max(120.0);
                    let url_resp = text_input_box(
                        ui,
                        &mut self.input_url,
                        if i18n.is_zh() {
                            "远程覆写链接 https://...（新建本地可留空）"
                        } else {
                            "Remote URL https://... (leave empty for local)"
                        },
                        url_w,
                        palette,
                    );
                    if url_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_remote = true;
                    }
                },
            );

            ui.add_space(2.0);

            // Row 2: Primary New Local Override + Secondary Import URL + Secondary Import File
            ui.allocate_ui_with_layout(
                vec2(full_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    let new_local_lbl = if i18n.is_zh() {
                        "新建本地覆写"
                    } else {
                        "New Local Override"
                    };
                    if icon_primary_button(ui, Some(VectorIcon::Plus), new_local_lbl, palette)
                        .clicked()
                    {
                        let name = if self.input_name.trim().is_empty() {
                            if i18n.is_zh() {
                                "本地覆写".to_string()
                            } else {
                                "Local Override".to_string()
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
                        if icon_secondary_button(ui, None, remote_lbl, palette).clicked() {
                            submit_remote = true;
                        }
                    });

                    let file_lbl = if i18n.is_zh() {
                        "导入本地文件"
                    } else {
                        "Import File"
                    };
                    if icon_secondary_button(ui, Some(VectorIcon::Folder), file_lbl, palette)
                        .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("YAML / JS Override", &["yaml", "yml", "js"])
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
                                let _ =
                                    cmd_tx.send(CoreCommand::AddLocalOverride { name, content });
                                self.input_name.clear();
                            }
                        }
                    }
                },
            );

            if submit_remote && !self.input_url.trim().is_empty() {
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
                    ui.add_space(16.0);
                    let (spot_rect, _) = ui.allocate_exact_size(vec2(190.0, 95.0), Sense::hover());
                    paint_cloud_network_spot(ui.painter(), spot_rect, palette);
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "暂无覆写配置，可在上方新建或导入。"
                        } else {
                            "No overrides configured. Create or import one above."
                        })
                        .size(FONT_BODY)
                        .color(palette.text_secondary),
                    );
                    ui.add_space(18.0);
                });
            });
            return;
        }

        equal_height_card_grid(
            ui,
            "cp_overrides_equal_grid",
            &snap.overrides.items,
            340.0,
            2,
            12.0,
            12.0,
            vec2(16.0, 14.0),
            |cell_ui, _idx, item, inner_w| {
                self.render_override_card_body(cell_ui, item, inner_w, palette, i18n, cmd_tx);
                GridCardSurface::standard(palette, item.global)
            },
        );
    }

    fn render_override_card_body(
        &mut self,
        ui: &mut Ui,
        item: &OverrideItem,
        inner_w: f32,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        ui.spacing_mut().item_spacing.y = 6.0;

        let is_remote = item.override_type.eq_ignore_ascii_case("remote")
            || item.url.as_deref().is_some_and(|u| !u.is_empty());
        let kind_lbl = if is_remote { "REMOTE" } else { "LOCAL" };
        let kind_triad = if is_remote {
            palette.sky
        } else {
            palette.lavender
        };
        let raw_ext = item.ext.trim().trim_start_matches('.');
        let ext_upper = if raw_ext.is_empty() {
            "YAML".to_string()
        } else {
            raw_ext.to_uppercase()
        };

        let global_badge_lbl = if i18n.is_zh() { "全局" } else { "GLOBAL" };
        let ext_tag_w = measure_neutral_tag_width(ui, false, &ext_upper);
        let kind_badge_w = measure_macaron_pill_width(ui, kind_lbl) + 6.0;
        let global_badge_w = if item.global {
            measure_macaron_pill_width(ui, global_badge_lbl) + 6.0
        } else {
            0.0
        };
        let top_right_w = global_badge_w + kind_badge_w + ext_tag_w;
        let title_max_w = (inner_w - top_right_w - 8.0).max(52.0);

        // 1. Top Row: Override Name (truncated) on left; Global Mint + LOCAL/REMOTE Macaron + EXT badges on right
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

                if item.global {
                    macaron_pill_badge(ui, global_badge_lbl, palette.mint);
                }
                macaron_pill_badge(ui, kind_lbl, kind_triad);
                neutral_tag(ui, None, &ext_upper, palette);
            },
        );

        // 2. Middle Row: Concise source & updated timestamp (fixed 20.0px height)
        let src_part = match item.url.as_deref() {
            Some(u) if !u.trim().is_empty() => extract_domain_or_short(u),
            _ => {
                if i18n.is_zh() {
                    "本地文件".to_string()
                } else {
                    "Local file".to_string()
                }
            }
        };
        let meta_line = match item.updated.and_then(format_ts) {
            Some(fmt_ts) => format!("{src_part} · {} {fmt_ts}", i18n.tr(TextKey::UpdatedAt)),
            None => src_part,
        };
        let hover_meta = match item.url.as_deref() {
            Some(u) if !u.trim().is_empty() => format!("{u}\n{meta_line}"),
            _ => meta_line.clone(),
        };

        ui.allocate_ui_with_layout(
            vec2(inner_w, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(
                    Label::new(
                        RichText::new(&meta_line)
                            .size(FONT_CAPTION)
                            .color(palette.text_muted),
                    )
                    .truncate(),
                )
                .on_hover_text(hover_meta);
            },
        );

        ui.add_space(2.0);

        // 3. Footer: 1px border_subtle hairline divider + toggle & compact action buttons
        paint_hairline_divider(ui, inner_w, palette.border_subtle);

        ui.add_space(2.0);

        let upd_lbl = i18n.tr(TextKey::UpdateProfile);
        let edit_lbl = i18n.tr(TextKey::EditYaml);
        let confirming = self.pending_delete_id.as_deref() == Some(item.id.as_str());
        let del_lbl = if confirming {
            i18n.tr(TextKey::ConfirmDelete)
        } else {
            i18n.tr(TextKey::DeleteProfile)
        };

        let btn_gap = 4.0;
        let mut right_btns_w = measure_icon_btn_width(ui, true, edit_lbl, FONT_MICRO, false, 24.0)
            + btn_gap
            + measure_icon_btn_width(ui, true, del_lbl, FONT_MICRO, confirming, 24.0);
        if is_remote {
            right_btns_w +=
                btn_gap + measure_icon_btn_width(ui, true, upd_lbl, FONT_MICRO, false, 24.0);
        }

        ui.allocate_ui_with_layout(
            vec2(inner_w, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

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
                    .size(FONT_CAPTION)
                    .color(if item.global {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    }),
                );

                let spacer = (ui.available_width() - right_btns_w - 6.0).max(0.0);
                if spacer > 0.0 {
                    ui.add_space(spacer);
                }

                ui.spacing_mut().item_spacing.x = btn_gap;

                if is_remote
                    && compact_ghost_button(ui, Some(VectorIcon::Refresh), upd_lbl, palette)
                        .clicked()
                {
                    let _ = cmd_tx.send(CoreCommand::UpdateRemoteOverride {
                        id: item.id.clone(),
                    });
                }

                if compact_ghost_button(ui, Some(VectorIcon::Edit), edit_lbl, palette).clicked() {
                    self.editor_override_id = Some(item.id.clone());
                    self.editor_override_name = item.name.clone();
                    self.editor_override_ext = item.ext.clone();
                    self.editor_yaml_draft.clear();
                    self.editor_yaml_draft.shrink_to_fit();
                    self.last_synced_revision = None;
                    self.pending_save_base_rev = None;
                    let _ = cmd_tx.send(CoreCommand::LoadOverrideContent {
                        id: item.id.clone(),
                    });
                }

                if compact_danger_button(ui, Some(VectorIcon::Trash), del_lbl, confirming, palette)
                    .clicked()
                {
                    if confirming {
                        let _ = cmd_tx.send(CoreCommand::DeleteOverride {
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

    fn render_providers_and_geodata_section(
        &self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            let full_w = ui.available_width();
            ui.set_width(full_w);

            let btn_proxy = if i18n.is_zh() {
                "更新代理集"
            } else {
                "Update Proxies"
            };
            let btn_rule = if i18n.is_zh() {
                "更新规则集"
            } else {
                "Update Rules"
            };
            let btn_geo = if i18n.is_zh() {
                "更新 Geo 库"
            } else {
                "Update GeoData"
            };

            let hdr_gap = 6.0;
            let hdr_right_w =
                measure_icon_btn_width(ui, true, btn_proxy, FONT_CAPTION, false, CONTROL_HEIGHT)
                    + hdr_gap
                    + measure_icon_btn_width(
                        ui,
                        true,
                        btn_rule,
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    )
                    + hdr_gap
                    + measure_icon_btn_width(
                        ui,
                        true,
                        btn_geo,
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    )
                    + 2.0;

            split_row(
                ui,
                "cp_providers_geo_top_hdr",
                CONTROL_HEIGHT,
                hdr_right_w,
                640.0,
                |ui, _w| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "外部集合与 Geo 数据库"
                        } else {
                            "Providers & Geo Databases"
                        })
                        .size(FONT_TITLE)
                        .strong()
                        .color(palette.text_primary),
                    );
                    macaron_pill_badge(
                        ui,
                        &format!("Proxy {}", snap.proxy_providers.len()),
                        palette.sky,
                    );
                    macaron_pill_badge(
                        ui,
                        &format!("Rule {}", snap.rule_providers.len()),
                        palette.lavender,
                    );
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = hdr_gap;
                    if icon_secondary_button(ui, Some(VectorIcon::Refresh), btn_proxy, palette)
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::UpdateAllProxyProviders);
                    }
                    if icon_secondary_button(ui, Some(VectorIcon::Refresh), btn_rule, palette)
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::UpdateAllRuleProviders);
                    }
                    if icon_secondary_button(ui, Some(VectorIcon::Refresh), btn_geo, palette)
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::UpdateGeoData);
                    }
                },
            );

            ui.add_space(6.0);
            wavy_divider(ui, palette);
            ui.add_space(6.0);

            // Proxy Providers compact divided list
            ui.label(
                RichText::new(if i18n.is_zh() {
                    format!("代理集合 ({})", snap.proxy_providers.len())
                } else {
                    format!("Proxy Providers ({})", snap.proxy_providers.len())
                })
                .size(FONT_CAPTION)
                .strong()
                .color(palette.text_secondary),
            );
            ui.add_space(4.0);

            if snap.proxy_providers.is_empty() {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "当前配置未引用外部代理集合。"
                    } else {
                        "No external proxy providers in active configuration."
                    })
                    .size(FONT_CAPTION)
                    .color(palette.text_muted),
                );
            } else {
                paint_hairline_divider(ui, full_w, palette.border_subtle);
                for (idx, pp) in snap.proxy_providers.iter().enumerate() {
                    let stripe_fill = if idx % 2 == 1 {
                        palette.bg_table_stripe
                    } else {
                        Color32::TRANSPARENT
                    };
                    Frame::new()
                        .fill(stripe_fill)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(6, 4))
                        .show(ui, |ui| {
                            let row_w = ui.available_width();
                            ui.set_width(row_w);
                            render_proxy_provider_row(ui, idx, pp, row_w, palette, i18n, cmd_tx);
                        });
                    paint_hairline_divider(ui, full_w, palette.border_subtle);
                }
            }

            ui.add_space(8.0);
            wavy_divider(ui, palette);
            ui.add_space(6.0);

            // Rule Providers compact divided list
            ui.label(
                RichText::new(if i18n.is_zh() {
                    format!("规则集合 ({})", snap.rule_providers.len())
                } else {
                    format!("Rule Providers ({})", snap.rule_providers.len())
                })
                .size(FONT_CAPTION)
                .strong()
                .color(palette.text_secondary),
            );
            ui.add_space(4.0);

            if snap.rule_providers.is_empty() {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "当前配置未引用外部规则集合。"
                    } else {
                        "No external rule providers in active configuration."
                    })
                    .size(FONT_CAPTION)
                    .color(palette.text_muted),
                );
            } else {
                paint_hairline_divider(ui, full_w, palette.border_subtle);
                for (idx, rp) in snap.rule_providers.iter().enumerate() {
                    let stripe_fill = if idx % 2 == 1 {
                        palette.bg_table_stripe
                    } else {
                        Color32::TRANSPARENT
                    };
                    Frame::new()
                        .fill(stripe_fill)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(6, 4))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            render_rule_provider_row(ui, idx, rp, palette, i18n, cmd_tx);
                        });
                    paint_hairline_divider(ui, full_w, palette.border_subtle);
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
        let pos = pos2(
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
                    let body_w = modal_w - 36.0;
                    ui.set_width(body_w);

                    let (status_txt, status_triad) = if is_loading {
                        (if i18n.is_zh() { "加载中" } else { "Loading" }, palette.sky)
                    } else if is_js_script {
                        ("JS", palette.lavender)
                    } else if is_valid_content {
                        (i18n.tr(TextKey::YamlValid), palette.mint)
                    } else {
                        (i18n.tr(TextKey::YamlInvalid), palette.sakura)
                    };
                    let hdr_right_w = measure_macaron_pill_width(ui, status_txt);

                    split_row(
                        ui,
                        "cp_override_editor_hdr",
                        26.0,
                        hdr_right_w,
                        360.0,
                        |ui, _w| {
                            let editor_title = if is_js_script {
                                if i18n.is_zh() {
                                    "编辑覆写脚本"
                                } else {
                                    "Edit Override Script"
                                }
                            } else if i18n.is_zh() {
                                "编辑覆写配置"
                            } else {
                                "Edit Override YAML"
                            };
                            let full_title =
                                format!("{editor_title} — {}", self.editor_override_name);
                            icon_title(
                                ui,
                                VectorIcon::Edit,
                                palette.accent_primary,
                                &full_title,
                                FONT_TITLE,
                                palette.text_primary,
                            );
                        },
                        |ui| {
                            macaron_pill_badge(ui, status_txt, status_triad);
                        },
                    );

                    if !is_loading {
                        if let Some(Err(ref err)) = yaml_check {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(err.to_string())
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.danger),
                            );
                        }
                    }

                    ui.add_space(8.0);

                    ScrollArea::vertical()
                        .id_salt("cp_override_yaml_scroll")
                        .drag_to_scroll(false)
                        .max_height(modal_h - 130.0)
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

                    let is_saving = snap.editing_override_saving;
                    let can_save = !is_loading && !is_saving && is_valid_content;
                    let cancel_lbl = i18n.tr(TextKey::Cancel);
                    let save_lbl = if is_saving {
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
                            save_lbl,
                            FONT_CAPTION,
                            true,
                            CONTROL_HEIGHT,
                        )
                        + 2.0;

                    split_row(
                        ui,
                        "cp_override_editor_ftr",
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
                                    save_lbl,
                                    palette,
                                )
                                .clicked()
                                {
                                    self.pending_save_base_rev =
                                        Some(snap.editing_override_revision);
                                    let _ = cmd_tx.send(CoreCommand::SaveOverrideContent {
                                        id: override_id.clone(),
                                        content: self.editor_yaml_draft.clone(),
                                    });
                                }
                            });
                        },
                    );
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
    idx: usize,
    pp: &ProxyProviderView,
    full_w: f32,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
) {
    let btn_lbl = if pp.updating {
        if i18n.is_zh() {
            "更新中..."
        } else {
            "Updating..."
        }
    } else {
        i18n.tr(TextKey::UpdateProfile)
    };
    let right_w = measure_icon_btn_width(ui, true, btn_lbl, FONT_MICRO, false, 24.0) + 2.0;

    split_row(
        ui,
        ("cp_proxy_provider_row", idx, &pp.name),
        28.0,
        right_w,
        300.0,
        |ui, _left_w| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new(&pp.name)
                    .size(FONT_BODY)
                    .strong()
                    .color(palette.text_primary),
            );
            neutral_tag(ui, None, &pp.vehicle_type.to_uppercase(), palette);
            neutral_tag(
                ui,
                None,
                &format!(
                    "{} {}",
                    pp.node_count,
                    if i18n.is_zh() { "节点" } else { "nodes" }
                ),
                palette,
            );

            let mut detail_parts = Vec::new();
            if !pp.updated_at.is_empty() {
                detail_parts.push(format!(
                    "{} {}",
                    i18n.tr(TextKey::UpdatedAt),
                    shorten_str(&pp.updated_at, 19)
                ));
            }
            if let Some(ref sub) = pp.sub_info {
                let used = sub.upload.saturating_add(sub.download);
                if sub.total > 0 {
                    detail_parts.push(format!(
                        "{} / {}",
                        format_bytes(used),
                        format_bytes(sub.total)
                    ));
                } else if used > 0 {
                    detail_parts.push(format!(
                        "UL {} / DL {}",
                        format_bytes(sub.upload),
                        format_bytes(sub.download)
                    ));
                }
            }
            if !detail_parts.is_empty() {
                let detail_str = detail_parts.join(" · ");
                let rem = ui.available_width().max(0.0);
                if rem >= 40.0 {
                    ui.allocate_ui_with_layout(
                        vec2(rem, 20.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(&detail_str)
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_muted),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&detail_str);
                        },
                    );
                }
            }
        },
        |ui| {
            ui.add_enabled_ui(!pp.updating, |ui| {
                if compact_secondary_button(ui, Some(VectorIcon::Refresh), btn_lbl, palette)
                    .clicked()
                {
                    let _ = cmd_tx.send(CoreCommand::UpdateProxyProvider {
                        name: pp.name.clone(),
                    });
                }
            });
        },
    );

    if let Some(ref sub) = pp.sub_info {
        if sub.total > 0 {
            let used = sub.upload.saturating_add(sub.download);
            let ratio = (used as f32 / sub.total as f32).clamp(0.0, 1.0);
            let bar_col = if ratio > 0.90 {
                palette.sakura.ink
            } else if ratio > 0.72 {
                palette.peach.ink
            } else {
                palette.mint.ink
            };
            ui.add_space(2.0);
            let (bar_rect, _) = ui.allocate_exact_size(vec2(full_w, 4.0), Sense::hover());
            ui.painter()
                .rect_filled(bar_rect, CornerRadius::same(2), palette.bg_panel);
            if ratio > 0.0 {
                let mut fill_r = bar_rect;
                fill_r.set_width((bar_rect.width() * ratio).max(4.0));
                ui.painter()
                    .rect_filled(fill_r, CornerRadius::same(2), bar_col);
            }
        }
    }
}

fn render_rule_provider_row(
    ui: &mut Ui,
    idx: usize,
    rp: &RuleProviderView,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
) {
    let btn_lbl = if rp.updating {
        if i18n.is_zh() {
            "更新中..."
        } else {
            "Updating..."
        }
    } else {
        i18n.tr(TextKey::UpdateProfile)
    };
    let right_w = measure_icon_btn_width(ui, true, btn_lbl, FONT_MICRO, false, 24.0) + 2.0;

    split_row(
        ui,
        ("cp_rule_provider_row", idx, &rp.name),
        28.0,
        right_w,
        300.0,
        |ui, _left_w| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new(&rp.name)
                    .size(FONT_BODY)
                    .strong()
                    .color(palette.text_primary),
            );
            neutral_tag(ui, None, &rp.behavior.to_uppercase(), palette);
            if !rp.format.is_empty() {
                neutral_tag(ui, None, &rp.format.to_uppercase(), palette);
            }
            neutral_tag(
                ui,
                None,
                &format!(
                    "{} {}",
                    rp.rule_count,
                    if i18n.is_zh() { "条" } else { "rules" }
                ),
                palette,
            );

            if !rp.updated_at.is_empty() {
                let ts_txt = format!(
                    "{} {}",
                    i18n.tr(TextKey::UpdatedAt),
                    shorten_str(&rp.updated_at, 19)
                );
                let rem = ui.available_width().max(0.0);
                if rem >= 40.0 {
                    ui.allocate_ui_with_layout(
                        vec2(rem, 20.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(&ts_txt)
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_muted),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&rp.updated_at);
                        },
                    );
                }
            }
        },
        |ui| {
            ui.add_enabled_ui(!rp.updating, |ui| {
                if compact_secondary_button(ui, Some(VectorIcon::Refresh), btn_lbl, palette)
                    .clicked()
                {
                    let _ = cmd_tx.send(CoreCommand::UpdateRuleProvider {
                        name: rp.name.clone(),
                    });
                }
            });
        },
    );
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

fn extract_domain_or_short(url: &str) -> String {
    let stripped = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = stripped.split('/').next().unwrap_or(stripped);
    if !host.is_empty() && host.chars().count() <= 34 {
        return host.to_string();
    }
    shorten_str(stripped, 34)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePalette;
    use cp_types::{AppLanguage, SubscriptionUserInfo};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[test]
    fn overrides_source_contains_zero_emoji_or_rtl_layout() {
        let src = include_str!("overrides.rs");
        let code_body = src.split("#[cfg(test)]").next().unwrap_or(src);
        assert!(
            !code_body.contains("right_to_left"),
            "overrides.rs must not use Layout::right_to_left"
        );
        for forbidden in [
            '⚡', '🧩', '⏰', '👁', '📦', '🌍', '🔄', '🟢', '🔵', '🔴', '⚙', '▸', '▾', '▴', '✓',
            '⚠', '✕', '●', '□',
        ] {
            assert!(
                !code_body.contains(forbidden),
                "forbidden symbol {forbidden:?} found in overrides.rs"
            );
        }
    }

    #[test]
    fn headless_egui_renders_equal_height_overrides_and_providers_without_panic() {
        let mut snap = UiSnapshot::default();
        snap.overrides.items = vec![
            OverrideItem {
                id: "ov-global".to_string(),
                name: "全局 DNS 防泄漏覆写".to_string(),
                override_type: "remote".to_string(),
                url: Some("https://raw.example.com/overrides/dns.yaml".to_string()),
                ext: "yaml".to_string(),
                global: true,
                updated: Some(1_735_000_000),
                extra: BTreeMap::new(),
            },
            OverrideItem {
                id: "ov-local".to_string(),
                name: "本地脚本覆写".to_string(),
                override_type: "local".to_string(),
                url: None,
                ext: "js".to_string(),
                global: false,
                updated: None,
                extra: BTreeMap::new(),
            },
        ];
        Arc::make_mut(&mut snap.proxy_providers).push(ProxyProviderView {
            name: "IEPL-Nodes".to_string(),
            vehicle_type: "HTTP".to_string(),
            node_count: 36,
            updated_at: "2026-12-17 12:00".to_string(),
            sub_info: Some(SubscriptionUserInfo {
                upload: 1024 * 1024 * 1024,
                download: 8 * 1024 * 1024 * 1024,
                total: 100 * 1024 * 1024 * 1024,
                expire: None,
            }),
            updating: false,
        });
        Arc::make_mut(&mut snap.rule_providers).push(RuleProviderView {
            name: "Direct-CN".to_string(),
            vehicle_type: "HTTP".to_string(),
            behavior: "domain".to_string(),
            format: "mrs".to_string(),
            rule_count: 4200,
            updated_at: "2026-12-17 12:00".to_string(),
            updating: false,
        });

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::porcelain_light();
        let mut state = OverridesViewState {
            editor_override_id: Some("ov-global".to_string()),
            editor_override_name: "全局 DNS 防泄漏覆写".to_string(),
            editor_override_ext: "yaml".to_string(),
            editor_yaml_draft: "ipv6: false\n".to_string(),
            last_synced_revision: Some(1),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        for width in [980.0_f32, 500.0_f32] {
            let mut raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(width, 760.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(raw_input.take(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    state.show(ctx, ui, &snap, &palette, I18n::new(AppLanguage::ZhCn), &tx);
                });
            });
        }
    }
}
