use crate::i18n::{I18n, TextKey};
use crate::icons::{icon_primary_button, neutral_tag, VectorIcon};
use crate::macaron_art::paint_cloud_network_spot;
use crate::primitives::{macaron_pill_badge, split_row, text_input_box, vector_search_capsule};
use crate::theme::{
    MacaronTriad, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_MICRO,
};
use crate::views::{measure_macaron_pill_width, toggle_switch};
use cp_types::{CoreCommand, RuleItem, UiSnapshot};
use egui::{
    pos2, vec2, Align, ComboBox, CornerRadius, Frame, Layout, Margin, Rect, RichText, Sense,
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
        let count_w = measure_macaron_pill_width(ui, &count_txt);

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
                macaron_pill_badge(ui, &count_txt, palette.lavender);
            },
        );

        ui.add_space(6.0);

        // Row 2: Quick Rule Creation Strip (pure left_to_right, zero overflow)
        self.render_quick_rule_bar(ui, snap, palette, i18n, cmd_tx);

        ui.add_space(8.0);

        // 6-Column High-Signal Virtual-Scrolling Rules Table
        Frame::new()
            .fill(palette.bg_card)
            .stroke(Stroke::new(1.0_f32, palette.border_subtle))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let avail_h = ui.available_height().max(180.0);
                ui.set_min_height(avail_h);

                if filtered.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((avail_h - 140.0) * 0.38).max(20.0));
                        let (spot_rect, _) =
                            ui.allocate_exact_size(vec2(190.0, 95.0), Sense::hover());
                        paint_cloud_network_spot(ui.painter(), spot_rect, palette);
                        ui.add_space(10.0);
                        let empty_msg = if q_lower.is_empty() {
                            if i18n.is_zh() {
                                "暂无分流规则"
                            } else {
                                "No routing rules loaded"
                            }
                        } else if i18n.is_zh() {
                            "未找到匹配的分流规则"
                        } else {
                            "No matching rules found"
                        };
                        ui.label(
                            RichText::new(empty_msg)
                                .size(FONT_BODY)
                                .color(palette.text_secondary),
                        );
                    });
                    return;
                }

                ui.spacing_mut().item_spacing.x = 6.0;

                let table_left = ui.cursor().min.x;
                let table_right = table_left + ui.available_width();

                TableBuilder::new(ui)
                    .id_salt("cp_rules_virtual_table_v3")
                    .striped(true)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(48.0))
                    .column(Column::exact(48.0))
                    .column(
                        Column::initial(152.0)
                            .at_least(116.0)
                            .clip(true)
                            .resizable(true),
                    )
                    .column(Column::remainder().at_least(124.0).clip(true))
                    .column(
                        Column::initial(156.0)
                            .at_least(116.0)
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
                        let supports_rule_disable = snap.app_config.core.supports_rule_disable();
                        body.rows(36.0, filtered.len(), |mut row| {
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

                            // Col 1: Enable / Disable toggle (`PATCH /rules/disable`, disabled on `clash-rs`)
                            row.col(|ui| {
                                let mut is_enabled = !disabled;
                                let resp = ui
                                    .add_enabled_ui(supports_rule_disable, |ui| {
                                        toggle_switch(ui, &mut is_enabled, palette)
                                    })
                                    .inner;
                                if supports_rule_disable && resp.changed() {
                                    let _ = cmd_tx.send(CoreCommand::SetRuleDisabled {
                                        index: rule.index,
                                        disabled: !is_enabled,
                                    });
                                } else if !supports_rule_disable {
                                    resp.on_disabled_hover_text(if i18n.is_zh() {
                                        "Clash RS 内核暂不支持动态禁用单条规则"
                                    } else {
                                        "Clash RS does not support disabling individual rules at runtime"
                                    });
                                }
                            });

                            // Col 2: Rule Type mapped cleanly to Macaron semantic triads
                            row.col(|ui| {
                                if disabled {
                                    neutral_tag(ui, None, &rule.rule_type, palette);
                                } else {
                                    macaron_pill_badge(
                                        ui,
                                        &rule.rule_type,
                                        rule_type_triad(&rule.rule_type, palette),
                                    );
                                }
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

                            // Col 4: High-contrast Target Policy badge
                            row.col(|ui| {
                                if disabled {
                                    neutral_tag(ui, None, &rule.proxy, palette);
                                } else {
                                    macaron_pill_badge(
                                        ui,
                                        &rule.proxy,
                                        policy_target_triad(&rule.proxy, palette),
                                    );
                                }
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

fn rule_type_triad(rule_type: &str, palette: &ThemePalette) -> MacaronTriad {
    let upper = rule_type.trim().to_ascii_uppercase();
    if upper.contains("DOMAIN") || upper.contains("HOST") {
        palette.sky
    } else if upper.contains("GEOIP")
        || upper.contains("GEOSITE")
        || upper.contains("RULE-SET")
        || upper.contains("RULESET")
    {
        palette.lavender
    } else if upper.contains("IP-CIDR")
        || upper.contains("IPCIDR")
        || upper.contains("SRC-IP")
        || upper.contains("DST-PORT")
        || upper.contains("SRC-PORT")
        || upper.contains("NETWORK")
        || upper.contains("IP-ASN")
    {
        palette.peach
    } else if upper.contains("PROCESS")
        || upper.contains("UID")
        || upper.contains("IN-NAME")
        || upper.contains("IN-TYPE")
    {
        palette.mint
    } else if upper == "MATCH" || upper == "FINAL" {
        palette.sakura
    } else {
        palette.lavender
    }
}

fn policy_target_triad(proxy: &str, palette: &ThemePalette) -> MacaronTriad {
    let upper = proxy.trim().to_ascii_uppercase();
    if upper == "DIRECT" {
        palette.mint
    } else if upper.contains("REJECT") || upper.contains("DROP") {
        palette.sakura
    } else {
        MacaronTriad {
            ink: palette.accent_primary_fg,
            border: palette.accent_primary,
            wash: palette.accent_primary,
        }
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

        let p = ThemePalette::studio_cream_light();
        assert_eq!(rule_type_triad("DOMAIN-SUFFIX", &p), p.sky);
        assert_eq!(rule_type_triad("GEOIP", &p), p.lavender);
        assert_eq!(rule_type_triad("GEOSITE", &p), p.lavender);
        assert_eq!(rule_type_triad("IP-CIDR", &p), p.peach);
        assert_eq!(rule_type_triad("PROCESS-NAME", &p), p.mint);
        assert_eq!(rule_type_triad("MATCH", &p), p.sakura);
    }

    fn collect_text_shapes<'a>(
        clip_rect: Rect,
        shape: &'a egui::Shape,
        out: &mut Vec<(Rect, &'a egui::epaint::TextShape)>,
    ) {
        match shape {
            egui::Shape::Vec(children) => {
                for ch in children {
                    collect_text_shapes(clip_rect, ch, out);
                }
            }
            egui::Shape::Text(ts) => out.push((clip_rect, ts)),
            _ => {}
        }
    }

    #[test]
    fn clipped_table_badges_paint_full_untruncated_labels() {
        use crate::icons::{icon_pill_badge, status_dot_badge};
        use crate::theme::apply_theme;
        use cp_types::ThemeMode;

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            let palette = apply_theme(&ctx, mode);

            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(860.0, 320.0))),
                ..Default::default()
            };

            let out = ctx.run(raw_input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    TableBuilder::new(ui)
                        .id_salt(("cp_test_clipped_badges", palette.is_dark))
                        .auto_shrink([false, false])
                        .cell_layout(Layout::left_to_right(Align::Center))
                        .column(Column::initial(152.0).at_least(116.0).clip(true))
                        .column(Column::initial(152.0).at_least(116.0).clip(true))
                        .column(Column::initial(156.0).at_least(116.0).clip(true))
                        .column(Column::initial(156.0).at_least(116.0).clip(true))
                        .body(|body| {
                            body.rows(36.0, 1, |mut row| {
                                row.col(|ui| {
                                    macaron_pill_badge(ui, "DomainSuffix", palette.sky);
                                });
                                row.col(|ui| {
                                    neutral_tag(ui, None, "DomainSuffix", &palette);
                                });
                                row.col(|ui| {
                                    status_dot_badge(
                                        ui,
                                        "Fallback",
                                        palette.accent_warning,
                                        &palette,
                                    );
                                });
                                row.col(|ui| {
                                    icon_pill_badge(
                                        ui,
                                        Some(VectorIcon::Send),
                                        "DIRECT",
                                        palette.mint.ink,
                                        palette.mint.wash,
                                    );
                                });
                            });
                        });
                });
            });

            let mut text_shapes = Vec::new();
            for clipped in &out.shapes {
                collect_text_shapes(clipped.clip_rect, &clipped.shape, &mut text_shapes);
            }

            let mut rendered_glyphs = Vec::new();
            for (clip_rect, ts) in &text_shapes {
                let glyphs: String = ts
                    .galley
                    .rows
                    .iter()
                    .flat_map(|r| r.glyphs.iter())
                    .map(|g| g.chr)
                    .collect();
                assert!(
                    !ts.galley.elided,
                    "badge galley must not be elided inside clipped TableBuilder column: input={:?}, glyphs={:?}",
                    ts.galley.text(),
                    glyphs
                );
                let text_right = ts.pos.x + ts.galley.size().x;
                assert!(
                    text_right <= clip_rect.max.x + 1.0,
                    "badge glyphs must fit inside column clip_rect for {:?}: text_right={text_right} > clip_max_x={}",
                    glyphs,
                    clip_rect.max.x
                );
                assert!(
                    glyphs != ".." && glyphs != "..." && !glyphs.contains('\u{2026}'),
                    "badge label must not truncate inside clipped TableBuilder column: {glyphs:?}"
                );
                rendered_glyphs.push(glyphs);
            }

            let domain_suffix_count = rendered_glyphs
                .iter()
                .filter(|t| t.as_str() == "DomainSuffix")
                .count();
            assert_eq!(
                domain_suffix_count, 2,
                "expected both macaron_pill_badge and neutral_tag to lay out exact 'DomainSuffix' glyphs, got {rendered_glyphs:?}"
            );
            assert!(
                rendered_glyphs.iter().any(|t| t == "Fallback"),
                "expected status_dot_badge to lay out exact 'Fallback' glyphs, got {rendered_glyphs:?}"
            );
            assert!(
                rendered_glyphs.iter().any(|t| t == "DIRECT"),
                "expected icon_pill_badge to lay out exact 'DIRECT' glyphs, got {rendered_glyphs:?}"
            );
        }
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
