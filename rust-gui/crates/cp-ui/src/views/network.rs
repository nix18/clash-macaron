use crate::i18n::I18n;
use crate::icons::{
    compact_ghost_button, compact_secondary_button, icon_ghost_button, icon_primary_button,
    icon_secondary_button, icon_title, neutral_tag, paint_icon, status_dot_badge, ui_icon,
    VectorIcon,
};
use crate::primitives::{
    dismissible_notice_banner, info_tiles_grid, macaron_pill_badge, segmented_control, split_row,
    text_input_box, InlineNoticeTracker,
};
use crate::theme::{
    tint_fill, MacaronTriad, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_DISPLAY,
    FONT_MICRO, FONT_TITLE,
};
use cp_types::{
    default_builtin_latency_targets, format_bytes, format_speed, ConnectionItem, CoreCommand,
    IpGeoInfo, IpProviderKind, NetworkLatencyTarget, ProxyNodeView, RoutePreviewOutcome,
    RoutePreviewQuery, UiSnapshot, WindowController,
};
use egui::epaint::{CubicBezierShape, PathStroke};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, DragValue, FontId, Frame, Galley,
    Id, Key, Label, Layout, Margin, Order, Painter, Pos2, Rect, RichText, ScrollArea, Sense, Shape,
    Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, UiBuilder, WidgetText,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NetworkSubTab {
    #[default]
    All,
    RouteDns,
    Connectivity,
    ExitIp,
    Topology,
}

/// 5 semantic columns in the interactive horizontal Bezier topology tree (1:1 aligned with upstream D3 topology).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TopoTier {
    /// Col 1: Proxy Policy Group (`chains[1]` when `chains.len() > 1`, else `chains[0]` / `"Direct"`). Default expanded.
    Group,
    /// Col 2: Proxy Outbound Node (`chains[0]` / `"Direct"`). Default expanded.
    Proxy,
    /// Col 3: Matched Routing Rule (`"{rule}: {payload}"` or `"{rule}"`). Default collapsed.
    Rule,
    /// Col 4: Source Client IP (`metadata.source_ip`). Default collapsed.
    Client,
    /// Col 5: Source Port (`metadata.source_port`). Leaf node.
    Port,
}

impl TopoTier {
    pub const ALL: [Self; 5] = [
        Self::Group,
        Self::Proxy,
        Self::Rule,
        Self::Client,
        Self::Port,
    ];

    pub const fn depth(self) -> usize {
        match self {
            Self::Group => 1,
            Self::Proxy => 2,
            Self::Rule => 3,
            Self::Client => 4,
            Self::Port => 5,
        }
    }

    pub const fn from_depth(depth: usize) -> Self {
        match depth {
            1 => Self::Group,
            2 => Self::Proxy,
            3 => Self::Rule,
            4 => Self::Client,
            _ => Self::Port,
        }
    }

    pub const fn icon(self) -> VectorIcon {
        match self {
            Self::Group => VectorIcon::Topology,
            Self::Proxy => VectorIcon::Server,
            Self::Rule => VectorIcon::Funnel,
            Self::Client => VectorIcon::Desktop,
            Self::Port => VectorIcon::HashTag,
        }
    }

    /// Harmonized Macaron pastel semantic triad for each of the 5 topology tiers.
    pub const fn triad(self, palette: &ThemePalette) -> MacaronTriad {
        match self {
            Self::Group => palette.sky,
            Self::Proxy => palette.mint,
            Self::Rule => palette.lavender,
            Self::Client => palette.peach,
            Self::Port => palette.sakura,
        }
    }

    /// Dual-theme Macaron semantic ink color for this topology tier.
    pub const fn color(self, palette: &ThemePalette) -> Color32 {
        self.triad(palette).ink
    }

    pub const fn legend_label(self, is_zh: bool) -> &'static str {
        match self {
            Self::Group => {
                if is_zh {
                    "代理组"
                } else {
                    "Proxy Groups"
                }
            }
            Self::Proxy => {
                if is_zh {
                    "代理节点"
                } else {
                    "Proxy Nodes"
                }
            }
            Self::Rule => {
                if is_zh {
                    "分流规则"
                } else {
                    "Rules"
                }
            }
            Self::Client => {
                if is_zh {
                    "来源 IP"
                } else {
                    "Source IP"
                }
            }
            Self::Port => {
                if is_zh {
                    "来源端口"
                } else {
                    "Source Port"
                }
            }
        }
    }
}

/// Deterministic collapse state controller for the 5-tier topology tree.
///
/// Default tier expansion matches upstream `network-topology.tsx`:
/// - `Group` & `Proxy`: expanded (`false`)
/// - `Rule` & `Client`: collapsed (`true`)
/// - `Port`: leaf node (`false`)
#[derive(Debug, Clone, Default)]
pub struct TopoCollapseState {
    pub rules_expanded_by_default: bool,
    pub overrides: HashMap<String, bool>,
}

impl TopoCollapseState {
    pub fn tier_default_collapsed(&self, tier: TopoTier) -> bool {
        match tier {
            TopoTier::Group | TopoTier::Proxy | TopoTier::Port => false,
            TopoTier::Rule => !self.rules_expanded_by_default,
            TopoTier::Client => true,
        }
    }

    pub fn is_collapsed(&self, tier: TopoTier, node_id: &str) -> bool {
        if tier == TopoTier::Port {
            return false;
        }
        self.overrides
            .get(node_id)
            .copied()
            .unwrap_or_else(|| self.tier_default_collapsed(tier))
    }

    pub fn toggle_node(&mut self, tier: TopoTier, node_id: &str) {
        if tier == TopoTier::Port {
            return;
        }
        let next = !self.is_collapsed(tier, node_id);
        if next == self.tier_default_collapsed(tier) {
            self.overrides.remove(node_id);
        } else {
            self.overrides.insert(node_id.to_string(), next);
        }
    }

    /// One-click expand/collapse of all Tier-3 `Rule` nodes (clearing per-rule overrides).
    pub fn toggle_all_rules(&mut self) {
        self.rules_expanded_by_default = !self.rules_expanded_by_default;
        self.overrides.retain(|k, _| !k.starts_with("rule-"));
    }

    pub fn reset(&mut self) {
        self.rules_expanded_by_default = false;
        self.overrides.clear();
    }
}

pub struct NetworkViewState {
    pub active_tab: NetworkSubTab,
    pub reset_scroll: bool,
    pub route_query: RoutePreviewQuery,
    pub dns_answers_expanded: bool,
    pub auto_latency_probed: bool,
    pub auto_ip_probed: bool,
    pub new_target_name: String,
    pub new_target_url: String,
    pub mask_exit_ip: bool,
    pub topology_paused: bool,
    pub frozen_topology_conns: Vec<ConnectionItem>,
    pub topo_collapse: TopoCollapseState,
    pub topo_reset_scroll: bool,
    pub topo_drag_dist: f32,
    pub topo_press_origin: Option<Pos2>,
    pub topo_pressed_node: Option<String>,
    cached_topo_fingerprint: u64,
    cached_topo_roots: Vec<TopoDataNode>,
    cached_topo_stats: TopologySummaryStats,
    route_err_tracker: InlineNoticeTracker,
    ip_err_tracker: InlineNoticeTracker,
}

impl NetworkViewState {
    pub fn clear_caches(&mut self) {
        self.cached_topo_roots.clear();
        self.cached_topo_roots.shrink_to_fit();
        self.cached_topo_stats = TopologySummaryStats::default();
        self.cached_topo_fingerprint = 0;
        if !self.topology_paused {
            self.frozen_topology_conns.clear();
            self.frozen_topology_conns.shrink_to_fit();
        }
    }
}

impl Default for NetworkViewState {
    fn default() -> Self {
        Self {
            active_tab: NetworkSubTab::All,
            reset_scroll: false,
            route_query: RoutePreviewQuery {
                host_or_ip: "www.google.com".to_string(),
                dst_port: 443,
                network: "tcp".to_string(),
                process_name: String::new(),
            },
            dns_answers_expanded: false,
            auto_latency_probed: false,
            auto_ip_probed: false,
            new_target_name: String::new(),
            new_target_url: String::new(),
            mask_exit_ip: false,
            topology_paused: false,
            frozen_topology_conns: Vec::new(),
            topo_collapse: TopoCollapseState::default(),
            topo_reset_scroll: false,
            topo_drag_dist: 0.0,
            topo_press_origin: None,
            topo_pressed_node: None,
            cached_topo_fingerprint: 0,
            cached_topo_roots: Vec::new(),
            cached_topo_stats: TopologySummaryStats::default(),
            route_err_tracker: InlineNoticeTracker::default(),
            ip_err_tracker: InlineNoticeTracker::default(),
        }
    }
}

/// Summary telemetry across all connections feeding the 5-tier topology tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopologySummaryStats {
    pub client_count: usize,
    pub rule_count: usize,
    pub group_count: usize,
    pub proxy_count: usize,
    pub total_connections: usize,
    pub total_bytes: u64,
}

/// Aggregated hierarchical node before collapse filtering and 2D layout.
#[derive(Debug, Clone)]
pub struct TopoDataNode {
    pub id: String,
    pub name: String,
    pub tier: TopoTier,
    pub connections: usize,
    pub upload_bytes: u64,
    pub download_bytes: u64,
    pub total_bytes: u64,
    pub upload_speed: u64,
    pub download_speed: u64,
    pub processes: Vec<String>,
    pub sample_targets: Vec<String>,
    pub children: Vec<TopoDataNode>,
}

impl TopoDataNode {
    fn new(id: String, name: String, tier: TopoTier) -> Self {
        Self {
            id,
            name,
            tier,
            connections: 0,
            upload_bytes: 0,
            download_bytes: 0,
            total_bytes: 0,
            upload_speed: 0,
            download_speed: 0,
            processes: Vec::new(),
            sample_targets: Vec::new(),
            children: Vec::new(),
        }
    }

    fn record_connection(&mut self, conn: &ConnectionItem) {
        self.connections += 1;
        self.upload_bytes = self.upload_bytes.saturating_add(conn.upload);
        self.download_bytes = self.download_bytes.saturating_add(conn.download);
        self.total_bytes = self
            .total_bytes
            .saturating_add(conn.upload.saturating_add(conn.download));
        self.upload_speed = self.upload_speed.saturating_add(conn.upload_speed);
        self.download_speed = self.download_speed.saturating_add(conn.download_speed);

        let proc_name = conn.metadata.display_process();
        if proc_name != "-"
            && self.processes.len() < 4
            && !self.processes.iter().any(|p| p == proc_name)
        {
            self.processes.push(proc_name.to_string());
        }

        let target = conn.metadata.display_target();
        if !target.is_empty()
            && target != ":"
            && self.sample_targets.len() < 4
            && !self.sample_targets.iter().any(|t| t == &target)
        {
            self.sample_targets.push(target);
        }
    }

    fn sort_recursive(&mut self) {
        for child in &mut self.children {
            child.sort_recursive();
        }
        self.children.sort_by(|a, b| {
            b.connections
                .cmp(&a.connections)
                .then_with(|| b.total_bytes.cmp(&a.total_bytes))
                .then_with(|| a.name.cmp(&b.name))
        });
    }
}

fn compute_topology_fingerprint(conns: &[ConnectionItem], paused: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    paused.hash(&mut h);
    conns.len().hash(&mut h);
    for c in conns {
        c.id.hash(&mut h);
        c.upload.hash(&mut h);
        c.download.hash(&mut h);
        c.upload_speed.hash(&mut h);
        c.download_speed.hash(&mut h);
        c.rule.hash(&mut h);
        c.rule_payload.hash(&mut h);
        c.chains.hash(&mut h);
        c.metadata.source_ip.hash(&mut h);
        c.metadata.source_port.hash(&mut h);
    }
    h.finish() | 1
}

/// Flattened visible topology node positioned in content-local 2D coordinates.
struct LayoutTopoNode {
    parent: Option<usize>,
    children: Vec<usize>,
    id: String,
    name: String,
    tier: TopoTier,
    depth: usize,
    top_group_idx: usize,
    has_expandable_children: bool,
    collapsed: bool,
    connections: usize,
    total_bytes: u64,
    upload_speed: u64,
    download_speed: u64,
    processes: Vec<String>,
    sample_targets: Vec<String>,
    label_galley: Arc<Galley>,
    count_galley: Arc<Galley>,
    badge_w: f32,
    width: f32,
    center_x: f32,
    center_y: f32,
}

const TOPO_NODE_H: f32 = 30.0;
const TOPO_ROW_STEP: f32 = 46.0;
const TOPO_GROUP_EXTRA_GAP: f32 = 10.0;
const TOPO_COL_GAP: f32 = 56.0;
const TOPO_PAD_X: f32 = 24.0;
const TOPO_STICKY_HEADER_H: f32 = 30.0;
const TOPO_TOP_PAD: f32 = TOPO_STICKY_HEADER_H + 14.0;
const TOPO_BOTTOM_PAD: f32 = 18.0;
const TOPO_MAX_TEXT_W: f32 = 205.0;

