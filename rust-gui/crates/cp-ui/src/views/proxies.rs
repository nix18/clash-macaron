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
    pos2, style::ScrollAnimation, vec2, Align, Color32, ComboBox, CornerRadius, CursorIcon, FontId,
    Label, Layout, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextStyle, TextWrapMode,
    Ui, WidgetText,
};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

const DELAY_HIGHLIGHT_SECS: f64 = 0.28;
const LOCATE_HIGHLIGHT_SECS: f64 = 0.90;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingLocate {
    group: String,
    node: String,
    defer_frame: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxySortOrder {
    #[default]
    Original,
    ByDelay,
    ByName,
}

fn delay_pair_key(group: &str, node: &str) -> u128 {
    // Two independent FNV-1a 64-bit hashes with domain separation avoid retaining 10k+ String keys.
    let mut h1 = 0xCBF2_9CE4_8422_2325_u64;
    let mut h2 = 0x8422_2325_CBF2_9CE4_u64;
    for b in group.as_bytes() {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01B3);
        h2 ^= u64::from(*b);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h1 ^= 0xFF;
    h1 = h1.wrapping_mul(0x0000_0100_0000_01B3);
    h2 ^= 0x00;
    h2 = h2.wrapping_mul(0x0000_0100_0000_01B3);
    for b in node.as_bytes() {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01B3);
        h2 ^= u64::from(*b);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01B3);
    }
    (u128::from(h1) << 64) | u128::from(h2)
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
    last_seen_delays: HashMap<u128, Option<u32>>,
    highlight_until: HashMap<u128, f64>,
    pending_locate: Option<PendingLocate>,
    locate_highlight: Option<(String, String, f64)>,
}

