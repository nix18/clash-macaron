use crate::fuzzy::{fuzzy_matches, fuzzy_score};
use crate::i18n::{I18n, TextKey};
use crate::icons::{
    compact_ghost_button, compact_secondary_button, icon_ghost_button, icon_secondary_button,
    neutral_tag, paint_icon, VectorIcon,
};
use crate::primitives::{segmented_control, split_row, vector_search_capsule};
use crate::theme::{
    classify_delay, LatencyTier, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_MICRO,
    FONT_TITLE,
};
use crate::views::{
    is_group_visible_for_mode, is_manual_selectable_group, is_unfixable_group,
    outbound_mode_segmented, prefs_command_from_config, toggle_switch,
};
use cp_types::{CoreCommand, OutboundMode, ProxyGroupView, ProxyNodeView, UiSnapshot};
use egui::{
    pos2, vec2, Align, ComboBox, CornerRadius, FontId, Label, Layout, Rect, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, WidgetText,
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
        // Flat 30.0px top control bar (zero outer toolbar_frame nesting, pure left_to_right)
        self.render_flat_top_bar(ui, snap, palette, i18n, cmd_tx);

        ui.add_space(10.0);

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
                            .size(FONT_BODY)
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

        // Policy group quick-select navigation bar (pure left_to_right split_row + flow capsules)
        self.render_group_quick_nav(ui, &visible_groups, palette, i18n);

        ui.add_space(10.0);

        // Groups & adaptive Zashboard 54px 2-row node grid
        ScrollArea::vertical()
            .id_salt("cp_proxies_main_scroll")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(2.0);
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

    fn render_flat_top_bar(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let mode_options = [
            (OutboundMode::Rule, i18n.mode_label(OutboundMode::Rule)),
            (OutboundMode::Global, i18n.mode_label(OutboundMode::Global)),
            (OutboundMode::Direct, i18n.mode_label(OutboundMode::Direct)),
        ];
        let sort_options = [
            (ProxySortOrder::Original, i18n.tr(TextKey::SortOriginal)),
            (ProxySortOrder::ByDelay, i18n.tr(TextKey::SortByDelay)),
            (ProxySortOrder::ByName, i18n.tr(TextKey::SortByName)),
        ];

        let mode_w = measure_segmented_width(ui, snap.mihomo_config.mode, &mode_options);
        let sort_w = measure_segmented_width(ui, self.sort_order, &sort_options);
        let hide_txt = i18n.tr(TextKey::HideUnavailable);
        let hide_lbl_w = measure_text_width(ui, hide_txt, FONT_CAPTION, false);
        let gap = 8.0;
        let hide_cluster_w = hide_lbl_w + gap + 36.0;
        let right_cluster_w = sort_w + gap + hide_cluster_w;
        let avail_w = ui.available_width();
        let single_row_min_w = mode_w + gap + 150.0 + gap + right_cluster_w + 4.0;

        if avail_w >= single_row_min_w {
            ui.allocate_ui_with_layout(
                vec2(avail_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = gap;

                    if let Some(next_mode) =
                        outbound_mode_segmented(ui, snap.mihomo_config.mode, palette, i18n)
                    {
                        let _ = cmd_tx.send(CoreCommand::SetOutboundMode(next_mode));
                    }

                    let rem_w = ui.available_width();
                    let search_w = (rem_w - right_cluster_w - gap - 2.0).max(116.0);
                    vector_search_capsule(
                        ui,
                        &mut self.search_query,
                        i18n.tr(TextKey::ProxySearchHint),
                        search_w,
                        palette,
                    );

                    if let Some(next_sort) =
                        segmented_control(ui, self.sort_order, &sort_options, palette)
                    {
                        self.sort_order = next_sort;
                    }

                    ui.label(
                        RichText::new(hide_txt)
                            .size(FONT_CAPTION)
                            .color(palette.text_secondary),
                    );
                    let mut hide_offline = snap.app_config.hide_unavailable_proxies;
                    if toggle_switch(ui, &mut hide_offline, palette).changed() {
                        let mut next_cfg = snap.app_config.clone();
                        next_cfg.hide_unavailable_proxies = hide_offline;
                        let _ = cmd_tx.send(prefs_command_from_config(&next_cfg));
                    }
                },
            );
        } else {
            // Narrow window: two clean pure left_to_right 30.0px rows
            ui.allocate_ui_with_layout(
                vec2(avail_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    if let Some(next_mode) =
                        outbound_mode_segmented(ui, snap.mihomo_config.mode, palette, i18n)
                    {
                        let _ = cmd_tx.send(CoreCommand::SetOutboundMode(next_mode));
                    }
                    let search_w = ui.available_width().max(116.0);
                    vector_search_capsule(
                        ui,
                        &mut self.search_query,
                        i18n.tr(TextKey::ProxySearchHint),
                        search_w,
                        palette,
                    );
                },
            );

            ui.allocate_ui_with_layout(
                vec2(avail_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    if let Some(next_sort) =
                        segmented_control(ui, self.sort_order, &sort_options, palette)
                    {
                        self.sort_order = next_sort;
                    }

                    let spacer = (ui.available_width() - hide_cluster_w - gap - 2.0).max(0.0);
                    if spacer > 0.0 {
                        ui.add_space(spacer);
                    }

                    ui.label(
                        RichText::new(hide_txt)
                            .size(FONT_CAPTION)
                            .color(palette.text_secondary),
                    );
                    let mut hide_offline = snap.app_config.hide_unavailable_proxies;
                    if toggle_switch(ui, &mut hide_offline, palette).changed() {
                        let mut next_cfg = snap.app_config.clone();
                        next_cfg.hide_unavailable_proxies = hide_offline;
                        let _ = cmd_tx.send(prefs_command_from_config(&next_cfg));
                    }
                },
            );
        }
    }

    fn render_group_quick_nav(
        &mut self,
        ui: &mut Ui,
        visible_groups: &[&ProxyGroupView],
        palette: &ThemePalette,
        i18n: I18n,
    ) {
        let total = visible_groups.len();
        let has_many = total > 10;
        let all_cards_collapsed = visible_groups
            .iter()
            .all(|g| self.collapsed_groups.contains(&g.name));

        let filter_w = 156.0;
        let combo_w = 152.0;
        let right_w = filter_w + 8.0 + combo_w + 2.0;

        split_row(
            ui,
            "cp_proxies_group_nav_header",
            CONTROL_HEIGHT,
            right_w,
            560.0,
            |ui, _left_w| {
                ui.spacing_mut().item_spacing.x = 8.0;

                if has_many {
                    let (pill_icon, pill_lbl) = if self.groups_expanded {
                        (
                            VectorIcon::ChevronUp,
                            if i18n.is_zh() {
                                "收起分组"
                            } else {
                                "Less Groups"
                            },
                        )
                    } else {
                        (
                            VectorIcon::ChevronDown,
                            if i18n.is_zh() {
                                "展开分组"
                            } else {
                                "All Groups"
                            },
                        )
                    };
                    if compact_secondary_button(ui, Some(pill_icon), pill_lbl, palette).clicked() {
                        self.groups_expanded = !self.groups_expanded;
                    }
                }

                let (fold_icon, fold_lbl) = if all_cards_collapsed {
                    (
                        VectorIcon::ChevronDown,
                        if i18n.is_zh() {
                            "展开全部"
                        } else {
                            "Expand All"
                        },
                    )
                } else {
                    (
                        VectorIcon::ChevronUp,
                        if i18n.is_zh() {
                            "折叠全部"
                        } else {
                            "Collapse All"
                        },
                    )
                };
                let fold_clicked = if has_many {
                    compact_ghost_button(ui, Some(fold_icon), fold_lbl, palette).clicked()
                } else {
                    compact_secondary_button(ui, Some(fold_icon), fold_lbl, palette).clicked()
                };
                if fold_clicked {
                    if all_cards_collapsed {
                        self.collapsed_groups.clear();
                    } else {
                        for g in visible_groups {
                            self.collapsed_groups.insert(g.name.clone());
                        }
                    }
                }

                let stats_txt = if i18n.is_zh() {
                    format!("{total} 个策略组")
                } else {
                    format!("{total} Groups")
                };
                neutral_tag(ui, Some(VectorIcon::Layers), &stats_txt, palette);
            },
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                vector_search_capsule(
                    ui,
                    &mut self.group_filter_query,
                    if i18n.is_zh() {
                        "过滤策略组..."
                    } else {
                        "Filter groups..."
                    },
                    filter_w,
                    palette,
                );

                let jump_preview = self.active_group_tab.as_deref().unwrap_or(if i18n.is_zh() {
                    "快速跳转..."
                } else {
                    "Quick Jump..."
                });
                // Rendered inside forward left_to_right split_row right zone — never overlaps leftward!
                ComboBox::from_id_salt("cp_proxy_group_quick_jump")
                    .width(combo_w)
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
                            let is_sel = self.active_group_tab.as_deref() == Some(g.name.as_str());
                            let entry_txt = if g.now.is_empty() {
                                g.name.clone()
                            } else {
                                format!("{} · {}", g.name, truncate_chars(&g.now, 16))
                            };
                            if ui.selectable_label(is_sel, entry_txt).clicked() {
                                self.active_group_tab = Some(g.name.clone());
                            }
                        }
                    });
            },
        );

        ui.add_space(6.0);

        // Flow capsule strip for policy groups
        let gq = self.group_filter_query.trim().to_string();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            let all_active = self.active_group_tab.is_none();
            let all_label = if i18n.is_zh() {
                format!("全部 ({total})")
            } else {
                format!("All ({total})")
            };
            if render_group_tab_pill(ui, &all_label, None, all_active, palette).clicked() {
                self.active_group_tab = None;
            }

            let show_all = !has_many || self.groups_expanded || !gq.is_empty();
            let mut active_shown_in_head = false;

            for (idx, g) in visible_groups.iter().enumerate() {
                if !gq.is_empty() && !fuzzy_matches(&gq, &g.name) {
                    continue;
                }
                let is_sel = self.active_group_tab.as_deref() == Some(g.name.as_str());
                if !show_all && idx >= 9 {
                    if is_sel && !active_shown_in_head {
                        // Always keep selected group visible even when pill strip is folded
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

            if has_many && gq.is_empty() {
                if !self.groups_expanded {
                    let hidden_cnt = total.saturating_sub(9);
                    let more_lbl = if i18n.is_zh() {
                        format!("+{hidden_cnt} 更多")
                    } else {
                        format!("+{hidden_cnt} more")
                    };
                    if compact_secondary_button(
                        ui,
                        Some(VectorIcon::ChevronDown),
                        &more_lbl,
                        palette,
                    )
                    .clicked()
                    {
                        self.groups_expanded = true;
                    }
                } else {
                    let less_lbl = if i18n.is_zh() { "收起" } else { "Less" };
                    if compact_ghost_button(ui, Some(VectorIcon::ChevronUp), less_lbl, palette)
                        .clicked()
                    {
                        self.groups_expanded = false;
                    }
                }
            }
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

            let can_select = is_manual_selectable_group(&group.group_type);
            let can_unpin = is_unfixable_group(&group.group_type);
            let bench_label = if group.testing {
                i18n.tr(TextKey::TestingDelay)
            } else {
                i18n.tr(TextKey::TestGroupDelay)
            };

            let btn_gap = 6.0;
            let mut right_w =
                measure_icon_btn_width(ui, true, bench_label, FONT_CAPTION, false, CONTROL_HEIGHT);
            if can_select {
                right_w += btn_gap
                    + measure_icon_btn_width(
                        ui,
                        false,
                        i18n.tr(TextKey::AutoSelectBest),
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    );
            }
            if can_unpin {
                right_w += btn_gap
                    + measure_icon_btn_width(
                        ui,
                        false,
                        i18n.tr(TextKey::UnfixSelection),
                        FONT_CAPTION,
                        false,
                        CONTROL_HEIGHT,
                    );
            }
            right_w += 2.0;

            let count_txt = format!("{}/{}", filtered_nodes.len(), group.all.len());
            let mut toggle_collapse = false;

            split_row(
                ui,
                ("cp_proxy_group_hdr", &group.name),
                CONTROL_HEIGHT,
                right_w,
                520.0,
                |ui, _left_w| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    let chevron = if is_collapsed {
                        VectorIcon::ChevronRight
                    } else {
                        VectorIcon::ChevronDown
                    };
                    if render_group_collapse_trigger(ui, chevron, &group.name, palette).clicked() {
                        toggle_collapse = true;
                    }

                    neutral_tag(ui, None, &group.group_type, palette);

                    let count_w = measure_mono_width(ui, &count_txt, FONT_MICRO) + 6.0;
                    if !group.now.is_empty() {
                        let rem_for_now = (ui.available_width() - count_w - 8.0).max(0.0);
                        if rem_for_now >= 36.0 {
                            let now_sub = format!("· {}", group.now);
                            ui.allocate_ui_with_layout(
                                vec2(rem_for_now, 20.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.add(
                                        Label::new(
                                            RichText::new(&now_sub)
                                                .size(FONT_CAPTION)
                                                .color(palette.text_secondary),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&group.now);
                                },
                            );
                        }
                    }

                    ui.label(
                        RichText::new(&count_txt)
                            .size(FONT_MICRO)
                            .monospace()
                            .color(palette.text_muted),
                    );
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = btn_gap;

                    ui.add_enabled_ui(!group.testing, |ui| {
                        if icon_secondary_button(ui, Some(VectorIcon::Zap), bench_label, palette)
                            .clicked()
                        {
                            let _ = cmd_tx.send(CoreCommand::TestGroupDelay {
                                group: group.name.clone(),
                            });
                        }
                    });

                    if can_select
                        && icon_ghost_button(ui, None, i18n.tr(TextKey::AutoSelectBest), palette)
                            .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::AutoSelectBestInGroup {
                            group: group.name.clone(),
                        });
                    }

                    if can_unpin
                        && icon_ghost_button(ui, None, i18n.tr(TextKey::UnfixSelection), palette)
                            .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::UnfixProxy {
                            group: group.name.clone(),
                        });
                    }
                },
            );

            if toggle_collapse {
                if is_collapsed {
                    self.collapsed_groups.remove(&group.name);
                } else {
                    self.collapsed_groups.insert(group.name.clone());
                }
            }

            if self.collapsed_groups.contains(&group.name) {
                return;
            }

            ui.add_space(10.0);

            let avail_w = ui.available_width().max(200.0);
            let gap = 10.0;
            let cols = ((avail_w + 10.0) / 210.0).floor().clamp(1.0, 5.0) as usize;
            let card_w = ((avail_w - gap * (cols.saturating_sub(1) as f32)) / (cols as f32))
                .floor()
                .max(140.0);

            let total_chunks = filtered_nodes.chunks(cols).len();
            let parent_spacing_y = ui.spacing().item_spacing.y;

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
                if chunk_idx + 1 < total_chunks {
                    ui.add_space((gap - parent_spacing_y).max(0.0));
                }
            }
        });
    }
}