impl NetworkViewState {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
        win_ctrl: &Arc<dyn WindowController>,
    ) {
        if !self.auto_latency_probed
            && snap.network_probe.latency_results.is_empty()
            && !snap.network_probe.latency_testing
        {
            self.auto_latency_probed = true;
            let _ = cmd_tx.send(CoreCommand::RunNetworkLatencyProbe);
        }

        if !self.auto_ip_probed
            && snap.network_probe.ip_info.is_none()
            && snap.network_probe.ip_error.is_none()
            && !snap.network_probe.ip_loading
        {
            self.auto_ip_probed = true;
            let _ = cmd_tx.send(CoreCommand::RunExitIpProbe(None));
        }

        if !self.topology_paused {
            self.frozen_topology_conns.clear();
        }

        // Flat 30.0px top sub-view segmented bar (zero Emoji, zero bloat)
        let sub_tabs: &[(NetworkSubTab, &str)] = if i18n.is_zh() {
            &[
                (NetworkSubTab::All, "全部"),
                (NetworkSubTab::RouteDns, "路由与 DNS"),
                (NetworkSubTab::Connectivity, "连通测速"),
                (NetworkSubTab::ExitIp, "出口 IP"),
                (NetworkSubTab::Topology, "网络拓扑"),
            ]
        } else {
            &[
                (NetworkSubTab::All, "All"),
                (NetworkSubTab::RouteDns, "Route & DNS"),
                (NetworkSubTab::Connectivity, "Connectivity"),
                (NetworkSubTab::ExitIp, "Exit IP"),
                (NetworkSubTab::Topology, "Topology"),
            ]
        };

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), CONTROL_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                if let Some(next_tab) = segmented_control(ui, self.active_tab, sub_tabs, palette) {
                    self.active_tab = next_tab;
                    self.reset_scroll = true;
                }
            },
        );

        ui.add_space(10.0);

        let mut scroll = ScrollArea::vertical()
            .id_salt(("cp_network_scroll", self.active_tab))
            .drag_to_scroll(false)
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }

        scroll.show(ui, |ui| {
            // Top breathing room prevents the first card's 1px top border from ever clipping
            ui.add_space(2.0);

            if matches!(
                self.active_tab,
                NetworkSubTab::All | NetworkSubTab::RouteDns
            ) {
                self.render_route_preview_card(ui, snap, palette, i18n, cmd_tx, win_ctrl);
                ui.add_space(12.0);
            }

            if matches!(
                self.active_tab,
                NetworkSubTab::All | NetworkSubTab::Connectivity
            ) {
                self.render_connectivity_card(ui, snap, palette, i18n, cmd_tx);
                ui.add_space(12.0);
            }

            if matches!(self.active_tab, NetworkSubTab::All | NetworkSubTab::ExitIp) {
                self.render_exit_ip_card(ui, snap, palette, i18n, cmd_tx, win_ctrl);
                ui.add_space(12.0);
            }

            if matches!(
                self.active_tab,
                NetworkSubTab::All | NetworkSubTab::Topology
            ) {
                self.render_live_topology_card(ui, snap, palette, i18n);
                ui.add_space(14.0);
            }
        });
    }

    fn render_route_preview_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
        win_ctrl: &Arc<dyn WindowController>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Header row: icon title + current outbound mode status dot badge
            let mode_col = palette.outbound_mode_color(snap.mihomo_config.mode);
            let mode_txt = format!(
                "{}: {}",
                if i18n.is_zh() { "当前模式" } else { "Mode" },
                i18n.mode_label(snap.mihomo_config.mode)
            );
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 24.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    icon_title(
                        ui,
                        VectorIcon::Compass,
                        palette.accent,
                        if i18n.is_zh() {
                            "路由推演与 DNS 解析"
                        } else {
                            "Route Match Preview & DNS"
                        },
                        FONT_TITLE,
                        palette.text_primary,
                    );
                    status_dot_badge(ui, &mode_txt, mode_col, palette);
                },
            );

            ui.add_space(10.0);

            let mut trigger_preview = false;

            let port_lbl = if i18n.is_zh() { "端口" } else { "Port" };
            let port_lbl_w = WidgetText::from(RichText::new(port_lbl).size(FONT_CAPTION))
                .into_galley(
                    ui,
                    Some(TextWrapMode::Extend),
                    f32::INFINITY,
                    TextStyle::Body,
                )
                .size()
                .x
                .ceil();
            let host_hint = if i18n.is_zh() {
                "目标域名或 IP (如 www.google.com / 1.1.1.1)"
            } else {
                "Target domain or IP (e.g. www.google.com / 1.1.1.1)"
            };
            let proc_hint = if i18n.is_zh() {
                "可选进程名 (如 chrome.exe)"
            } else {
                "Optional process (e.g. chrome.exe)"
            };
            let is_loading = snap.network_probe.route_preview_loading;
            let btn_label = if is_loading {
                if i18n.is_zh() {
                    "推演中..."
                } else {
                    "Simulating..."
                }
            } else if i18n.is_zh() {
                "开始推演"
            } else {
                "Preview Route"
            };
            let cta_galley_w =
                WidgetText::from(RichText::new(btn_label).size(FONT_CAPTION).strong())
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Button,
                    )
                    .size()
                    .x;
            let cta_w = (22.0 + (FONT_CAPTION + 1.5).clamp(12.0, 14.5) + 5.5 + cta_galley_w)
                .ceil()
                .max(32.0);
            let cur_proto = if self.route_query.network.eq_ignore_ascii_case("udp") {
                "udp"
            } else {
                "tcp"
            };
            let avail_w = ui.available_width();

            if avail_w >= 760.0 {
                // Balanced single-row horizontal toolbar:
                // [Host/IP elastic] [Port] [443] [TCP|UDP] [Process 160px] [Start Primary]
                ui.allocate_ui_with_layout(
                    vec2(avail_w, CONTROL_HEIGHT),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let proc_w = 160.0;
                        // 5 gaps * 6px = 30px + port_lbl_w + 56px DragValue + 106px TCP|UDP + 160px proc + cta_w + 4px slack
                        let fixed_w = port_lbl_w + 56.0 + 106.0 + proc_w + cta_w + 30.0 + 4.0;
                        let host_w = (avail_w - fixed_w).max(140.0);

                        let host_resp = text_input_box(
                            ui,
                            &mut self.route_query.host_or_ip,
                            host_hint,
                            host_w,
                            palette,
                        );
                        if host_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            trigger_preview = true;
                        }

                        ui.label(
                            RichText::new(port_lbl)
                                .size(FONT_CAPTION)
                                .color(palette.text_secondary),
                        );

                        ui.scope(|ui| {
                            ui.spacing_mut().interact_size = vec2(54.0, CONTROL_HEIGHT);
                            ui.add(
                                DragValue::new(&mut self.route_query.dst_port)
                                    .range(1..=65535)
                                    .speed(1),
                            );
                        });

                        if let Some(next_proto) = segmented_control(
                            ui,
                            cur_proto,
                            &[("tcp", "TCP"), ("udp", "UDP")],
                            palette,
                        ) {
                            self.route_query.network = next_proto.to_string();
                        }

                        let proc_resp = text_input_box(
                            ui,
                            &mut self.route_query.process_name,
                            proc_hint,
                            proc_w,
                            palette,
                        );
                        if proc_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            trigger_preview = true;
                        }

                        ui.add_enabled_ui(
                            !is_loading && !self.route_query.host_or_ip.trim().is_empty(),
                            |ui| {
                                if icon_primary_button(
                                    ui,
                                    Some(VectorIcon::Compass),
                                    btn_label,
                                    palette,
                                )
                                .clicked()
                                {
                                    trigger_preview = true;
                                }
                            },
                        );
                    },
                );
            } else {
                // Narrow viewport (< 760px): clean 2-row responsive stack
                ui.allocate_ui_with_layout(
                    vec2(avail_w, CONTROL_HEIGHT),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let right_cluster_w = port_lbl_w + 56.0 + 106.0 + 18.0 + 4.0;
                        let host_w = (avail_w - right_cluster_w).max(120.0);
                        let host_resp = text_input_box(
                            ui,
                            &mut self.route_query.host_or_ip,
                            host_hint,
                            host_w,
                            palette,
                        );
                        if host_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            trigger_preview = true;
                        }

                        ui.label(
                            RichText::new(port_lbl)
                                .size(FONT_CAPTION)
                                .color(palette.text_secondary),
                        );

                        ui.scope(|ui| {
                            ui.spacing_mut().interact_size = vec2(54.0, CONTROL_HEIGHT);
                            ui.add(
                                DragValue::new(&mut self.route_query.dst_port)
                                    .range(1..=65535)
                                    .speed(1),
                            );
                        });

                        if let Some(next_proto) = segmented_control(
                            ui,
                            cur_proto,
                            &[("tcp", "TCP"), ("udp", "UDP")],
                            palette,
                        ) {
                            self.route_query.network = next_proto.to_string();
                        }
                    },
                );

                ui.add_space(8.0);

                ui.allocate_ui_with_layout(
                    vec2(avail_w, CONTROL_HEIGHT),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let proc_w = (avail_w - cta_w - 10.0).max(120.0);
                        let proc_resp = text_input_box(
                            ui,
                            &mut self.route_query.process_name,
                            proc_hint,
                            proc_w,
                            palette,
                        );
                        if proc_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            trigger_preview = true;
                        }

                        ui.add_enabled_ui(
                            !is_loading && !self.route_query.host_or_ip.trim().is_empty(),
                            |ui| {
                                if icon_primary_button(
                                    ui,
                                    Some(VectorIcon::Compass),
                                    btn_label,
                                    palette,
                                )
                                .clicked()
                                {
                                    trigger_preview = true;
                                }
                            },
                        );
                    },
                );
            }

            ui.add_space(6.0);

            // Presets row flow-wrapped cleanly (zero overflow at 840px min window width)
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "快捷目标"
                    } else {
                        "Presets"
                    })
                    .size(FONT_MICRO)
                    .color(palette.text_muted),
                );
                let presets: &[(&str, &str, u16, &str)] = &[
                    ("Google", "www.google.com", 443, "tcp"),
                    ("GitHub", "api.github.com", 443, "tcp"),
                    ("Apple", "www.apple.com", 443, "tcp"),
                    ("Bilibili", "www.bilibili.com", 443, "tcp"),
                    ("OpenAI", "api.openai.com", 443, "tcp"),
                ];
                for &(label, host, port, net) in presets {
                    if compact_secondary_button(ui, None, label, palette)
                        .on_hover_text(format!("{host}:{port}"))
                        .clicked()
                    {
                        self.route_query.host_or_ip = host.to_string();
                        self.route_query.dst_port = port;
                        self.route_query.network = net.to_string();
                        trigger_preview = true;
                    }
                }
            });

            if trigger_preview && !self.route_query.host_or_ip.trim().is_empty() {
                self.dns_answers_expanded = false;
                self.route_err_tracker.reset();
                let mut clean_q = self.route_query.clone();
                clean_q.host_or_ip = clean_q.host_or_ip.trim().to_string();
                clean_q.process_name = clean_q.process_name.trim().to_string();
                let _ = cmd_tx.send(CoreCommand::PreviewRoute(clean_q));
            }

            if self.route_err_tracker.would_show(
                snap.network_probe.route_preview_error.as_deref(),
                Some(12.0),
            ) {
                ui.add_space(10.0);
            }
            dismissible_notice_banner(
                ui,
                "cp_network_route_err_notice",
                &mut self.route_err_tracker,
                VectorIcon::AlertTriangle,
                snap.network_probe.route_preview_error.as_deref(),
                palette.sakura,
                Some(12.0),
                snap.app_config.disable_animations,
            );

            if let Some(ref outcome) = snap.network_probe.route_preview {
                ui.add_space(12.0);
                render_route_preview_pipeline(
                    ui,
                    outcome,
                    &self.route_query.process_name,
                    &mut self.dns_answers_expanded,
                    snap,
                    palette,
                    i18n,
                    win_ctrl,
                );
            }
        });
    }

    fn render_connectivity_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let builtins = default_builtin_latency_targets();
            let mut all_targets: Vec<(NetworkLatencyTarget, bool)> =
                builtins.into_iter().map(|t| (t, false)).collect();
            for custom in &snap.app_config.network_latency_targets {
                if !all_targets
                    .iter()
                    .any(|(existing, _)| existing.url.eq_ignore_ascii_case(&custom.url))
                {
                    all_targets.push((custom.clone(), true));
                }
            }

            let total_cnt = all_targets.len();
            let mut tested_cnt = 0usize;
            let mut sum_ms = 0u64;
            let mut ok_cnt = 0usize;
            for (t, _) in &all_targets {
                if let Some(res) = lookup_target_latency(snap, t) {
                    tested_cnt += 1;
                    if let Some(ms) = res {
                        if ms > 0 {
                            sum_ms += ms as u64;
                            ok_cnt += 1;
                        }
                    }
                }
            }

            let testing = snap.network_probe.latency_testing;
            let bench_lbl = if testing {
                if i18n.is_zh() {
                    "测速中..."
                } else {
                    "Testing..."
                }
            } else if i18n.is_zh() {
                "并发测速"
            } else {
                "Benchmark"
            };
            let right_w =
                measure_button_width(ui, Some(VectorIcon::Zap), bench_lbl, CONTROL_HEIGHT);

            split_row(
                ui,
                "cp_connectivity_header",
                CONTROL_HEIGHT,
                right_w,
                480.0,
                |ui, _left_w| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    icon_title(
                        ui,
                        VectorIcon::Radar,
                        palette.sky.ink,
                        if i18n.is_zh() {
                            "网站连通性测试"
                        } else {
                            "Website Connectivity"
                        },
                        FONT_TITLE,
                        palette.text_primary,
                    );
                    if testing {
                        let count_lbl = if i18n.is_zh() {
                            format!("测速 {tested_cnt}/{total_cnt}")
                        } else {
                            format!("Testing {tested_cnt}/{total_cnt}")
                        };
                        macaron_pill_badge(ui, &count_lbl, palette.sky);
                    } else if tested_cnt > 0 {
                        let done_lbl = if i18n.is_zh() {
                            format!("已完成 {tested_cnt}/{total_cnt}")
                        } else {
                            format!("Done {tested_cnt}/{total_cnt}")
                        };
                        macaron_pill_badge(ui, &done_lbl, palette.mint);
                    }
                    if ok_cnt > 0 && ui.available_width() > 96.0 {
                        let avg = (sum_ms / (ok_cnt as u64)) as u32;
                        let avg_col = connectivity_tier_color(Some(Some(avg)), palette);
                        let avg_lbl = if i18n.is_zh() {
                            format!("平均 {avg} ms")
                        } else {
                            format!("Avg {avg} ms")
                        };
                        status_dot_badge(ui, &avg_lbl, avg_col, palette);
                    }
                },
                |ui| {
                    ui.add_enabled_ui(!testing, |ui| {
                        if icon_secondary_button(ui, Some(VectorIcon::Zap), bench_lbl, palette)
                            .clicked()
                        {
                            let _ = cmd_tx.send(CoreCommand::RunNetworkLatencyProbe);
                        }
                    });
                },
            );

            ui.add_space(10.0);

            // 2-Column Equal-Height (42.0px) Compact Diagnostic Grid (wide >= 660px -> 2 cols, else 1 col)
            const CELL_H: f32 = 42.0;
            const COL_GAP: f32 = 10.0;
            const ROW_GAP: f32 = 8.0;
            const TRACK_W: f32 = 52.0;
            const PILL_W: f32 = 72.0;
            const PILL_H: f32 = 20.0;

            let avail_w = ui.available_width();
            let cols = if avail_w >= 660.0 { 2usize } else { 1usize };
            let col_w = ((avail_w - COL_GAP * (cols.saturating_sub(1) as f32)) / (cols as f32))
                .floor()
                .max(200.0);
            let parent_spacing_y = ui.spacing().item_spacing.y;
            let total_rows = all_targets.chunks(cols).len();
            let grid_base_id = ui.make_persistent_id("cp_connectivity_grid_v2");

            for (r_idx, row_slice) in all_targets.chunks(cols).enumerate() {
                let row_origin = ui.cursor().min;

                for (c_idx, (target, is_custom)) in row_slice.iter().enumerate() {
                    let cell_x = row_origin.x + (c_idx as f32) * (col_w + COL_GAP);
                    let cell_rect =
                        Rect::from_min_size(pos2(cell_x, row_origin.y), vec2(col_w, CELL_H));
                    let cell_id = Id::new((grid_base_id, r_idx, c_idx));
                    let cell_resp = ui.interact(cell_rect, cell_id, Sense::hover());

                    let measured = lookup_target_latency(snap, target);
                    let triad_opt = connectivity_tier_triad(measured, testing, palette);
                    let dot_col = match measured {
                        Some(_) => triad_opt.map(|t| t.ink).unwrap_or(palette.sakura.ink),
                        None if testing => palette.sky.border,
                        None => palette.border_strong,
                    };

                    if ui.is_rect_visible(cell_rect) {
                        ui.painter().rect(
                            cell_rect,
                            CornerRadius::same(10),
                            palette.bg_panel,
                            Stroke::new(1.0_f32, palette.border_subtle),
                            StrokeKind::Inside,
                        );

                        let cy = cell_rect.center().y;

                        // Left: 5.5px semantic status dot
                        ui.painter().circle_filled(
                            pos2(cell_rect.left() + 14.0, cy),
                            2.75,
                            dot_col,
                        );

                        // Right fixed telemetry cluster (52px bar + 8px gap + 72px Macaron badge + optional 28px delete)
                        let right_pad = 12.0;
                        let close_reserve = if *is_custom { 28.0 } else { 0.0 };
                        let right_cluster_w = TRACK_W + 8.0 + PILL_W + close_reserve;
                        let cluster_left = (cell_rect.right() - right_pad - right_cluster_w)
                            .max(cell_rect.left() + 108.0);

                        // Fixed 52.0 x 4.0 px ultra-thin damped track bar (NEVER full red on timeout/untested!)
                        let track_rect =
                            Rect::from_min_size(pos2(cluster_left, cy - 2.0), vec2(TRACK_W, 4.0));
                        ui.painter().rect_filled(
                            track_rect,
                            CornerRadius::same(2),
                            palette.border_subtle,
                        );
                        if let Some(Some(ms)) = measured {
                            if ms > 0 {
                                let ratio = (ms as f32 / 1200.0).clamp(0.08, 1.0);
                                let fill_rect =
                                    Rect::from_min_size(track_rect.min, vec2(TRACK_W * ratio, 4.0));
                                ui.painter().rect_filled(
                                    fill_rect,
                                    CornerRadius::same(2),
                                    tint_fill(dot_col, if palette.is_dark { 0.90 } else { 0.85 }),
                                );
                            }
                        }

                        // Fixed 72 x 20 px Macaron status / latency pill
                        let (pill_txt, is_mono) = match measured {
                            Some(Some(ms @ 1..=u32::MAX)) => (format!("{ms} ms"), true),
                            Some(None) | Some(Some(0)) => (
                                if i18n.is_zh() {
                                    "超时".to_string()
                                } else {
                                    "Timeout".to_string()
                                },
                                false,
                            ),
                            None if testing => (
                                if i18n.is_zh() {
                                    "测速中...".to_string()
                                } else {
                                    "Testing...".to_string()
                                },
                                false,
                            ),
                            None => ("--".to_string(), true),
                        };
                        let (pill_bg, pill_border, pill_fg) = match triad_opt {
                            Some(triad) => (triad.wash, triad.border, triad.ink),
                            None => (palette.bg_card, palette.border_subtle, palette.text_muted),
                        };
                        let pill_rect = Rect::from_min_size(
                            pos2(track_rect.right() + 8.0, cy - PILL_H * 0.5),
                            vec2(PILL_W, PILL_H),
                        );
                        ui.painter().rect(
                            pill_rect,
                            CornerRadius::same(10),
                            pill_bg,
                            Stroke::new(1.0_f32, pill_border),
                            StrokeKind::Inside,
                        );
                        let pill_font = if is_mono {
                            FontId::monospace(FONT_MICRO)
                        } else {
                            FontId::proportional(FONT_MICRO)
                        };
                        ui.painter().text(
                            pill_rect.center(),
                            Align2::CENTER_CENTER,
                            pill_txt,
                            pill_font,
                            pill_fg,
                        );

                        // Optional custom target delete button
                        if *is_custom {
                            let btn_rect = Rect::from_min_size(
                                pos2(cell_rect.right() - right_pad - 24.0, cy - 12.0),
                                vec2(24.0, 24.0),
                            );
                            let mut btn_ui = ui.new_child(
                                UiBuilder::new()
                                    .id_salt((cell_id, "del"))
                                    .max_rect(btn_rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            if compact_ghost_button(
                                &mut btn_ui,
                                Some(VectorIcon::Close),
                                "",
                                palette,
                            )
                            .on_hover_text(if i18n.is_zh() {
                                "移除自定义站点"
                            } else {
                                "Remove custom site"
                            })
                            .clicked()
                            {
                                let _ = cmd_tx.send(CoreCommand::RemoveNetworkLatencyTarget {
                                    url: target.url.clone(),
                                });
                            }
                        }

                        // Left site name (FONT_BODY strong) + concise hostname (FONT_MICRO mono muted)
                        let left_text_x = cell_rect.left() + 24.0;
                        let left_max_w = (cluster_left - left_text_x - 8.0).max(56.0);
                        let left_rect = Rect::from_min_size(
                            pos2(left_text_x, cell_rect.top() + 4.0),
                            vec2(left_max_w, CELL_H - 8.0),
                        );
                        let mut left_ui = ui.new_child(
                            UiBuilder::new()
                                .id_salt((cell_id, "lbl"))
                                .max_rect(left_rect)
                                .layout(Layout::left_to_right(Align::Center)),
                        );
                        left_ui.spacing_mut().item_spacing.x = 7.0;
                        left_ui.add(
                            Label::new(
                                RichText::new(&target.name)
                                    .size(FONT_BODY)
                                    .strong()
                                    .color(palette.text_primary),
                            )
                            .truncate(),
                        );
                        let concise_host = extract_concise_host(&target.url);
                        if left_ui.available_width() > 36.0 {
                            left_ui.add(
                                Label::new(
                                    RichText::new(concise_host)
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_muted),
                                )
                                .truncate(),
                            );
                        }
                    }

                    cell_resp.on_hover_text(&target.url);
                }

                ui.allocate_rect(
                    Rect::from_min_size(row_origin, vec2(avail_w, CELL_H)),
                    Sense::hover(),
                );
                if r_idx + 1 < total_rows {
                    ui.add_space((ROW_GAP - parent_spacing_y).max(0.0));
                }
            }

            ui.add_space(10.0);

            // Bottom single-line 30.0px custom site addition bar
            let add_lbl = if i18n.is_zh() {
                "添加站点"
            } else {
                "Add Site"
            };
            let add_btn_w =
                measure_button_width(ui, Some(VectorIcon::Plus), add_lbl, CONTROL_HEIGHT);
            let valid_url = self.new_target_url.trim().starts_with("https://")
                || self.new_target_url.trim().starts_with("http://");
            let mut submit_add = false;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                text_input_box(
                    ui,
                    &mut self.new_target_name,
                    if i18n.is_zh() {
                        "站点名称 (如 OpenAI)"
                    } else {
                        "Site name (e.g. OpenAI)"
                    },
                    175.0,
                    palette,
                );
                let url_w = (ui.available_width() - add_btn_w - 8.0).max(120.0);
                let url_resp = text_input_box(
                    ui,
                    &mut self.new_target_url,
                    "https://example.com/generate_204",
                    url_w,
                    palette,
                );
                if valid_url && url_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit_add = true;
                }
                ui.add_enabled_ui(valid_url, |ui| {
                    if icon_secondary_button(ui, Some(VectorIcon::Plus), add_lbl, palette).clicked()
                    {
                        submit_add = true;
                    }
                });
            });

            if submit_add && valid_url {
                let url = self.new_target_url.trim().to_string();
                let name = if self.new_target_name.trim().is_empty() {
                    extract_concise_host(&url).to_string()
                } else {
                    self.new_target_name.trim().to_string()
                };
                let _ = cmd_tx.send(CoreCommand::AddNetworkLatencyTarget(NetworkLatencyTarget {
                    name,
                    url,
                }));
                let _ = cmd_tx.send(CoreCommand::RunNetworkLatencyProbe);
                self.new_target_name.clear();
                self.new_target_url.clear();
            }
        });
    }

    fn render_exit_ip_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
        win_ctrl: &Arc<dyn WindowController>,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let active_provider = snap
                .network_probe
                .ip_info
                .as_ref()
                .map(|i| i.provider)
                .unwrap_or(snap.app_config.network_ip_provider);

            let loading = snap.network_probe.ip_loading;
            let refresh_lbl = if loading {
                if i18n.is_zh() {
                    "检测中..."
                } else {
                    "Probing..."
                }
            } else if i18n.is_zh() {
                "刷新检测"
            } else {
                "Refresh"
            };
            let right_w =
                measure_button_width(ui, Some(VectorIcon::Refresh), refresh_lbl, CONTROL_HEIGHT);

            // Row 1: split_row with title + Refresh button
            split_row(
                ui,
                "cp_exit_ip_header",
                CONTROL_HEIGHT,
                right_w,
                380.0,
                |ui, _left_w| {
                    icon_title(
                        ui,
                        VectorIcon::Globe,
                        palette.accent,
                        if i18n.is_zh() {
                            "出口 IP 与纯净度"
                        } else {
                            "Exit IP & Purity"
                        },
                        FONT_TITLE,
                        palette.text_primary,
                    );
                },
                |ui| {
                    ui.add_enabled_ui(!loading, |ui| {
                        if icon_secondary_button(
                            ui,
                            Some(VectorIcon::Refresh),
                            refresh_lbl,
                            palette,
                        )
                        .clicked()
                        {
                            self.ip_err_tracker.reset();
                            let _ = cmd_tx.send(CoreCommand::RunExitIpProbe(Some(active_provider)));
                        }
                    });
                },
            );

            ui.add_space(8.0);

            // Row 2: 5 GeoIP data providers segmented_control
            let provider_options: [(IpProviderKind, &str); 5] = [
                (IpProviderKind::IpSb, IpProviderKind::IpSb.display_name()),
                (
                    IpProviderKind::IpWhoIs,
                    IpProviderKind::IpWhoIs.display_name(),
                ),
                (
                    IpProviderKind::IpApiIs,
                    IpProviderKind::IpApiIs.display_name(),
                ),
                (
                    IpProviderKind::InternetData,
                    IpProviderKind::InternetData.display_name(),
                ),
                (
                    IpProviderKind::Ip2Location,
                    IpProviderKind::Ip2Location.display_name(),
                ),
            ];
            if let Some(next_provider) =
                segmented_control(ui, active_provider, &provider_options, palette)
            {
                self.ip_err_tracker.reset();
                let _ = cmd_tx.send(CoreCommand::RunExitIpProbe(Some(next_provider)));
            }

            if self
                .ip_err_tracker
                .would_show(snap.network_probe.ip_error.as_deref(), Some(12.0))
            {
                ui.add_space(10.0);
            }
            dismissible_notice_banner(
                ui,
                "cp_network_ip_err_notice",
                &mut self.ip_err_tracker,
                VectorIcon::AlertTriangle,
                snap.network_probe.ip_error.as_deref(),
                palette.sakura,
                Some(12.0),
                snap.app_config.disable_animations,
            );

            ui.add_space(12.0);

            if let Some(ref info) = snap.network_probe.ip_info {
                render_ip_geo_panel(ui, info, &mut self.mask_exit_ip, palette, i18n, win_ctrl);
            } else if loading {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "正在通过代理出口查询 IP 地理位置与 ASN 风险特征..."
                    } else {
                        "Querying exit IP geolocation and ASN purity via outbound proxy..."
                    })
                    .size(FONT_CAPTION)
                    .color(palette.text_secondary),
                );
            } else {
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "选择上方数据源或点击「刷新检测」获取当前代理出口 IP 信息。"
                    } else {
                        "Select a provider above or click Refresh to inspect your exit IP."
                    })
                    .size(FONT_CAPTION)
                    .color(palette.text_muted),
                );
            }
        });
    }

    fn render_live_topology_card(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
    ) {
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let source_conns: &[ConnectionItem] = if self.topology_paused {
                &self.frozen_topology_conns
            } else {
                &snap.connections.connections
            };

            let fp = compute_topology_fingerprint(source_conns, self.topology_paused);
            if fp != self.cached_topo_fingerprint {
                let (roots, stats) = build_five_tier_topology(source_conns);
                self.cached_topo_roots = roots;
                self.cached_topo_stats = stats;
                self.cached_topo_fingerprint = fp;
            }
            let stats = self.cached_topo_stats.clone();

            // Header Row 1: split_row (left: icon_title + compact stats; right: Pause/Resume + Expand/Collapse Rules + Reset View)
            let pause_icon = if self.topology_paused {
                VectorIcon::Play
            } else {
                VectorIcon::Pause
            };
            let pause_lbl = if self.topology_paused {
                if i18n.is_zh() {
                    "继续"
                } else {
                    "Resume"
                }
            } else if i18n.is_zh() {
                "暂停"
            } else {
                "Pause"
            };
            let rules_lbl = if self.topo_collapse.rules_expanded_by_default {
                if i18n.is_zh() {
                    "折叠规则"
                } else {
                    "Collapse Rules"
                }
            } else if i18n.is_zh() {
                "展开规则"
            } else {
                "Expand Rules"
            };
            let reset_lbl = if i18n.is_zh() {
                "重置视图"
            } else {
                "Reset View"
            };

            let btn1_w = measure_button_width(ui, Some(pause_icon), pause_lbl, CONTROL_HEIGHT);
            let btn2_w = measure_button_width(ui, None, rules_lbl, CONTROL_HEIGHT);
            let btn3_w =
                measure_button_width(ui, Some(VectorIcon::Refresh), reset_lbl, CONTROL_HEIGHT);
            let right_w = btn1_w + btn2_w + btn3_w + 12.0;

            let stats_summary = if i18n.is_zh() {
                format!(
                    "{} 客户端 · {} 规则 · {} 代理组 · {} 节点 · {}",
                    stats.client_count,
                    stats.rule_count,
                    stats.group_count,
                    stats.proxy_count,
                    format_bytes(stats.total_bytes)
                )
            } else {
                format!(
                    "{} Clients · {} Rules · {} Groups · {} Nodes · {}",
                    stats.client_count,
                    stats.rule_count,
                    stats.group_count,
                    stats.proxy_count,
                    format_bytes(stats.total_bytes)
                )
            };

            let mut toggle_pause_clicked = false;
            let mut toggle_rules_clicked = false;
            let mut reset_view_clicked = false;

            split_row(
                ui,
                "cp_bezier_topology_header",
                CONTROL_HEIGHT,
                right_w,
                560.0,
                |ui, _left_w| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    icon_title(
                        ui,
                        VectorIcon::Topology,
                        palette.success,
                        if i18n.is_zh() {
                            "网络拓扑"
                        } else {
                            "Network Topology"
                        },
                        FONT_TITLE,
                        palette.text_primary,
                    );
                    if self.topology_paused {
                        status_dot_badge(
                            ui,
                            if i18n.is_zh() { "已暂停" } else { "Paused" },
                            palette.warning,
                            palette,
                        );
                    }
                    if ui.available_width() > 60.0 {
                        ui.add(
                            Label::new(
                                RichText::new(&stats_summary)
                                    .size(FONT_CAPTION)
                                    .color(palette.text_secondary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&stats_summary);
                    }
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if icon_secondary_button(ui, Some(pause_icon), pause_lbl, palette).clicked() {
                        toggle_pause_clicked = true;
                    }
                    if icon_secondary_button(ui, None, rules_lbl, palette).clicked() {
                        toggle_rules_clicked = true;
                    }
                    if icon_ghost_button(ui, Some(VectorIcon::Refresh), reset_lbl, palette)
                        .clicked()
                    {
                        reset_view_clicked = true;
                    }
                },
            );

            if toggle_pause_clicked {
                self.topology_paused = !self.topology_paused;
                if self.topology_paused {
                    self.frozen_topology_conns = snap.connections.connections.clone();
                } else {
                    self.frozen_topology_conns.clear();
                }
            }
            if toggle_rules_clicked {
                self.topo_collapse.toggle_all_rules();
            }
            if reset_view_clicked {
                self.topo_collapse.reset();
                self.topo_reset_scroll = true;
            }

            ui.add_space(8.0);

            // Header Row 2: 5-color geometric vector icon legend bar (13x13px ui_icon + FONT_CAPTION)
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for tier in TopoTier::ALL {
                    ui.allocate_ui_with_layout(
                        vec2(0.0, 18.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.5;
                            ui_icon(ui, tier.icon(), 13.0, tier.color(palette));
                            ui.label(
                                RichText::new(tier.legend_label(i18n.is_zh()))
                                    .size(FONT_CAPTION)
                                    .color(palette.text_secondary),
                            );
                        },
                    );
                }
            });

            ui.add_space(10.0);

            if self.cached_topo_roots.is_empty() {
                Frame::new()
                    .fill(palette.bg_panel)
                    .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(16, 36))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui_icon(ui, VectorIcon::Topology, 26.0, palette.text_muted);
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(if i18n.is_zh() {
                                    "等待活跃网络连接数据，产生流量后将实时呈现五级交互式路由拓扑图"
                                } else {
                                    "Waiting for active connections to render live 5-tier Bezier routing topology"
                                })
                                .size(FONT_CAPTION)
                                .color(palette.text_muted),
                            );
                        });
                    });
                return;
            }

            let roots = std::mem::take(&mut self.cached_topo_roots);
            self.render_bezier_topology_canvas(
                ui,
                &roots,
                &stats,
                snap.app_config.disable_animations,
                palette,
                i18n,
            );
            self.cached_topo_roots = roots;
        });
    }

    fn render_bezier_topology_canvas(
        &mut self,
        ui: &mut Ui,
        roots: &[TopoDataNode],
        stats: &TopologySummaryStats,
        disable_animations: bool,
        palette: &ThemePalette,
        i18n: I18n,
    ) {
        // 1. Flatten visible tree according to collapse state & measure exact text Galleys
        let mut nodes: Vec<LayoutTopoNode> = Vec::new();
        let mut root_indices: Vec<usize> = Vec::with_capacity(roots.len());
        for (top_g_idx, group_node) in roots.iter().enumerate() {
            let idx = flatten_visible_topo_nodes(
                ui,
                group_node,
                None,
                top_g_idx,
                &self.topo_collapse,
                &mut nodes,
            );
            root_indices.push(idx);
        }

        if nodes.is_empty() {
            return;
        }

        // 2. Compute deterministic X coordinates per column & post-order DFS Y coordinates
        let (col_center_x, col_max_w, max_depth, tree_min_y, tree_max_y) =
            compute_topology_layout(&root_indices, &mut nodes);

        let avail_w = ui.available_width().max(320.0);
        let natural_tree_h = (tree_max_y - tree_min_y) + TOPO_TOP_PAD + TOPO_BOTTOM_PAD;
        let viewport_target_h = if self.active_tab == NetworkSubTab::Topology {
            (ui.available_height() - 12.0).max(400.0)
        } else {
            natural_tree_h.clamp(300.0, 500.0)
        };

        // Optical vertical centering when visible tree height is smaller than canvas viewport
        let usable_top = TOPO_STICKY_HEADER_H + 12.0;
        let usable_h = (viewport_target_h - usable_top - TOPO_BOTTOM_PAD).max(TOPO_NODE_H);
        let tree_span_h = (tree_max_y - tree_min_y).max(TOPO_NODE_H);
        if tree_span_h < usable_h {
            let shift_y = (usable_top + (usable_h - tree_span_h) * 0.5 - tree_min_y).max(0.0);
            for n in &mut nodes {
                n.center_y += shift_y;
            }
        }

        let max_bottom = nodes
            .iter()
            .map(|n| n.center_y + TOPO_NODE_H * 0.5)
            .fold(0.0_f32, f32::max);
        let canvas_h = (max_bottom + TOPO_BOTTOM_PAD).max(viewport_target_h);
        let right_edge = col_center_x[max_depth] + col_max_w[max_depth] * 0.5 + TOPO_PAD_X;
        let canvas_w = right_edge.max(avail_w);

        // Outer framed container for the 2D interactive canvas
        Frame::new()
            .fill(palette.bg_panel)
            .stroke(Stroke::new(1.0_f32, palette.border_subtle))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_width(avail_w);
                ui.set_max_height(viewport_target_h);

                let mut scroll = ScrollArea::both()
                    .id_salt("cp_live_bezier_topology_scroll")
                    .auto_shrink([false, false])
                    .drag_to_scroll(false)
                    .animated(false)
                    .max_height(viewport_target_h);
                if std::mem::take(&mut self.topo_reset_scroll) {
                    scroll = scroll
                        .horizontal_scroll_offset(0.0)
                        .vertical_scroll_offset(0.0);
                }

                let mut hovered_tooltip_idx: Option<usize> = None;

                scroll.show_viewport(ui, |ui, viewport| {
                    let (canvas_rect, canvas_resp) =
                        ui.allocate_exact_size(vec2(canvas_w, canvas_h), Sense::click_and_drag());

                    let sticky_rect = Rect::from_min_size(
                        pos2(
                            canvas_rect.left() + viewport.min.x,
                            canvas_rect.top() + viewport.min.y,
                        ),
                        vec2(viewport.width(), TOPO_STICKY_HEADER_H),
                    );

                    let screen_rect_of = |n: &LayoutTopoNode| -> Rect {
                        Rect::from_center_size(
                            pos2(
                                canvas_rect.left() + n.center_x,
                                canvas_rect.top() + n.center_y,
                            ),
                            vec2(n.width, TOPO_NODE_H),
                        )
                    };

                    // Hit-test hovered node below the sticky column header
                    let pointer_pos = ui.ctx().pointer_hover_pos();
                    let hovered_node: Option<usize> = if canvas_resp.hovered() {
                        pointer_pos.and_then(|pt| {
                            if pt.y <= sticky_rect.bottom() || !ui.clip_rect().contains(pt) {
                                return None;
                            }
                            nodes
                                .iter()
                                .enumerate()
                                .find(|(_, n)| screen_rect_of(n).contains(pt))
                                .map(|(idx, _)| idx)
                        })
                    } else {
                        None
                    };

                    // Left-button drag-to-pan decoupled from < 4.0px pure click collapse toggle
                    if ui.input(|i| i.pointer.primary_pressed()) && canvas_resp.hovered() {
                        self.topo_press_origin = ui.input(|i| i.pointer.press_origin());
                        self.topo_drag_dist = 0.0;
                        self.topo_pressed_node = hovered_node.map(|idx| nodes[idx].id.clone());
                    }

                    let primary_down = ui.input(|i| i.pointer.primary_down());
                    if primary_down && self.topo_press_origin.is_some() {
                        let delta = ui.input(|i| i.pointer.delta());
                        if let (Some(origin), Some(latest)) =
                            (self.topo_press_origin, ui.input(|i| i.pointer.latest_pos()))
                        {
                            self.topo_drag_dist = self.topo_drag_dist.max(origin.distance(latest));
                        } else {
                            self.topo_drag_dist += delta.length();
                        }

                        if self.topo_drag_dist >= 4.0 {
                            if delta != egui::Vec2::ZERO {
                                ui.scroll_with_delta(delta);
                            }
                            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                        }
                    } else if self.topo_press_origin.is_some()
                        && ui.input(|i| i.pointer.primary_released())
                    {
                        let clean_click = self.topo_drag_dist < 4.0;
                        let pressed_id = self.topo_pressed_node.take();
                        self.topo_press_origin = None;
                        self.topo_drag_dist = 0.0;
                        if clean_click {
                            if let Some(h_idx) = hovered_node {
                                if nodes[h_idx].has_expandable_children
                                    && pressed_id.as_deref() == Some(nodes[h_idx].id.as_str())
                                {
                                    self.topo_collapse
                                        .toggle_node(nodes[h_idx].tier, &nodes[h_idx].id);
                                }
                            }
                        }
                    } else if !primary_down {
                        self.topo_press_origin = None;
                        self.topo_pressed_node = None;
                        self.topo_drag_dist = 0.0;
                    }

                    if self.topo_drag_dist < 4.0 && canvas_resp.hovered() {
                        if let Some(h_idx) = hovered_node {
                            if nodes[h_idx].has_expandable_children {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            } else {
                                ui.ctx().set_cursor_icon(CursorIcon::Grab);
                            }
                            hovered_tooltip_idx = Some(h_idx);
                        } else {
                            ui.ctx().set_cursor_icon(CursorIcon::Grab);
                        }
                    }

                    // O(N) full-lineage (upstream ancestors + downstream descendants) trace on hover
                    let in_lineage = compute_hover_lineage(&nodes, hovered_node);
                    let has_hover = hovered_node.is_some();

                    let vis_clip = ui.clip_rect();
                    let painter = ui.painter_at(vis_clip);

                    // Subtle vertical column guide lines
                    for &cx_local in col_center_x.iter().take(max_depth + 1).skip(1) {
                        let gx = canvas_rect.left() + cx_local;
                        if gx >= vis_clip.left() - 2.0 && gx <= vis_clip.right() + 2.0 {
                            painter.line_segment(
                                [
                                    pos2(gx, sticky_rect.bottom()),
                                    pos2(gx, vis_clip.bottom().min(canvas_rect.bottom())),
                                ],
                                Stroke::new(
                                    1.0_f32,
                                    tint_fill(
                                        palette.border_subtle,
                                        if palette.is_dark { 0.45 } else { 0.55 },
                                    ),
                                ),
                            );
                        }
                    }

                    // Two-pass GPU Cubic Bezier links using harmonized MacaronTriad ribbons
                    // Pass 1: Non-highlighted (or all default-state) smooth Macaron gradient ribbons
                    for (p_idx, parent) in nodes.iter().enumerate() {
                        let p_rect = screen_rect_of(parent);
                        let p_triad = node_topo_triad(parent.tier, &parent.name, palette);
                        for &c_idx in &parent.children {
                            if has_hover && in_lineage[p_idx] && in_lineage[c_idx] {
                                continue;
                            }
                            let child = &nodes[c_idx];
                            let c_rect = screen_rect_of(child);
                            let edge_bounds = p_rect.union(c_rect);
                            if !vis_clip.intersects(edge_bounds) {
                                continue;
                            }

                            let sx = p_rect.right();
                            let sy = p_rect.center().y;
                            let tx = c_rect.left();
                            let ty = c_rect.center().y;
                            let mx = (sx + tx) * 0.5;
                            let pts = [pos2(sx, sy), pos2(mx, sy), pos2(mx, ty), pos2(tx, ty)];
                            let stroke_w: f32 =
                                (child.connections as f32 / 5.0_f32).clamp(1.2_f32, 4.0_f32);

                            let c_triad = node_topo_triad(child.tier, &child.name, palette);
                            let (c0, c1) = if has_hover {
                                let dim_alpha = if palette.is_dark { 0.22 } else { 0.26 };
                                (
                                    tint_fill(p_triad.border, dim_alpha),
                                    tint_fill(c_triad.border, dim_alpha),
                                )
                            } else {
                                let mix = if palette.is_dark { 0.28 } else { 0.22 };
                                let alpha = if palette.is_dark { 0.72 } else { 0.82 };
                                (
                                    tint_fill(
                                        lerp_color32(p_triad.border, p_triad.ink, mix),
                                        alpha,
                                    ),
                                    tint_fill(
                                        lerp_color32(c_triad.border, c_triad.ink, mix),
                                        alpha,
                                    ),
                                )
                            };
                            let span = (tx - sx).max(1.0_f32);
                            let stroke = PathStroke::new_uv(stroke_w, move |_r, pos| {
                                lerp_color32(c0, c1, ((pos.x - sx) / span).clamp(0.0, 1.0))
                            });
                            painter.add(Shape::CubicBezier(CubicBezierShape::from_points_stroke(
                                pts,
                                false,
                                Color32::TRANSPARENT,
                                stroke,
                            )));
                        }
                    }

                    // Pass 2: Highlighted full-lineage Bezier curves (soft Macaron halo + ink gradient + active pulse dot)
                    let mut any_active_pulse = false;
                    let anim_time = ui.input(|i| i.time) as f32;
                    if has_hover {
                        for (p_idx, parent) in nodes.iter().enumerate() {
                            if !in_lineage[p_idx] {
                                continue;
                            }
                            let p_rect = screen_rect_of(parent);
                            let p_triad = node_topo_triad(parent.tier, &parent.name, palette);
                            for &c_idx in &parent.children {
                                if !in_lineage[c_idx] {
                                    continue;
                                }
                                let child = &nodes[c_idx];
                                let c_rect = screen_rect_of(child);
                                let edge_bounds = p_rect.union(c_rect).expand(8.0);
                                if !vis_clip.intersects(edge_bounds) {
                                    continue;
                                }

                                let sx = p_rect.right();
                                let sy = p_rect.center().y;
                                let tx = c_rect.left();
                                let ty = c_rect.center().y;
                                let mx = (sx + tx) * 0.5;
                                let pts = [pos2(sx, sy), pos2(mx, sy), pos2(mx, ty), pos2(tx, ty)];
                                let base_w: f32 =
                                    (child.connections as f32 / 5.0_f32).clamp(1.2_f32, 4.0_f32);
                                let c_triad = node_topo_triad(child.tier, &child.name, palette);
                                let span = (tx - sx).max(1.0_f32);

                                // Underlying soft Macaron pastel halo curve
                                let halo_alpha = if palette.is_dark { 0.32 } else { 0.42 };
                                let g0 = tint_fill(p_triad.border, halo_alpha);
                                let g1 = tint_fill(c_triad.border, halo_alpha);
                                let glow_w: f32 = base_w + 3.8_f32;
                                painter.add(Shape::CubicBezier(
                                    CubicBezierShape::from_points_stroke(
                                        pts,
                                        false,
                                        Color32::TRANSPARENT,
                                        PathStroke::new_uv(glow_w, move |_r, pos| {
                                            lerp_color32(
                                                g0,
                                                g1,
                                                ((pos.x - sx) / span).clamp(0.0, 1.0),
                                            )
                                        }),
                                    ),
                                ));

                                // Primary highlighted Macaron ink gradient curve
                                let h0 = tint_fill(p_triad.ink, 0.94);
                                let h1 = tint_fill(c_triad.ink, 0.94);
                                let hi_w: f32 = (base_w + 0.6_f32).min(4.6_f32);
                                let hi_bezier = CubicBezierShape::from_points_stroke(
                                    pts,
                                    false,
                                    Color32::TRANSPARENT,
                                    PathStroke::new_uv(hi_w, move |_r, pos| {
                                        lerp_color32(h0, h1, ((pos.x - sx) / span).clamp(0.0, 1.0))
                                    }),
                                );

                                // Flowing pulse light dot when live throughput is active on this branch
                                let live_bps =
                                    child.download_speed.saturating_add(child.upload_speed);
                                if live_bps > 0 && !self.topology_paused && !disable_animations {
                                    any_active_pulse = true;
                                    let t = (anim_time * 0.78 + (c_idx as f32) * 0.19).fract();
                                    let sample_pt = hi_bezier.sample(t);
                                    let pulse_col = lerp_color32(p_triad.ink, c_triad.ink, t);
                                    painter.add(Shape::CubicBezier(hi_bezier));
                                    painter.circle_filled(
                                        sample_pt,
                                        4.6,
                                        tint_fill(pulse_col, 0.34),
                                    );
                                    painter.circle_filled(sample_pt, 2.3, palette.bg_card);
                                } else {
                                    painter.add(Shape::CubicBezier(hi_bezier));
                                }
                            }
                        }
                    }

                    if any_active_pulse {
                        ui.ctx().request_repaint_after(Duration::from_millis(33));
                    }

                    // Render visible Macaron node cards
                    for (idx, node) in nodes.iter().enumerate() {
                        let n_rect = screen_rect_of(node);
                        if !vis_clip.intersects(n_rect.expand(4.0)) {
                            continue;
                        }

                        let triad = node_topo_triad(node.tier, &node.name, palette);
                        let is_hovered = hovered_node == Some(idx);
                        let is_hi = has_hover && in_lineage[idx];
                        let is_dim = has_hover && !in_lineage[idx];

                        // 1. Opaque Macaron triad wash fill + crisp border (masks Bezier links underneath)
                        let card_fill = if is_dim {
                            lerp_color32(palette.bg_card, triad.wash, 0.30)
                        } else {
                            triad.wash
                        };
                        let stroke = if is_hovered {
                            Stroke::new(1.8_f32, triad.ink)
                        } else if is_hi {
                            Stroke::new(1.5_f32, triad.ink)
                        } else if is_dim {
                            Stroke::new(1.0_f32, tint_fill(triad.border, 0.42))
                        } else {
                            Stroke::new(1.1_f32, triad.border)
                        };

                        if is_hovered {
                            painter.rect_stroke(
                                n_rect.expand(1.5),
                                CornerRadius::same(10),
                                Stroke::new(1.5_f32, tint_fill(triad.ink, 0.24)),
                                StrokeKind::Outside,
                            );
                        }

                        painter.rect(
                            n_rect,
                            CornerRadius::same(9),
                            card_fill,
                            stroke,
                            StrokeKind::Inside,
                        );

                        // 2. Node label Galley
                        let text_col = if is_dim {
                            tint_fill(palette.text_primary, 0.42)
                        } else {
                            palette.text_primary
                        };
                        let label_pos = pos2(
                            n_rect.left() + 10.0,
                            n_rect.center().y - node.label_galley.size().y * 0.5,
                        );
                        painter.galley(label_pos, node.label_galley.clone(), text_col);

                        // 3. Connection count mini-capsule (lifted cream/cocoa pill with triad ink)
                        let badge_x = n_rect.left() + 10.0 + node.label_galley.size().x + 7.0;
                        let badge_rect = Rect::from_min_size(
                            pos2(badge_x, n_rect.center().y - 8.0),
                            vec2(node.badge_w, 16.0),
                        );
                        let badge_fill = if is_dim {
                            tint_fill(palette.bg_card, 0.60)
                        } else {
                            palette.bg_card
                        };
                        let badge_stroke = Stroke::new(
                            1.0_f32,
                            if is_dim {
                                tint_fill(triad.border, 0.35)
                            } else {
                                triad.border
                            },
                        );
                        painter.rect(
                            badge_rect,
                            CornerRadius::same(8),
                            badge_fill,
                            badge_stroke,
                            StrokeKind::Inside,
                        );
                        let cnt_col = if is_dim {
                            tint_fill(triad.ink, 0.42)
                        } else {
                            triad.ink
                        };
                        let cnt_pos = pos2(
                            badge_rect.center().x - node.count_galley.size().x * 0.5,
                            badge_rect.center().y - node.count_galley.size().y * 0.5,
                        );
                        painter.galley(cnt_pos, node.count_galley.clone(), cnt_col);

                        // 4. Pure geometric +/- 16x16 circle button on expandable nodes
                        if node.has_expandable_children {
                            let btn_center = pos2(n_rect.right() - 9.0 - 8.0, n_rect.center().y);
                            let (btn_fill, btn_border, sym_col) = if is_hovered {
                                (triad.ink, triad.ink, palette.bg_card)
                            } else if is_dim {
                                (
                                    tint_fill(palette.bg_card, 0.60),
                                    tint_fill(triad.border, 0.35),
                                    tint_fill(triad.ink, 0.40),
                                )
                            } else {
                                (palette.bg_card, triad.border, triad.ink)
                            };
                            painter.circle(
                                btn_center,
                                8.0,
                                btn_fill,
                                Stroke::new(1.0_f32, btn_border),
                            );
                            let sym_stroke = Stroke::new(1.4_f32, sym_col);
                            painter.line_segment(
                                [
                                    pos2(btn_center.x - 3.5, btn_center.y),
                                    pos2(btn_center.x + 3.5, btn_center.y),
                                ],
                                sym_stroke,
                            );
                            if node.collapsed {
                                painter.line_segment(
                                    [
                                        pos2(btn_center.x, btn_center.y - 3.5),
                                        pos2(btn_center.x, btn_center.y + 3.5),
                                    ],
                                    sym_stroke,
                                );
                            }
                        }
                    }

                    // Sticky top column header bar (horizontally aligned to column centers, vertically pinned to viewport top)
                    let header_clip = vis_clip.intersect(sticky_rect);
                    if header_clip.is_positive() {
                        let hp = painter.with_clip_rect(header_clip);
                        hp.rect_filled(
                            sticky_rect,
                            CornerRadius::ZERO,
                            tint_fill(palette.bg_card, if palette.is_dark { 0.92 } else { 0.94 }),
                        );
                        hp.line_segment(
                            [
                                pos2(sticky_rect.left(), sticky_rect.bottom() - 0.5),
                                pos2(sticky_rect.right(), sticky_rect.bottom() - 0.5),
                            ],
                            Stroke::new(1.0_f32, palette.border_subtle),
                        );

                        for (d, &cx_local) in
                            col_center_x.iter().enumerate().take(max_depth + 1).skip(1)
                        {
                            let tier = TopoTier::from_depth(d);
                            let tier_col = tier.color(palette);
                            let title = tier.legend_label(i18n.is_zh());
                            let title_galley = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    title.to_string(),
                                    FontId::proportional(FONT_MICRO),
                                    Color32::PLACEHOLDER,
                                )
                            });
                            let icon_sz = 12.0;
                            let total_w = icon_sz + 4.5 + title_galley.size().x;
                            let start_x = canvas_rect.left() + cx_local - total_w * 0.5;
                            let cy = sticky_rect.center().y;
                            let ic_rect = Rect::from_min_size(
                                pos2(start_x, cy - icon_sz * 0.5),
                                vec2(icon_sz, icon_sz),
                            );
                            paint_icon(&hp, ic_rect, tier.icon(), tier_col);
                            hp.galley(
                                pos2(start_x + icon_sz + 4.5, cy - title_galley.size().y * 0.5),
                                title_galley,
                                palette.text_secondary,
                            );
                        }
                    }
                });

                // Floating structured Tooltip when hovering a node
                if let Some(h_idx) = hovered_tooltip_idx {
                    if let Some(pt) = ui.ctx().pointer_hover_pos() {
                        render_topology_node_tooltip(
                            ui.ctx(),
                            pt,
                            &nodes[h_idx],
                            stats,
                            palette,
                            i18n,
                        );
                    }
                }
            });
    }
}