impl ProxiesViewState {
    pub fn clear_caches(&mut self) {
        self.last_seen_delays.clear();
        self.last_seen_delays.shrink_to_fit();
        self.highlight_until.clear();
        self.highlight_until.shrink_to_fit();
        self.delay_tracking_initialized = false;
        self.locate_highlight = None;
    }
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
            self.pending_locate = None;
            self.locate_highlight = None;
            if !snap.app_config.disable_animations {
                self.seed_delay_baseline(snap);
            }
        }
    }

    fn sync_locate_highlight(&mut self, snap: &UiSnapshot, now: f64) {
        if snap.app_config.disable_animations {
            self.locate_highlight = None;
            return;
        }
        if let Some((_, _, end)) = self.locate_highlight {
            if end <= now {
                self.locate_highlight = None;
            }
        }
    }

    fn seed_delay_baseline(&mut self, snap: &UiSnapshot) {
        self.last_seen_delays.clear();
        self.highlight_until.clear();
        for g in snap.groups.iter() {
            for n in &g.all {
                self.last_seen_delays
                    .insert(delay_pair_key(&g.name, &n.name), n.delay_ms);
            }
        }
        self.last_delay_seq = snap.delay_update_seq;
        self.delay_tracking_initialized = true;
    }

    fn sync_delay_highlights(&mut self, snap: &UiSnapshot, now: f64) {
        if snap.app_config.disable_animations {
            if !self.highlight_until.is_empty() {
                self.highlight_until.clear();
                self.highlight_until.shrink_to_fit();
            }
            if !self.last_seen_delays.is_empty() {
                self.last_seen_delays.clear();
                self.last_seen_delays.shrink_to_fit();
            }
            self.last_delay_seq = snap.delay_update_seq;
            self.delay_tracking_initialized = false;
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
                    let key = delay_pair_key(&g.name, &n.name);
                    let changed = match self.last_seen_delays.entry(key) {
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
            self.pending_locate = None;
            self.locate_highlight = None;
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
        self.sync_locate_highlight(snap, now);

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
            .animated(!snap.app_config.disable_animations)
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

        if let Some(pending) = self.pending_locate.as_mut() {
            if pending.defer_frame {
                pending.defer_frame = false;
                ui.ctx().request_repaint();
            } else {
                self.pending_locate = None;
            }
        }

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
        let has_search_query = !self.search_query.trim().is_empty();
        let force_expanded = self.active_group_tab.is_some() || has_search_query;
        let hide_offline = snap.app_config.hide_unavailable_proxies;

        let mut filtered_nodes: Vec<(&ProxyNodeView, i32)> = {
            let query = self.search_query.trim();
            group
                .all
                .iter()
                .filter(|n| !hide_offline || n.alive || n.name == group.now)
                .filter_map(|n| fuzzy_score(query, &n.name).map(|sc| (n, sc)))
                .collect()
        };

        if has_search_query && filtered_nodes.is_empty() && self.active_group_tab.is_none() {
            return;
        }

        if has_search_query {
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

        let has_locatable_node =
            !group.now.is_empty() && group.all.iter().any(|n| n.name == group.now);
        let selected_in_filtered =
            has_locatable_node && filtered_nodes.iter().any(|(n, _)| n.name == group.now);

        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let can_select = is_manual_selectable_group(&group.group_type);
            let can_unpin = is_unfixable_group(&group.group_type)
                && snap.app_config.core.supports_unfix_proxy();
            let bench_label = if group.testing {
                i18n.tr(TextKey::TestingDelay)
            } else {
                i18n.tr(TextKey::TestGroupDelay)
            };

            let btn_gap = 6.0;
            let locate_btn_w =
                measure_icon_btn_width(ui, true, "", FONT_CAPTION, false, CONTROL_HEIGHT);
            let mut right_w = locate_btn_w
                + btn_gap
                + measure_icon_btn_width(
                    ui,
                    true,
                    bench_label,
                    FONT_CAPTION,
                    false,
                    CONTROL_HEIGHT,
                );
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
            let progress_txt = (group.testing && group.total_test_count > 0).then(|| {
                format!(
                    "{} {}/{}",
                    if i18n.is_zh() { "测速" } else { "Testing" },
                    group.tested_count,
                    group.total_test_count
                )
            });
            let count_w = measure_mono_width(ui, &count_txt, FONT_MICRO) + 6.0;
            let type_tag_w = measure_mono_width(ui, &group.group_type, FONT_MICRO) + 16.0;
            let progress_w = progress_txt.as_deref().map_or(0.0, |txt| {
                crate::views::measure_macaron_pill_width(ui, txt) + 8.0
            });
            let reserved_w = type_tag_w + progress_w + count_w + 24.0;
            let min_left_w = (72.0 + reserved_w).max(250.0);
            let stack_below_w = (right_w + 10.0 + min_left_w).max(520.0);

            let mut toggle_collapse = false;
            let mut trigger_locate = false;
            let mut chevron_slot: Option<(Rect, bool)> = None;

            split_row(
                ui,
                ("cp_proxy_group_hdr", &group.name),
                CONTROL_HEIGHT,
                right_w,
                stack_below_w,
                |ui, left_w| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    let avail_for_trigger = (left_w - reserved_w).max(72.0);
                    let max_trigger_w = if group.now.is_empty() {
                        avail_for_trigger
                    } else {
                        avail_for_trigger.min((left_w * 0.55).max(72.0))
                    };
                    let (trigger_resp, slot) =
                        render_group_collapse_trigger(ui, &group.name, max_trigger_w, palette);
                    chevron_slot = slot;
                    if trigger_resp.clicked() {
                        toggle_collapse = true;
                    }

                    neutral_tag(ui, None, &group.group_type, palette);

                    if let Some(progress_txt) = &progress_txt {
                        macaron_pill_badge(ui, progress_txt, palette.sky);
                    }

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

                    ui.add_enabled_ui(has_locatable_node, |ui| {
                        let locate_resp =
                            icon_ghost_button(ui, Some(VectorIcon::Locate), "", palette);
                        let locate_resp = if has_locatable_node {
                            locate_resp.on_hover_text(format!(
                                "{}: {}",
                                i18n.tr(TextKey::LocateSelectedNode),
                                group.now
                            ))
                        } else {
                            locate_resp.on_disabled_hover_text(i18n.tr(TextKey::LocateSelectedNode))
                        };
                        if locate_resp.clicked() {
                            trigger_locate = true;
                        }
                    });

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

            if trigger_locate {
                self.expanded_groups.insert(group.name.clone());
                let defer_frame = has_search_query && !selected_in_filtered;
                if defer_frame {
                    self.search_query.clear();
                    ui.ctx().request_repaint();
                }
                self.pending_locate = Some(PendingLocate {
                    group: group.name.clone(),
                    node: group.now.clone(),
                    defer_frame,
                });
            }

            let is_expanded = force_expanded || self.expanded_groups.contains(&group.name);
            if let Some((icon_rect, hovered)) = chevron_slot {
                paint_icon(
                    ui.painter(),
                    icon_rect,
                    if is_expanded {
                        VectorIcon::ChevronDown
                    } else {
                        VectorIcon::ChevronRight
                    },
                    if hovered {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    },
                );
            }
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
            let scroll_anim = if snap.app_config.disable_animations {
                ScrollAnimation::none()
            } else {
                ui.style().scroll_animation
            };

            for (chunk_idx, chunk) in filtered_nodes.chunks(cols).enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (offset, (node, _)) in chunk.iter().enumerate() {
                        let node_idx = chunk_idx * cols + offset;
                        let highlight_t = if self.highlight_until.is_empty() {
                            0.0_f32
                        } else {
                            let key = delay_pair_key(&group.name, &node.name);
                            match self.highlight_until.get(&key) {
                                Some(&end) if end > now => {
                                    *any_active_highlight = true;
                                    smooth_step_01(((end - now) / DELAY_HIGHLIGHT_SECS) as f32)
                                }
                                _ => 0.0_f32,
                            }
                        };
                        let should_scroll = match self.pending_locate.as_ref() {
                            Some(pending)
                                if !pending.defer_frame
                                    && pending.group == group.name
                                    && pending.node == node.name =>
                            {
                                self.pending_locate = None;
                                if !snap.app_config.disable_animations {
                                    self.locate_highlight = Some((
                                        group.name.clone(),
                                        node.name.clone(),
                                        now + LOCATE_HIGHLIGHT_SECS,
                                    ));
                                }
                                true
                            }
                            _ => false,
                        };
                        let locate_t = match self.locate_highlight.as_ref() {
                            Some((hl_group, hl_node, end))
                                if hl_group == &group.name
                                    && hl_node == &node.name
                                    && *end > now =>
                            {
                                *any_active_highlight = true;
                                smooth_step_01(((*end - now) / LOCATE_HIGHLIGHT_SECS) as f32)
                            }
                            _ => 0.0_f32,
                        };
                        render_proxy_node_card(
                            ui,
                            group,
                            node,
                            node_idx,
                            card_w,
                            highlight_t,
                            locate_t,
                            should_scroll.then_some(scroll_anim),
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
    title: &str,
    max_trigger_w: f32,
    palette: &ThemePalette,
) -> (egui::Response, Option<(Rect, bool)>) {
    let icon_sz = 14.0;
    let gap = 5.0;
    let pad_x = 4.0;
    let max_text_w = (max_trigger_w - pad_x * 2.0 - icon_sz - gap).max(36.0);
    let make_rt = || {
        RichText::new(title)
            .size(FONT_TITLE)
            .strong()
            .color(palette.text_primary)
    };
    let full_galley = WidgetText::from(make_rt()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Heading,
    );
    let truncated = full_galley.size().x > max_text_w + 0.5;
    let galley = if truncated {
        WidgetText::from(make_rt()).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_text_w,
            TextStyle::Heading,
        )
    } else {
        full_galley
    };

    let w = (pad_x * 2.0 + icon_sz + gap + galley.size().x).ceil();
    let (rect, mut resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
    let mut chevron_slot = None;

    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(5), palette.bg_card_hover);
        }
        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + pad_x, rect.center().y - icon_sz * 0.5),
            vec2(icon_sz, icon_sz),
        );
        chevron_slot = Some((icon_rect, resp.hovered()));
        let text_pos = pos2(
            icon_rect.right() + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, palette.text_primary);
    }

    if truncated {
        resp = resp.on_hover_text(title);
    }

    (resp, chevron_slot)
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
    locate_t: f32,
    scroll_to_me: Option<ScrollAnimation>,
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
    if let Some(scroll_anim) = scroll_to_me {
        resp.scroll_to_me_animation(Some(Align::Center), scroll_anim);
    }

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
    if locate_t > 0.0 {
        bg = lerp_color32(bg, palette.accent_primary_soft, locate_t * 0.65);
        border_col = lerp_color32(border_col, palette.accent_primary, locate_t * 0.92);
        stroke_w = stroke_w.max(1.0 + 1.2 * locate_t);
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
            .contains_key(&delay_pair_key("Proxy-First", "Proxy-First-NodeA")));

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

    fn collect_flat_shapes<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match shape {
            egui::Shape::Vec(children) => {
                for ch in children {
                    collect_flat_shapes(ch, out);
                }
            }
            other => out.push(other),
        }
    }

    fn find_locate_button_centers(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Pos2> {
        let mut flat = Vec::new();
        for clipped in shapes {
            collect_flat_shapes(&clipped.shape, &mut flat);
        }
        let mut rings = Vec::new();
        let mut dots = Vec::new();
        for s in flat {
            if let egui::Shape::Circle(cs) = s {
                if cs.stroke.width > 0.0 && cs.fill == Color32::TRANSPARENT {
                    rings.push((cs.center, cs.radius));
                } else if cs.fill != Color32::TRANSPARENT && cs.stroke.width == 0.0 {
                    dots.push((cs.center, cs.radius));
                }
            }
        }
        let mut centers: Vec<egui::Pos2> = rings
            .into_iter()
            .filter_map(|(rc, rr)| {
                dots.iter()
                    .any(|&(dc, dr)| (rc - dc).length() < 0.5 && rr > dr)
                    .then_some(rc)
            })
            .collect();
        centers.sort_by(|a, b| a.y.total_cmp(&b.y));
        centers
    }

    fn make_group_with_nodes(name: &str, node_names: Vec<String>, now: &str) -> ProxyGroupView {
        ProxyGroupView {
            name: name.to_string(),
            group_type: "Selector".to_string(),
            now: now.to_string(),
            all: node_names
                .into_iter()
                .map(|node_name| ProxyNodeView {
                    name: node_name,
                    proxy_type: "vless".to_string(),
                    alive: true,
                    delay_ms: Some(45),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                })
                .collect(),
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        }
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn render_proxies_frame(
        ctx: &egui::Context,
        state: &mut ProxiesViewState,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        tx: &UnboundedSender<CoreCommand>,
        time: f64,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, f32) {
        let mut scroll_offset_y = 0.0_f32;
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 500.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let out = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                state.show(ui, snap, palette, I18n::new(AppLanguage::EnUs), tx);
                let scroll_id = ui.make_persistent_id(egui::Id::new("cp_proxies_main_scroll"));
                scroll_offset_y = egui::scroll_area::State::load(ctx, scroll_id)
                    .map(|s| s.offset.y)
                    .unwrap_or(0.0);
            });
        });
        (out, scroll_offset_y)
    }

    #[test]
    fn locate_selected_expands_collapsed_group_scrolls_and_decays_to_zero_hz_idle() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::studio_cream_light();
        let mut state = ProxiesViewState::default();
        let ctx = egui::Context::default();

        let first_nodes: Vec<String> = (0..8).map(|i| format!("First-Node-{i:02}")).collect();
        let second_nodes: Vec<String> = (0..28).map(|i| format!("Second-Node-{i:02}")).collect();
        let mut snap = UiSnapshot::default();
        *Arc::make_mut(&mut snap.groups) = vec![
            make_group_with_nodes("Proxy-First", first_nodes, "First-Node-00"),
            make_group_with_nodes("Streaming-Second", second_nodes, "Second-Node-24"),
        ];
        snap.groups_structure_epoch = 1;

        let (out1, offset1) =
            render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 1.0, Vec::new());
        assert!(state.expanded_groups.contains("Proxy-First"));
        assert!(!state.expanded_groups.contains("Streaming-Second"));
        assert_eq!(offset1, 0.0);

        let locate_centers = find_locate_button_centers(&out1.shapes);
        assert_eq!(
            locate_centers.len(),
            2,
            "every proxy group header must render a locate button"
        );

        // Click locate button on the collapsed second group
        let (out_click, _) = render_proxies_frame(
            &ctx,
            &mut state,
            &snap,
            &palette,
            &tx,
            1.1,
            click_events(locate_centers[1]),
        );
        assert!(
            state.expanded_groups.contains("Streaming-Second"),
            "locate must expand collapsed group"
        );
        assert!(
            state.pending_locate.is_none(),
            "non-deferred locate should be consumed on the same frame"
        );
        assert!(
            matches!(
                state.locate_highlight.as_ref(),
                Some((g, n, end))
                    if g == "Streaming-Second"
                        && n == "Second-Node-24"
                        && (*end - (1.1 + LOCATE_HIGHLIGHT_SECS)).abs() < 1e-6
            ),
            "locate must start bounded highlight on the selected node"
        );
        assert!(
            out_click.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                <= Duration::from_millis(33)
        );

        // Step through scroll & highlight decay frames
        let mut max_offset_y = 0.0_f32;
        for step in 1..=12 {
            let t = 1.1 + (step as f64) * 0.05;
            let (_, y) =
                render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, t, Vec::new());
            max_offset_y = max_offset_y.max(y);
        }
        assert!(
            max_offset_y > 100.0,
            "locate must scroll down toward offscreen selected node, got offset_y={max_offset_y}"
        );

        // After LOCATE_HIGHLIGHT_SECS elapses, highlight prunes and view settles to 0 Hz idle
        let _ = render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 2.3, Vec::new());
        assert!(state.locate_highlight.is_none());
        let (out_idle, _) =
            render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 2.6, Vec::new());
        assert_eq!(
            out_idle.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::MAX,
            "view must settle strictly to 0 Hz idle once locate highlight expires"
        );
    }

    #[test]
    fn locate_selected_clears_search_query_when_filter_hides_active_node() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::twilight_cocoa_dark();
        let mut state = ProxiesViewState::default();
        let ctx = egui::Context::default();

        let top_nodes: Vec<String> = (0..12).map(|i| format!("Top-Node-{i:02}")).collect();
        let mut bottom_nodes: Vec<String> = (0..24).map(|i| format!("HK-Active-{i:02}")).collect();
        bottom_nodes[0] = "ZZ-Filter-Match".to_string();

        let mut snap = UiSnapshot::default();
        *Arc::make_mut(&mut snap.groups) = vec![
            make_group_with_nodes("Alpha-Top", top_nodes, "Top-Node-00"),
            make_group_with_nodes("Beta-Bottom", bottom_nodes, "HK-Active-21"),
        ];
        snap.groups_structure_epoch = 1;

        // Filter hides Alpha-Top completely and hides Beta-Bottom's active node HK-Active-21
        state.search_query = "ZZ-Filter".to_string();
        let (out1, _) =
            render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 1.0, Vec::new());
        let locate_centers = find_locate_button_centers(&out1.shapes);
        assert_eq!(
            locate_centers.len(),
            1,
            "only Beta-Bottom should match search query ZZ-Filter"
        );

        // Clicking Locate clears search_query and defers scroll by 1 frame so Alpha-Top relayouts first
        let (out_click, _) = render_proxies_frame(
            &ctx,
            &mut state,
            &snap,
            &palette,
            &tx,
            1.1,
            click_events(locate_centers[0]),
        );
        assert!(
            state.search_query.is_empty(),
            "locate must clear search query when filter hides active node"
        );
        assert!(state.expanded_groups.contains("Beta-Bottom"));
        assert_eq!(
            state.pending_locate,
            Some(PendingLocate {
                group: "Beta-Bottom".to_string(),
                node: "HK-Active-21".to_string(),
                defer_frame: false,
            }),
            "deferred locate must flip defer_frame=false for next frame execution"
        );
        assert!(state.locate_highlight.is_none());
        assert_eq!(
            out_click.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::ZERO,
            "deferred locate must request an immediate next-frame repaint"
        );

        // Next frame executes the scroll with full layout restored and sets highlight
        let _ = render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 1.12, Vec::new());
        assert!(state.pending_locate.is_none());
        assert!(matches!(
            state.locate_highlight.as_ref(),
            Some((g, n, _)) if g == "Beta-Bottom" && n == "HK-Active-21"
        ));

        let mut max_offset_y = 0.0_f32;
        for step in 1..=10 {
            let t = 1.12 + (step as f64) * 0.05;
            let (_, y) =
                render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, t, Vec::new());
            max_offset_y = max_offset_y.max(y);
        }
        assert!(
            max_offset_y > 150.0,
            "deferred locate must scroll down to HK-Active-21 after restoring groups above, got {max_offset_y}"
        );

        // When search query already includes the active node, search_query must be preserved.
        // Run one layout frame first so ScrollArea clamps offset back to the shrunk filtered content.
        state.search_query = "HK-Active-21".to_string();
        let _ = render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 3.0, Vec::new());
        let (out_keep, _) =
            render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 3.05, Vec::new());
        let keep_centers = find_locate_button_centers(&out_keep.shapes);
        assert_eq!(keep_centers.len(), 1);
        let _ = render_proxies_frame(
            &ctx,
            &mut state,
            &snap,
            &palette,
            &tx,
            3.1,
            click_events(keep_centers[0]),
        );
        assert_eq!(state.search_query, "HK-Active-21");
        assert!(state.pending_locate.is_none());
    }

    #[test]
    fn locate_selected_respects_disable_animations_and_resets_on_epoch_change() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let palette = ThemePalette::studio_cream_light();
        let mut state = ProxiesViewState::default();
        let ctx = egui::Context::default();

        let first_nodes: Vec<String> = (0..8).map(|i| format!("First-{i:02}")).collect();
        let second_nodes: Vec<String> = (0..28).map(|i| format!("Second-{i:02}")).collect();
        let mut snap = UiSnapshot::default();
        snap.app_config.disable_animations = true;
        *Arc::make_mut(&mut snap.groups) = vec![
            make_group_with_nodes("Proxy-First", first_nodes, "First-00"),
            make_group_with_nodes("Streaming-Second", second_nodes, "Second-24"),
            make_group_with_nodes("Unlocatable-Third", vec!["Only-00".to_string()], ""),
        ];
        snap.groups_structure_epoch = 1;

        let (out1, _) =
            render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 1.0, Vec::new());
        let locate_centers = find_locate_button_centers(&out1.shapes);
        assert_eq!(locate_centers.len(), 3);

        // Disabled locate button (empty group.now) must not expand or trigger locate
        let _ = render_proxies_frame(
            &ctx,
            &mut state,
            &snap,
            &palette,
            &tx,
            1.05,
            click_events(locate_centers[2]),
        );
        assert!(!state.expanded_groups.contains("Unlocatable-Third"));
        assert!(state.pending_locate.is_none());
        assert!(state.locate_highlight.is_none());

        // With disable_animations=true, locate snaps scroll immediately and never creates a highlight loop
        let (_, offset_after_click) = render_proxies_frame(
            &ctx,
            &mut state,
            &snap,
            &palette,
            &tx,
            1.1,
            click_events(locate_centers[1]),
        );
        assert!(state.expanded_groups.contains("Streaming-Second"));
        assert!(state.pending_locate.is_none());
        assert!(
            state.locate_highlight.is_none(),
            "disable_animations must suppress locate_highlight"
        );
        assert!(
            offset_after_click > 100.0,
            "disable_animations must snap scroll offset immediately, got {offset_after_click}"
        );

        let _ = render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 1.2, Vec::new());
        let (out_idle, _) =
            render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 1.6, Vec::new());
        assert_eq!(
            out_idle.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::MAX,
            "disable_animations locate must settle directly to 0 Hz idle"
        );

        // Re-enable animations, start active locate highlight + pending_locate, then bump structure epoch
        snap.app_config.disable_animations = false;
        let _ = render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 2.0, Vec::new());
        state.pending_locate = Some(PendingLocate {
            group: "Streaming-Second".to_string(),
            node: "Second-24".to_string(),
            defer_frame: true,
        });
        state.locate_highlight = Some((
            "Streaming-Second".to_string(),
            "Second-24".to_string(),
            2.0 + LOCATE_HIGHLIGHT_SECS,
        ));

        snap.groups_structure_epoch = 2;
        let _ = render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 2.1, Vec::new());
        assert!(
            state.pending_locate.is_none(),
            "structure epoch change must clear pending_locate"
        );
        assert!(
            state.locate_highlight.is_none(),
            "structure epoch change must clear locate_highlight"
        );
    }

    #[test]
    fn narrow_testing_headers_do_not_clip_counts_and_locate_updates_chevron_same_frame() {
        let palette = ThemePalette::studio_cream_light();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

        // 1. Narrow 530px-585px inner widths (simulating 820px-880px window widths) with testing pill
        //    must keep count_txt completely inside its clip rect across EN/ZH Smart/Selector groups.
        for (lang, group_type) in [
            (cp_types::AppLanguage::EnUs, "Smart"),
            (cp_types::AppLanguage::ZhCn, "Smart"),
            (cp_types::AppLanguage::EnUs, "Selector"),
            (cp_types::AppLanguage::EnUs, "URLTest"),
        ] {
            for panel_w in [530.0_f32, 560.0_f32, 585.0_f32] {
                let mut state = ProxiesViewState::default();
                let ctx = egui::Context::default();
                let nodes: Vec<String> = (0..128).map(|i| format!("Node-{i:03}")).collect();
                let mut group =
                    make_group_with_nodes("VeryLongStreamingProxyGroupTitle", nodes, "Node-042");
                group.group_type = group_type.to_string();
                group.testing = true;
                group.tested_count = 100;
                group.total_test_count = 128;

                let mut snap = UiSnapshot::default();
                snap.app_config.language = lang;
                *Arc::make_mut(&mut snap.groups) = vec![group];
                snap.groups_structure_epoch = 1;

                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(panel_w, 560.0),
                    )),
                    time: Some(1.0),
                    ..Default::default()
                };
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        state.show(ui, &snap, &palette, I18n::new(lang), &tx);
                    });
                });

                let mut found_count = false;
                for clipped in &out.shapes {
                    if let egui::Shape::Text(text) = &clipped.shape {
                        if text.galley.text() == "128/128" {
                            found_count = true;
                            let right_edge = text.pos.x + text.galley.size().x;
                            assert!(
                                right_edge <= clipped.clip_rect.right() + 0.5,
                                "count_txt clipped for {lang:?} {group_type} at panel_w={panel_w}: right={right_edge} > clip={}",
                                clipped.clip_rect.right()
                            );
                        }
                    }
                }
                assert!(
                    found_count,
                    "expected 128/128 count label for {lang:?} {group_type} at panel_w={panel_w}"
                );
            }
        }

        // 2. Clicking Locate on a collapsed group updates its chevron from ChevronRight to ChevronDown on the SAME frame.
        let mut state = ProxiesViewState::default();
        let ctx = egui::Context::default();
        let mut snap = UiSnapshot::default();
        *Arc::make_mut(&mut snap.groups) = vec![
            make_group_with_nodes("FirstGroup", vec!["A1".to_string()], "A1"),
            make_group_with_nodes(
                "CollapsedGroup",
                (0..12).map(|i| format!("B-{i:02}")).collect(),
                "B-09",
            ),
        ];
        snap.groups_structure_epoch = 1;

        let count_down_chevrons = |shapes: &[egui::epaint::ClippedShape]| -> usize {
            shapes
                .iter()
                .filter(|cs| match &cs.shape {
                    egui::Shape::Path(path) if path.points.len() == 3 && !path.closed => {
                        let (p0, p1, p2) = (path.points[0], path.points[1], path.points[2]);
                        // ChevronDown: left/right endpoints share y above the center apex p1.y
                        (p0.y - p2.y).abs() < 0.5 && p1.y > p0.y + 1.5 && p2.x > p0.x + 2.0
                    }
                    _ => false,
                })
                .count()
        };

        let (out1, _) =
            render_proxies_frame(&ctx, &mut state, &snap, &palette, &tx, 1.0, Vec::new());
        let before_down = count_down_chevrons(&out1.shapes);
        let locate_centers = find_locate_button_centers(&out1.shapes);
        assert_eq!(locate_centers.len(), 2);

        let (out_click, _) = render_proxies_frame(
            &ctx,
            &mut state,
            &snap,
            &palette,
            &tx,
            1.1,
            click_events(locate_centers[1]),
        );
        let after_down = count_down_chevrons(&out_click.shapes);
        assert_eq!(
            after_down,
            before_down + 1,
            "clicking Locate on a collapsed group must flip its chevron to ChevronDown on the exact same frame"
        );
    }

    #[test]
    fn delay_pair_key_separates_boundaries_and_clear_caches_releases_capacity() {
        assert_ne!(delay_pair_key("ab", "c"), delay_pair_key("a", "bc"));
        assert_ne!(delay_pair_key("", "x"), delay_pair_key("x", ""));
        assert_eq!(
            delay_pair_key("Group-A", "Node-1"),
            delay_pair_key("Group-A", "Node-1")
        );

        let mut state = ProxiesViewState::default();
        for i in 0..512 {
            let key = delay_pair_key("G", &format!("N-{i}"));
            state.last_seen_delays.insert(key, Some(i));
            state.highlight_until.insert(key, 10.0);
        }
        assert!(state.last_seen_delays.capacity() > 0);
        assert!(state.highlight_until.capacity() > 0);
        state.clear_caches();
        assert_eq!(state.last_seen_delays.len(), 0);
        assert_eq!(state.last_seen_delays.capacity(), 0);
        assert_eq!(state.highlight_until.len(), 0);
        assert_eq!(state.highlight_until.capacity(), 0);
        assert!(!state.delay_tracking_initialized);
    }
}
