use crate::fuzzy::{fuzzy_matches, fuzzy_score};
use crate::i18n::{I18n, TextKey};
use crate::icons::{
    compact_ghost_button, compact_secondary_button, icon_ghost_button, icon_secondary_button,
    neutral_tag, paint_icon, VectorIcon,
};
use crate::macaron_art::{paint_cloud_network_spot, smooth_step_01};
use crate::primitives::{
    macaron_pill_badge, segmented_control, split_row, vector_search_capsule, wavy_divider,
};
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
    pos2, vec2, Align, Color32, ComboBox, CornerRadius, CursorIcon, FontId, Label, Layout, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, WidgetText,
};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

const DELAY_HIGHLIGHT_SECS: f64 = 0.28;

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
    pub expanded_groups: HashSet<String>,
    pub collapse_initialized: bool,
    pub last_structure_epoch: u64,
    pub last_outbound_mode: Option<OutboundMode>,
    delay_tracking_initialized: bool,
    last_delay_seq: u64,
    last_seen_delays: HashMap<(String, String), Option<u32>>,
    highlight_until: HashMap<(String, String), f64>,
}

impl ProxiesViewState {
    fn reconcile_group_collapse(&mut self, visible_group_names: &[String], snap: &UiSnapshot) {
        if !visible_group_names.is_empty()
            && (!self.collapse_initialized
                || self.last_structure_epoch != snap.groups_structure_epoch
                || self.last_outbound_mode != Some(snap.mihomo_config.mode))
        {
            self.expanded_groups.clear();
            self.expanded_groups.insert(visible_group_names[0].clone());
            self.collapse_initialized = true;
            self.last_structure_epoch = snap.groups_structure_epoch;
            self.last_outbound_mode = Some(snap.mihomo_config.mode);
            self.seed_delay_baseline(snap);
        }
    }

    fn seed_delay_baseline(&mut self, snap: &UiSnapshot) {
        self.last_seen_delays.clear();
        self.highlight_until.clear();
        for g in snap.groups.iter() {
            for n in &g.all {
                self.last_seen_delays
                    .insert((g.name.clone(), n.name.clone()), n.delay_ms);
            }
        }
        self.last_delay_seq = snap.delay_update_seq;
        self.delay_tracking_initialized = true;
    }

    fn sync_delay_highlights(&mut self, snap: &UiSnapshot, now: f64) {
        if snap.app_config.disable_animations {
            if !self.highlight_until.is_empty() {
                self.highlight_until.clear();
            }
            if !self.delay_tracking_initialized || snap.delay_update_seq != self.last_delay_seq {
                self.seed_delay_baseline(snap);
            }
            return;
        }

        if !self.delay_tracking_initialized {
            self.seed_delay_baseline(snap);
            return;
        }

        if snap.delay_update_seq != self.last_delay_seq {
            self.last_delay_seq = snap.delay_update_seq;
            for g in snap.groups.iter() {
                for n in &g.all {
                    let key = (g.name.clone(), n.name.clone());
                    let changed = match self.last_seen_delays.entry(key.clone()) {
                        std::collections::hash_map::Entry::Occupied(mut entry) => {
                            if *entry.get() != n.delay_ms {
                                entry.insert(n.delay_ms);
                                true
                            } else {
                                false
                            }
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(n.delay_ms);
                            n.delay_ms.is_some()
                        }
                    };
                    if changed {
                        self.highlight_until.insert(key, now + DELAY_HIGHLIGHT_SECS);
                    }
                }
            }
        }

        if !self.highlight_until.is_empty() {
            self.highlight_until.retain(|_, end| *end > now);
        }
    }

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

        let visible_group_names: Vec<String> =
            visible_groups.iter().map(|g| g.name.clone()).collect();
        self.reconcile_group_collapse(&visible_group_names, snap);