/// Builds the 5-tier topology hierarchy (`Group -> Proxy -> Rule -> Client -> Port`)
/// and summary statistics from active connections.
pub fn build_five_tier_topology(
    conns: &[ConnectionItem],
) -> (Vec<TopoDataNode>, TopologySummaryStats) {
    let mut clients_set: HashSet<String> = HashSet::new();
    let mut rules_set: HashSet<String> = HashSet::new();
    let mut groups_set: HashSet<String> = HashSet::new();
    let mut proxies_set: HashSet<String> = HashSet::new();
    let mut total_bytes: u64 = 0;

    let mut group_map: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<TopoDataNode> = Vec::new();

    // Fast index lookup caches at each tier keyed by hierarchical node ID
    let mut proxy_idx_map: HashMap<String, usize> = HashMap::new();
    let mut rule_idx_map: HashMap<String, usize> = HashMap::new();
    let mut client_idx_map: HashMap<String, usize> = HashMap::new();
    let mut port_idx_map: HashMap<String, usize> = HashMap::new();

    for conn in conns {
        let proxy = conn
            .chains
            .first()
            .map(|s| non_empty_or(s, "Direct"))
            .unwrap_or("Direct");
        let group = if conn.chains.len() > 1 {
            non_empty_or(&conn.chains[1], "Direct")
        } else {
            proxy
        };
        let rule_base = non_empty_or(&conn.rule, "Direct");
        let full_rule = if conn.rule_payload.trim().is_empty() {
            rule_base.to_string()
        } else {
            format!("{}: {}", rule_base, conn.rule_payload.trim())
        };
        let client_ip = non_empty_or(&conn.metadata.source_ip, "Unknown");
        let src_port = non_empty_or(&conn.metadata.source_port, "Unknown");

        clients_set.insert(client_ip.to_string());
        rules_set.insert(full_rule.clone());
        groups_set.insert(group.to_string());
        proxies_set.insert(proxy.to_string());
        total_bytes = total_bytes.saturating_add(conn.download.saturating_add(conn.upload));

        // Tier 1: Group
        let g_id = format!("group-{group}");
        let g_idx = *group_map.entry(g_id.clone()).or_insert_with(|| {
            let idx = groups.len();
            groups.push(TopoDataNode::new(g_id, group.to_string(), TopoTier::Group));
            idx
        });
        groups[g_idx].record_connection(conn);

        // Tier 2: Proxy
        let p_id = format!("proxy-{group}-{proxy}");
        let p_idx = *proxy_idx_map.entry(p_id.clone()).or_insert_with(|| {
            let idx = groups[g_idx].children.len();
            groups[g_idx].children.push(TopoDataNode::new(
                p_id,
                proxy.to_string(),
                TopoTier::Proxy,
            ));
            idx
        });
        let proxy_node = &mut groups[g_idx].children[p_idx];
        proxy_node.record_connection(conn);

        // Tier 3: Rule
        let r_id = format!("rule-{group}-{proxy}-{full_rule}");
        let r_idx = *rule_idx_map.entry(r_id.clone()).or_insert_with(|| {
            let idx = proxy_node.children.len();
            proxy_node
                .children
                .push(TopoDataNode::new(r_id, full_rule.clone(), TopoTier::Rule));
            idx
        });
        let rule_node = &mut proxy_node.children[r_idx];
        rule_node.record_connection(conn);

        // Tier 4: Client IP
        let c_id = format!("client-{group}-{proxy}-{full_rule}-{client_ip}");
        let c_idx = *client_idx_map.entry(c_id.clone()).or_insert_with(|| {
            let idx = rule_node.children.len();
            rule_node.children.push(TopoDataNode::new(
                c_id,
                client_ip.to_string(),
                TopoTier::Client,
            ));
            idx
        });
        let client_node = &mut rule_node.children[c_idx];
        client_node.record_connection(conn);

        // Tier 5: Source Port (leaf)
        let port_id = format!("port-{group}-{proxy}-{full_rule}-{client_ip}-{src_port}");
        let port_idx = *port_idx_map.entry(port_id.clone()).or_insert_with(|| {
            let idx = client_node.children.len();
            client_node.children.push(TopoDataNode::new(
                port_id,
                src_port.to_string(),
                TopoTier::Port,
            ));
            idx
        });
        client_node.children[port_idx].record_connection(conn);
    }

    // Deterministic sort: (connections DESC, total_bytes DESC, name ASC) — zero speed jitter!
    for g in &mut groups {
        g.sort_recursive();
    }
    groups.sort_by(|a, b| {
        b.connections
            .cmp(&a.connections)
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.name.cmp(&b.name))
    });

    let stats = TopologySummaryStats {
        client_count: clients_set.len(),
        rule_count: rules_set.len(),
        group_count: groups_set.len(),
        proxy_count: proxies_set.len(),
        total_connections: conns.len(),
        total_bytes,
    };

    (groups, stats)
}

