use crate::i18n::{I18n, TextKey};
use crate::icons::{icon_primary_button, neutral_tag, status_dot_badge, VectorIcon};
use crate::primitives::{split_row, text_input_box, vector_search_capsule};
use crate::theme::{ThemePalette, CONTROL_HEIGHT, FONT_CAPTION, FONT_MICRO};
use crate::views::toggle_switch;
use cp_types::{CoreCommand, RuleItem, UiSnapshot};
use egui::{
    pos2, vec2, Align, ComboBox, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText,
    Stroke, TextStyle, TextWrapMode, Ui, WidgetText,
};
use egui_extras::{Column, TableBuilder};
use tokio::sync::mpsc::UnboundedSender;

pub struct RulesViewState {
    pub filter_query: String,
    pub quick_rule_type: String,
    pub quick_payload: String,
    pub quick_target: String,
}

impl Default for RulesViewState {
    fn default() -> Self {
        Self {
            filter_query: String::new(),
            quick_rule_type: "DOMAIN-SUFFIX".to_string(),
            quick_payload: String::new(),
            quick_target: "PROXY".to_string(),
        }
    }
}

impl RulesViewState {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let q_lower = self.filter_query.trim().to_lowercase();
        let filtered: Vec<(usize, &RuleItem)> = snap
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                q_lower.is_empty()
                    || r.rule_type.to_lowercase().contains(&q_lower)
                    || r.payload.to_lowercase().contains(&q_lower)
                    || r.proxy.to_lowercase().contains(&q_lower)
            })
            .collect();

        // Row 1: Flat 30.0px split_row — Left: full-width elastic search capsule; Right: tabular count
        let count_txt = if i18n.is_zh() {
            format!(
                "{} / {} 条规则",
                format_usize_commas(filtered.len()),
                format_usize_commas(snap.rules.len())
            )
        } else {
            format!(
                "{} / {} rules",
                format_usize_commas(filtered.len()),
                format_usize_commas(snap.rules.len())
            )
        };
        let count_w = ui.fonts(|f| {
            f.layout_no_wrap(
                count_txt.clone(),
                FontId::monospace(FONT_CAPTION),
                palette.text_secondary,
            )
            .size()
            .x
            .ceil()
                + 6.0
        });

        split_row(
            ui,
            "cp_rules_top_search_row",
            CONTROL_HEIGHT,
            count_w,
            340.0,
            |ui, left_w| {
                vector_search_capsule(
                    ui,
                    &mut self.filter_query,
                    i18n.tr(TextKey::RuleFilterHint),
                    left_w,
                    palette,
                );
            },
            |ui| {
                ui.label(
                    RichText::new(&count_txt)
                        .size(FONT_CAPTION)
                        .monospace()
                        .color(palette.text_secondary),
                );
            },
        );

        ui.add_space(6.0);

        // Row 2: Quick Rule Creation Strip (pure left_to_right, zero overflow)
        self.render_quick_rule_bar(ui, snap, palette, i18n, cmd_tx);

        ui.add_space(8.0);

        // 6-Column High-Signal Virtual-Scrolling Rules Table
        Frame::new()
            .fill(palette.bg_card)
            .stroke(Stroke::new(1.0_f32, palette.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let avail_h = ui.available_height().max(180.0);
                ui.set_min_height(avail_h);
                ui.spacing_mut().item_spacing.x = 6.0;

                let table_left = ui.cursor().min.x;
                let table_right = table_left + ui.available_width();

                TableBuilder::new(ui)
                    .id_salt("cp_rules_virtual_table_v3")
                    .striped(false)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(48.0))
                    .column(Column::exact(48.0))
                    .column(
                        Column::initial(132.0)
                            .at_least(96.0)
                            .clip(true)
                            .resizable(true),
                    )
                    .column(Column::remainder().at_least(124.0).clip(true))
                    .column(
                        Column::initial(136.0)
                            .at_least(96.0)
                            .clip(true)
                            .resizable(true),
                    )
                    .column(Column::exact(76.0).clip(true))
                    .header(28.0, |mut header| {
                        let cols = [
                            TextKey::ColIndex,
                            TextKey::ColEnabled,
                            TextKey::ColRuleType,
                            TextKey::ColPayload,
                            TextKey::ColPolicy,
                            TextKey::ColHits,
                        ];
                        for (c_idx, key) in cols.into_iter().enumerate() {
                            header.col(|ui| {
                                if c_idx == 0 {
                                    let clip = Rect::from_min_max(
                                        pos2(table_left, ui.clip_rect().top()),
                                        pos2(table_right, ui.clip_rect().bottom() + 2.0),
                                    );
                                    let y = ui.max_rect().bottom();
                                    ui.painter().with_clip_rect(clip).line_segment(
                                        [pos2(table_left, y), pos2(table_right, y)],
                                        Stroke::new(1.0_f32, palette.border),
                                    );
                                }
                                ui.label(
                                    RichText::new(i18n.tr(key))
                                        .size(FONT_MICRO)
                                        .strong()
                                        .color(palette.text_muted),
                                );
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(34.0, filtered.len(), |mut row| {
                            let (orig_idx, rule) = filtered[row.index()];
                            let disabled = rule.extra.as_ref().is_some_and(|e| e.disabled);

                            // Col 0: #
                            row.col(|ui| {
                                let line_clip = Rect::from_min_max(
                                    pos2(table_left, ui.clip_rect().top()),
                                    pos2(table_right, ui.clip_rect().bottom()),
                                );
                                let y = ui.max_rect().bottom();
                                ui.painter().with_clip_rect(line_clip).line_segment(
                                    [pos2(table_left, y), pos2(table_right, y)],
                                    Stroke::new(1.0_f32, palette.border_subtle),
                                );

                                ui.label(
                                    RichText::new(format!("{}", orig_idx + 1))
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_muted),
                                );
                            });

                            // Col 1: Enable / Disable toggle (`PATCH /rules/disable`)
                            row.col(|ui| {
                                let mut is_enabled = !disabled;
                                if toggle_switch(ui, &mut is_enabled, palette).changed() {
                                    let _ = cmd_tx.send(CoreCommand::SetRuleDisabled {
                                        index: rule.index,
                                        disabled: !is_enabled,
                                    });
                                }
                            });

                            // Col 2: Rule Type (quiet neutral micro-tag — zero cyan pill noise)
                            row.col(|ui| {
                                neutral_tag(ui, None, &rule.rule_type, palette);
                            });

                            // Col 3: Payload
                            row.col(|ui| {
                                let payload_txt = match rule.size {
                                    Some(sz) if sz >= 0 => {
                                        format!("{}  ({sz})", rule.payload)
                                    }
                                    _ => rule.payload.clone(),
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&payload_txt)
                                            .size(FONT_CAPTION)
                                            .monospace()
                                            .color(if disabled {
                                                palette.text_muted
                                            } else {
                                                palette.text_primary
                                            }),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(payload_txt);
                            });

                            // Col 4: Target Policy (status_dot_badge on quiet neutral surface)
                            row.col(|ui| {
                                let upper = rule.proxy.to_ascii_uppercase();
                                let dot_col = if disabled {
                                    palette.text_muted
                                } else if upper == "DIRECT" {
                                    palette.success
                                } else if upper.contains("REJECT") || upper.contains("DROP") {
                                    palette.danger
                                } else {
                                    palette.accent
                                };
                                status_dot_badge(ui, &rule.proxy, dot_col, palette);
                            });

                            // Col 5: Hit Statistics (tabular monospace number: >0 text_primary, 0 text_muted)
                            row.col(|ui| {
                                let hit_count =
                                    rule.extra.as_ref().map_or(0, |extra| extra.hit_count);
                                let num_txt = format_usize_commas(hit_count as usize);
                                let col = if hit_count > 0 && !disabled {
                                    palette.text_primary
                                } else {
                                    palette.text_muted
                                };

                                let resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(num_txt)
                                            .size(FONT_CAPTION)
                                            .monospace()
                                            .color(col),
                                    )
                                    .truncate(),
                                );

                                if let Some(ref extra) = rule.extra {
                                    let total = extra.hit_count.saturating_add(extra.miss_count);
                                    let rate = if total > 0 {
                                        (extra.hit_count as f64 / total as f64) * 100.0
                                    } else {
                                        0.0
                                    };
                                    let hover = if i18n.is_zh() {
                                        format!(
                                            "命中: {} ({rate:.0}%) | 未命中: {}\n最近命中: {}",
                                            extra.hit_count,
                                            extra.miss_count,
                                            if extra.hit_at.is_empty() {
                                                "-"
                                            } else {
                                                &extra.hit_at
                                            }
                                        )
                                    } else {
                                        format!(
                                            "Hits: {} ({rate:.0}%) | Misses: {}\nLast Hit: {}",
                                            extra.hit_count,
                                            extra.miss_count,
                                            if extra.hit_at.is_empty() {
                                                "-"
                                            } else {
                                                &extra.hit_at
                                            }
                                        )
                                    };
                                    resp.on_hover_text(hover);
                                }
                            });
                        });
                    });
            });
    }

    fn render_quick_rule_bar(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let add_lbl = i18n.tr(TextKey::AddQuickRuleBtn);
        let add_btn_w = measure_primary_btn_width(ui, true, add_lbl);
        let combo_w = 138.0;
        // Space needed after payload input: spacing(8) + target_combo(138) + spacing(8) + add_btn + 4px safety
        let right_reserve = 8.0 + combo_w + 8.0 + add_btn_w + 4.0;
        let total_w = ui.available_width();
        let mut submit_rule = false;

        if total_w >= combo_w + 8.0 + 120.0 + right_reserve {
            ui.allocate_ui_with_layout(
                vec2(total_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.render_rule_type_combo(ui, combo_w);

                    let payload_w = (ui.available_width() - right_reserve).max(120.0);
                    let edit_resp = text_input_box(
                        ui,
                        &mut self.quick_payload,
                        "example.com / 1.1.1.0/24",
                        payload_w,
                        palette,
                    );
                    if edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_rule = true;
                    }

                    self.render_rule_target_combo(ui, snap, combo_w);

                    if icon_primary_button(ui, Some(VectorIcon::Plus), add_lbl, palette).clicked() {
                        submit_rule = true;
                    }
                },
            );
        } else {
            ui.allocate_ui_with_layout(
                vec2(total_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.render_rule_type_combo(ui, combo_w);
                    let payload_w = ui.available_width().max(120.0);
                    let edit_resp = text_input_box(
                        ui,
                        &mut self.quick_payload,
                        "example.com / 1.1.1.0/24",
                        payload_w,
                        palette,
                    );
                    if edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_rule = true;
                    }
                },
            );
            ui.add_space(6.0);
            ui.allocate_ui_with_layout(
                vec2(total_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.render_rule_target_combo(ui, snap, combo_w);
                    if icon_primary_button(ui, Some(VectorIcon::Plus), add_lbl, palette).clicked() {
                        submit_rule = true;
                    }
                },
            );
        }

        if submit_rule {
            let payload = self.quick_payload.trim().to_string();
            if !payload.is_empty() {
                let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                    rule_type: self.quick_rule_type.clone(),
                    payload,
                    target: self.quick_target.clone(),
                });
                self.quick_payload.clear();
            }
        }
    }

    fn render_rule_type_combo(&mut self, ui: &mut Ui, width: f32) {
        ComboBox::from_id_salt("cp_quick_rule_type_combo")
            .width(width)
            .truncate()
            .selected_text(&self.quick_rule_type)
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
                    ui.selectable_value(&mut self.quick_rule_type, rt.to_string(), rt);
                }
            });
    }

    fn render_rule_target_combo(&mut self, ui: &mut Ui, snap: &UiSnapshot, width: f32) {
        ComboBox::from_id_salt("cp_quick_rule_target_combo")
            .width(width)
            .truncate()
            .selected_text(&self.quick_target)
            .show_ui(ui, |ui| {
                for builtin in ["DIRECT", "PROXY", "REJECT"] {
                    ui.selectable_value(&mut self.quick_target, builtin.to_string(), builtin);
                }
                for g in snap.groups.iter() {
                    if !g.hidden {
                        ui.selectable_value(&mut self.quick_target, g.name.clone(), &g.name);
                    }
                }
            });
    }
}

