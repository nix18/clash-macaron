use crate::fuzzy::{fuzzy_matches, fuzzy_score};
use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{
    is_group_visible_for_mode, is_manual_selectable_group, is_unfixable_group,
    outbound_mode_segmented, pill_badge, prefs_command_from_config, search_input_capsule,
    tinted_button, toggle_switch,
};
use cp_types::{CoreCommand, ProxyGroupView, ProxyNodeView, UiSnapshot};
use egui::{
    pos2, vec2, Align, Color32, ComboBox, CornerRadius, Layout, RichText, ScrollArea, Sense,
    Stroke, Ui,
};
use std::collections::HashSet;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxySortOrder {
    #[default]
    Original,
    ByDelay,
    ByName,
}

#[derive(Debug, Default)]
pub struct ProxiesViewState {
    pub search_query: String,
    pub group_filter_query: String,
    pub sort_order: ProxySortOrder,
    pub active_group_tab: Option<String>,
    pub groups_expanded: bool,
    pub collapsed_groups: HashSet<String>,
}

impl ProxiesViewState {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        // Top control bar — strictly 28px aligned
        palette.toolbar_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if let Some(next_mode) =
                    outbound_mode_segmented(ui, snap.mihomo_config.mode, palette, i18n)
                {
                    let _ = cmd_tx.send(CoreCommand::SetOutboundMode(next_mode));
                }

                let search_w = (ui.available_width() - 430.0).clamp(220.0, 360.0);
                search_input_capsule(
                    ui,
                    &mut self.search_query,
                    i18n.tr(TextKey::ProxySearchHint),
                    search_w,
                    palette,
                );