fn flatten_visible_topo_nodes(
    ui: &Ui,
    data: &TopoDataNode,
    parent: Option<usize>,
    top_group_idx: usize,
    collapse: &TopoCollapseState,
    arena: &mut Vec<LayoutTopoNode>,
) -> usize {
    let has_expandable = !data.children.is_empty();
    let is_collapsed = has_expandable && collapse.is_collapsed(data.tier, &data.id);

    let label_galley = layout_truncated_galley(
        ui,
        &data.name,
        FontId::proportional(FONT_CAPTION),
        TOPO_MAX_TEXT_W,
    );
    let count_str = data.connections.to_string();
    let count_galley = ui.fonts(|f| {
        f.layout_no_wrap(
            count_str,
            FontId::monospace(FONT_MICRO),
            Color32::PLACEHOLDER,
        )
    });
    let badge_w = (count_galley.size().x + 10.0).ceil().max(20.0);
    let toggle_w = if has_expandable { 6.0 + 16.0 } else { 0.0 };
    let width = (10.0 + label_galley.size().x + 7.0 + badge_w + toggle_w + 9.0)
        .ceil()
        .max(76.0);

    let my_idx = arena.len();
    arena.push(LayoutTopoNode {
        parent,
        children: Vec::new(),
        id: data.id.clone(),
        name: data.name.clone(),
        tier: data.tier,
        depth: data.tier.depth(),
        top_group_idx,
        has_expandable_children: has_expandable,
        collapsed: is_collapsed,
        connections: data.connections,
        total_bytes: data.total_bytes,
        upload_speed: data.upload_speed,
        download_speed: data.download_speed,
        processes: data.processes.clone(),
        sample_targets: data.sample_targets.clone(),
        label_galley,
        count_galley,
        badge_w,
        width,
        center_x: 0.0,
        center_y: 0.0,
    });

    if !is_collapsed {
        let mut child_indices = Vec::with_capacity(data.children.len());
        for child in &data.children {
            let c_idx =
                flatten_visible_topo_nodes(ui, child, Some(my_idx), top_group_idx, collapse, arena);
            child_indices.push(c_idx);
        }
        arena[my_idx].children = child_indices;
    }

    my_idx
}

