use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{accent_button, pill_badge};
use cp_types::{CoreCommand, RuleItem, UiSnapshot};
use egui::{Align, ComboBox, CornerRadius, Layout, Margin, RichText, Stroke, TextEdit, Ui};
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

        // Search & quick rule creation toolbar
        palette.toolbar_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                pill_badge(
                    ui,
                    &format!(
                        "{}: {} / {}",
                        i18n.tr(TextKey::TotalRules),
                        filtered.len(),
                        snap.rules.len()
                    ),
                    palette.accent,
                    tint_fill(palette.accent, 0.16),
                );

                egui::Frame::new()
                    .fill(palette.bg_input)
                    .stroke(Stroke::new(1.0_f32, palette.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("🔍").size(12.5).color(palette.text_muted));
                            ui.add(
                                TextEdit::singleline(&mut self.filter_query)
                                    .hint_text(i18n.tr(TextKey::RuleFilterHint))
                                    .desired_width(210.0)
                                    .frame(false),
                            );
                            if !self.filter_query.is_empty()
                                && ui
                                    .small_button(
                                        RichText::new("✕").size(11.0).color(palette.text_muted),
                                    )
                                    .clicked()
                            {
                                self.filter_query.clear();
                            }
                        });
                    });

                ui.separator();

                ComboBox::from_id_salt("cp_quick_rule_type_combo")
                    .width(128.0)
                    .selected_text(&self.quick_rule_type)
                    .show_ui(ui, |ui| {
                        for rt in [
                            "DOMAIN-SUFFIX",
                            "DOMAIN",
                            "DOMAIN-KEYWORD",
                            "IP-CIDR",
                            "PROCESS-NAME",
                        ] {
                            ui.selectable_value(&mut self.quick_rule_type, rt.to_string(), rt);
                        }
                    });

                ui.add(
                    TextEdit::singleline(&mut self.quick_payload)
                        .hint_text("example.com")
                        .desired_width(140.0),
                );

                ComboBox::from_id_salt("cp_quick_rule_target_combo")
                    .width(110.0)
                    .selected_text(&self.quick_target)
                    .show_ui(ui, |ui| {
                        for builtin in ["DIRECT", "PROXY", "REJECT"] {
                            ui.selectable_value(
                                &mut self.quick_target,
                                builtin.to_string(),
                                builtin,
                            );
                        }
                        for g in &snap.groups {
                            if !g.hidden {
                                ui.selectable_value(
                                    &mut self.quick_target,
                                    g.name.clone(),
                                    &g.name,
                                );
                            }
                        }
                    });

                if accent_button(ui, i18n.tr(TextKey::AddQuickRuleBtn), palette).clicked() {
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
            });
        });

        ui.add_space(8.0);

        // Virtual scrolling rules table
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let avail_h = ui.available_height().max(180.0);
            ui.set_min_height(avail_h);

            TableBuilder::new(ui)
                .id_salt("cp_rules_virtual_table")
                .striped(true)
                .resizable(true)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(58.0))
                .column(Column::initial(150.0).at_least(100.0).clip(true))
                .column(Column::remainder().at_least(180.0).clip(true))
                .column(Column::initial(160.0).at_least(100.0).clip(true))
                .header(26.0, |mut header| {
                    for key in [
                        TextKey::ColIndex,
                        TextKey::ColRuleType,
                        TextKey::ColPayload,
                        TextKey::ColPolicy,
                    ] {
                        header.col(|ui| {
                            ui.label(
                                RichText::new(i18n.tr(key))
                                    .size(11.5)
                                    .strong()
                                    .color(palette.text_secondary),
                            );
                        });
                    }
                })
                .body(|body| {
                    body.rows(30.0, filtered.len(), |mut row| {
                        let (orig_idx, rule) = filtered[row.index()];

                        row.col(|ui| {
                            ui.label(
                                RichText::new(format!("{}", orig_idx + 1))
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.text_muted),
                            );
                        });

                        row.col(|ui| {
                            pill_badge(
                                ui,
                                &rule.rule_type,
                                palette.accent_cyan,
                                tint_fill(palette.accent_cyan, 0.14),
                            );
                        });

                        row.col(|ui| {
                            let payload_txt = match rule.size {
                                Some(sz) if sz >= 0 => {
                                    format!("{}  ({sz} entries)", rule.payload)
                                }
                                _ => rule.payload.clone(),
                            };
                            ui.label(
                                RichText::new(&payload_txt)
                                    .size(12.0)
                                    .monospace()
                                    .color(palette.text_primary),
                            )
                            .on_hover_text(payload_txt);
                        });

                        row.col(|ui| {
                            let upper = rule.proxy.to_ascii_uppercase();
                            let tone = if upper == "DIRECT" {
                                palette.success
                            } else if upper.contains("REJECT") || upper.contains("DROP") {
                                palette.danger
                            } else {
                                palette.accent
                            };
                            pill_badge(ui, &rule.proxy, tone, tint_fill(tone, 0.16));
                        });
                    });
                });
        });
    }
}