                // Sort selector pills
                for (order, key) in [
                    (ProxySortOrder::Original, TextKey::SortOriginal),
                    (ProxySortOrder::ByDelay, TextKey::SortByDelay),
                    (ProxySortOrder::ByName, TextKey::SortByName),
                ] {
                    let selected = self.sort_order == order;
                    let fill = if selected {
                        tint_fill(palette.accent, 0.22)
                    } else {
                        palette.bg_card
                    };
                    let fg = if selected {
                        palette.accent
                    } else {
                        palette.text_secondary
                    };
                    let btn = egui::Button::new(RichText::new(i18n.tr(key)).size(12.0).color(fg))
                        .fill(fill)
                        .stroke(Stroke::new(
                            1.0_f32,
                            if selected {
                                palette.accent
                            } else {
                                palette.border
                            },
                        ))
                        .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() {
                        self.sort_order = order;
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut hide_offline = snap.app_config.hide_unavailable_proxies;
                    if toggle_switch(ui, &mut hide_offline, palette).changed() {
                        let mut next_cfg = snap.app_config.clone();
                        next_cfg.hide_unavailable_proxies = hide_offline;
                        let _ = cmd_tx.send(prefs_command_from_config(&next_cfg));
                    }
                    ui.label(
                        RichText::new(i18n.tr(TextKey::HideUnavailable))
                            .size(12.5)
                            .color(palette.text_secondary),
                    );
                });
            });
        });

        ui.add_space(8.0);

        // Filter visible policy groups by outbound mode
        let visible_groups: Vec<&ProxyGroupView> = snap
            .groups
            .iter()
            .filter(|g| is_group_visible_for_mode(g, snap.mihomo_config.mode))
            .collect();

        if visible_groups.is_empty() {
            palette.card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(32.0);
                    ui.label(
                        RichText::new(i18n.tr(TextKey::NoProxyGroups))
                            .size(14.0)
                            .color(palette.text_secondary),
                    );
                    ui.add_space(32.0);
                });
            });
            return;
        }

        // Validate active group tab
        if let Some(ref tab) = self.active_group_tab {
            if !visible_groups.iter().any(|g| &g.name == tab) {
                self.active_group_tab = None;
            }
        }

        // Multi-line flow capsule grid for policy groups (replaces overflowing single-line horizontal scroll)
        self.render_group_selector_card(ui, &visible_groups, palette, i18n);

        ui.add_space(8.0);

        // Groups & adaptive multi-column node grid
        ScrollArea::vertical()
            .id_salt("cp_proxies_main_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for group in &visible_groups {
                    if let Some(ref only_group) = self.active_group_tab {
                        if &group.name != only_group {
                            continue;
                        }
                    }
                    self.render_group_card(ui, group, snap, palette, i18n, cmd_tx);
                    ui.add_space(10.0);
                }
            });
    }

    fn render_group_selector_card(
        &mut self,
        ui: &mut Ui,
        visible_groups: &[&ProxyGroupView],
        palette: &ThemePalette,
        i18n: I18n,
    ) {
        let total = visible_groups.len();
        let has_many = total > 10;

        palette.toolbar_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            // When > 10 groups, render a sleek quick-filter & jump header above the wrapped capsules
            if has_many {
                ui.horizontal(|ui| {
                    let all_active = self.active_group_tab.is_none();
                    let all_label = if i18n.is_zh() {
                        format!("全部策略组 ({total})")
                    } else {
                        format!("All Groups ({total})")
                    };
                    if render_group_tab_pill(ui, &all_label, None, all_active, palette).clicked() {
                        self.active_group_tab = None;
                    }

                    let expand_lbl = if self.groups_expanded {
                        if i18n.is_zh() {
                            "收起策略组 ▴".to_string()
                        } else {
                            "Collapse ▴".to_string()
                        }
                    } else if i18n.is_zh() {
                        format!("展开全部 {total} 个组 ▾")
                    } else {
                        format!("Expand All {total} Groups ▾")
                    };
                    if tinted_button(ui, &expand_lbl, palette.accent_cyan, palette).clicked() {
                        self.groups_expanded = !self.groups_expanded;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let jump_preview =
                            self.active_group_tab.as_deref().unwrap_or(if i18n.is_zh() {
                                "快速跳转..."
                            } else {
                                "Quick Jump..."
                            });
                        ComboBox::from_id_salt("cp_proxy_group_quick_jump")
                            .width(145.0)
                            .selected_text(jump_preview)
                            .show_ui(ui, |ui| {
                                let all_txt = if i18n.is_zh() {
                                    "全部策略组"
                                } else {
                                    "All Groups"
                                };
                                if ui
                                    .selectable_label(self.active_group_tab.is_none(), all_txt)
                                    .clicked()
                                {
                                    self.active_group_tab = None;
                                }
                                for g in visible_groups {
                                    let is_sel =
                                        self.active_group_tab.as_deref() == Some(g.name.as_str());
                                    let entry_txt = if g.now.is_empty() {
                                        g.name.clone()
                                    } else {
                                        format!("{}  · {}", g.name, truncate_chars(&g.now, 14))
                                    };
                                    if ui.selectable_label(is_sel, entry_txt).clicked() {
                                        self.active_group_tab = Some(g.name.clone());
                                    }
                                }
                            });

                        search_input_capsule(
                            ui,
                            &mut self.group_filter_query,
                            if i18n.is_zh() {
                                "过滤策略组..."
                            } else {
                                "Filter groups..."
                            },
                            155.0,
                            palette,
                        );
                    });
                });
                ui.add_space(6.0);
            }

            // Multi-line flow capsule grid (`horizontal_wrapped`) — zero horizontal overflow!
            let gq = self.group_filter_query.trim();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

                if !has_many {
                    let all_active = self.active_group_tab.is_none();
                    let all_label = if i18n.is_zh() {
                        format!("全部策略组 ({total})")
                    } else {
                        format!("All Groups ({total})")
                    };
                    if render_group_tab_pill(ui, &all_label, None, all_active, palette).clicked() {
                        self.active_group_tab = None;
                    }
                }

                let show_all = !has_many || self.groups_expanded || !gq.is_empty();
                let mut active_shown_in_head = false;

                for (idx, g) in visible_groups.iter().enumerate() {
                    if !gq.is_empty() && !fuzzy_matches(gq, &g.name) {
                        continue;
                    }
                    let is_sel = self.active_group_tab.as_deref() == Some(g.name.as_str());
                    if !show_all && idx >= 9 {
                        if is_sel && !active_shown_in_head {
                            // Always keep currently selected group visible even when collapsed
                        } else {
                            continue;
                        }
                    }
                    if is_sel {
                        active_shown_in_head = true;
                    }

                    let tip = if i18n.is_zh() {
                        format!(
                            "当前节点: {} | 类型: {} ({} 节点)",
                            if g.now.is_empty() { "-" } else { &g.now },
                            g.group_type,
                            g.all.len()
                        )
                    } else {
                        format!(
                            "Current: {} | Type: {} ({} nodes)",
                            if g.now.is_empty() { "-" } else { &g.now },
                            g.group_type,
                            g.all.len()
                        )
                    };

                    if render_group_tab_pill(ui, &g.name, Some(&tip), is_sel, palette).clicked() {
                        self.active_group_tab = Some(g.name.clone());
                    }
                }

                if has_many && !self.groups_expanded && gq.is_empty() {
                    let hidden_cnt = total.saturating_sub(9);
                    let more_lbl = if i18n.is_zh() {
                        format!("+{hidden_cnt} 更多 ▾")
                    } else {
                        format!("+{hidden_cnt} more ▾")
                    };
                    if tinted_button(ui, &more_lbl, palette.accent, palette).clicked() {
                        self.groups_expanded = true;
                    }
                }
            });
        });
    }

    fn render_group_card(
        &mut self,
        ui: &mut Ui,
        group: &ProxyGroupView,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let is_collapsed = self.collapsed_groups.contains(&group.name);
        let query = self.search_query.trim();
        let hide_offline = snap.app_config.hide_unavailable_proxies;

        let mut filtered_nodes: Vec<(&ProxyNodeView, i32)> = group
            .all
            .iter()
            .filter(|n| !hide_offline || n.alive || n.name == group.now)
            .filter_map(|n| fuzzy_score(query, &n.name).map(|sc| (n, sc)))
            .collect();

        // When searching across all groups, skip groups with zero matching nodes
        if !query.is_empty() && filtered_nodes.is_empty() && self.active_group_tab.is_none() {
            return;
        }

        if !query.is_empty() {
            filtered_nodes.sort_by_key(|a| std::cmp::Reverse(a.1));
        } else {
            match self.sort_order {
                ProxySortOrder::Original => {}
                ProxySortOrder::ByDelay => {
                    filtered_nodes.sort_by_key(|(n, _)| match (n.alive, n.delay_ms) {
                        (true, Some(ms)) if ms > 0 => ms,
                        (true, _) => u32::MAX - 1,
                        (false, _) => u32::MAX,
                    });
                }
                ProxySortOrder::ByName => {
                    filtered_nodes.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
                }
            }
        }

        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Group card header
            ui.horizontal_wrapped(|ui| {
                let arrow = if is_collapsed { "▸" } else { "▾" };
                let title_btn = egui::Button::new(
                    RichText::new(format!("{arrow}  {}", group.name))
                        .size(15.0)
                        .strong()
                        .color(palette.text_primary),
                )
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE);
                if ui.add(title_btn).clicked() {
                    if is_collapsed {
                        self.collapsed_groups.remove(&group.name);
                    } else {
                        self.collapsed_groups.insert(group.name.clone());
                    }
                }

                pill_badge(
                    ui,
                    &group.group_type,
                    palette.accent_cyan,
                    tint_fill(palette.accent_cyan, 0.14),
                );

                if !group.now.is_empty() {
                    pill_badge(
                        ui,
                        &format!("● {}", truncate_chars(&group.now, 24)),
                        palette.success,
                        tint_fill(palette.success, 0.14),
                    );
                }

                ui.label(
                    RichText::new(format!("{}/{}", filtered_nodes.len(), group.all.len()))
                        .size(11.5)
                        .monospace()
                        .color(palette.text_muted),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_select = is_manual_selectable_group(&group.group_type);
                    let can_unpin = is_unfixable_group(&group.group_type);
                    if can_unpin
                        && ui
                            .button(
                                RichText::new(i18n.tr(TextKey::UnfixSelection))
                                    .size(11.5)
                                    .color(palette.text_secondary),
                            )
                            .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::UnfixProxy {
                            group: group.name.clone(),
                        });
                    }

                    if can_select
                        && tinted_button(
                            ui,
                            i18n.tr(TextKey::AutoSelectBest),
                            palette.accent,
                            palette,
                        )
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::AutoSelectBestInGroup {
                            group: group.name.clone(),
                        });
                    }

                    let bench_label = if group.testing {
                        i18n.tr(TextKey::TestingDelay)
                    } else {
                        i18n.tr(TextKey::TestGroupDelay)
                    };
                    if tinted_button(ui, bench_label, palette.success, palette).clicked()
                        && !group.testing
                    {
                        let _ = cmd_tx.send(CoreCommand::TestGroupDelay {
                            group: group.name.clone(),
                        });
                    }
                });
            });

            if is_collapsed {
                return;
            }

            ui.add_space(10.0);

            let avail_w = ui.available_width().max(200.0);
            let gap = 10.0;
            let cols = ((avail_w + gap) / 225.0).floor().clamp(1.0, 5.0) as usize;
            let card_w = ((avail_w - gap * (cols.saturating_sub(1) as f32)) / (cols as f32))
                .floor()
                .max(150.0);

            for (chunk_idx, chunk) in filtered_nodes.chunks(cols).enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (offset, (node, _)) in chunk.iter().enumerate() {
                        let node_idx = chunk_idx * cols + offset;
                        render_proxy_node_card(
                            ui, group, node, node_idx, card_w, palette, i18n, cmd_tx,
                        );
                    }
                });
                ui.add_space(6.0);
            }
        });
    }
}