fn compute_topology_layout(
    root_indices: &[usize],
    nodes: &mut [LayoutTopoNode],
) -> ([f32; 6], [f32; 6], usize, f32, f32) {
    let mut col_max_w = [0.0_f32; 6];
    let mut max_depth = 1usize;

    for n in nodes.iter() {
        let d = n.depth.clamp(1, 5);
        max_depth = max_depth.max(d);
        col_max_w[d] = col_max_w[d].max(n.width);
    }

    let mut col_center_x = [0.0_f32; 6];
    col_center_x[1] = TOPO_PAD_X + col_max_w[1] * 0.5;
    for d in 2..=max_depth {
        col_center_x[d] =
            col_center_x[d - 1] + col_max_w[d - 1] * 0.5 + TOPO_COL_GAP + col_max_w[d] * 0.5;
    }

    for n in nodes.iter_mut() {
        n.center_x = col_center_x[n.depth.clamp(1, 5)];
    }

    let mut next_leaf_y = TOPO_TOP_PAD + TOPO_NODE_H * 0.5;
    let mut prev_top_group: Option<usize> = None;

    fn assign_dfs_y(
        idx: usize,
        nodes: &mut [LayoutTopoNode],
        next_leaf_y: &mut f32,
        prev_top_group: &mut Option<usize>,
    ) {
        let children = nodes[idx].children.clone();
        if children.is_empty() {
            let my_group = nodes[idx].top_group_idx;
            if let Some(prev_g) = *prev_top_group {
                if prev_g != my_group {
                    *next_leaf_y += TOPO_GROUP_EXTRA_GAP;
                }
            }
            nodes[idx].center_y = *next_leaf_y;
            *prev_top_group = Some(my_group);
            *next_leaf_y += TOPO_ROW_STEP;
        } else {
            for &c_idx in &children {
                assign_dfs_y(c_idx, nodes, next_leaf_y, prev_top_group);
            }
            let first_y = nodes[children[0]].center_y;
            let last_y = nodes[children[children.len() - 1]].center_y;
            nodes[idx].center_y = (first_y + last_y) * 0.5;
        }
    }

    for &r_idx in root_indices {
        assign_dfs_y(r_idx, nodes, &mut next_leaf_y, &mut prev_top_group);
    }

    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for n in nodes.iter() {
        min_y = min_y.min(n.center_y - TOPO_NODE_H * 0.5);
        max_y = max_y.max(n.center_y + TOPO_NODE_H * 0.5);
    }

    (col_center_x, col_max_w, max_depth, min_y, max_y)
}

fn compute_hover_lineage(nodes: &[LayoutTopoNode], hovered: Option<usize>) -> Vec<bool> {
    let mut in_lineage = vec![false; nodes.len()];
    let Some(h_idx) = hovered else {
        return in_lineage;
    };
    if h_idx >= nodes.len() {
        return in_lineage;
    }

    in_lineage[h_idx] = true;

    // Trace upstream ancestors
    let mut cur = nodes[h_idx].parent;
    while let Some(p) = cur {
        in_lineage[p] = true;
        cur = nodes[p].parent;
    }

    // Trace downstream descendants
    let mut stack = nodes[h_idx].children.clone();
    while let Some(c) = stack.pop() {
        if !in_lineage[c] {
            in_lineage[c] = true;
            stack.extend_from_slice(&nodes[c].children);
        }
    }

    in_lineage
}

fn render_topology_node_tooltip(
    ctx: &egui::Context,
    pointer_pos: Pos2,
    node: &LayoutTopoNode,
    stats: &TopologySummaryStats,
    palette: &ThemePalette,
    i18n: I18n,
) {
    let screen = ctx.screen_rect();
    let tip_w = 290.0;
    let x = if pointer_pos.x + 16.0 + tip_w > screen.right() - 8.0 {
        (pointer_pos.x - tip_w - 12.0).max(screen.left() + 8.0)
    } else {
        pointer_pos.x + 16.0
    };
    let y = (pointer_pos.y + 14.0).min((screen.bottom() - 175.0).max(screen.top() + 8.0));

    egui::Area::new(Id::new("cp_topo_structured_tooltip"))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(pos2(x, y))
        .show(ctx, |ui| {
            Frame::new()
                .fill(palette.bg_card)
                .stroke(Stroke::new(1.0_f32, palette.border_strong))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(11))
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 18,
                    spread: 0,
                    color: Color32::from_black_alpha(if palette.is_dark { 130 } else { 26 }),
                })
                .show(ui, |ui| {
                    ui.set_max_width(tip_w);
                    ui.spacing_mut().item_spacing.y = 5.0;

                    let node_triad = node_topo_triad(node.tier, &node.name, palette);
                    let tier_col = node_triad.ink;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui_icon(ui, node.tier.icon(), 13.0, tier_col);
                        ui.label(
                            RichText::new(node.tier.legend_label(i18n.is_zh()))
                                .size(FONT_MICRO)
                                .strong()
                                .color(tier_col),
                        );
                    });

                    ui.label(
                        RichText::new(&node.name)
                            .size(FONT_BODY)
                            .strong()
                            .color(palette.text_primary),
                    );

                    let conn_pct = if stats.total_connections > 0 {
                        (node.connections as f64 / stats.total_connections as f64) * 100.0
                    } else {
                        0.0
                    };
                    let traffic_pct = if stats.total_bytes > 0 {
                        (node.total_bytes as f64 / stats.total_bytes as f64) * 100.0
                    } else {
                        0.0
                    };

                    let kv_rows: [(&str, String); 3] = [
                        (
                            if i18n.is_zh() {
                                "连接占比"
                            } else {
                                "Connections"
                            },
                            format!(
                                "{} / {} ({conn_pct:.1}%)",
                                node.connections, stats.total_connections
                            ),
                        ),
                        (
                            if i18n.is_zh() {
                                "实时速率"
                            } else {
                                "Live Speed"
                            },
                            format!(
                                "DL {}  ·  UL {}",
                                format_speed(node.download_speed),
                                format_speed(node.upload_speed)
                            ),
                        ),
                        (
                            if i18n.is_zh() {
                                "累计流量"
                            } else {
                                "Traffic"
                            },
                            format!("{} ({traffic_pct:.1}%)", format_bytes(node.total_bytes)),
                        ),
                    ];

                    for (k, v) in kv_rows {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{k}:"))
                                    .size(FONT_MICRO)
                                    .color(palette.text_muted),
                            );
                            ui.label(
                                RichText::new(v)
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.text_primary),
                            );
                        });
                    }

                    if !node.processes.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(if i18n.is_zh() {
                                    "关联进程:"
                                } else {
                                    "Processes:"
                                })
                                .size(FONT_MICRO)
                                .color(palette.text_muted),
                            );
                            ui.label(
                                RichText::new(node.processes.join(", "))
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.text_secondary),
                            );
                        });
                    }

                    if !node.sample_targets.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(if i18n.is_zh() {
                                    "采样目标:"
                                } else {
                                    "Targets:"
                                })
                                .size(FONT_MICRO)
                                .color(palette.text_muted),
                            );
                            ui.label(
                                RichText::new(node.sample_targets.join(", "))
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.text_secondary),
                            );
                        });
                    }

                    if node.has_expandable_children {
                        let action_hint = if node.collapsed {
                            if i18n.is_zh() {
                                "点击展开下级节点"
                            } else {
                                "Click to expand children"
                            }
                        } else if i18n.is_zh() {
                            "点击折叠下级节点"
                        } else {
                            "Click to collapse children"
                        };
                        ui.label(
                            RichText::new(action_hint)
                                .size(FONT_MICRO)
                                .color(palette.accent),
                        );
                    }
                });
        });
}