fn measure_primary_btn_width(ui: &Ui, has_icon: bool, label: &str) -> f32 {
    let galley = WidgetText::from(RichText::new(label).size(FONT_CAPTION).strong()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_sz = (FONT_CAPTION + 1.5).clamp(12.0, 14.5);
    let icon_w = if has_icon { icon_sz + 5.5 } else { 0.0 };
    (22.0 + icon_w + galley.size().x).ceil().max(32.0)
}

fn format_usize_commas(n: usize) -> String {
    let raw = n.to_string();
    let len = raw.len();
    if len <= 3 {
        return raw;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in raw.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::AppLanguage;
    use std::sync::Arc;

    #[test]
    fn rules_source_contains_zero_emoji_or_dingbat_glyphs_and_no_rtl() {
        let src = include_str!("rules.rs");
        let rtl = ["right", "to", "left"].join("_");
        assert!(!src.contains(&rtl));
        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(
                !forbidden,
                "forbidden symbol U+{cp:04X} ('{ch}') in rules.rs"
            );
        }
        assert_eq!(format_usize_commas(3501), "3,501");
        assert_eq!(format_usize_commas(1234567), "1,234,567");
    }

    #[test]
    fn headless_egui_renders_rules_table_narrow_and_wide() {
        let ctx = egui::Context::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        Arc::make_mut(&mut snap.rules).push(RuleItem {
            index: 0,
            rule_type: "DOMAIN-SUFFIX".to_string(),
            payload: "google.com".to_string(),
            proxy: "Proxy".to_string(),
            size: Some(-1),
            extra: None,
        });

        let mut view = RulesViewState::default();
        for width in [580.0_f32, 1020.0_f32] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 640.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    view.show(
                        ui,
                        &snap,
                        &ThemePalette::obsidian_dark(),
                        I18n::new(AppLanguage::ZhCn),
                        &cmd_tx,
                    );
                });
            });
        }
    }
}