fn render_group_tab_pill(
    ui: &mut Ui,
    name: &str,
    hover_tooltip: Option<&str>,
    selected: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let fill = if selected {
        tint_fill(palette.accent, if palette.is_dark { 0.24 } else { 0.14 })
    } else {
        palette.bg_card
    };
    let stroke = Stroke::new(
        1.0_f32,
        if selected {
            palette.accent
        } else {
            palette.border
        },
    );
    let label = if selected {
        format!("● {name}")
    } else {
        name.to_string()
    };
    let fg = if selected {
        palette.accent
    } else {
        palette.text_secondary
    };

    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(12.0).strong().color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(8)),
    );
    if let Some(tip) = hover_tooltip {
        resp.on_hover_text(tip)
    } else {
        resp
    }
}

#[allow(clippy::too_many_arguments)]
fn render_proxy_node_card(
    ui: &mut Ui,
    group: &ProxyGroupView,
    node: &ProxyNodeView,
    node_idx: usize,
    card_w: f32,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
) {
    let is_selected = group.now == node.name;
    let can_select = is_manual_selectable_group(&group.group_type);
    let card_h = 62.0;
    let (rect, _) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::hover());
    let resp = ui.interact(
        rect,
        ui.make_persistent_id(("node_card", &group.name, node_idx, &node.name)),
        Sense::click(),
    );

    let bg = if is_selected {
        palette.accent_soft_bg
    } else if can_select && resp.hovered() {
        palette.bg_card_hover
    } else {
        palette.bg_panel
    };
    let border_col = if is_selected {
        palette.accent
    } else if can_select && resp.hovered() {
        tint_fill(palette.accent, 0.55)
    } else {
        palette.border_subtle
    };

    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(10),
        bg,
        Stroke::new(if is_selected { 1.5_f32 } else { 1.0_f32 }, border_col),
        egui::StrokeKind::Inside,
    );

    if is_selected {
        let bar = egui::Rect::from_min_max(
            pos2(rect.left() + 3.0, rect.top() + 10.0),
            pos2(rect.left() + 6.5, rect.bottom() - 10.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), palette.accent);
    }

    // Single-node quick speedtest sub-rect in top-right corner
    let test_btn_rect = egui::Rect::from_min_size(
        pos2(rect.right() - 26.0, rect.top() + 6.0),
        vec2(20.0, 20.0),
    );
    let test_resp = ui
        .interact(
            test_btn_rect,
            ui.make_persistent_id(("node_ping", &group.name, node_idx, &node.name)),
            Sense::click(),
        )
        .on_hover_text(i18n.tr(TextKey::TestNodeDelay));

    if test_resp.hovered() {
        ui.painter().rect_filled(
            test_btn_rect,
            CornerRadius::same(5),
            tint_fill(palette.accent, 0.22),
        );
    }
    ui.painter().text(
        test_btn_rect.center(),
        egui::Align2::CENTER_CENTER,
        "⚡",
        egui::FontId::proportional(11.5),
        if test_resp.hovered() {
            palette.accent
        } else {
            palette.text_muted
        },
    );

    // Top row: Node Name
    let max_chars = ((card_w - 44.0) / 8.0).floor().max(8.0) as usize;
    let display_name = truncate_chars(&node.name, max_chars);
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.top() + 16.0),
        egui::Align2::LEFT_CENTER,
        display_name,
        egui::FontId::proportional(13.0),
        if node.alive {
            palette.text_primary
        } else {
            palette.text_muted
        },
    );

    // Bottom row: Protocol + UDP + Smart Weight on left, Delay Badge on right
    let mut tag_text = node.proxy_type.to_uppercase();
    if node.udp {
        tag_text.push_str(" · UDP");
    }
    if let Some(w) = node.smart_weight {
        if w <= 1.0 {
            tag_text.push_str(&format!(" · W:{:.0}%", w * 100.0));
        } else {
            tag_text.push_str(&format!(" · W:{w:.1}"));
        }
    }
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.bottom() - 14.0),
        egui::Align2::LEFT_CENTER,
        truncate_chars(&tag_text, max_chars + 4),
        egui::FontId::monospace(10.5),
        palette.text_secondary,
    );

    let (delay_fg, delay_bg) = palette.delay_badge_colors(node.alive, node.delay_ms);
    let delay_str = match (node.alive, node.delay_ms) {
        (false, _) => i18n.tr(TextKey::TimeoutOrOffline).to_string(),
        (true, Some(ms)) if ms > 0 => format!("{ms} ms"),
        _ => "--".to_string(),
    };

    let badge_w = (delay_str.chars().count() as f32 * 6.8 + 12.0).clamp(38.0, 68.0);
    let badge_rect = egui::Rect::from_min_size(
        pos2(rect.right() - badge_w - 8.0, rect.bottom() - 24.0),
        vec2(badge_w, 18.0),
    );
    ui.painter()
        .rect_filled(badge_rect, CornerRadius::same(5), delay_bg);
    ui.painter().text(
        badge_rect.center(),
        egui::Align2::CENTER_CENTER,
        &delay_str,
        egui::FontId::monospace(10.5),
        delay_fg,
    );

    if test_resp.clicked() {
        let _ = cmd_tx.send(CoreCommand::TestSingleProxyDelay {
            group: group.name.clone(),
            proxy: node.name.clone(),
        });
    } else if can_select && resp.clicked() {
        let _ = cmd_tx.send(CoreCommand::SelectProxy {
            group: group.name.clone(),
            proxy: node.name.clone(),
        });
    }

    let hover_txt = match &node.provider_name {
        Some(prov) if !prov.is_empty() => {
            format!(
                "{}\n{} · {} ({prov})",
                node.name, group.name, node.proxy_type
            )
        }
        _ => format!("{}\n{} · {}", node.name, group.name, node.proxy_type),
    };
    resp.clone().on_hover_text(hover_txt);

    resp.context_menu(|ui| {
        if ui.button(i18n.tr(TextKey::TestNodeDelay)).clicked() {
            let _ = cmd_tx.send(CoreCommand::TestSingleProxyDelay {
                group: group.name.clone(),
                proxy: node.name.clone(),
            });
            ui.close_menu();
        }
        if ui.button(i18n.tr(TextKey::CopyText)).clicked() {
            ui.ctx().copy_text(node.name.clone());
            ui.close_menu();
        }
    });
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