struct PipelineStageCard {
    icon: VectorIcon,
    triad: MacaronTriad,
    caption: String,
    title: String,
    subtitle: String,
    copy_text: String,
}

#[allow(clippy::too_many_arguments)]
fn render_route_preview_pipeline(
    ui: &mut Ui,
    outcome: &RoutePreviewOutcome,
    queried_process: &str,
    dns_answers_expanded: &mut bool,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    win_ctrl: &Arc<dyn WindowController>,
) {
    Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Build horizontal pipeline stages: Inbound -> Matched Rule -> Policy Group(s) -> Final Exit
            let mut stages: Vec<PipelineStageCard> = Vec::with_capacity(5);

            // Stage 1: Inbound Request
            let inbound_target = format!("{}:{}", outcome.query_target, outcome.dst_port);
            let proc_trimmed = queried_process.trim();
            let inbound_sub = if proc_trimmed.is_empty() {
                format!(
                    "{} · {}",
                    outcome.network.to_ascii_uppercase(),
                    i18n.mode_label(outcome.outbound_mode)
                )
            } else {
                format!(
                    "{} · {}",
                    outcome.network.to_ascii_uppercase(),
                    proc_trimmed
                )
            };
            stages.push(PipelineStageCard {
                icon: VectorIcon::Inbox,
                triad: palette.sky,
                caption: if i18n.is_zh() {
                    "入站请求".to_string()
                } else {
                    "INBOUND".to_string()
                },
                title: inbound_target.clone(),
                subtitle: inbound_sub,
                copy_text: inbound_target,
            });

            // Stage 2: Matched Rule
            let rule_caption = match outcome.matched_rule_index {
                Some(idx) => {
                    if i18n.is_zh() {
                        format!("命中规则 #{}", idx + 1)
                    } else {
                        format!("RULE #{}", idx + 1)
                    }
                }
                None => {
                    if i18n.is_zh() {
                        "命中规则".to_string()
                    } else {
                        "MATCHED RULE".to_string()
                    }
                }
            };
            let (rule_title, rule_sub, rule_copy) = if outcome.matched_rule_payload.is_empty() {
                (
                    outcome.matched_rule_type.clone(),
                    if i18n.is_zh() {
                        "全局/兜底匹配".to_string()
                    } else {
                        "Global / Final Match".to_string()
                    },
                    outcome.matched_rule_type.clone(),
                )
            } else {
                (
                    outcome.matched_rule_payload.clone(),
                    outcome.matched_rule_type.clone(),
                    format!(
                        "{},{}",
                        outcome.matched_rule_type, outcome.matched_rule_payload
                    ),
                )
            };
            stages.push(PipelineStageCard {
                icon: VectorIcon::Funnel,
                triad: palette.lavender,
                caption: rule_caption,
                title: rule_title,
                subtitle: rule_sub,
                copy_text: rule_copy,
            });

            // Stage 3..K: Policy Groups along outbound_chain
            for hop in &outcome.outbound_chain {
                if hop == &outcome.final_exit_node {
                    continue;
                }
                let group_meta = snap
                    .groups
                    .iter()
                    .find(|g| g.name == *hop)
                    .map(|g| {
                        format!(
                            "{} · {} {}",
                            g.group_type,
                            g.all.len(),
                            if i18n.is_zh() { "节点" } else { "nodes" }
                        )
                    })
                    .unwrap_or_else(|| {
                        if i18n.is_zh() {
                            "策略组".to_string()
                        } else {
                            "Policy Group".to_string()
                        }
                    });
                stages.push(PipelineStageCard {
                    icon: VectorIcon::Topology,
                    triad: palette.sky,
                    caption: if i18n.is_zh() {
                        "策略组".to_string()
                    } else {
                        "POLICY GROUP".to_string()
                    },
                    title: hop.clone(),
                    subtitle: group_meta,
                    copy_text: hop.clone(),
                });
            }

            // Final Stage: Landing Exit Node
            if !outcome.final_exit_node.is_empty() {
                let upper = outcome.final_exit_node.to_ascii_uppercase();
                let (exit_triad, exit_icon, exit_sub) = if upper == "DIRECT" {
                    (
                        palette.peach,
                        VectorIcon::Send,
                        if i18n.is_zh() {
                            "本地直连出站".to_string()
                        } else {
                            "Direct Outbound".to_string()
                        },
                    )
                } else if upper.contains("REJECT") || upper.contains("DROP") {
                    (
                        palette.sakura,
                        VectorIcon::Shield,
                        if i18n.is_zh() {
                            "连接拦截 / 丢弃".to_string()
                        } else {
                            "Blocked / Dropped".to_string()
                        },
                    )
                } else if let Some(node_view) = lookup_proxy_node(snap, &outcome.final_exit_node) {
                    let mut parts = Vec::with_capacity(3);
                    if !node_view.proxy_type.is_empty() {
                        parts.push(node_view.proxy_type.to_ascii_uppercase());
                    }
                    if let Some(ms) = node_view.delay_ms.filter(|&d| d > 0) {
                        parts.push(format!("{ms} ms"));
                    }
                    if node_view.udp {
                        parts.push("UDP".to_string());
                    }
                    let sub = if parts.is_empty() {
                        if i18n.is_zh() {
                            "代理落地节点".to_string()
                        } else {
                            "Outbound Proxy".to_string()
                        }
                    } else {
                        parts.join(" · ")
                    };
                    (palette.mint, VectorIcon::Server, sub)
                } else {
                    (
                        palette.mint,
                        VectorIcon::Server,
                        if i18n.is_zh() {
                            "代理落地节点".to_string()
                        } else {
                            "Outbound Proxy".to_string()
                        },
                    )
                };

                stages.push(PipelineStageCard {
                    icon: exit_icon,
                    triad: exit_triad,
                    caption: if i18n.is_zh() {
                        "落地出口".to_string()
                    } else {
                        "FINAL EXIT".to_string()
                    },
                    title: outcome.final_exit_node.clone(),
                    subtitle: exit_sub,
                    copy_text: outcome.final_exit_node.clone(),
                });
            }

            // GPU-rendered horizontal visual pipeline inside ScrollArea::horizontal()
            const STAGE_H: f32 = 82.0;
            const ARROW_GAP: f32 = 30.0;

            ScrollArea::horizontal()
                .id_salt("cp_route_preview_horizontal_pipeline")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut measured_widths: Vec<f32> = Vec::with_capacity(stages.len());
                    for st in &stages {
                        let t_w =
                            WidgetText::from(RichText::new(&st.title).size(FONT_BODY).strong())
                                .into_galley(
                                    ui,
                                    Some(TextWrapMode::Extend),
                                    f32::INFINITY,
                                    TextStyle::Body,
                                )
                                .size()
                                .x;
                        let s_w = WidgetText::from(
                            RichText::new(&st.subtitle).size(FONT_MICRO).monospace(),
                        )
                        .into_galley(
                            ui,
                            Some(TextWrapMode::Extend),
                            f32::INFINITY,
                            TextStyle::Monospace,
                        )
                        .size()
                        .x;
                        let c_w =
                            WidgetText::from(RichText::new(&st.caption).size(FONT_MICRO).strong())
                                .into_galley(
                                    ui,
                                    Some(TextWrapMode::Extend),
                                    f32::INFINITY,
                                    TextStyle::Small,
                                )
                                .size()
                                .x
                                + 18.0;
                        measured_widths
                            .push((t_w.max(s_w).max(c_w) + 26.0).ceil().clamp(148.0, 260.0));
                    }

                    let total_w: f32 = measured_widths.iter().sum::<f32>()
                        + ARROW_GAP * (stages.len().saturating_sub(1) as f32);
                    let (row_rect, _) = ui.allocate_exact_size(
                        vec2(total_w.max(ui.available_width()), STAGE_H),
                        Sense::hover(),
                    );

                    let mut cur_x = row_rect.left();
                    for (idx, (st, &card_w)) in
                        stages.iter().zip(measured_widths.iter()).enumerate()
                    {
                        let card_rect =
                            Rect::from_min_size(pos2(cur_x, row_rect.top()), vec2(card_w, STAGE_H));
                        let resp = ui.interact(
                            card_rect,
                            Id::new(("cp_route_stage_card", idx)),
                            Sense::click(),
                        );
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            ui.ctx().copy_text(st.copy_text.clone());
                            let _ = win_ctrl.copy_to_clipboard(&st.copy_text);
                        }

                        if ui.is_rect_visible(card_rect) {
                            let border_col = if resp.hovered() {
                                st.triad.ink
                            } else {
                                st.triad.border
                            };
                            let fill_col = if resp.hovered() {
                                lerp_color32(palette.bg_card, st.triad.wash, 0.55)
                            } else {
                                palette.bg_card
                            };
                            ui.painter().rect(
                                card_rect,
                                CornerRadius::same(10),
                                fill_col,
                                Stroke::new(
                                    if resp.hovered() { 1.4_f32 } else { 1.0_f32 },
                                    border_col,
                                ),
                                StrokeKind::Inside,
                            );

                            // Left subtle Macaron semantic accent bar (3px wide on left edge)
                            let bar_rect = Rect::from_min_max(
                                pos2(card_rect.left() + 1.0, card_rect.top() + 10.0),
                                pos2(card_rect.left() + 3.5, card_rect.bottom() - 10.0),
                            );
                            ui.painter()
                                .rect_filled(bar_rect, CornerRadius::same(2), st.triad.ink);

                            // Generous balanced inner padding (65.0px usable height) + strict clip
                            let inner = Rect::from_min_max(
                                pos2(card_rect.left() + 12.0, card_rect.top() + 9.0),
                                pos2(card_rect.right() - 10.0, card_rect.bottom() - 8.0),
                            );
                            let mut c_ui = ui.new_child(
                                UiBuilder::new()
                                    .id_salt(("cp_route_stage_inner", idx))
                                    .max_rect(inner)
                                    .layout(Layout::top_down(Align::Min)),
                            );
                            c_ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                            c_ui.spacing_mut().item_spacing.y = 4.0;
                            let inner_w = inner.width().max(40.0);

                            // Row 1 (16px): icon + bold triad caption
                            let (cap_row, _) =
                                c_ui.allocate_exact_size(vec2(inner_w, 16.0), Sense::hover());
                            let cap_icon_rect = Rect::from_center_size(
                                pos2(cap_row.left() + 6.0, cap_row.center().y),
                                vec2(12.0, 12.0),
                            );
                            paint_icon(c_ui.painter(), cap_icon_rect, st.icon, st.triad.ink);
                            let cap_galley = WidgetText::from(
                                RichText::new(&st.caption)
                                    .size(FONT_MICRO)
                                    .strong()
                                    .color(st.triad.ink),
                            )
                            .into_galley(
                                &c_ui,
                                Some(TextWrapMode::Truncate),
                                (inner_w - 17.0).max(20.0),
                                TextStyle::Small,
                            );
                            c_ui.painter().galley(
                                pos2(
                                    cap_row.left() + 17.0,
                                    cap_row.center().y - cap_galley.size().y * 0.5,
                                ),
                                cap_galley,
                                st.triad.ink,
                            );

                            // Row 2 (18px): strong title
                            let (title_row, _) =
                                c_ui.allocate_exact_size(vec2(inner_w, 18.0), Sense::hover());
                            let title_galley = WidgetText::from(
                                RichText::new(&st.title)
                                    .size(FONT_BODY)
                                    .strong()
                                    .color(palette.text_primary),
                            )
                            .into_galley(
                                &c_ui,
                                Some(TextWrapMode::Truncate),
                                inner_w,
                                TextStyle::Body,
                            );
                            c_ui.painter().galley(
                                pos2(
                                    title_row.left(),
                                    title_row.center().y - title_galley.size().y * 0.5,
                                ),
                                title_galley,
                                palette.text_primary,
                            );

                            // Row 3 (16px): monospace subtitle
                            let (sub_row, _) =
                                c_ui.allocate_exact_size(vec2(inner_w, 16.0), Sense::hover());
                            let sub_galley = WidgetText::from(
                                RichText::new(&st.subtitle)
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.text_muted),
                            )
                            .into_galley(
                                &c_ui,
                                Some(TextWrapMode::Truncate),
                                inner_w,
                                TextStyle::Monospace,
                            );
                            c_ui.painter().galley(
                                pos2(
                                    sub_row.left(),
                                    sub_row.center().y - sub_galley.size().y * 0.5,
                                ),
                                sub_galley,
                                palette.text_muted,
                            );
                        }

                        resp.on_hover_text(if i18n.is_zh() {
                            format!("{}\n点击复制: {}", st.title, st.copy_text)
                        } else {
                            format!("{}\nClick to copy: {}", st.title, st.copy_text)
                        });

                        // GPU connector flowline + crisp arrowhead to next stage
                        if idx + 1 < stages.len() {
                            let ax0 = card_rect.right() + 4.0;
                            let ax1 = card_rect.right() + ARROW_GAP - 4.0;
                            let ay = card_rect.center().y;
                            paint_pipeline_arrow(
                                ui.painter(),
                                pos2(ax0, ay),
                                pos2(ax1, ay),
                                lerp_color32(st.triad.ink, stages[idx + 1].triad.ink, 0.5),
                                palette,
                            );
                        }

                        cur_x += card_w + ARROW_GAP;
                    }
                });

            ui.add_space(10.0);

            // Subtle hairline divider between pipeline and DNS chips
            let div_y = ui.cursor().min.y;
            ui.painter().line_segment(
                [
                    pos2(ui.max_rect().left(), div_y),
                    pos2(ui.max_rect().right(), div_y),
                ],
                Stroke::new(1.0_f32, palette.border_subtle),
            );
            ui.add_space(8.0);

            // Clean Collapsible & Deduplicated DNS Resolution Record Chips (click to copy IP/CNAME)
            const MAX_COLLAPSED_DNS: usize = 6;
            let mut seen_dns: HashSet<(u16, &str)> = HashSet::new();
            let deduped_answers: Vec<_> = outcome
                .dns_answers
                .iter()
                .filter(|ans| {
                    let data = ans.data.trim();
                    !data.is_empty() && seen_dns.insert((ans.record_type, data))
                })
                .collect();

            let mut seen_ips: HashSet<&str> = HashSet::new();
            let deduped_ips: Vec<&str> = if deduped_answers.is_empty() {
                outcome
                    .resolved_ips
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty() && seen_ips.insert(*s))
                    .collect()
            } else {
                Vec::new()
            };

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().item_spacing.y = 6.0;
                ui_icon(ui, VectorIcon::Globe, 13.0, palette.text_muted);
                ui.label(
                    RichText::new(if i18n.is_zh() {
                        "DNS 解析:"
                    } else {
                        "DNS Answers:"
                    })
                    .size(FONT_CAPTION)
                    .strong()
                    .color(palette.text_secondary),
                );

                if !deduped_answers.is_empty() {
                    let total = deduped_answers.len();
                    let summary_txt = if i18n.is_zh() {
                        format!("{total} 条记录")
                    } else {
                        format!("{total} records")
                    };
                    macaron_pill_badge(ui, &summary_txt, palette.sky);

                    let visible = if *dns_answers_expanded {
                        total
                    } else {
                        total.min(MAX_COLLAPSED_DNS)
                    };
                    for ans in deduped_answers.iter().take(visible) {
                        let rtype = match ans.record_type {
                            1 => "A".to_string(),
                            5 => "CNAME".to_string(),
                            28 => "AAAA".to_string(),
                            65 => "HTTPS".to_string(),
                            n => format!("TYPE{n}"),
                        };
                        let data = ans.data.trim();
                        let chip_txt = format!("{rtype}  {data}  ({}s)", ans.ttl);
                        if compact_secondary_button(ui, Some(VectorIcon::Copy), &chip_txt, palette)
                            .on_hover_text(if i18n.is_zh() {
                                format!("点击复制 {data}")
                            } else {
                                format!("Click to copy {data}")
                            })
                            .clicked()
                        {
                            ui.ctx().copy_text(data.to_string());
                            let _ = win_ctrl.copy_to_clipboard(data);
                        }
                    }

                    if total > MAX_COLLAPSED_DNS
                        && render_dns_expand_toggle_button(
                            ui,
                            *dns_answers_expanded,
                            total - MAX_COLLAPSED_DNS,
                            palette,
                            i18n,
                        )
                    {
                        *dns_answers_expanded = !*dns_answers_expanded;
                    }
                } else if !deduped_ips.is_empty() {
                    let total = deduped_ips.len();
                    let summary_txt = if i18n.is_zh() {
                        format!("{total} 条记录")
                    } else {
                        format!("{total} records")
                    };
                    macaron_pill_badge(ui, &summary_txt, palette.sky);

                    let visible = if *dns_answers_expanded {
                        total
                    } else {
                        total.min(MAX_COLLAPSED_DNS)
                    };
                    for &ip in deduped_ips.iter().take(visible) {
                        if compact_secondary_button(ui, Some(VectorIcon::Copy), ip, palette)
                            .on_hover_text(if i18n.is_zh() {
                                format!("点击复制 {ip}")
                            } else {
                                format!("Click to copy {ip}")
                            })
                            .clicked()
                        {
                            ui.ctx().copy_text(ip.to_string());
                            let _ = win_ctrl.copy_to_clipboard(ip);
                        }
                    }

                    if total > MAX_COLLAPSED_DNS
                        && render_dns_expand_toggle_button(
                            ui,
                            *dns_answers_expanded,
                            total - MAX_COLLAPSED_DNS,
                            palette,
                            i18n,
                        )
                    {
                        *dns_answers_expanded = !*dns_answers_expanded;
                    }
                } else if let Some(ref dns_err) = outcome.dns_error {
                    ui.label(
                        RichText::new(dns_err)
                            .size(FONT_MICRO)
                            .color(palette.warning),
                    );
                } else {
                    neutral_tag(
                        ui,
                        None,
                        if i18n.is_zh() {
                            "纯 IP 目标 / 未触发 DNS"
                        } else {
                            "Literal IP / No DNS Query"
                        },
                        palette,
                    );
                }
            });
        });
}