        if visible_groups.is_empty() {
            palette.card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    let (art_rect, _) = ui.allocate_exact_size(vec2(220.0, 110.0), Sense::hover());
                    paint_cloud_network_spot(ui.painter(), art_rect, palette);
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(i18n.tr(TextKey::NoProxyGroups))
                            .size(FONT_BODY)
                            .color(palette.text_secondary),
                    );
                    ui.add_space(24.0);
                });
            });
            return;
        }

        let now = ui.input(|i| i.time);
        self.sync_delay_highlights(snap, now);

        // Validate active group tab
        if let Some(ref tab) = self.active_group_tab {
            if !visible_groups.iter().any(|g| &g.name == tab) {
                self.active_group_tab = None;
            }
        }

        // Policy group quick-select navigation bar (pure left_to_right split_row + flow capsules)
        self.render_group_quick_nav(ui, &visible_groups, palette, i18n);

        ui.add_space(10.0);

        let mut any_active_highlight = false;

        // Groups & adaptive 54px 2-row node grid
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
                    self.render_group_card(
                        ui,
                        group,
                        snap,
                        palette,
                        i18n,
                        cmd_tx,
                        now,
                        &mut any_active_highlight,
                    );
                    ui.add_space(10.0);
                }
            });

        if any_active_highlight && !snap.app_config.disable_animations {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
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
        let all_cards_expanded = visible_groups
            .iter()
            .all(|g| self.expanded_groups.contains(&g.name));
        let any_cards_expanded = visible_groups
            .iter()
            .any(|g| self.expanded_groups.contains(&g.name));

        let filter_w = 156.0;
        let combo_w = 152.0;
        let right_w = filter_w + 8.0 + combo_w + 2.0;
        let stack_below_w = if has_many { 690.0 } else { 600.0 };

        split_row(
            ui,
            "cp_proxies_group_nav_header",
            CONTROL_HEIGHT,
            right_w,
            stack_below_w,
            |ui, _left_w| {
                ui.spacing_mut().item_spacing.x = 6.0;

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

                let expand_lbl = if i18n.is_zh() {
                    "全部展开"
                } else {
                    "Expand All"
                };
                ui.add_enabled_ui(!all_cards_expanded, |ui| {
                    if compact_secondary_button(
                        ui,
                        Some(VectorIcon::ChevronDown),
                        expand_lbl,
                        palette,
                    )
                    .clicked()
                    {
                        for g in visible_groups {
                            self.expanded_groups.insert(g.name.clone());
                        }
                    }
                });

                let collapse_lbl = if i18n.is_zh() {
                    "全部折叠"
                } else {
                    "Collapse All"
                };
                ui.add_enabled_ui(any_cards_expanded, |ui| {
                    if compact_ghost_button(ui, Some(VectorIcon::ChevronUp), collapse_lbl, palette)
                        .clicked()
                    {
                        self.expanded_groups.clear();
                    }
                });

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

    #[allow(clippy::too_many_arguments)]
    fn render_group_card(
        &mut self,
        ui: &mut Ui,
        group: &ProxyGroupView,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
        now: f64,
        any_active_highlight: &mut bool,
    ) {
        let query = self.search_query.trim();
        let force_expanded = self.active_group_tab.is_some() || !query.is_empty();
        let is_expanded_initial = force_expanded || self.expanded_groups.contains(&group.name);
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

                    let chevron = if is_expanded_initial {
                        VectorIcon::ChevronDown
                    } else {
                        VectorIcon::ChevronRight
                    };
                    if render_group_collapse_trigger(ui, chevron, &group.name, palette).clicked() {
                        toggle_collapse = true;
                    }

                    neutral_tag(ui, None, &group.group_type, palette);

                    if group.testing && group.total_test_count > 0 {
                        let progress_txt = format!(
                            "{} {}/{}",
                            if i18n.is_zh() { "测速" } else { "Testing" },
                            group.tested_count,
                            group.total_test_count
                        );
                        macaron_pill_badge(ui, &progress_txt, palette.sky);
                    }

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

            if toggle_collapse && !force_expanded {
                if self.expanded_groups.contains(&group.name) {
                    self.expanded_groups.remove(&group.name);
                } else {
                    self.expanded_groups.insert(group.name.clone());
                }
            }

            let is_expanded = force_expanded || self.expanded_groups.contains(&group.name);
            if !is_expanded {
                return;
            }

            ui.add_space(4.0);
            wavy_divider(ui, palette);
            ui.add_space(6.0);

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
                        let highlight_t = if self.highlight_until.is_empty() {
                            0.0_f32
                        } else {
                            let key = (group.name.clone(), node.name.clone());
                            match self.highlight_until.get(&key) {
                                Some(&end) if end > now => {
                                    *any_active_highlight = true;
                                    smooth_step_01(((end - now) / DELAY_HIGHLIGHT_SECS) as f32)
                                }
                                _ => 0.0_f32,
                            }
                        };
                        render_proxy_node_card(
                            ui,
                            group,
                            node,
                            node_idx,
                            card_w,
                            highlight_t,
                            palette,
                            i18n,
                            cmd_tx,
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
                palette.bg_card_selected,
                Stroke::new(1.0_f32, palette.mint.border),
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
            CornerRadius::same(10),
            fill,
            stroke,
            StrokeKind::Inside,
        );

        let mut cursor_x = rect.left() + pad_x;
        if selected {
            ui.painter().circle_filled(
                pos2(cursor_x + 2.5, rect.center().y),
                2.5,
                palette.mint.ink,
            );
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
    highlight_t: f32,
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

    // Compute Macaron latency pill styling (`delay_badge_colors` + tier hairline)
    let tier = classify_delay(node.alive, node.delay_ms);
    let (delay_fg, delay_bg) = palette.delay_badge_colors(node.alive, node.delay_ms);
    let delay_border = match tier {
        LatencyTier::Fast => palette.mint.border,
        LatencyTier::Medium => palette.peach.border,
        LatencyTier::Slow => palette.sakura.border,
        LatencyTier::Unavailable => {
            if node.alive {
                palette.border_subtle
            } else {
                palette.sakura.border
            }
        }
    };
    let delay_str = match (node.alive, node.delay_ms) {
        (false, _) => i18n.tr(TextKey::TimeoutOrOffline).to_string(),
        (true, Some(ms)) if ms > 0 => format!("{ms} ms"),
        _ => "--".to_string(),
    };
    let delay_rt = if matches!(
        tier,
        LatencyTier::Fast | LatencyTier::Medium | LatencyTier::Slow
    ) || !node.alive
    {
        RichText::new(&delay_str)
            .size(FONT_MICRO)
            .monospace()
            .strong()
            .color(delay_fg)
    } else {
        RichText::new(&delay_str)
            .size(FONT_MICRO)
            .monospace()
            .color(delay_fg)
    };
    let delay_galley = WidgetText::from(delay_rt).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Monospace,
    );

    let row1_y = rect.top() + 18.0;
    let row2_y = rect.top() + 38.0;

    let hit_w = (delay_galley.size().x + 12.0).ceil().max(32.0);
    let delay_hit_rect = Rect::from_min_size(
        pos2(rect.right() - hit_w - 8.0, row1_y - 9.0),
        vec2(hit_w, 18.0),
    );
    let delay_resp = ui
        .interact(
            delay_hit_rect,
            ui.make_persistent_id(("node_ping", &group.name, node_idx, &node.name)),
            Sense::click(),
        )
        .on_hover_text(i18n.tr(TextKey::TestNodeDelay));

    if delay_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let is_card_hovered = (resp.hovered() || delay_resp.hovered()) && !is_selected;
    let (mut bg, mut border_col) = if is_selected {
        (palette.bg_card_selected, palette.mint.border)
    } else if is_card_hovered {
        (palette.bg_card_hover, palette.border_strong)
    } else {
        (palette.bg_panel, palette.border_subtle)
    };
    let mut stroke_w = 1.0_f32;
    if highlight_t > 0.0 {
        let hl_triad = if tier == LatencyTier::Fast {
            palette.mint
        } else {
            palette.sky
        };
        bg = lerp_color32(bg, hl_triad.wash, highlight_t * 0.42);
        border_col = lerp_color32(border_col, hl_triad.ink, highlight_t * 0.78);
        stroke_w = 1.0 + 0.65 * highlight_t;
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        painter.rect(
            rect,
            CornerRadius::same(10),
            bg,
            Stroke::new(stroke_w, border_col),
            StrokeKind::Inside,
        );

        // Selected state: inset 3.0px vertical rounded Mint indicator bar on the left
        if is_selected {
            let bar = Rect::from_min_max(
                pos2(rect.left() + 3.0, rect.top() + 10.0),
                pos2(rect.left() + 6.0, rect.bottom() - 10.0),
            );
            painter.rect_filled(bar, CornerRadius::same(2), palette.mint.ink);
        }

        // Row 1 Right: Macaron latency pill with crisp hover feedback
        let pill_stroke = if delay_resp.hovered() {
            Stroke::new(1.1_f32, delay_fg)
        } else {
            Stroke::new(1.0_f32, delay_border)
        };
        painter.rect(
            delay_hit_rect,
            CornerRadius::same(9),
            delay_bg,
            pill_stroke,
            StrokeKind::Inside,
        );
        let delay_pos = pos2(
            delay_hit_rect.center().x - delay_galley.size().x * 0.5,
            delay_hit_rect.center().y - delay_galley.size().y * 0.5,
        );
        painter.galley(delay_pos, delay_galley, delay_fg);

        // Row 1 Left: Truncated node name using exact font metrics (zero overlap with latency pill)
        let left_x = rect.left() + 12.0;
        let max_name_w = (delay_hit_rect.left() - 6.0 - left_x).max(24.0);
        let name_fg = if is_selected || node.alive {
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

fn lerp_color32(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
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
                tested_count: 0,
                total_test_count: 0,
            });
        }

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::twilight_cocoa_dark();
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

    fn make_sample_group(name: &str, hidden: bool, delay_ms: Option<u32>) -> ProxyGroupView {
        ProxyGroupView {
            name: name.to_string(),
            group_type: "Selector".to_string(),
            now: format!("{name}-NodeA"),
            all: vec![ProxyNodeView {
                name: format!("{name}-NodeA"),
                proxy_type: "vless".to_string(),
                alive: true,
                delay_ms,
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        }
    }

    #[test]
    fn default_collapsed_expands_only_first_visible_group_and_resets_only_on_structure_or_mode_change(
    ) {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::studio_cream_light();
        let mut state = ProxiesViewState::default();
        let ctx = egui::Context::default();

        let render_once = |state: &mut ProxiesViewState, snap: &UiSnapshot, time: f64| {
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 720.0))),
                time: Some(time),
                ..Default::default()
            };
            ctx.run(raw_input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    state.show(ui, snap, &palette, I18n::new(AppLanguage::ZhCn), &tx);
                });
            })
        };

        // 1. Empty startup snapshot must NOT mark collapse_initialized = true.
        let mut snap = UiSnapshot::default();
        let _ = render_once(&mut state, &snap, 1.0);
        assert!(!state.collapse_initialized);
        assert!(state.expanded_groups.is_empty());

        // 2. Groups arrive (with a leading hidden group that must be skipped).
        *Arc::make_mut(&mut snap.groups) = vec![
            make_sample_group("Hidden-Internal", true, Some(50)),
            make_sample_group("Proxy-First", false, Some(48)),
            make_sample_group("Streaming-Second", false, Some(92)),
            make_sample_group("AI-Third", false, None),
        ];
        snap.groups_structure_epoch = 1;
        let _ = render_once(&mut state, &snap, 1.1);

        assert!(state.collapse_initialized);
        assert_eq!(state.last_structure_epoch, 1);
        assert_eq!(state.last_outbound_mode, Some(OutboundMode::Rule));
        assert!(state.expanded_groups.contains("Proxy-First"));
        assert!(!state.expanded_groups.contains("Streaming-Second"));
        assert!(!state.expanded_groups.contains("AI-Third"));
        assert!(!state.expanded_groups.contains("Hidden-Internal"));
        assert!(state.highlight_until.is_empty());

        // 3. User expands 2nd group manually; streaming delay update at same epoch must NOT reset collapse state.
        state.expanded_groups.insert("Streaming-Second".to_string());
        Arc::make_mut(&mut snap.groups)[1].testing = true;
        Arc::make_mut(&mut snap.groups)[1].tested_count = 1;
        Arc::make_mut(&mut snap.groups)[1].total_test_count = 4;
        Arc::make_mut(&mut snap.groups)[1].all[0].delay_ms = Some(33);
        snap.delay_update_seq = 1;
        let _ = render_once(&mut state, &snap, 2.0);

        assert!(state.expanded_groups.contains("Proxy-First"));
        assert!(state.expanded_groups.contains("Streaming-Second"));
        assert!(!state.expanded_groups.contains("AI-Third"));
        // Newly changed delay triggers bounded 280ms arrival highlight.
        assert!(state
            .highlight_until
            .contains_key(&("Proxy-First".to_string(), "Proxy-First-NodeA".to_string())));

        // Once 0.30s elapses, expired highlights are pruned back to empty (0 Hz idle).
        let _ = render_once(&mut state, &snap, 2.30);
        assert!(state.highlight_until.is_empty());

        // 4. Non-empty search query renders matching groups expanded without mutating saved expanded_groups.
        state.search_query = "AI-Third".to_string();
        let _ = render_once(&mut state, &snap, 2.40);
        assert!(!state.expanded_groups.contains("AI-Third"));
        state.search_query.clear();

        // 5. Structure epoch increment resets cleanly so ONLY the 1st visible group is expanded.
        snap.groups_structure_epoch = 2;
        let _ = render_once(&mut state, &snap, 2.50);
        assert_eq!(state.last_structure_epoch, 2);
        assert_eq!(state.expanded_groups.len(), 1);
        assert!(state.expanded_groups.contains("Proxy-First"));
        assert!(!state.expanded_groups.contains("Streaming-Second"));

        // 6. Outbound mode switch resets cleanly to 1st visible group of the new mode.
        Arc::make_mut(&mut snap.groups).insert(0, make_sample_group("GLOBAL", true, Some(40)));
        snap.mihomo_config.mode = OutboundMode::Global;
        let _ = render_once(&mut state, &snap, 2.60);
        assert_eq!(state.last_outbound_mode, Some(OutboundMode::Global));
        assert_eq!(state.expanded_groups.len(), 1);
        assert!(state.expanded_groups.contains("GLOBAL"));
    }
}