fn render_group_collapse_trigger(
    ui: &mut Ui,
    chevron: VectorIcon,
    title: &str,
    palette: &ThemePalette,
) -> egui::Response {
    let galley = WidgetText::from(
        RichText::new(title)
            .size(FONT_TITLE)
            .strong()
            .color(palette.text_primary),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        (ui.available_width() * 0.55).max(90.0),
        TextStyle::Heading,
    );

    let icon_sz = 14.0;
    let gap = 5.0;
    let pad_x = 4.0;
    let w = (pad_x * 2.0 + icon_sz + gap + galley.size().x).ceil();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());

    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(5), palette.bg_card_hover);
        }
        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + pad_x, rect.center().y - icon_sz * 0.5),
            vec2(icon_sz, icon_sz),
        );
        paint_icon(
            ui.painter(),
            icon_rect,
            chevron,
            if resp.hovered() {
                palette.text_primary
            } else {
                palette.text_secondary
            },
        );
        let text_pos = pos2(
            icon_rect.right() + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, palette.text_primary);
    }

    resp
}

fn render_group_tab_pill(
    ui: &mut Ui,
    name: &str,
    hover_tooltip: Option<&str>,
    selected: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let rt = if selected {
        RichText::new(name).size(FONT_CAPTION).strong()
    } else {
        RichText::new(name).size(FONT_CAPTION)
    };
    let galley = WidgetText::from(rt).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );

    let dot_w = if selected { 5.0 + 5.5 } else { 0.0 };
    let pad_x = 10.0;
    let desired_w = (pad_x * 2.0 + dot_w + galley.size().x).ceil().max(40.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(desired_w, 26.0), Sense::click());

    if ui.is_rect_visible(rect) {
        let (fill, stroke, fg) = if selected {
            (
                palette.bg_active,
                Stroke::new(1.0_f32, palette.accent_border),
                palette.text_primary,
            )
        } else if resp.hovered() {
            (
                palette.bg_card_hover,
                Stroke::new(1.0_f32, palette.border_strong),
                palette.text_primary,
            )
        } else {
            (
                palette.bg_card,
                Stroke::new(1.0_f32, palette.border),
                palette.text_secondary,
            )
        };

        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            fill,
            stroke,
            StrokeKind::Inside,
        );

        let mut cursor_x = rect.left() + pad_x;
        if selected {
            ui.painter()
                .circle_filled(pos2(cursor_x + 2.5, rect.center().y), 2.5, palette.accent);
            cursor_x += dot_w;
        }
        let text_pos = pos2(cursor_x, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, fg);
    }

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
    const CARD_H: f32 = 54.0;
    let is_selected = group.now == node.name;
    let can_select = is_manual_selectable_group(&group.group_type);
    let (rect, _) = ui.allocate_exact_size(vec2(card_w, CARD_H), Sense::hover());

    let card_id = ui.make_persistent_id(("node_card", &group.name, node_idx, &node.name));
    let resp = ui.interact(rect, card_id, Sense::click());

    // Compute latency string & color (no colored pill background at rest)
    let delay_fg = match classify_delay(node.alive, node.delay_ms) {
        LatencyTier::Fast => palette.success,
        LatencyTier::Medium => palette.warning,
        LatencyTier::Slow => palette.danger,
        LatencyTier::Unavailable => {
            if node.alive {
                palette.text_muted
            } else {
                palette.danger
            }
        }
    };
    let delay_str = match (node.alive, node.delay_ms) {
        (false, _) => i18n.tr(TextKey::TimeoutOrOffline).to_string(),
        (true, Some(ms)) if ms > 0 => format!("{ms} ms"),
        _ => "--".to_string(),
    };
    let delay_galley = WidgetText::from(
        RichText::new(&delay_str)
            .size(FONT_MICRO)
            .monospace()
            .color(delay_fg),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Monospace,
    );

    let row1_y = rect.top() + 18.0;
    let row2_y = rect.top() + 37.5;

    let hit_w = (delay_galley.size().x + 10.0).ceil().max(30.0);
    let delay_hit_rect = Rect::from_min_size(
        pos2(rect.right() - hit_w - 6.0, row1_y - 10.0),
        vec2(hit_w, 20.0),
    );
    let delay_resp = ui
        .interact(
            delay_hit_rect,
            ui.make_persistent_id(("node_ping", &group.name, node_idx, &node.name)),
            Sense::click(),
        )
        .on_hover_text(i18n.tr(TextKey::TestNodeDelay));

    let is_card_hovered = (resp.hovered() || delay_resp.hovered()) && !is_selected;
    let (bg, border_col) = if is_selected {
        (palette.bg_active, palette.accent_border)
    } else if is_card_hovered {
        (palette.bg_card_hover, palette.border_strong)
    } else {
        (palette.bg_panel, palette.border_subtle)
    };

    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        painter.rect(
            rect,
            CornerRadius::same(8),
            bg,
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );

        // Selected state: inset 3.0px vertical rounded accent indicator bar on the left
        if is_selected {
            let bar = Rect::from_min_max(
                pos2(rect.left() + 3.0, rect.top() + 10.0),
                pos2(rect.left() + 6.0, rect.bottom() - 10.0),
            );
            painter.rect_filled(bar, CornerRadius::same(2), palette.accent);
        }

        // Row 1 Right: Latency hotspot subtle neutral micro-frame on hover + crisp monospace text
        if delay_resp.hovered() {
            painter.rect(
                delay_hit_rect,
                CornerRadius::same(4),
                palette.bg_control,
                Stroke::new(1.0_f32, palette.border_strong),
                StrokeKind::Inside,
            );
        }
        let delay_pos = pos2(
            delay_hit_rect.right() - 5.0 - delay_galley.size().x,
            row1_y - delay_galley.size().y * 0.5,
        );
        painter.galley(delay_pos, delay_galley, delay_fg);

        // Row 1 Left: Truncated node name using exact font metrics (zero overlap with latency)
        let left_x = rect.left() + 12.0;
        let max_name_w = (delay_hit_rect.left() - 6.0 - left_x).max(24.0);
        let name_fg = if node.alive {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let name_rt = if is_selected {
            RichText::new(&node.name)
                .size(FONT_BODY)
                .strong()
                .color(name_fg)
        } else {
            RichText::new(&node.name).size(FONT_BODY).color(name_fg)
        };
        let name_galley = WidgetText::from(name_rt).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_name_w,
            TextStyle::Body,
        );
        painter.galley(
            pos2(left_x, row1_y - name_galley.size().y * 0.5),
            name_galley,
            name_fg,
        );

        // Row 2 Left: Quiet protocol & capability micro-text (e.g. VLESS · UDP or TROJAN · 92%)
        let mut meta_text = node.proxy_type.to_uppercase();
        if node.udp {
            meta_text.push_str(" · UDP");
        }
        if let Some(w) = node.smart_weight {
            if w <= 1.0 {
                meta_text.push_str(&format!(" · {:.0}%", w * 100.0));
            } else {
                meta_text.push_str(&format!(" · {w:.1}"));
            }
        }
        let meta_galley = WidgetText::from(
            RichText::new(&meta_text)
                .size(FONT_MICRO)
                .monospace()
                .color(palette.text_muted),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            (card_w - 22.0).max(24.0),
            TextStyle::Monospace,
        );
        painter.galley(
            pos2(left_x, row2_y - meta_galley.size().y * 0.5),
            meta_galley,
            palette.text_muted,
        );
    }

    if delay_resp.clicked() {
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

fn measure_mono_width(ui: &Ui, text: &str, font_size: f32) -> f32 {
    ui.fonts(|f| {
        f.layout_no_wrap(
            text.to_string(),
            FontId::monospace(font_size),
            egui::Color32::WHITE,
        )
        .size()
        .x
        .ceil()
    })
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

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePalette;
    use cp_types::AppLanguage;
    use std::sync::Arc;

    #[test]
    fn proxies_source_contains_zero_emoji_or_rtl_layout() {
        let src = include_str!("proxies.rs");
        let code_body = src.split("#[cfg(test)]").next().unwrap_or(src);
        assert!(
            !code_body.contains("right_to_left"),
            "proxies.rs must not use Layout::right_to_left"
        );
        for forbidden in [
            '⚡', '🧩', '⏰', '👁', '📦', '🌍', '🔄', '🟢', '🔵', '🔴', '⚙', '▸', '▾', '▴', '✓',
            '⚠', '✕', '●', '□',
        ] {
            assert!(
                !code_body.contains(forbidden),
                "forbidden symbol {forbidden:?} found in proxies.rs"
            );
        }
    }

    #[test]
    fn headless_egui_renders_proxies_wide_and_narrow_without_panic() {
        let mut snap = UiSnapshot::default();
        let groups = Arc::make_mut(&mut snap.groups);
        for idx in 0..12 {
            groups.push(ProxyGroupView {
                name: format!("Group-{idx:02}"),
                group_type: if idx % 2 == 0 {
                    "Selector".to_string()
                } else {
                    "Smart".to_string()
                },
                now: "HK-IEPL-01".to_string(),
                all: vec![
                    ProxyNodeView {
                        name: "HK-IEPL-01".to_string(),
                        proxy_type: "vless".to_string(),
                        alive: true,
                        delay_ms: Some(42),
                        udp: true,
                        smart_weight: Some(0.92),
                        provider_name: None,
                    },
                    ProxyNodeView {
                        name: "US-Long-Node-Name-Premium-Transit-02".to_string(),
                        proxy_type: "trojan".to_string(),
                        alive: false,
                        delay_ms: None,
                        udp: false,
                        smart_weight: None,
                        provider_name: Some("Main".to_string()),
                    },
                ],
                hidden: false,
                testing: false,
            });
        }

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::obsidian_dark();
        let mut state = ProxiesViewState::default();
        let ctx = egui::Context::default();

        for width in [1040.0_f32, 480.0_f32] {
            let mut raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 720.0))),
                ..Default::default()
            };
            let _ = ctx.run(raw_input.take(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    state.show(ui, &snap, &palette, I18n::new(AppLanguage::ZhCn), &tx);
                });
            });
        }
    }
}