fn render_dns_expand_toggle_button(
    ui: &mut Ui,
    expanded: bool,
    hidden_count: usize,
    palette: &ThemePalette,
    i18n: I18n,
) -> bool {
    let label = if expanded {
        if i18n.is_zh() {
            "收起".to_string()
        } else {
            "Collapse".to_string()
        }
    } else if i18n.is_zh() {
        format!("+{hidden_count} 条更多")
    } else {
        format!("+{hidden_count} more")
    };
    let triad = palette.lavender;
    let galley = WidgetText::from(
        RichText::new(&label)
            .size(FONT_MICRO)
            .strong()
            .color(triad.ink),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let btn_w = (galley.size().x + 18.0).ceil().max(48.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(btn_w, 24.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() {
            lerp_color32(triad.wash, triad.border, 0.35)
        } else {
            triad.wash
        };
        let border = if resp.hovered() {
            triad.ink
        } else {
            triad.border
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            fill,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, triad.ink);
    }
    resp.clicked()
}

fn paint_pipeline_arrow(
    painter: &Painter,
    from: Pos2,
    to: Pos2,
    tone: Color32,
    palette: &ThemePalette,
) {
    let col = tint_fill(tone, if palette.is_dark { 0.72 } else { 0.65 });
    let stroke = Stroke::new(1.5_f32, col);
    painter.line_segment([from, pos2(to.x - 1.0, to.y)], stroke);
    painter.add(Shape::line(
        vec![
            pos2(to.x - 5.5, to.y - 4.2),
            to,
            pos2(to.x - 5.5, to.y + 4.2),
        ],
        stroke,
    ));
}

fn render_ip_geo_panel(
    ui: &mut Ui,
    info: &IpGeoInfo,
    mask_exit_ip: &mut bool,
    palette: &ThemePalette,
    i18n: I18n,
    win_ctrl: &Arc<dyn WindowController>,
) {
    // IP Main Row: FONT_DISPLAY (18.0px) strong monospace IP + status_dot_badge + Eye/EyeOff + Copy
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let shown_ip = if *mask_exit_ip {
            "••••••••••••"
        } else {
            info.ip.as_str()
        };
        ui.label(
            RichText::new(shown_ip)
                .size(FONT_DISPLAY)
                .strong()
                .monospace()
                .color(palette.text_primary),
        );

        let is_flagged = info.is_proxy.unwrap_or(false) || info.is_vpn.unwrap_or(false);
        let (badge_txt, badge_col) = if is_flagged {
            (
                if i18n.is_zh() {
                    "检测到代理 / 机房特征"
                } else {
                    "Proxy / Hosting Feature"
                },
                palette.warning,
            )
        } else {
            (
                if i18n.is_zh() {
                    "纯净住宅 / 常规 IP"
                } else {
                    "Clean Residential / Standard IP"
                },
                palette.success,
            )
        };
        status_dot_badge(ui, badge_txt, badge_col, palette);

        let eye_icon = if *mask_exit_ip {
            VectorIcon::Eye
        } else {
            VectorIcon::EyeOff
        };
        let eye_tip = if *mask_exit_ip {
            if i18n.is_zh() {
                "显示真实 IP"
            } else {
                "Reveal IP"
            }
        } else if i18n.is_zh() {
            "隐藏出口 IP"
        } else {
            "Mask IP"
        };
        if compact_ghost_button(ui, Some(eye_icon), "", palette)
            .on_hover_text(eye_tip)
            .clicked()
        {
            *mask_exit_ip = !*mask_exit_ip;
        }

        let copy_tip = if i18n.is_zh() {
            "复制出口 IP"
        } else {
            "Copy Exit IP"
        };
        if compact_ghost_button(ui, Some(VectorIcon::Copy), "", palette)
            .on_hover_text(copy_tip)
            .clicked()
        {
            ui.ctx().copy_text(info.ip.clone());
            let _ = win_ctrl.copy_to_clipboard(&info.ip);
        }
    });

    ui.add_space(10.0);

    let location = {
        let mut parts = Vec::new();
        if let Some(ref c) = info.country {
            if !c.trim().is_empty() {
                if let Some(ref cc) = info.country_code {
                    parts.push(format!("{c} ({cc})"));
                } else {
                    parts.push(c.clone());
                }
            }
        }
        if let Some(ref r) = info.region {
            if !r.trim().is_empty() {
                parts.push(r.clone());
            }
        }
        if let Some(ref city) = info.city {
            if !city.trim().is_empty() {
                parts.push(city.clone());
            }
        }
        if parts.is_empty() {
            "-".to_string()
        } else {
            parts.join(" · ")
        }
    };

    let tz_coord = {
        let tz = info.timezone.as_deref().unwrap_or("-");
        match (info.latitude, info.longitude) {
            (Some(lat), Some(lon)) => format!("{tz} ({lat:.2}, {lon:.2})"),
            _ => tz.to_string(),
        }
    };

    let asn_isp = {
        let mut parts = Vec::new();
        if let Some(asn) = info.asn {
            parts.push(format!("AS{asn}"));
        }
        if let Some(ref isp) = info.isp {
            if !isp.trim().is_empty() {
                parts.push(isp.clone());
            }
        }
        if let Some(ref org) = info.org {
            if !org.trim().is_empty() && info.isp.as_deref() != Some(org.as_str()) {
                parts.push(org.clone());
            }
        }
        if parts.is_empty() {
            "-".to_string()
        } else {
            parts.join(" · ")
        }
    };

    // 3 equal-height (56.0px), 0.0px top-delta Geo/ASN metadata tiles (eliminates 14px staircase bug)
    let fields: [(&str, &str); 3] = [
        (
            if i18n.is_zh() {
                "国家 / 地区 / 城市"
            } else {
                "Location"
            },
            location.as_str(),
        ),
        (
            if i18n.is_zh() {
                "时区与经纬度"
            } else {
                "Timezone & Coords"
            },
            tz_coord.as_str(),
        ),
        (
            if i18n.is_zh() {
                "ASN / 运营商组织"
            } else {
                "ASN / ISP / Org"
            },
            asn_isp.as_str(),
        ),
    ];

    info_tiles_grid(ui, "cp_exit_ip_geo_tiles_v2", &fields, 175.0, palette);
}

/// Resolves the harmonized [`MacaronTriad`] for a specific topology node, specializing Exit Nodes
/// (`TopoTier::Proxy`) so `DIRECT` renders in Peach and `REJECT`/`DROP` renders in Sakura.
fn node_topo_triad(tier: TopoTier, node_name: &str, palette: &ThemePalette) -> MacaronTriad {
    if tier == TopoTier::Proxy {
        let upper = node_name.trim().to_ascii_uppercase();
        if upper == "DIRECT" {
            return palette.peach;
        }
        if upper.contains("REJECT") || upper.contains("DROP") {
            return palette.sakura;
        }
        return palette.mint;
    }
    tier.triad(palette)
}

fn lookup_proxy_node<'a>(snap: &'a UiSnapshot, node_name: &str) -> Option<&'a ProxyNodeView> {
    snap.groups
        .iter()
        .flat_map(|g| g.all.iter())
        .find(|n| n.name == node_name)
}

fn lookup_target_latency(snap: &UiSnapshot, target: &NetworkLatencyTarget) -> Option<Option<u32>> {
    snap.network_probe
        .latency_results
        .get(&target.url)
        .or_else(|| snap.network_probe.latency_results.get(&target.name))
        .copied()
}

/// Website connectivity Macaron triad coloring:
/// - `< 150ms`: `palette.mint`
/// - `150..350ms`: `palette.sky`
/// - `350..800ms`: `palette.peach`
/// - `>= 800ms` or timeout: `palette.sakura`
/// - In-flight probe (absent from `latency_results` while `testing == true`): `palette.sky`
/// - Idle untested: `None`
fn connectivity_tier_triad(
    measured: Option<Option<u32>>,
    testing: bool,
    palette: &ThemePalette,
) -> Option<MacaronTriad> {
    match measured {
        Some(Some(ms)) if ms > 0 && ms < 150 => Some(palette.mint),
        Some(Some(ms)) if ms > 0 && ms < 350 => Some(palette.sky),
        Some(Some(ms)) if ms > 0 && ms < 800 => Some(palette.peach),
        Some(_) => Some(palette.sakura),
        None => testing.then_some(palette.sky),
    }
}

fn connectivity_tier_color(measured: Option<Option<u32>>, palette: &ThemePalette) -> Color32 {
    connectivity_tier_triad(measured, false, palette)
        .map(|t| t.ink)
        .unwrap_or(palette.border_strong)
}

/// Extracts concise hostname (`"https://www.google.com/generate_204"` -> `"www.google.com"`).
pub fn extract_concise_host(url: &str) -> &str {
    let stripped = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = stripped.split('/').next().unwrap_or("Custom Site");
    if host.is_empty() {
        "Custom Site"
    } else {
        host
    }
}

fn non_empty_or<'a>(raw: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    }
}

