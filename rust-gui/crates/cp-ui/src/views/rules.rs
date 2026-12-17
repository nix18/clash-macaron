use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{accent_button, pill_badge, search_input_capsule, toggle_switch};
use cp_types::{CoreCommand, RuleItem, UiSnapshot};
use egui::{Align, ComboBox, Layout, RichText, TextEdit, Ui};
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

        // Two-row crisp toolbar: Row 1 = Count Badge + Full-Width Search Capsule; Row 2 = Quick Rule Builder
        palette.toolbar_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;

                // Row 1: Total Rules Badge + Remaining full-width 28px search capsule
                ui.horizontal(|ui| {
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

                    let search_w = ui.available_width().max(140.0);
                    search_input_capsule(
                        ui,
                        &mut self.filter_query,
                        i18n.tr(TextKey::RuleFilterHint),
                        search_w,
                        palette,
                    );
                });

                // Row 2: Quick Rule Creation Strip
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if i18n.is_zh() {
                            "⚡ 添加快捷规则:"
                        } else {
                            "⚡ Quick Rule:"
                        })
                        .size(12.5)
                        .strong()
                        .color(palette.text_secondary),
                    );

                    ComboBox::from_id_salt("cp_quick_rule_type_combo")
                        .width(145.0)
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

                    // Elastic payload input width leaving exact space for 150px target ComboBox + Add button
                    let payload_w = (ui.available_width() - 275.0).max(120.0);
                    let mut submit_rule = false;
                    let edit_resp = ui.add(
                        TextEdit::singleline(&mut self.quick_payload)
                            .hint_text("example.com / 1.1.1.0/24 / chrome.exe")
                            .desired_width(payload_w),
                    );
                    if edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_rule = true;
                    }

                    ComboBox::from_id_salt("cp_quick_rule_target_combo")
                        .width(150.0)
                        .selected_text(&self.quick_target)
                        .show_ui(ui, |ui| {
                            for builtin in ["DIRECT", "PROXY", "REJECT"] {
                                ui.selectable_value(
                                    &mut self.quick_target,
                                    builtin.to_string(),
                                    builtin,
                                );
                            }
                            for g in snap.groups.iter() {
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
                        submit_rule = true;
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
                });
            });
        });

        ui.add_space(8.0);

        // 6-Column Virtual-Scrolling Rules Table (#, Enabled, Type, Payload, Target Policy, Hit Stats)
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let avail_h = ui.available_height().max(180.0);
            ui.set_min_height(avail_h);

            TableBuilder::new(ui)
                .id_salt("cp_rules_virtual_table_v2")
                .striped(true)
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(52.0))
                .column(Column::exact(56.0))
                .column(
                    Column::initial(138.0)
                        .at_least(96.0)
                        .clip(true)
                        .resizable(true),
                )
                .column(
                    Column::remainder()
                        .at_least(150.0)
                        .clip(true)
                        .resizable(false),
                )
                .column(
                    Column::initial(145.0)
                        .at_least(95.0)
                        .clip(true)
                        .resizable(true),
                )
                .column(Column::exact(136.0).clip(true))
                .header(26.0, |mut header| {
                    for key in [
                        TextKey::ColIndex,
                        TextKey::ColEnabled,
                        TextKey::ColRuleType,
                        TextKey::ColPayload,
                        TextKey::ColPolicy,
                        TextKey::ColHits,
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
                    body.rows(31.0, filtered.len(), |mut row| {
                        let (orig_idx, rule) = filtered[row.index()];
                        let disabled = rule.extra.as_ref().is_some_and(|e| e.disabled);

                        // Col 0: #
                        row.col(|ui| {
                            ui.label(
                                RichText::new(format!("{}", orig_idx + 1))
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.text_muted),
                            );
                        });

                        // Col 1: Live per-rule Enable / Disable toggle (`PATCH /rules/disable`)
                        row.col(|ui| {
                            let mut is_enabled = !disabled;
                            if toggle_switch(ui, &mut is_enabled, palette).changed() {
                                let _ = cmd_tx.send(CoreCommand::SetRuleDisabled {
                                    index: rule.index,
                                    disabled: !is_enabled,
                                });
                            }
                        });

                        // Col 2: Rule Type
                        row.col(|ui| {
                            let tone = if disabled {
                                palette.text_muted
                            } else {
                                palette.accent_cyan
                            };
                            pill_badge(ui, &rule.rule_type, tone, tint_fill(tone, 0.14));
                        });

                        // Col 3: Payload
                        row.col(|ui| {
                            let payload_txt = match rule.size {
                                Some(sz) if sz >= 0 => {
                                    format!("{}  ({sz} entries)", rule.payload)
                                }
                                _ => rule.payload.clone(),
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&payload_txt).size(12.0).monospace().color(
                                        if disabled {
                                            palette.text_muted
                                        } else {
                                            palette.text_primary
                                        },
                                    ),
                                )
                                .truncate(),
                            )
                            .on_hover_text(payload_txt);
                        });

                        // Col 4: Target Policy
                        row.col(|ui| {
                            let upper = rule.proxy.to_ascii_uppercase();
                            let tone = if disabled {
                                palette.text_muted
                            } else if upper == "DIRECT" {
                                palette.success
                            } else if upper.contains("REJECT") || upper.contains("DROP") {
                                palette.danger
                            } else {
                                palette.accent
                            };
                            pill_badge(ui, &rule.proxy, tone, tint_fill(tone, 0.16));
                        });

                        // Col 5: Hit Statistics
                        row.col(|ui| {
                            if let Some(ref extra) = rule.extra {
                                let total = extra.hit_count.saturating_add(extra.miss_count);
                                let rate = if total > 0 {
                                    (extra.hit_count as f64 / total as f64) * 100.0
                                } else {
                                    0.0
                                };
                                let txt = if i18n.is_zh() {
                                    format!("命中 {} 次 ({rate:.0}%)", extra.hit_count)
                                } else {
                                    format!("{} hits ({rate:.0}%)", extra.hit_count)
                                };
                                let col = if extra.hit_count > 0 && !disabled {
                                    palette.accent_cyan
                                } else {
                                    palette.text_muted
                                };
                                let hover = if i18n.is_zh() {
                                    format!(
                                        "命中: {} 次 | 未命中: {} 次\n最近命中: {}",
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
                                        "Hits: {} | Misses: {}\nLast Hit: {}",
                                        extra.hit_count,
                                        extra.miss_count,
                                        if extra.hit_at.is_empty() {
                                            "-"
                                        } else {
                                            &extra.hit_at
                                        }
                                    )
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(txt).size(11.0).monospace().color(col),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(hover);
                            } else {
                                ui.label(
                                    RichText::new(if i18n.is_zh() {
                                        "命中 0 次 (0%)"
                                    } else {
                                        "0 hits (0%)"
                                    })
                                    .size(11.0)
                                    .monospace()
                                    .color(palette.text_muted),
                                );
                            }
                        });
                    });
                });
        });
    }
}