fn lerp_color32(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

/// Binary-search truncates `raw` with `…` so its rendered Galley width never exceeds `max_text_w`.
fn layout_truncated_galley(ui: &Ui, raw: &str, font_id: FontId, max_text_w: f32) -> Arc<Galley> {
    let full =
        ui.fonts(|f| f.layout_no_wrap(raw.to_string(), font_id.clone(), Color32::PLACEHOLDER));
    if full.size().x <= max_text_w {
        return full;
    }

    let char_indices: Vec<usize> = raw.char_indices().map(|(i, _)| i).collect();
    if char_indices.len() <= 1 {
        return full;
    }

    let mut lo = 1usize;
    let mut hi = char_indices.len() - 1;
    let mut best = ui.fonts(|f| {
        f.layout_no_wrap(
            format!("{}…", &raw[..char_indices[1]]),
            font_id.clone(),
            Color32::PLACEHOLDER,
        )
    });

    while lo <= hi {
        let mid = (lo + hi) / 2;
        let candidate = format!("{}…", &raw[..char_indices[mid]]);
        let g = ui.fonts(|f| f.layout_no_wrap(candidate, font_id.clone(), Color32::PLACEHOLDER));
        if g.size().x <= max_text_w {
            best = g;
            lo = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        }
    }

    best
}

/// Computes exact button width matching `crate::icons::custom_icon_button` geometry for zero-clip `split_row` headers.
fn measure_button_width(ui: &Ui, icon: Option<VectorIcon>, label: &str, height: f32) -> f32 {
    let font_size = if height <= 25.0 {
        FONT_MICRO
    } else {
        FONT_CAPTION
    };
    let galley = WidgetText::from(RichText::new(label).size(font_size)).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_sz = (font_size + 1.5).clamp(12.0, 14.5);
    let icon_w = if icon.is_some() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{
        AppLanguage, ConnectionMetadata, MihomoDnsAnswer, OutboundMode, ProxyGroupView,
    };

    #[allow(clippy::too_many_arguments)]
    fn sample_conn(
        id: &str,
        chains: &[&str],
        rule: &str,
        payload: &str,
        src_ip: &str,
        src_port: &str,
        dl: u64,
        ul: u64,
        dl_speed: u64,
    ) -> ConnectionItem {
        ConnectionItem {
            id: id.to_string(),
            metadata: ConnectionMetadata {
                network: "tcp".to_string(),
                source_ip: src_ip.to_string(),
                source_port: src_port.to_string(),
                host: "api.github.com".to_string(),
                destination_port: "443".to_string(),
                process: "chrome.exe".to_string(),
                ..Default::default()
            },
            upload: ul,
            download: dl,
            upload_speed: 0,
            download_speed: dl_speed,
            start: String::new(),
            chains: chains.iter().map(|s| (*s).to_string()).collect(),
            rule: rule.to_string(),
            rule_payload: payload.to_string(),
        }
    }

    #[test]
    fn five_tier_topology_aggregates_chains_and_sorts_deterministically_without_speed_jitter() {
        let conns = vec![
            // Group "AI" (1 connection, very high instantaneous speed — must NOT jump ahead of "Proxy" which has 2 conns!)
            sample_conn(
                "c1",
                &["US-GPT-01", "AI", "GLOBAL"],
                "DOMAIN-SUFFIX",
                "openai.com",
                "192.168.1.20",
                "51001",
                50_000,
                10_000,
                99_000_000,
            ),
            // Group "Proxy" (2 connections)
            sample_conn(
                "c2",
                &["HK-VLESS-01", "Proxy"],
                "DOMAIN-SUFFIX",
                "github.com",
                "192.168.1.10",
                "52001",
                100_000,
                20_000,
                100,
            ),
            sample_conn(
                "c3",
                &["HK-VLESS-01", "Proxy"],
                "DOMAIN-SUFFIX",
                "github.com",
                "192.168.1.10",
                "52002",
                200_000,
                30_000,
                0,
            ),
            // Single-element chain fallback ("DIRECT" -> group "DIRECT", proxy "DIRECT")
            sample_conn(
                "c4",
                &["DIRECT"],
                "GEOIP",
                "CN",
                "127.0.0.1",
                "53001",
                10_000,
                5_000,
                0,
            ),
        ];

        let (roots, stats) = build_five_tier_topology(&conns);
        assert_eq!(stats.total_connections, 4);
        assert_eq!(stats.client_count, 3);
        assert_eq!(stats.rule_count, 3);
        assert_eq!(stats.group_count, 3);
        assert_eq!(stats.proxy_count, 3);
        assert_eq!(stats.total_bytes, 425_000);

        // Deterministic sort: "Proxy" (2 conns) -> "AI" (1 conn, 60kB) -> "DIRECT" (1 conn, 15kB)
        assert_eq!(roots.len(), 3);
        assert_eq!(roots[0].name, "Proxy");
        assert_eq!(roots[0].tier, TopoTier::Group);
        assert_eq!(roots[0].connections, 2);
        assert_eq!(roots[1].name, "AI");
        assert_eq!(roots[2].name, "DIRECT");

        // Verify all 5 tiers under "Proxy": Group -> Proxy -> Rule -> Client -> Port
        let proxy_node = &roots[0].children[0];
        assert_eq!(proxy_node.name, "HK-VLESS-01");
        assert_eq!(proxy_node.tier, TopoTier::Proxy);

        let rule_node = &proxy_node.children[0];
        assert_eq!(rule_node.name, "DOMAIN-SUFFIX: github.com");
        assert_eq!(rule_node.tier, TopoTier::Rule);

        let client_node = &rule_node.children[0];
        assert_eq!(client_node.name, "192.168.1.10");
        assert_eq!(client_node.tier, TopoTier::Client);
        assert_eq!(client_node.children.len(), 2);

        // Ports sorted by (connections DESC, total_bytes DESC, name ASC): 52002 (230kB) before 52001 (120kB)
        assert_eq!(client_node.children[0].tier, TopoTier::Port);
        assert_eq!(client_node.children[0].name, "52002");
        assert_eq!(client_node.children[1].name, "52001");
    }

    #[test]
    fn topo_collapse_state_defaults_and_one_click_rule_expansion_work() {
        let mut st = TopoCollapseState::default();

        // Default states: Group & Proxy expanded, Rule & Client collapsed
        assert!(!st.is_collapsed(TopoTier::Group, "group-Proxy"));
        assert!(!st.is_collapsed(TopoTier::Proxy, "proxy-Proxy-HK"));
        assert!(st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-MATCH"));
        assert!(st.is_collapsed(TopoTier::Client, "client-Proxy-HK-MATCH-127.0.0.1"));
        assert!(!st.is_collapsed(TopoTier::Port, "port-1"));

        // Manually expand one rule, then trigger one-click expand all rules -> all rules expanded
        st.toggle_node(TopoTier::Rule, "rule-Proxy-HK-A");
        assert!(!st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-A"));
        assert!(st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-B"));

        st.toggle_all_rules();
        assert!(st.rules_expanded_by_default);
        assert!(!st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-A"));
        assert!(!st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-B"));
        // Client remains collapsed until clicked
        assert!(st.is_collapsed(TopoTier::Client, "client-Proxy-HK-B-127.0.0.1"));

        // Manually expand one rule override while expanded -> collapse it, then toggle_all_rules() collapses all cleanly
        st.toggle_node(TopoTier::Rule, "rule-Proxy-HK-A");
        assert!(st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-A"));
        st.toggle_all_rules();
        assert!(!st.rules_expanded_by_default);
        assert!(st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-A"));
        assert!(st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-B"));

        // Reset restores clean baseline
        st.toggle_node(TopoTier::Group, "group-Proxy");
        assert!(st.is_collapsed(TopoTier::Group, "group-Proxy"));
        st.reset();
        assert!(!st.is_collapsed(TopoTier::Group, "group-Proxy"));
        assert!(st.is_collapsed(TopoTier::Rule, "rule-Proxy-HK-A"));
    }

    #[test]
    fn headless_egui_renders_all_network_tabs_and_5_tier_bezier_layout_without_overlap() {
        let ctx = egui::Context::default();
        let palette = ThemePalette::obsidian_dark();
        let i18n = I18n::new(AppLanguage::ZhCn);
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        struct DummyWinCtrl;
        impl WindowController for DummyWinCtrl {
            fn show_and_focus(&self) {}
            fn hide_to_tray(&self, _release: bool) {}
            fn toggle_visibility(&self, _trim: bool) {}
            fn is_visible(&self) -> bool {
                true
            }
            fn request_repaint(&self) {}
            fn request_close(&self) {}
            fn copy_to_clipboard(&self, _text: &str) -> bool {
                true
            }
        }
        let win_ctrl: Arc<dyn WindowController> = Arc::new(DummyWinCtrl);

        let mut snap = UiSnapshot::default();
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "HK-VLESS-01".to_string(),
            all: vec![ProxyNodeView {
                name: "HK-VLESS-01".to_string(),
                proxy_type: "VLESS".to_string(),
                alive: true,
                delay_ms: Some(42),
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });
        snap.network_probe.route_preview = Some(RoutePreviewOutcome {
            query_target: "www.google.com".to_string(),
            dst_port: 443,
            network: "tcp".to_string(),
            outbound_mode: OutboundMode::Rule,
            dns_answers: vec![MihomoDnsAnswer {
                name: "www.google.com".to_string(),
                record_type: 1,
                ttl: 120,
                data: "142.250.190.36".to_string(),
            }],
            resolved_ips: Vec::new(),
            dns_error: None,
            matched_rule_index: Some(11),
            matched_rule_type: "DOMAIN-SUFFIX".to_string(),
            matched_rule_payload: "google.com".to_string(),
            outbound_chain: vec!["Proxy".to_string(), "HK-VLESS-01".to_string()],
            final_exit_node: "HK-VLESS-01".to_string(),
        });
        snap.network_probe
            .latency_results
            .insert("https://www.google.com/generate_204".to_string(), Some(128));
        snap.network_probe
            .latency_results
            .insert("https://api.github.com".to_string(), None);
        snap.network_probe.ip_info = Some(IpGeoInfo {
            provider: IpProviderKind::IpSb,
            ip: "203.0.113.42".to_string(),
            country: Some("Hong Kong".to_string()),
            country_code: Some("HK".to_string()),
            region: None,
            city: Some("Central".to_string()),
            timezone: Some("Asia/Hong_Kong".to_string()),
            latitude: Some(22.28),
            longitude: Some(114.16),
            asn: Some(45102),
            org: Some("Example Cloud".to_string()),
            isp: Some("Example ISP".to_string()),
            is_proxy: Some(false),
            is_vpn: Some(false),
        });
        Arc::make_mut(&mut snap.connections).connections = vec![
            sample_conn(
                "1",
                &["HK-VLESS-01", "Proxy"],
                "DOMAIN-SUFFIX",
                "google.com",
                "127.0.0.1",
                "54001",
                81_920,
                16_384,
                4096,
            ),
            sample_conn(
                "2",
                &["HK-VLESS-01", "Proxy"],
                "DOMAIN-SUFFIX",
                "github.com",
                "127.0.0.1",
                "54002",
                40_960,
                8_192,
                0,
            ),
        ];

        let mut view = NetworkViewState::default();
        // Expand rules AND client to exercise all 5 columns in layout
        view.topo_collapse.toggle_all_rules();
        view.topo_collapse.toggle_node(
            TopoTier::Client,
            "client-Proxy-HK-VLESS-01-DOMAIN-SUFFIX: google.com-127.0.0.1",
        );

        for tab in [
            NetworkSubTab::All,
            NetworkSubTab::RouteDns,
            NetworkSubTab::Connectivity,
            NetworkSubTab::ExitIp,
            NetworkSubTab::Topology,
        ] {
            view.active_tab = tab;
            view.reset_scroll = true;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    view.show(ui, &snap, &palette, i18n, &cmd_tx, &win_ctrl);
                });
            });
        }

        assert_eq!(
            extract_concise_host("https://www.google.com/generate_204"),
            "www.google.com"
        );
    }

    #[test]
    fn streaming_connectivity_triads_and_topology_macaron_mapping_are_exact() {
        for palette in [
            ThemePalette::studio_cream_light(),
            ThemePalette::twilight_cocoa_dark(),
        ] {
            assert_eq!(
                connectivity_tier_triad(Some(Some(80)), true, &palette),
                Some(palette.mint)
            );
            assert_eq!(
                connectivity_tier_triad(Some(Some(220)), true, &palette),
                Some(palette.sky)
            );
            assert_eq!(
                connectivity_tier_triad(Some(Some(560)), true, &palette),
                Some(palette.peach)
            );
            assert_eq!(
                connectivity_tier_triad(Some(Some(920)), true, &palette),
                Some(palette.sakura)
            );
            assert_eq!(
                connectivity_tier_triad(Some(None), true, &palette),
                Some(palette.sakura)
            );
            // Missing target key while streaming probe runs renders subtle Sky pill (not stale error)
            assert_eq!(
                connectivity_tier_triad(None, true, &palette),
                Some(palette.sky)
            );
            assert_eq!(connectivity_tier_triad(None, false, &palette), None);

            // Exit Node Macaron triad specialization
            assert_eq!(
                node_topo_triad(TopoTier::Proxy, "HK-IEPL-01", &palette),
                palette.mint
            );
            assert_eq!(
                node_topo_triad(TopoTier::Proxy, "DIRECT", &palette),
                palette.peach
            );
            assert_eq!(
                node_topo_triad(TopoTier::Proxy, "REJECT-DROP", &palette),
                palette.sakura
            );
            assert_eq!(
                node_topo_triad(TopoTier::Rule, "DOMAIN-SUFFIX: github.com", &palette),
                palette.lavender
            );
            assert_eq!(
                node_topo_triad(TopoTier::Group, "Proxy", &palette),
                palette.sky
            );
        }

        // Verify partial streaming probe renders cleanly in headless egui
        let ctx = egui::Context::default();
        let palette = ThemePalette::studio_cream_light();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        struct NoopWinCtrl;
        impl WindowController for NoopWinCtrl {
            fn show_and_focus(&self) {}
            fn hide_to_tray(&self, _release: bool) {}
            fn toggle_visibility(&self, _trim: bool) {}
            fn is_visible(&self) -> bool {
                true
            }
            fn request_repaint(&self) {}
            fn request_close(&self) {}
            fn copy_to_clipboard(&self, _text: &str) -> bool {
                true
            }
        }
        let win_ctrl: Arc<dyn WindowController> = Arc::new(NoopWinCtrl);
        let mut snap = UiSnapshot::default();
        snap.network_probe.latency_testing = true;
        snap.network_probe
            .latency_results
            .insert("https://www.google.com/generate_204".to_string(), Some(96));

        let mut view = NetworkViewState {
            active_tab: NetworkSubTab::Connectivity,
            auto_latency_probed: true,
            auto_ip_probed: true,
            ..Default::default()
        };
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                view.show(
                    ui,
                    &snap,
                    &palette,
                    I18n::new(AppLanguage::EnUs),
                    &cmd_tx,
                    &win_ctrl,
                );
            });
        });
        assert!(!out.shapes.is_empty());
    }

    fn collect_shapes<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
        match shape {
            Shape::Vec(children) => {
                for ch in children {
                    collect_shapes(ch, out);
                }
            }
            other => out.push(other),
        }
    }

    #[test]
    fn route_preview_pipeline_cards_have_82px_height_zero_text_overflow_and_collapsible_dns() {
        use crate::theme::{apply_theme, build_system_font_definitions};
        use cp_types::ThemeMode;

        struct NoopWinCtrl;
        impl WindowController for NoopWinCtrl {
            fn show_and_focus(&self) {}
            fn hide_to_tray(&self, _release: bool) {}
            fn toggle_visibility(&self, _trim: bool) {}
            fn is_visible(&self) -> bool {
                true
            }
            fn request_repaint(&self) {}
            fn request_close(&self) {}
            fn copy_to_clipboard(&self, _text: &str) -> bool {
                true
            }
        }
        let win_ctrl: Arc<dyn WindowController> = Arc::new(NoopWinCtrl);

        let mut snap = UiSnapshot::default();
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "HK-VLESS-01".to_string(),
            all: vec![ProxyNodeView {
                name: "HK-VLESS-01".to_string(),
                proxy_type: "VLESS".to_string(),
                alive: true,
                delay_ms: Some(42),
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });

        let outcome = RoutePreviewOutcome {
            query_target: "www.bilibili.com".to_string(),
            dst_port: 443,
            network: "tcp".to_string(),
            outbound_mode: OutboundMode::Rule,
            dns_answers: vec![
                MihomoDnsAnswer {
                    name: "www.bilibili.com".to_string(),
                    record_type: 5,
                    ttl: 120,
                    data: "a.w.bilicdn1.com.".to_string(),
                },
                // Duplicate (record_type=5, data="a.w.bilicdn1.com.") must be deduplicated
                MihomoDnsAnswer {
                    name: "www.bilibili.com".to_string(),
                    record_type: 5,
                    ttl: 60,
                    data: "a.w.bilicdn1.com.".to_string(),
                },
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 30,
                    data: "114.236.92.101".to_string(),
                },
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 30,
                    data: "114.236.92.102".to_string(),
                },
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 30,
                    data: "114.236.92.103".to_string(),
                },
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 30,
                    data: "114.236.92.104".to_string(),
                },
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 30,
                    data: "114.236.92.105".to_string(),
                },
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 30,
                    data: "114.236.92.106".to_string(),
                },
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 30,
                    data: "114.236.92.107".to_string(),
                },
                // Duplicate IP record must be deduplicated
                MihomoDnsAnswer {
                    name: "a.w.bilicdn1.com.".to_string(),
                    record_type: 1,
                    ttl: 15,
                    data: "114.236.92.107".to_string(),
                },
            ],
            resolved_ips: Vec::new(),
            dns_error: None,
            matched_rule_index: Some(15),
            matched_rule_type: "DomainSuffix".to_string(),
            matched_rule_payload: "bilibili.com".to_string(),
            outbound_chain: vec!["Proxy".to_string(), "HK-VLESS-01".to_string()],
            final_exit_node: "HK-VLESS-01".to_string(),
        };

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            let (fonts, _) = build_system_font_definitions();
            ctx.set_fonts(fonts);
            let palette = apply_theme(&ctx, mode);

            let mut expanded = false;
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1020.0, 640.0))),
                ..Default::default()
            };
            let out_collapsed = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_route_preview_pipeline(
                        ui,
                        &outcome,
                        "chrome.exe",
                        &mut expanded,
                        &snap,
                        &palette,
                        I18n::new(AppLanguage::ZhCn),
                        &win_ctrl,
                    );
                });
            });

            let mut flat = Vec::new();
            for clipped in &out_collapsed.shapes {
                collect_shapes(&clipped.shape, &mut flat);
            }

            let stage_cards: Vec<Rect> = flat
                .iter()
                .filter_map(|s| match s {
                    Shape::Rect(rs)
                        if (rs.rect.height() - 82.0).abs() <= 0.5 && rs.rect.width() >= 147.5 =>
                    {
                        Some(rs.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                stage_cards.len(),
                4,
                "expected 4 pipeline stage cards of height 82.0px, got {stage_cards:?}"
            );

            let text_shapes: Vec<&egui::epaint::TextShape> = flat
                .iter()
                .filter_map(|s| match s {
                    Shape::Text(ts) => Some(ts),
                    _ => None,
                })
                .collect();

            for card_rect in &stage_cards {
                let card_texts: Vec<_> = text_shapes
                    .iter()
                    .filter(|ts| {
                        ts.pos.x >= card_rect.left()
                            && ts.pos.x <= card_rect.right()
                            && ts.pos.y >= card_rect.top() - 4.0
                            && ts.pos.y <= card_rect.bottom() + 24.0
                    })
                    .collect();
                assert_eq!(
                    card_texts.len(),
                    3,
                    "each stage card must paint 3 text rows (caption/title/subtitle), card={card_rect:?}"
                );
                for ts in card_texts {
                    let text_rect = Rect::from_min_size(ts.pos, ts.galley.size());
                    assert!(
                        text_rect.top() >= card_rect.top(),
                        "text '{}' top ({:.1}) overflowed card top ({:.1})",
                        ts.galley.text(),
                        text_rect.top(),
                        card_rect.top()
                    );
                    assert!(
                        text_rect.bottom() <= card_rect.bottom(),
                        "text '{}' bottom ({:.1}) overflowed card bottom ({:.1})",
                        ts.galley.text(),
                        text_rect.bottom(),
                        card_rect.bottom()
                    );
                }
            }

            let all_texts: Vec<&str> = text_shapes.iter().map(|ts| ts.galley.text()).collect();
            assert!(
                all_texts.contains(&"8 条记录"),
                "expected deduplicated DNS count badge '8 条记录', got {all_texts:?}"
            );
            assert!(
                all_texts.contains(&"+2 条更多"),
                "expected collapsed DNS toggle '+2 条更多', got {all_texts:?}"
            );
            assert!(
                !all_texts.iter().any(|t| t.contains("114.236.92.106")),
                "7th unique DNS record should be hidden while collapsed"
            );

            // Expand DNS answers and verify all 8 unique records + Collapse button appear
            expanded = true;
            let out_expanded = ctx.run(raw_input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_route_preview_pipeline(
                        ui,
                        &outcome,
                        "chrome.exe",
                        &mut expanded,
                        &snap,
                        &palette,
                        I18n::new(AppLanguage::ZhCn),
                        &win_ctrl,
                    );
                });
            });
            let mut flat_exp = Vec::new();
            for clipped in &out_expanded.shapes {
                collect_shapes(&clipped.shape, &mut flat_exp);
            }
            let exp_texts: Vec<&str> = flat_exp
                .iter()
                .filter_map(|s| match s {
                    Shape::Text(ts) => Some(ts.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(
                exp_texts.contains(&"收起"),
                "expected expanded DNS toggle '收起', got {exp_texts:?}"
            );
            assert!(
                exp_texts.iter().any(|t| t.contains("114.236.92.106"))
                    && exp_texts.iter().any(|t| t.contains("114.236.92.107")),
                "expanded DNS view should display remaining unique records"
            );
        }
    }

    #[test]
    fn source_file_contains_zero_unicode_emoji_or_dingbat_glyphs() {
        let src = include_str!("network.rs");
        for ch in src.chars() {
            let cp = ch as u32;
            let is_emoji_or_dingbat = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(
                !is_emoji_or_dingbat,
                "forbidden emoji/dingbat glyph U+{cp:04X} ('{ch}') found in network.rs"
            );
        }
    }
}
