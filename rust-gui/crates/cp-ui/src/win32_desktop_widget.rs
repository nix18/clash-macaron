//! Standalone pure-native Win32 layered Desktop Widget (`UpdateLayeredWindow` + GDI + analytical
//! 2D SDF vector canvas) for Windows, with zero-overhead no-op stubs on non-Windows platforms.
//!
//! Decoupling the Windows Desktop Widget from `eframe`/`egui_glow` allows closing the main window
//! to enter `FullHibernation` immediately (unloading the OpenGL driver heap and CJK font atlas),
//! slashing resident memory from ~40 MB down to ~6-10 MB while keeping all three Shadowrocket-style
//! Macaron sizes (Small 170x170, Medium 364x170, Large 364x364), smooth native dragging, mouse
//! wheel node scrolling, hover states, native right-click menu, and 1080p/2K/4K Per-Monitor V2
//! auto-HiDPI crispness.

use cp_types::{CoreCommand, ThemeMode, UiSnapshot, WindowController};
use parking_lot::RwLock;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

#[cfg(windows)]
use crate::desktop_widget::{
    cycle_outbound_mode, is_proxy_protected, mode_triad, resolve_small_status_badge,
    CARD_CORNER_RADIUS, SINGLE_NODE_TEST_TIMEOUT,
};
#[cfg(any(windows, target_os = "macos", test))]
use crate::desktop_widget::{
    format_delay_label, resolve_active_node_summary, resolve_primary_group,
    select_all_visible_nodes, ActiveNodeSummary, TRAFFIC_CHART_SLOTS,
};
#[cfg(any(windows, target_os = "macos", test))]
use crate::i18n::{I18n, TextKey};
#[cfg(windows)]
use crate::theme::ThemePalette;
#[cfg(any(windows, target_os = "macos", test))]
use crate::views::is_manual_selectable_group;
#[cfg(windows)]
use cp_types::format_speed;
#[cfg(any(windows, test))]
use cp_types::TrafficSample;
#[cfg(any(windows, target_os = "macos", test))]
use cp_types::{AppLanguage, DesktopWidgetSize, OutboundMode};

// ============================================================================
// Pure Cross-Platform Geometry, Hit-Testing, Scroll & Render-Key Logic
// ============================================================================

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[cfg(any(windows, target_os = "macos", test))]
impl FRect {
    #[inline]
    pub const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    #[inline]
    pub const fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x0: x,
            y0: y,
            x1: x + w,
            y1: y + h,
        }
    }

    #[inline]
    pub fn width(self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    #[inline]
    pub fn height(self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    #[inline]
    pub fn cx(self) -> f32 {
        (self.x0 + self.x1) * 0.5
    }

    #[inline]
    pub fn cy(self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }

    #[inline]
    pub fn shrink(self, dx: f32, dy: f32) -> Self {
        Self {
            x0: self.x0 + dx,
            y0: self.y0 + dy,
            x1: self.x1 - dx,
            y1: self.y1 - dy,
        }
    }

    #[inline]
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    #[inline]
    pub fn intersect(self, other: Self) -> Self {
        let x0 = self.x0.max(other.x0);
        let y0 = self.y0.max(other.y0);
        let x1 = self.x1.min(other.x1).max(x0);
        let y1 = self.y1.min(other.y1).max(y0);
        Self { x0, y0, x1, y1 }
    }
}

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HitAction {
    TogglePrimaryProxy,
    SetMode(OutboundMode),
    CycleMode,
    ToggleSysProxy,
    ToggleTun,
    TestNodeDelay { group: String, node: String },
    TestGroupDelay { group: String },
    SelectProxy { group: String, proxy: String },
    TogglePinToDesktop,
    ToggleLocked,
    CycleSize,
    OpenMainWindow,
}

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, Clone)]
pub(crate) struct HitRegion {
    pub rect: FRect,
    pub circle: Option<(f32, f32, f32)>,
    pub action: HitAction,
}

#[cfg(any(windows, target_os = "macos", test))]
impl HitRegion {
    fn rect(rect: FRect, action: HitAction) -> Self {
        Self {
            rect,
            circle: None,
            action,
        }
    }

    fn circle(cx: f32, cy: f32, r: f32, action: HitAction) -> Self {
        Self {
            rect: FRect::new(cx - r, cy - r, cx + r, cy + r),
            circle: Some((cx, cy, r)),
            action,
        }
    }

    pub fn hit_test(&self, lx: f32, ly: f32) -> bool {
        if let Some((cx, cy, r)) = self.circle {
            (lx - cx).hypot(ly - cy) <= r
        } else {
            self.rect.contains(lx, ly)
        }
    }
}

#[cfg(any(windows, target_os = "macos", test))]
const LARGE_NODE_ROW_H: f32 = 26.0;
#[cfg(any(windows, target_os = "macos", test))]
const LARGE_NODE_ROW_GAP: f32 = 3.0;
#[cfg(any(windows, target_os = "macos", test))]
const LARGE_NODE_ROW_PITCH: f32 = LARGE_NODE_ROW_H + LARGE_NODE_ROW_GAP;

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn large_node_list_frect(card: FRect) -> FRect {
    let inner = card.shrink(14.0, 12.0);
    let upper_bottom = inner.y0 + 144.0;
    let div1_y = upper_bottom + 7.0;
    let footer_h = 24.0;
    let div2_y = inner.y1 - footer_h - 8.0;
    let mid_top = div1_y + 7.0;
    let list_top = mid_top + 22.0 + 6.0;
    FRect::new(inner.x0, list_top, inner.x1, div2_y - 6.0)
}

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn compute_max_scroll(row_count: usize, viewport_h: f32) -> f32 {
    if row_count == 0 {
        return 0.0;
    }
    let total_h = (row_count as f32) * LARGE_NODE_ROW_H
        + (row_count.saturating_sub(1) as f32) * LARGE_NODE_ROW_GAP;
    (total_h - viewport_h).max(0.0)
}

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn hit_test_regions(regions: &[HitRegion], lx: f32, ly: f32) -> Option<usize> {
    regions.iter().rposition(|r| r.hit_test(lx, ly))
}

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn estimate_text_width(text: &str, font_px: f32, mono: bool) -> f32 {
    let mut w = 0.0_f32;
    for ch in text.chars() {
        if ch.is_ascii() {
            w += if mono { font_px * 0.60 } else { font_px * 0.56 };
        } else {
            w += font_px * 1.02;
        }
    }
    w
}

#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, Clone)]
pub(crate) struct ComputedWidgetHits {
    pub regions: Vec<HitRegion>,
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub node_list_rect: Option<FRect>,
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub clamped_scroll: f32,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub max_scroll: f32,
}

/// Computes the exact interactive hit regions (in logical coordinates) for the given widget state.
/// Shared by both mouse hit-testing and rendering so visual coordinates and click boxes never drift.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn compute_widget_hit_regions(
    snap: &UiSnapshot,
    i18n: I18n,
    testing_single_node: Option<&str>,
    scroll_offset: f32,
) -> ComputedWidgetHits {
    let size = snap.app_config.desktop_widget_size;
    let (lw, lh) = size.dimensions();
    let card = FRect::from_xywh(0.0, 0.0, lw, lh);
    let mut regions = Vec::with_capacity(24);
    let mut node_list_rect = None;
    let mut clamped_scroll = 0.0_f32;
    let mut max_scroll = 0.0_f32;

    match size {
        DesktopWidgetSize::Small => {
            let inner = card.shrink(12.0, 12.0);
            let size_btn = FRect::from_xywh(inner.x1 - 22.0, inner.y0 + 1.0, 22.0, 18.0);
            let pin_btn = FRect::from_xywh(size_btn.x0 - 21.0, inner.y0 + 1.0, 18.0, 18.0);
            regions.push(HitRegion::rect(pin_btn, HitAction::TogglePinToDesktop));
            regions.push(HitRegion::rect(size_btn, HitAction::CycleSize));
            regions.push(HitRegion::circle(
                card.cx(),
                inner.y0 + 60.0,
                27.0,
                HitAction::TogglePrimaryProxy,
            ));

            let row_a_top = inner.y1 - 45.0;
            let mode_lbl = i18n.mode_label(snap.mihomo_config.mode);
            let mode_w = (estimate_text_width(mode_lbl, 10.5, false) + 14.0).clamp(32.0, 48.0);
            let mode_rect = FRect::from_xywh(inner.x0, row_a_top, mode_w, 18.0);
            regions.push(HitRegion::rect(mode_rect, HitAction::CycleMode));
        }
        DesktopWidgetSize::Medium => {
            let inner = card.shrink(14.0, 12.0);
            push_dual_console_hits(&mut regions, inner, snap, i18n, testing_single_node, true);
        }
        DesktopWidgetSize::Large => {
            let inner = card.shrink(14.0, 12.0);
            let upper = FRect::from_xywh(inner.x0, inner.y0, inner.width(), 144.0);
            push_dual_console_hits(&mut regions, upper, snap, i18n, testing_single_node, false);

            let div1_y = upper.y1 + 7.0;
            let footer_h = 24.0;
            let div2_y = inner.y1 - footer_h - 8.0;
            let mid_rect = FRect::new(inner.x0, div1_y + 7.0, inner.x1, div2_y - 6.0);
            let hdr_rect = FRect::from_xywh(mid_rect.x0, mid_rect.y0, mid_rect.width(), 22.0);

            if let Some(group) = resolve_primary_group(snap) {
                if !group.testing {
                    let test_btn_w = if i18n.is_zh() { 54.0 } else { 56.0 };
                    let test_btn = FRect::from_xywh(
                        hdr_rect.x1 - test_btn_w,
                        hdr_rect.y0 + 1.0,
                        test_btn_w,
                        20.0,
                    );
                    regions.push(HitRegion::rect(
                        test_btn,
                        HitAction::TestGroupDelay {
                            group: group.name.clone(),
                        },
                    ));
                }

                let list_rect = large_node_list_frect(card);
                node_list_rect = Some(list_rect);

                if snap.mihomo_config.mode != OutboundMode::Direct {
                    let visible =
                        select_all_visible_nodes(group, snap.app_config.hide_unavailable_proxies);
                    let selectable = is_manual_selectable_group(&group.group_type);
                    max_scroll = compute_max_scroll(visible.len(), list_rect.height());
                    clamped_scroll = scroll_offset.clamp(0.0, max_scroll);
                    let right_pad = if max_scroll > 0.5 { 7.0 } else { 0.0 };
                    let row_w = (list_rect.width() - right_pad).max(120.0);

                    if selectable && !visible.is_empty() {
                        let first_idx =
                            (clamped_scroll / LARGE_NODE_ROW_PITCH).floor().max(0.0) as usize;
                        for (idx, node) in visible.iter().enumerate().skip(first_idx) {
                            let ry =
                                list_rect.y0 + (idx as f32) * LARGE_NODE_ROW_PITCH - clamped_scroll;
                            if ry >= list_rect.y1 {
                                break;
                            }
                            let row_rect =
                                FRect::from_xywh(list_rect.x0, ry, row_w, LARGE_NODE_ROW_H);
                            let clipped = row_rect.intersect(list_rect);
                            if clipped.height() > 2.0 {
                                regions.push(HitRegion::rect(
                                    clipped,
                                    HitAction::SelectProxy {
                                        group: group.name.clone(),
                                        proxy: node.name.clone(),
                                    },
                                ));
                            }
                        }
                    }
                }
            }

            // Bottom footer controls (pin, lock, size L, Open Main Window)
            let foot_rect = FRect::new(inner.x0, inner.y1 - footer_h, inner.x1, inner.y1);
            let cy = foot_rect.cy();
            let btn_h = 22.0;
            let btn_top = cy - btn_h * 0.5;
            let open_lbl = i18n.tr(TextKey::DesktopWidgetOpenMain);
            let open_w = (estimate_text_width(open_lbl, 10.5, false) + 26.0).clamp(74.0, 104.0);
            let open_rect = FRect::from_xywh(foot_rect.x1 - open_w, btn_top, open_w, btn_h);
            let size_rect = FRect::from_xywh(open_rect.x0 - 4.0 - 24.0, btn_top, 24.0, btn_h);
            let lock_rect = FRect::from_xywh(size_rect.x0 - 4.0 - 22.0, btn_top, 22.0, btn_h);
            let pin_rect = FRect::from_xywh(lock_rect.x0 - 4.0 - 22.0, btn_top, 22.0, btn_h);

            regions.push(HitRegion::rect(pin_rect, HitAction::TogglePinToDesktop));
            regions.push(HitRegion::rect(lock_rect, HitAction::ToggleLocked));
            regions.push(HitRegion::rect(size_rect, HitAction::CycleSize));
            regions.push(HitRegion::rect(open_rect, HitAction::OpenMainWindow));
        }
    }

    ComputedWidgetHits {
        regions,
        node_list_rect,
        clamped_scroll,
        max_scroll,
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn push_dual_console_hits(
    regions: &mut Vec<HitRegion>,
    area: FRect,
    snap: &UiSnapshot,
    i18n: I18n,
    testing_single_node: Option<&str>,
    show_utility_footer: bool,
) {
    let left_w = 172.0_f32;
    let div_x = area.x0 + left_w + 8.0;
    let right_left = div_x + 8.0;
    let right_w = (area.x1 - right_left).max(120.0);
    let left_col = FRect::from_xywh(area.x0, area.y0, left_w, area.height());
    let right_col = FRect::from_xywh(right_left, area.y0, right_w, area.height());

    // 3-segment mode pill
    let seg_rect = FRect::from_xywh(left_col.x0, left_col.y0 + 28.0, left_col.width(), 26.0);
    let pad = 3.0_f32;
    let gap = 2.0_f32;
    let seg_w = (seg_rect.width() - pad * 2.0 - gap * 2.0) / 3.0;
    let seg_h = seg_rect.height() - pad * 2.0;
    for (idx, mode) in [
        OutboundMode::Rule,
        OutboundMode::Global,
        OutboundMode::Direct,
    ]
    .into_iter()
    .enumerate()
    {
        let x = seg_rect.x0 + pad + (idx as f32) * (seg_w + gap);
        let r = FRect::from_xywh(x, seg_rect.y0 + pad, seg_w, seg_h);
        regions.push(HitRegion::rect(r, HitAction::SetMode(mode)));
    }

    // Power circle
    let row3_top = seg_rect.y1 + 12.0;
    let row3_cy = (row3_top + left_col.y1) * 0.5;
    regions.push(HitRegion::circle(
        left_col.x0 + 26.0,
        row3_cy,
        24.0,
        HitAction::TogglePrimaryProxy,
    ));

    // Active node clickable single-node latency badge
    let info_left = left_col.x0 + 58.0;
    let info_w = (left_col.x1 - info_left).max(48.0);
    let active_node: ActiveNodeSummary =
        resolve_active_node_summary(snap, i18n, testing_single_node);
    let delay_clickable = snap.core_running
        && active_node.group_name.is_some()
        && active_node.test_node_name.is_some()
        && !active_node.testing;
    if delay_clickable {
        let delay_text = format_delay_label(
            active_node.alive,
            active_node.delay_ms,
            active_node.testing,
            i18n,
        );
        let delay_w = (estimate_text_width(&delay_text, 10.5, true) + 24.0).clamp(54.0, info_w);
        let delay_rect = FRect::from_xywh(info_left, row3_top + 43.0, delay_w, 20.0);
        if let (Some(group), Some(node)) = (active_node.group_name, active_node.test_node_name) {
            regions.push(HitRegion::rect(
                delay_rect,
                HitAction::TestNodeDelay { group, node },
            ));
        }
    }

    // Right column SysProxy & TUN chips
    let chip_gap = 6.0_f32;
    let chip_w = ((right_col.width() - chip_gap) * 0.5).floor();
    let sys_rect = FRect::from_xywh(right_col.x0, right_col.y0, chip_w, 24.0);
    let tun_rect = FRect::from_xywh(sys_rect.x1 + chip_gap, right_col.y0, chip_w, 24.0);
    regions.push(HitRegion::rect(sys_rect, HitAction::ToggleSysProxy));
    regions.push(HitRegion::rect(tun_rect, HitAction::ToggleTun));

    if show_utility_footer {
        let foot_h = 20.0;
        let foot_top = right_col.y1 - foot_h;
        let open_rect = FRect::from_xywh(right_col.x1 - 20.0, foot_top, 20.0, foot_h);
        let size_rect = FRect::from_xywh(open_rect.x0 - 25.0, foot_top, 22.0, foot_h);
        let lock_rect = FRect::from_xywh(size_rect.x0 - 23.0, foot_top, 20.0, foot_h);
        let pin_rect = FRect::from_xywh(lock_rect.x0 - 23.0, foot_top, 20.0, foot_h);

        regions.push(HitRegion::rect(pin_rect, HitAction::TogglePinToDesktop));
        regions.push(HitRegion::rect(lock_rect, HitAction::ToggleLocked));
        regions.push(HitRegion::rect(size_rect, HitAction::CycleSize));
        regions.push(HitRegion::rect(open_rect, HitAction::OpenMainWindow));
    }
}

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn compute_traffic_history_hash(snap: &UiSnapshot) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325_u64;
    let take = snap.traffic_history.len().min(TRAFFIC_CHART_SLOTS);
    let skip = snap.traffic_history.len().saturating_sub(take);
    hash ^= take as u64;
    hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    for s in snap.traffic_history.iter().skip(skip) {
        hash ^= s.down;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        hash ^= s.up;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn format_exit_ip_label(snap: &UiSnapshot) -> Option<String> {
    snap.network_probe.ip_info.as_ref().and_then(|info| {
        let ip = info.ip.trim();
        if ip.is_empty() {
            None
        } else {
            let cc = info
                .country_code
                .as_deref()
                .or(info.country.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            Some(match cc {
                Some(c) => format!("{c} {ip}"),
                None => ip.to_string(),
            })
        }
    })
}

#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn compute_primary_group_visual_hash(
    snap: &UiSnapshot,
    testing_single_node: Option<&str>,
) -> u64 {
    const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;
    let mut h = 0xCBF2_9CE4_8422_2325_u64;
    let mix_u64 = |state: &mut u64, v: u64| {
        *state ^= v;
        *state = state.wrapping_mul(FNV_PRIME);
    };
    let mix_str = |state: &mut u64, s: &str| {
        mix_u64(state, s.len() as u64);
        for &b in s.as_bytes() {
            mix_u64(state, u64::from(b));
        }
    };

    mix_u64(&mut h, snap.groups_structure_epoch);
    let i18n = I18n::new(snap.app_config.language);
    let active = resolve_active_node_summary(snap, i18n, testing_single_node);
    mix_str(&mut h, active.group_name.as_deref().unwrap_or(""));
    mix_str(&mut h, &active.display_name);
    mix_str(&mut h, active.test_node_name.as_deref().unwrap_or(""));
    mix_u64(&mut h, u64::from(active.alive));
    mix_u64(&mut h, u64::from(active.delay_ms.unwrap_or(u32::MAX)));
    mix_u64(&mut h, u64::from(active.testing));

    if let Some(group) = resolve_primary_group(snap) {
        mix_str(&mut h, &group.name);
        mix_str(&mut h, &group.group_type);
        mix_str(&mut h, &group.now);
        mix_u64(&mut h, u64::from(group.testing));
        let visible = select_all_visible_nodes(group, snap.app_config.hide_unavailable_proxies);
        mix_u64(&mut h, visible.len() as u64);
        for node in visible {
            mix_str(&mut h, &node.name);
            mix_u64(&mut h, u64::from(node.alive));
            mix_u64(&mut h, u64::from(node.delay_ms.unwrap_or(u32::MAX)));
        }
    }
    h
}

/// Compact render-deduplication key so idle frames cost 0% CPU and 0 GDI/DWM updates.
#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WidgetRenderKey {
    is_dark: bool,
    size: DesktopWidgetSize,
    pin_to_desktop: bool,
    locked: bool,
    language: AppLanguage,
    hide_unavailable: bool,
    core_running: bool,
    sys_proxy: bool,
    tun: bool,
    mode: OutboundMode,
    up_bps: u64,
    down_bps: u64,
    history_hash: u64,
    connections_len: usize,
    delay_update_seq: u64,
    primary_visual_hash: u64,
    testing_single_node: Option<String>,
    exit_ip: Option<String>,
    scroll_px: i32,
    hover_idx: Option<usize>,
}

#[cfg(any(windows, target_os = "macos", test))]
impl WidgetRenderKey {
    pub(crate) fn from_state(
        snap: &UiSnapshot,
        is_dark: bool,
        testing_single_node: Option<&str>,
        scroll_offset: f32,
        hover_idx: Option<usize>,
    ) -> Self {
        Self {
            is_dark,
            size: snap.app_config.desktop_widget_size,
            pin_to_desktop: snap.app_config.desktop_widget_pin_desktop,
            locked: snap.app_config.desktop_widget_locked,
            language: snap.app_config.language,
            hide_unavailable: snap.app_config.hide_unavailable_proxies,
            core_running: snap.core_running,
            sys_proxy: snap.app_config.sys_proxy.enable,
            tun: snap.mihomo_config.tun.enable,
            mode: snap.mihomo_config.mode,
            up_bps: snap.traffic_current.up,
            down_bps: snap.traffic_current.down,
            history_hash: compute_traffic_history_hash(snap),
            connections_len: snap.connections.connections.len(),
            delay_update_seq: snap.delay_update_seq,
            primary_visual_hash: compute_primary_group_visual_hash(snap, testing_single_node),
            testing_single_node: testing_single_node.map(str::to_string),
            exit_ip: format_exit_ip_label(snap),
            scroll_px: scroll_offset.round() as i32,
            hover_idx,
        }
    }
}

// ============================================================================
// Pure-Native Win32 Layered Desktop Widget Implementation
// ============================================================================

#[cfg(windows)]
mod win32_widget {
    use super::*;
    use crate::desktop_widget::{
        is_valid_saved_position, load_saved_widget_state, save_widget_state, WidgetSurfaceTokens,
    };
    use crate::theme::tint_fill;
    use crate::views::prefs_command_from_config;
    use cp_types::{
        resolve_auto_hidpi_scale, DesktopWidgetSavedState, WidgetAction,
        DESKTOP_WIDGET_WINDOW_TITLE,
    };
    use egui::Color32;
    use std::cell::RefCell;
    use std::f32::consts::PI;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::OnceLock;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow, SelectObject,
        SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
        DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
        DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD,
        HBITMAP, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        MONITOR_DEFAULTTOPRIMARY, OUT_TT_PRECIS, RGBQUAD, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, SetThreadDpiAwarenessContext,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, EndMenu, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowRect,
        KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW,
        SetCursor, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW,
        TrackPopupMenu, TranslateMessage, UpdateLayeredWindow, GWLP_USERDATA, HTCAPTION,
        HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, MF_CHECKED, MF_SEPARATOR,
        MF_STRING, MSG, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, TPM_NONOTIFY, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, ULW_ALPHA, WM_APP, WM_CANCELMODE, WM_DESTROY, WM_DISPLAYCHANGE,
        WM_DPICHANGED, WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL,
        WM_NCLBUTTONDOWN, WM_NULL, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    pub(super) const WM_APP_WIDGET_SYNC: u32 = WM_APP + 0x61;
    pub(super) const WM_APP_WIDGET_QUIT: u32 = WM_APP + 0x62;
    const WM_MOUSELEAVE: u32 = 0x02A3;
    const TIMER_ID_TEST_TIMEOUT: usize = 2;
    const TEST_TIMEOUT_POLL_MS: u32 = 1000;

    const MENU_CMD_SIZE_S: usize = 201;
    const MENU_CMD_SIZE_M: usize = 202;
    const MENU_CMD_SIZE_L: usize = 203;
    const MENU_CMD_LAYER_TOP: usize = 204;
    const MENU_CMD_LAYER_DESKTOP: usize = 205;
    const MENU_CMD_LOCK: usize = 206;
    const MENU_CMD_MODE_RULE: usize = 207;
    const MENU_CMD_MODE_GLOBAL: usize = 208;
    const MENU_CMD_MODE_DIRECT: usize = 209;
    const MENU_CMD_SYS_PROXY: usize = 210;
    const MENU_CMD_TUN: usize = 211;
    const MENU_CMD_OPEN_MAIN: usize = 212;
    const MENU_CMD_CLOSE: usize = 213;

    static WIDGET_CLASS_ATOM: OnceLock<u16> = OnceLock::new();

    #[inline]
    fn c32_rgba(c: Color32) -> (u8, u8, u8, u8) {
        (c.r(), c.g(), c.b(), c.a())
    }

    #[inline]
    fn c32_rgb(c: Color32) -> (u8, u8, u8) {
        (c.r(), c.g(), c.b())
    }

    #[inline]
    fn lerp_c32(a: Color32, b: Color32, t: f32) -> Color32 {
        let t = t.clamp(0.0, 1.0);
        let mix = |x: u8, y: u8| ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8;
        Color32::from_rgba_unmultiplied(
            mix(a.r(), b.r()),
            mix(a.g(), b.g()),
            mix(a.b(), b.b()),
            mix(a.a(), b.a()),
        )
    }

    #[inline]
    fn pack_premul_bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
        let a32 = a as u32;
        let rp = ((r as u32) * a32 + 127) / 255;
        let gp = ((g as u32) * a32 + 127) / 255;
        let bp = ((b as u32) * a32 + 127) / 255;
        (a32 << 24) | (rp << 16) | (gp << 8) | bp
    }

    #[inline]
    fn blend_over_premul(dst: u32, src_r: u8, src_g: u8, src_b: u8, src_a: u8) -> u32 {
        if src_a == 0 {
            return dst;
        }
        if src_a == 255 {
            return (255u32 << 24)
                | ((src_r as u32) << 16)
                | ((src_g as u32) << 8)
                | (src_b as u32);
        }
        let sa = src_a as u32;
        let inv = 255 - sa;

        let da = (dst >> 24) & 0xFF;
        let dr = (dst >> 16) & 0xFF;
        let dg = (dst >> 8) & 0xFF;
        let db = dst & 0xFF;

        let sr_p = ((src_r as u32) * sa + 127) / 255;
        let sg_p = ((src_g as u32) * sa + 127) / 255;
        let sb_p = ((src_b as u32) * sa + 127) / 255;

        let out_a = (sa + ((da * inv + 127) / 255)).min(255);
        let out_r = (sr_p + ((dr * inv + 127) / 255)).min(255);
        let out_g = (sg_p + ((dg * inv + 127) / 255)).min(255);
        let out_b = (sb_p + ((db * inv + 127) / 255)).min(255);

        (out_a << 24) | (out_r << 16) | (out_g << 8) | out_b
    }

    #[inline]
    fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
        let r = r.min(hw).min(hh).max(0.0);
        let qx = (px - cx).abs() - (hw - r);
        let qy = (py - cy).abs() - (hh - r);
        let outside = qx.max(0.0).hypot(qy.max(0.0));
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn triangle_sdf(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
        let e0x = bx - ax;
        let e0y = by - ay;
        let e1x = cx - bx;
        let e1y = cy - by;
        let e2x = ax - cx;
        let e2y = ay - cy;

        let v0x = px - ax;
        let v0y = py - ay;
        let v1x = px - bx;
        let v1y = py - by;
        let v2x = px - cx;
        let v2y = py - cy;

        let t0 = ((v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y).max(1e-6)).clamp(0.0, 1.0);
        let t1 = ((v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y).max(1e-6)).clamp(0.0, 1.0);
        let t2 = ((v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y).max(1e-6)).clamp(0.0, 1.0);

        let pq0x = v0x - e0x * t0;
        let pq0y = v0y - e0y * t0;
        let pq1x = v1x - e1x * t1;
        let pq1y = v1y - e1y * t1;
        let pq2x = v2x - e2x * t2;
        let pq2y = v2y - e2y * t2;

        let orient = (e0x * e2y - e0y * e2x).signum();
        let d = (pq0x * pq0x + pq0y * pq0y)
            .min(pq1x * pq1x + pq1y * pq1y)
            .min(pq2x * pq2x + pq2y * pq2y);

        let s0 = orient * (v0x * e0y - v0y * e0x);
        let s1 = orient * (v1x * e1y - v1y * e1x);
        let s2 = orient * (v2x * e2y - v2y * e2x);
        let inside = s0.min(s1).min(s2);
        -d.sqrt() * inside.signum()
    }

    #[inline]
    fn ellipse_sdf(px: f32, py: f32, rx: f32, ry: f32) -> f32 {
        let ex = px / rx;
        let ey = py / ry;
        let k0 = ex.hypot(ey);
        let k1 = (ex / rx).hypot(ey / ry);
        if k1 > 1e-6 {
            k0 * (k0 - 1.0) / k1
        } else {
            -rx.min(ry)
        }
    }

    #[inline]
    fn segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let vx = bx - ax;
        let vy = by - ay;
        let len_sq = vx * vx + vy * vy;
        let t = if len_sq > 1e-6 {
            ((px - ax) * vx + (py - ay) * vy) / len_sq
        } else {
            0.0
        }
        .clamp(0.0, 1.0);
        (px - (ax + t * vx)).hypot(py - (ay + t * vy))
    }

    unsafe fn query_widget_display_metrics(
        hwnd: Option<HWND>,
        explicit_dpi: Option<u32>,
        suggested_rect: Option<RECT>,
    ) -> (f32, RECT) {
        let mut work_rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work_rect as *mut RECT).cast(), 0);

        let primary_mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let active_mon = suggested_rect
            .map(|sr| MonitorFromRect(&sr, MONITOR_DEFAULTTONEAREST))
            .filter(|m| !m.is_null())
            .or_else(|| {
                hwnd.map(|h| MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
                    .filter(|m| !m.is_null())
            })
            .unwrap_or(primary_mon);

        let mut phys_w = GetSystemMetrics(SM_CXSCREEN).max(0) as u32;
        let mut phys_h = GetSystemMetrics(SM_CYSCREEN).max(0) as u32;

        if !active_mon.is_null() {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                rcMonitor: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                rcWork: work_rect,
                dwFlags: 0,
            };
            if GetMonitorInfoW(active_mon, &mut mi) != 0 {
                work_rect = mi.rcWork;
                let mw = (mi.rcMonitor.right - mi.rcMonitor.left).max(0) as u32;
                let mh = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(0) as u32;
                if mw > 0 && mh > 0 {
                    phys_w = mw;
                    phys_h = mh;
                }
            }
        }

        let mut dpi = explicit_dpi.filter(|&d| d > 0).unwrap_or(0);
        if dpi == 0 {
            if let Some(h) = hwnd {
                let d = GetDpiForWindow(h);
                if d > 0 {
                    dpi = d;
                }
            }
        }
        if dpi == 0 && !active_mon.is_null() {
            let mut dx: u32 = 0;
            let mut dy: u32 = 0;
            if GetDpiForMonitor(active_mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
                dpi = dx;
            }
        }
        if dpi == 0 {
            let d = GetDpiForSystem();
            dpi = if d > 0 { d } else { 96 };
        }

        let os_scale = (dpi as f32 / 96.0).clamp(1.0, 4.0);
        let target_scale = resolve_auto_hidpi_scale(phys_w, phys_h, os_scale);
        (target_scale, work_rect)
    }

    fn clamp_rect_to_work_area(x: i32, y: i32, w: i32, h: i32, work: RECT) -> (i32, i32) {
        let min_x = work.left;
        let min_y = work.top;
        let max_x = (work.right - w).max(min_x);
        let max_y = (work.bottom - h).max(min_y);
        (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
    }

    fn resolve_initial_position(
        saved: &DesktopWidgetSavedState,
        phys_w: i32,
        phys_h: i32,
        scale: f32,
    ) -> (i32, i32) {
        let mut work_rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let (virt_left, virt_top, virt_right, virt_bottom) = unsafe {
            let _ =
                SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work_rect as *mut RECT).cast(), 0);
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if vw > 0 && vh > 0 {
                (vx, vy, vx + vw, vy + vh)
            } else {
                (
                    work_rect.left,
                    work_rect.top,
                    work_rect.right,
                    work_rect.bottom,
                )
            }
        };

        if let (Some(sx), Some(sy)) = (saved.x, saved.y) {
            if is_valid_saved_position(sx, sy) {
                let in_bounds = sx + phys_w >= virt_left + 48
                    && sx <= virt_right - 48
                    && sy + phys_h >= virt_top + 24
                    && sy <= virt_bottom - 24;
                if in_bounds {
                    return (sx, sy);
                }
            }
        }

        let margin = (28.0 * scale).round() as i32;
        let default_x = work_rect.right - phys_w - margin;
        let default_y = work_rect.top + (80.0 * scale).round() as i32;
        clamp_rect_to_work_area(default_x, default_y, phys_w, phys_h, work_rect)
    }

    // ------------------------------------------------------------------------
    // Pure Win32 GDI + Premultiplied BGRA DIB 2D Vector Surface
    // ------------------------------------------------------------------------

    pub(super) struct Win32WidgetSurface {
        mem_dc: HDC,
        dib: HBITMAP,
        prev_bmp: HGDIOBJ,
        bits_ptr: *mut u32,
        font_body_bold: HFONT,
        font_caption: HFONT,
        font_caption_bold: HFONT,
        font_micro: HFONT,
        font_micro_bold: HFONT,
        font_mono_sm: HFONT,
        font_mono_xs: HFONT,
        pub(super) phys_w: i32,
        pub(super) phys_h: i32,
        pub(super) scale: f32,
        pub(super) size: DesktopWidgetSize,
        pub(super) canvas: Vec<u32>,
    }

    impl Win32WidgetSurface {
        pub(super) unsafe fn create(size: DesktopWidgetSize, scale: f32) -> anyhow::Result<Self> {
            let (lw, lh) = size.dimensions();
            let phys_w = (lw * scale).round().max(120.0) as i32;
            let phys_h = (lh * scale).round().max(120.0) as i32;

            let mem_dc = CreateCompatibleDC(null_mut());
            if mem_dc.is_null() {
                anyhow::bail!("CreateCompatibleDC failed for desktop widget");
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: phys_w,
                    biHeight: -phys_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: (phys_w * phys_h * 4) as u32,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [RGBQUAD {
                    rgbBlue: 0,
                    rgbGreen: 0,
                    rgbRed: 0,
                    rgbReserved: 0,
                }],
            };

            let mut raw_bits: *mut core::ffi::c_void = null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut raw_bits, null_mut(), 0);
            if dib.is_null() || raw_bits.is_null() {
                if !dib.is_null() {
                    let _ = DeleteObject(dib as HGDIOBJ);
                }
                let _ = DeleteDC(mem_dc);
                anyhow::bail!("CreateDIBSection failed for desktop widget");
            }

            let prev_bmp = SelectObject(mem_dc, dib as HGDIOBJ);
            let _ = SetBkMode(mem_dc, TRANSPARENT as i32);

            let make_font = |pt_height: f32, weight: u32, face: &str| -> HFONT {
                let mut wide: Vec<u16> = face.encode_utf16().collect();
                wide.truncate(31);
                wide.push(0);
                CreateFontW(
                    -(pt_height * scale).round().max(9.0) as i32,
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_TT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    ANTIALIASED_QUALITY as u32,
                    (DEFAULT_PITCH | FF_DONTCARE) as u32,
                    wide.as_ptr(),
                )
            };

            let font_body_bold = make_font(13.0, FW_SEMIBOLD, "Microsoft YaHei UI");
            let font_caption = make_font(12.0, FW_NORMAL, "Microsoft YaHei UI");
            let font_caption_bold = make_font(12.0, FW_SEMIBOLD, "Microsoft YaHei UI");
            let font_micro = make_font(10.6, FW_NORMAL, "Microsoft YaHei UI");
            let font_micro_bold = make_font(10.6, FW_SEMIBOLD, "Microsoft YaHei UI");
            let font_mono_sm = make_font(10.6, FW_MEDIUM, "Consolas");
            let font_mono_xs = make_font(9.5, FW_BOLD, "Consolas");

            let pixel_len = (phys_w * phys_h) as usize;
            Ok(Self {
                mem_dc,
                dib,
                prev_bmp,
                bits_ptr: raw_bits as *mut u32,
                font_body_bold,
                font_caption,
                font_caption_bold,
                font_micro,
                font_micro_bold,
                font_mono_sm,
                font_mono_xs,
                phys_w,
                phys_h,
                scale,
                size,
                canvas: vec![0u32; pixel_len],
            })
        }

        #[inline]
        fn clip_bounds(&self, clip: Option<FRect>) -> (i32, i32, i32, i32) {
            let s = self.scale;
            if let Some(c) = clip {
                (
                    (c.x0 * s).floor().max(0.0) as i32,
                    (c.y0 * s).floor().max(0.0) as i32,
                    (c.x1 * s).ceil().min(self.phys_w as f32) as i32,
                    (c.y1 * s).ceil().min(self.phys_h as f32) as i32,
                )
            } else {
                (0, 0, self.phys_w, self.phys_h)
            }
        }

        fn fill_rounded_rect(
            &mut self,
            r: FRect,
            radius: f32,
            fill: Color32,
            border: Option<(f32, Color32)>,
            clip: Option<FRect>,
        ) {
            let s = self.scale;
            let (x0, y0, x1, y1) = (r.x0 * s, r.y0 * s, r.x1 * s, r.y1 * s);
            let cx = (x0 + x1) * 0.5;
            let cy = (y0 + y1) * 0.5;
            let hw = (x1 - x0) * 0.5;
            let hh = (y1 - y0) * 0.5;
            if hw <= 0.1 || hh <= 0.1 {
                return;
            }
            let rad = (radius * s).min(hw).min(hh);
            let (cx0, cy0, cx1, cy1) = self.clip_bounds(clip);
            let min_x = ((x0 - 1.5).floor() as i32).max(cx0);
            let max_x = ((x1 + 1.5).ceil() as i32).min(cx1 - 1);
            let min_y = ((y0 - 1.5).floor() as i32).max(cy0);
            let max_y = ((y1 + 1.5).ceil() as i32).min(cy1 - 1);
            if min_x > max_x || min_y > max_y {
                return;
            }

            let (fr, fg, fb, fa) = c32_rgba(fill);
            let border_px = border.map(|(w, c)| ((w * s).max(0.8), c32_rgba(c)));
            let inset_fast = (rad + border_px.map(|(w, _)| w).unwrap_or(0.0) + 2.0).ceil();
            let fast_x0 = (x0 + inset_fast) as i32;
            let fast_x1 = (x1 - inset_fast) as i32;
            let fast_y0 = (y0 + inset_fast) as i32;
            let fast_y1 = (y1 - inset_fast) as i32;
            let stride = self.phys_w as usize;

            for yy in min_y..=max_y {
                let py = yy as f32 + 0.5;
                let row = (yy as usize) * stride;
                let in_fast_y = yy >= fast_y0 && yy <= fast_y1 && fast_x0 < fast_x1;
                for xx in min_x..=max_x {
                    if in_fast_y && xx >= fast_x0 && xx <= fast_x1 {
                        if fa > 0 {
                            let idx = row + xx as usize;
                            self.canvas[idx] = blend_over_premul(self.canvas[idx], fr, fg, fb, fa);
                        }
                        continue;
                    }
                    let px = xx as f32 + 0.5;
                    let d = rounded_box_sdf(px, py, cx, cy, hw, hh, rad);
                    let outer_cov = (0.5 - d).clamp(0.0, 1.0);
                    if outer_cov <= 0.0 {
                        continue;
                    }
                    let idx = row + xx as usize;
                    if fa > 0 {
                        let a = ((fa as f32) * outer_cov).round() as u8;
                        self.canvas[idx] = blend_over_premul(self.canvas[idx], fr, fg, fb, a);
                    }
                    if let Some((bw, (br, bg, bb, ba))) = border_px {
                        if ba > 0 {
                            let b_cov = (0.5 + d + bw).clamp(0.0, 1.0) * outer_cov;
                            if b_cov > 0.0 {
                                let a = ((ba as f32) * b_cov).round() as u8;
                                self.canvas[idx] =
                                    blend_over_premul(self.canvas[idx], br, bg, bb, a);
                            }
                        }
                    }
                }
            }
        }

        fn fill_card_shell(
            &mut self,
            card: FRect,
            palette: &ThemePalette,
            tokens: &WidgetSurfaceTokens,
        ) {
            self.canvas.fill(0);
            let s = self.scale;
            let outer = card.shrink(0.5, 0.5);
            let cx = outer.cx() * s;
            let cy = outer.cy() * s;
            let hw = outer.width() * 0.5 * s;
            let hh = outer.height() * 0.5 * s;
            let rad = (CARD_CORNER_RADIUS as f32) * s;
            let border_w = (1.0 * s).max(0.9);
            let sheen_w = (1.0 * s).max(0.8);

            let (bg_r, bg_g, bg_b, bg_a) = c32_rgba(tokens.card_bg);
            let (bd_r, bd_g, bd_b, bd_a) = c32_rgba(tokens.card_border);
            let (sh_r, sh_g, sh_b, sh_a) = c32_rgba(tokens.inner_sheen);

            let glow_r = (card.width().max(card.height()) * 0.52).clamp(72.0, 180.0) * s;
            let g1x = (outer.x0 + outer.width() * 0.14) * s;
            let g1y = (outer.y0 + outer.height() * 0.14) * s;
            let g1_peak = if palette.is_dark {
                0.085_f32
            } else {
                0.075_f32
            };
            let (g1_r, g1_g, g1_b) = c32_rgb(tokens.glow_top);

            let g2x = (outer.x1 - outer.width() * 0.14) * s;
            let g2y = (outer.y1 - outer.height() * 0.14) * s;
            let g2_r_lim = glow_r * 0.92;
            let g2_peak = if palette.is_dark { 0.08_f32 } else { 0.07_f32 };
            let (g2_r, g2_g, g2_b) = c32_rgb(tokens.glow_bottom);

            let stride = self.phys_w as usize;
            for yy in 0..self.phys_h {
                let py = yy as f32 + 0.5;
                let row = (yy as usize) * stride;
                for xx in 0..self.phys_w {
                    let px = xx as f32 + 0.5;
                    let d = rounded_box_sdf(px, py, cx, cy, hw, hh, rad);
                    let outer_cov = (0.5 - d).clamp(0.0, 1.0);
                    if outer_cov <= 0.0 {
                        continue;
                    }
                    let mut pix = pack_premul_bgra(
                        bg_r,
                        bg_g,
                        bg_b,
                        ((bg_a as f32) * outer_cov).round() as u8,
                    );

                    // Ambient corner glows strictly clipped inside card SDF
                    let d1 = (px - g1x).hypot(py - g1y);
                    if d1 < glow_r {
                        let t = 1.0 - d1 / glow_r;
                        let a = (255.0 * g1_peak * t * t * outer_cov).round() as u8;
                        if a > 0 {
                            pix = blend_over_premul(pix, g1_r, g1_g, g1_b, a);
                        }
                    }
                    let d2 = (px - g2x).hypot(py - g2y);
                    if d2 < g2_r_lim {
                        let t = 1.0 - d2 / g2_r_lim;
                        let a = (255.0 * g2_peak * t * t * outer_cov).round() as u8;
                        if a > 0 {
                            pix = blend_over_premul(pix, g2_r, g2_g, g2_b, a);
                        }
                    }

                    // Inner frosted sheen rim just inside outer border
                    if d > -(border_w + sheen_w + 1.0) && d < -border_w + 0.5 && sh_a > 0 {
                        let inner_cov = (0.5 + d + border_w + sheen_w).clamp(0.0, 1.0)
                            * (0.5 - (d + border_w)).clamp(0.0, 1.0)
                            * outer_cov;
                        if inner_cov > 0.0 {
                            pix = blend_over_premul(
                                pix,
                                sh_r,
                                sh_g,
                                sh_b,
                                ((sh_a as f32) * inner_cov).round() as u8,
                            );
                        }
                    }

                    // Crisp 1px outer hairline border
                    let b_cov = (0.5 + d + border_w).clamp(0.0, 1.0) * outer_cov;
                    if b_cov > 0.0 {
                        pix = blend_over_premul(
                            pix,
                            bd_r,
                            bd_g,
                            bd_b,
                            ((bd_a as f32) * b_cov).round() as u8,
                        );
                    }
                    self.canvas[row + xx as usize] = pix;
                }
            }
        }

        fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: Color32, clip: Option<FRect>) {
            let s = self.scale;
            let (pcx, pcy, pr) = (cx * s, cy * s, r * s);
            let (cx0, cy0, cx1, cy1) = self.clip_bounds(clip);
            let min_x = ((pcx - pr - 1.5).floor() as i32).max(cx0);
            let max_x = ((pcx + pr + 1.5).ceil() as i32).min(cx1 - 1);
            let min_y = ((pcy - pr - 1.5).floor() as i32).max(cy0);
            let max_y = ((pcy + pr + 1.5).ceil() as i32).min(cy1 - 1);
            if min_x > max_x || min_y > max_y {
                return;
            }
            let (cr, cg, cb, ca) = c32_rgba(color);
            if ca == 0 {
                return;
            }
            let stride = self.phys_w as usize;
            for yy in min_y..=max_y {
                let py = yy as f32 + 0.5;
                let row = (yy as usize) * stride;
                for xx in min_x..=max_x {
                    let px = xx as f32 + 0.5;
                    let d = (px - pcx).hypot(py - pcy) - pr;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let idx = row + xx as usize;
                        self.canvas[idx] = blend_over_premul(
                            self.canvas[idx],
                            cr,
                            cg,
                            cb,
                            ((ca as f32) * cov).round() as u8,
                        );
                    }
                }
            }
        }

        fn stroke_circle(
            &mut self,
            cx: f32,
            cy: f32,
            r: f32,
            stroke_w: f32,
            color: Color32,
            clip: Option<FRect>,
        ) {
            let s = self.scale;
            let (pcx, pcy, pr) = (cx * s, cy * s, r * s);
            let half_sw = (stroke_w * s * 0.5).max(0.45);
            let (cx0, cy0, cx1, cy1) = self.clip_bounds(clip);
            let ext = pr + half_sw + 1.5;
            let min_x = ((pcx - ext).floor() as i32).max(cx0);
            let max_x = ((pcx + ext).ceil() as i32).min(cx1 - 1);
            let min_y = ((pcy - ext).floor() as i32).max(cy0);
            let max_y = ((pcy + ext).ceil() as i32).min(cy1 - 1);
            if min_x > max_x || min_y > max_y {
                return;
            }
            let (cr, cg, cb, ca) = c32_rgba(color);
            if ca == 0 {
                return;
            }
            let stride = self.phys_w as usize;
            for yy in min_y..=max_y {
                let py = yy as f32 + 0.5;
                let row = (yy as usize) * stride;
                for xx in min_x..=max_x {
                    let px = xx as f32 + 0.5;
                    let d = ((px - pcx).hypot(py - pcy) - pr).abs() - half_sw;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let idx = row + xx as usize;
                        self.canvas[idx] = blend_over_premul(
                            self.canvas[idx],
                            cr,
                            cg,
                            cb,
                            ((ca as f32) * cov).round() as u8,
                        );
                    }
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_line(
            &mut self,
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
            stroke_w: f32,
            color: Color32,
            clip: Option<FRect>,
        ) {
            let s = self.scale;
            let (ax, ay, bx, by) = (x0 * s, y0 * s, x1 * s, y1 * s);
            let half_sw = (stroke_w * s * 0.5).max(0.45);
            let (cx0, cy0, cx1, cy1) = self.clip_bounds(clip);
            let pad = half_sw + 1.5;
            let min_x = ((ax.min(bx) - pad).floor() as i32).max(cx0);
            let max_x = ((ax.max(bx) + pad).ceil() as i32).min(cx1 - 1);
            let min_y = ((ay.min(by) - pad).floor() as i32).max(cy0);
            let max_y = ((ay.max(by) + pad).ceil() as i32).min(cy1 - 1);
            if min_x > max_x || min_y > max_y {
                return;
            }
            let (cr, cg, cb, ca) = c32_rgba(color);
            if ca == 0 {
                return;
            }
            let stride = self.phys_w as usize;
            for yy in min_y..=max_y {
                let py = yy as f32 + 0.5;
                let row = (yy as usize) * stride;
                for xx in min_x..=max_x {
                    let px = xx as f32 + 0.5;
                    let d = segment_dist(px, py, ax, ay, bx, by) - half_sw;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let idx = row + xx as usize;
                        self.canvas[idx] = blend_over_premul(
                            self.canvas[idx],
                            cr,
                            cg,
                            cb,
                            ((ca as f32) * cov).round() as u8,
                        );
                    }
                }
            }
        }

        fn draw_polyline(
            &mut self,
            pts: &[(f32, f32)],
            stroke_w: f32,
            color: Color32,
            clip: Option<FRect>,
        ) {
            if pts.len() < 2 {
                return;
            }
            let s = self.scale;
            let half_sw = (stroke_w * s * 0.5).max(0.45);
            let (cx0, cy0, cx1, cy1) = self.clip_bounds(clip);
            let mut min_xf = f32::MAX;
            let mut max_xf = f32::MIN;
            let mut min_yf = f32::MAX;
            let mut max_yf = f32::MIN;
            let scaled: Vec<(f32, f32)> = pts
                .iter()
                .map(|&(x, y)| {
                    let sx = x * s;
                    let sy = y * s;
                    min_xf = min_xf.min(sx);
                    max_xf = max_xf.max(sx);
                    min_yf = min_yf.min(sy);
                    max_yf = max_yf.max(sy);
                    (sx, sy)
                })
                .collect();
            let pad = half_sw + 1.5;
            let min_x = ((min_xf - pad).floor() as i32).max(cx0);
            let max_x = ((max_xf + pad).ceil() as i32).min(cx1 - 1);
            let min_y = ((min_yf - pad).floor() as i32).max(cy0);
            let max_y = ((max_yf + pad).ceil() as i32).min(cy1 - 1);
            if min_x > max_x || min_y > max_y {
                return;
            }
            let (cr, cg, cb, ca) = c32_rgba(color);
            if ca == 0 {
                return;
            }
            let stride = self.phys_w as usize;
            for yy in min_y..=max_y {
                let py = yy as f32 + 0.5;
                let row = (yy as usize) * stride;
                for xx in min_x..=max_x {
                    let px = xx as f32 + 0.5;
                    let mut best = f32::MAX;
                    for pair in scaled.windows(2) {
                        let (ax, ay) = pair[0];
                        let (bx, by) = pair[1];
                        if px + pad < ax.min(bx)
                            || px - pad > ax.max(bx)
                            || py + pad < ay.min(by)
                            || py - pad > ay.max(by)
                        {
                            continue;
                        }
                        best = best.min(segment_dist(px, py, ax, ay, bx, by));
                    }
                    let cov = (0.5 - (best - half_sw)).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let idx = row + xx as usize;
                        self.canvas[idx] = blend_over_premul(
                            self.canvas[idx],
                            cr,
                            cg,
                            cb,
                            ((ca as f32) * cov).round() as u8,
                        );
                    }
                }
            }
        }

        fn fill_area_under_curve(
            &mut self,
            pts: &[(f32, f32)],
            baseline_y: f32,
            color: Color32,
            clip: FRect,
        ) {
            if pts.len() < 2 {
                return;
            }
            let s = self.scale;
            let (cx0, cy0, cx1, cy1) = self.clip_bounds(Some(clip));
            let base_py = baseline_y * s;
            let max_y = (base_py.ceil() as i32).min(cy1 - 1);
            let (cr, cg, cb, ca) = c32_rgba(color);
            if ca == 0 || cy0 > max_y {
                return;
            }
            let stride = self.phys_w as usize;
            for pair in pts.windows(2) {
                let (ax, ay) = (pair[0].0 * s, pair[0].1 * s);
                let (bx, by) = (pair[1].0 * s, pair[1].1 * s);
                let seg_w = bx - ax;
                if seg_w <= 1e-4 {
                    continue;
                }
                let x_start = (ax.floor() as i32).max(cx0);
                let x_end = (bx.ceil() as i32).min(cx1 - 1);
                for xx in x_start..=x_end {
                    let px = xx as f32 + 0.5;
                    if px < ax || px > bx {
                        continue;
                    }
                    let t = ((px - ax) / seg_w).clamp(0.0, 1.0);
                    let top_py = ay + (by - ay) * t;
                    let y_start = (top_py.floor() as i32).max(cy0);
                    for yy in y_start..=max_y {
                        let py = yy as f32 + 0.5;
                        let cov = (py - top_py + 0.5).clamp(0.0, 1.0)
                            * (base_py - py + 0.5).clamp(0.0, 1.0);
                        if cov > 0.0 {
                            let idx = (yy as usize) * stride + xx as usize;
                            self.canvas[idx] = blend_over_premul(
                                self.canvas[idx],
                                cr,
                                cg,
                                cb,
                                ((ca as f32) * cov).round() as u8,
                            );
                        }
                    }
                }
            }
        }

        fn draw_mascot_badge(&mut self, cx: f32, cy: f32, r: f32, palette: &ThemePalette) {
            let s = self.scale;
            let (pcx, pcy, pr) = (cx * s, cy * s, r * s);
            let min_x = ((pcx - pr - 1.5).floor() as i32).max(0);
            let max_x = ((pcx + pr + 1.5).ceil() as i32).min(self.phys_w - 1);
            let min_y = ((pcy - pr - 1.5).floor() as i32).max(0);
            let max_y = ((pcy + pr + 1.5).ceil() as i32).min(self.phys_h - 1);
            if min_x > max_x || min_y > max_y {
                return;
            }
            let (bg_r, bg_g, bg_b) = if palette.is_dark {
                (0x36, 0x30, 0x42)
            } else {
                (0xF7, 0xF3, 0xEC)
            };
            let (bd_r, bd_g, bd_b) = c32_rgb(palette.border_subtle);
            let (cat_r, cat_g, cat_b) = if palette.is_dark {
                (0xB5, 0xA7, 0xE3)
            } else {
                (0xA6, 0x97, 0xD6)
            };
            let (ear_r, ear_g, ear_b) = (0x8A, 0x7B, 0xBE);
            let (cream_r, cream_g, cream_b) = (0xF7, 0xF0, 0xE0);
            let (mint_r, mint_g, mint_b) = (0x74, 0xB9, 0x9F);
            let (eye_r, eye_g, eye_b) = (0x35, 0x2F, 0x42);
            let (bolt_r, bolt_g, bolt_b) = (0x37, 0xC7, 0x99);

            let local_scale = pr / 11.0;
            let inv_local = 1.0 / local_scale.max(0.01);
            let stride = self.phys_w as usize;

            for yy in min_y..=max_y {
                let py = yy as f32 + 0.5;
                let row = (yy as usize) * stride;
                for xx in min_x..=max_x {
                    let px = xx as f32 + 0.5;
                    let dx = px - pcx;
                    let dy = py - pcy;
                    let d_med = dx.hypot(dy) - pr;
                    let med_cov = (0.5 - d_med).clamp(0.0, 1.0);
                    if med_cov <= 0.0 {
                        continue;
                    }
                    let idx = row + xx as usize;
                    let mut pix = blend_over_premul(
                        self.canvas[idx],
                        bg_r,
                        bg_g,
                        bg_b,
                        (255.0 * med_cov).round() as u8,
                    );
                    let bd_cov = (0.5 + d_med + 0.9 * s).clamp(0.0, 1.0) * med_cov;
                    if bd_cov > 0.0 {
                        pix = blend_over_premul(
                            pix,
                            bd_r,
                            bd_g,
                            bd_b,
                            (255.0 * bd_cov).round() as u8,
                        );
                    }

                    let lx = dx * inv_local;
                    let ly = dy * inv_local;
                    let d_bot = ellipse_sdf(lx, ly - 3.9, 6.2, 3.1) * local_scale;
                    let bot_cov = (0.5 - d_bot).clamp(0.0, 1.0) * med_cov;
                    if bot_cov > 0.0 {
                        pix = blend_over_premul(
                            pix,
                            mint_r,
                            mint_g,
                            mint_b,
                            (255.0 * bot_cov).round() as u8,
                        );
                    }
                    let d_cream = rounded_box_sdf(lx, ly, 0.0, 2.2, 6.3, 1.35, 1.1) * local_scale;
                    let cream_cov = (0.5 - d_cream).clamp(0.0, 1.0) * med_cov;
                    if cream_cov > 0.0 {
                        pix = blend_over_premul(
                            pix,
                            cream_r,
                            cream_g,
                            cream_b,
                            (255.0 * cream_cov).round() as u8,
                        );
                    }
                    let d_top = ellipse_sdf(lx, ly + 0.6, 6.6, 3.8);
                    let d_ear_l = triangle_sdf(lx, ly, -6.1, -0.5, -5.8, -6.6, -1.0, -3.3) - 0.6;
                    let d_ear_r = triangle_sdf(lx, ly, 6.1, -0.5, 5.8, -6.6, 1.0, -3.3) - 0.6;
                    let cat_cov = (0.5 - d_top.min(d_ear_l).min(d_ear_r) * local_scale)
                        .clamp(0.0, 1.0)
                        * med_cov;
                    if cat_cov > 0.0 {
                        pix = blend_over_premul(
                            pix,
                            cat_r,
                            cat_g,
                            cat_b,
                            (255.0 * cat_cov).round() as u8,
                        );
                        let d_il = (triangle_sdf(lx, ly, -5.0, -1.5, -4.8, -5.1, -2.2, -3.2) - 0.2)
                            * local_scale;
                        let d_ir = (triangle_sdf(lx, ly, 5.0, -1.5, 4.8, -5.1, 2.2, -3.2) - 0.2)
                            * local_scale;
                        let in_cov = (0.5 - d_il.min(d_ir)).clamp(0.0, 1.0) * cat_cov;
                        if in_cov > 0.0 {
                            pix = blend_over_premul(
                                pix,
                                ear_r,
                                ear_g,
                                ear_b,
                                (240.0 * in_cov).round() as u8,
                            );
                        }
                        let d_el = ((lx + 2.5).hypot(ly + 0.5) - 1.0) * local_scale;
                        let d_er = ((lx - 2.5).hypot(ly + 0.5) - 1.0) * local_scale;
                        let eye_cov = (0.5 - d_el.min(d_er)).clamp(0.0, 1.0) * cat_cov;
                        if eye_cov > 0.0 {
                            pix = blend_over_premul(
                                pix,
                                eye_r,
                                eye_g,
                                eye_b,
                                (255.0 * eye_cov).round() as u8,
                            );
                        }
                    }
                    let d_bt = triangle_sdf(lx, ly, 1.2, -0.4, -2.0, 2.7, 0.4, 2.7);
                    let d_bb = triangle_sdf(lx, ly, 2.0, 2.2, -0.4, 2.2, -1.2, 5.6);
                    let bolt_cov = (0.5 - d_bt.min(d_bb) * local_scale).clamp(0.0, 1.0) * med_cov;
                    if bolt_cov > 0.0 {
                        pix = blend_over_premul(
                            pix,
                            bolt_r,
                            bolt_g,
                            bolt_b,
                            (255.0 * bolt_cov).round() as u8,
                        );
                    }
                    self.canvas[idx] = pix;
                }
            }
        }

        fn draw_power_icon(&mut self, cx: f32, cy: f32, r: f32, color: Color32) {
            let sw = (r * 0.21).clamp(1.7, 2.5);
            let start_a = -0.29 * PI;
            let end_a = 1.29 * PI;
            const STEPS: usize = 22;
            let pts: Vec<(f32, f32)> = (0..=STEPS)
                .map(|i| {
                    let a = start_a + (end_a - start_a) * (i as f32 / STEPS as f32);
                    (cx + r * a.cos(), cy + r * a.sin())
                })
                .collect();
            self.draw_polyline(&pts, sw, color, None);
            self.draw_line(cx, cy - r * 1.12, cx, cy - r * 0.14, sw, color, None);
        }

        fn draw_speed_arrow(&mut self, cx: f32, cy: f32, pointing_down: bool, color: Color32) {
            let half_h = 3.2_f32;
            let wing = 2.1_f32;
            let (tip_y, tail_y, wing_y) = if pointing_down {
                (cy + half_h, cy - half_h, cy + half_h - wing)
            } else {
                (cy - half_h, cy + half_h, cy - half_h + wing)
            };
            self.draw_line(cx, tail_y, cx, tip_y, 1.3, color, None);
            self.draw_line(cx - wing, wing_y, cx, tip_y, 1.3, color, None);
            self.draw_line(cx + wing, wing_y, cx, tip_y, 1.3, color, None);
        }

        fn draw_pin_icon(&mut self, rect: FRect, always_on_top: bool, color: Color32) {
            let side = rect.width().min(rect.height()).max(8.0);
            let left = rect.cx() - side * 0.5;
            let top = rect.cy() - side * 0.5;
            let k = side / 16.0;
            let sw = (1.35 * k).clamp(1.05, 1.8);
            let pt = |x: f32, y: f32| (left + x * k, top + y * k);

            if always_on_top {
                let (x0, y0) = pt(4.2, 3.0);
                let (x1, y1) = pt(11.8, 3.0);
                self.draw_line(x0, y0, x1, y1, sw, color, None);
                self.fill_rounded_rect(
                    FRect::new(
                        left + 4.8 * k,
                        top + 3.0 * k,
                        left + 11.2 * k,
                        top + 9.2 * k,
                    ),
                    1.5 * k,
                    color,
                    None,
                    None,
                );
                let (nx0, ny0) = pt(8.0, 9.2);
                let (nx1, ny1) = pt(8.0, 14.2);
                self.draw_line(nx0, ny0, nx1, ny1, sw, color, None);
            } else {
                let pts = [
                    pt(5.6, 3.0),
                    pt(10.4, 3.0),
                    pt(11.6, 9.0),
                    pt(4.4, 9.0),
                    pt(5.6, 3.0),
                ];
                self.draw_polyline(&pts, sw, color, None);
                let (x0, y0) = pt(4.6, 3.0);
                let (x1, y1) = pt(11.4, 3.0);
                self.draw_line(x0, y0, x1, y1, sw, color, None);
                let (nx0, ny0) = pt(8.0, 9.0);
                let (nx1, ny1) = pt(8.0, 14.0);
                self.draw_line(nx0, ny0, nx1, ny1, sw, color, None);
            }
        }

        fn draw_lock_icon(&mut self, rect: FRect, locked: bool, color: Color32) {
            let side = rect.width().min(rect.height()).max(8.0);
            let left = rect.cx() - side * 0.5;
            let top = rect.cy() - side * 0.5;
            let k = side / 16.0;
            let sw = (1.35 * k).clamp(1.05, 1.8);
            let body = FRect::new(
                left + 3.0 * k,
                top + 7.6 * k,
                left + 13.0 * k,
                top + 14.2 * k,
            );
            self.fill_rounded_rect(
                body,
                (2.0 * k).max(1.0),
                Color32::TRANSPARENT,
                Some((sw, color)),
                None,
            );

            let y_lift = if locked { 0.0 } else { -1.2 };
            let arch_pts: Vec<(f32, f32)> = (0..=10)
                .map(|i| {
                    let a = PI + PI * (i as f32 / 10.0);
                    (
                        left + (8.0 + 2.8 * a.cos()) * k,
                        top + (5.2 + y_lift + 2.8 * a.sin()) * k,
                    )
                })
                .collect();
            self.draw_polyline(&arch_pts, sw, color, None);
            self.draw_line(
                left + 5.2 * k,
                top + 5.2 * k,
                left + 5.2 * k,
                top + 7.6 * k,
                sw,
                color,
                None,
            );
            if locked {
                self.draw_line(
                    left + 10.8 * k,
                    top + 5.2 * k,
                    left + 10.8 * k,
                    top + 7.6 * k,
                    sw,
                    color,
                    None,
                );
                self.fill_circle(
                    left + 8.0 * k,
                    top + 10.9 * k,
                    (1.05 * k).max(0.9),
                    color,
                    None,
                );
            }
        }

        fn draw_zap_icon(&mut self, cx: f32, cy: f32, size: f32, color: Color32) {
            let k = size / 16.0;
            let left = cx - size * 0.5;
            let top = cy - size * 0.5;
            let pts = [
                (left + 9.5 * k, top + 1.5 * k),
                (left + 3.2 * k, top + 9.2 * k),
                (left + 8.2 * k, top + 9.2 * k),
                (left + 6.5 * k, top + 14.5 * k),
                (left + 12.8 * k, top + 6.8 * k),
                (left + 7.8 * k, top + 6.8 * k),
                (left + 9.5 * k, top + 1.5 * k),
            ];
            self.draw_polyline(&pts, (1.3 * k).max(1.0), color, None);
        }

        fn draw_external_link_icon(&mut self, cx: f32, cy: f32, size: f32, color: Color32) {
            let k = size / 16.0;
            let left = cx - size * 0.5;
            let top = cy - size * 0.5;
            let sw = (1.4 * k).max(1.05);
            let box_pts = [
                (left + 8.0 * k, top + 3.2 * k),
                (left + 3.0 * k, top + 3.2 * k),
                (left + 3.0 * k, top + 13.0 * k),
                (left + 12.8 * k, top + 13.0 * k),
                (left + 12.8 * k, top + 8.0 * k),
            ];
            self.draw_polyline(&box_pts, sw, color, None);
            self.draw_line(
                left + 7.5 * k,
                top + 8.5 * k,
                left + 13.2 * k,
                top + 2.8 * k,
                sw,
                color,
                None,
            );
            self.draw_polyline(
                &[
                    (left + 9.2 * k, top + 2.8 * k),
                    (left + 13.2 * k, top + 2.8 * k),
                    (left + 13.2 * k, top + 6.8 * k),
                ],
                sw,
                color,
                None,
            );
        }

        fn draw_layers_icon(&mut self, cx: f32, cy: f32, size: f32, color: Color32) {
            let k = size / 16.0;
            let left = cx - size * 0.5;
            let top = cy - size * 0.5;
            let sw = (1.3 * k).max(1.0);
            self.draw_polyline(
                &[
                    (left + 8.0 * k, top + 2.2 * k),
                    (left + 14.0 * k, top + 5.6 * k),
                    (left + 8.0 * k, top + 9.0 * k),
                    (left + 2.0 * k, top + 5.6 * k),
                    (left + 8.0 * k, top + 2.2 * k),
                ],
                sw,
                color,
                None,
            );
            self.draw_polyline(
                &[
                    (left + 2.0 * k, top + 8.6 * k),
                    (left + 8.0 * k, top + 12.0 * k),
                    (left + 14.0 * k, top + 8.6 * k),
                ],
                sw,
                color,
                None,
            );
            self.draw_polyline(
                &[
                    (left + 2.0 * k, top + 11.4 * k),
                    (left + 8.0 * k, top + 14.6 * k),
                    (left + 14.0 * k, top + 11.4 * k),
                ],
                sw,
                color,
                None,
            );
        }

        fn draw_globe_icon(&mut self, cx: f32, cy: f32, size: f32, color: Color32) {
            let r = size * 0.42;
            let sw = (size * 0.10).max(1.0);
            self.stroke_circle(cx, cy, r, sw, color, None);
            self.draw_line(cx - r, cy, cx + r, cy, sw * 0.9, color, None);
            self.draw_line(cx, cy - r, cx, cy + r, sw * 0.9, color, None);
        }

        fn draw_activity_icon(&mut self, cx: f32, cy: f32, size: f32, color: Color32) {
            let k = size / 16.0;
            let left = cx - size * 0.5;
            let top = cy - size * 0.5;
            let sw = (1.35 * k).max(1.0);
            self.draw_polyline(
                &[
                    (left + 1.5 * k, top + 8.2 * k),
                    (left + 4.8 * k, top + 8.2 * k),
                    (left + 6.6 * k, top + 3.0 * k),
                    (left + 9.4 * k, top + 13.0 * k),
                    (left + 11.2 * k, top + 8.2 * k),
                    (left + 14.5 * k, top + 8.2 * k),
                ],
                sw,
                color,
                None,
            );
        }

        unsafe fn composite_gdi_text(
            &mut self,
            font: HFONT,
            text: &str,
            rect: FRect,
            align_flags: u32,
            color: Color32,
            clip: Option<FRect>,
        ) {
            if text.is_empty() {
                return;
            }
            let s = self.scale;
            let mut rc = RECT {
                left: (rect.x0 * s).floor() as i32,
                top: (rect.y0 * s).floor() as i32,
                right: (rect.x1 * s).ceil() as i32,
                bottom: (rect.y1 * s).ceil() as i32,
            };
            let (cx0, cy0, cx1, cy1) = self.clip_bounds(clip);
            let x0 = rc.left.clamp(cx0, cx1) as usize;
            let x1 = rc.right.clamp(cx0, cx1) as usize;
            let y0 = rc.top.clamp(cy0, cy1) as usize;
            let y1 = rc.bottom.clamp(cy0, cy1) as usize;
            if x0 >= x1 || y0 >= y1 {
                return;
            }

            let stride = self.phys_w as usize;
            let dib_slice =
                std::slice::from_raw_parts_mut(self.bits_ptr, (self.phys_w * self.phys_h) as usize);

            for y in y0..y1 {
                let row = y * stride;
                dib_slice[row + x0..row + x1].fill(0);
            }

            let old_font = if !font.is_null() {
                SelectObject(self.mem_dc, font as HGDIOBJ)
            } else {
                null_mut()
            };
            let _ = SetTextColor(self.mem_dc, 0x00FF_FFFF);

            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = DrawTextW(
                self.mem_dc,
                wide.as_ptr(),
                -1,
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align_flags,
            );

            if !old_font.is_null() {
                let _ = SelectObject(self.mem_dc, old_font);
            }

            let (fg_r, fg_g, fg_b) = c32_rgb(color);
            for y in y0..y1 {
                let row = y * stride;
                for x in x0..x1 {
                    let px = dib_slice[row + x];
                    if (px & 0x00FF_FFFF) == 0 {
                        continue;
                    }
                    let mr = (px >> 16) & 0xFF;
                    let mg = (px >> 8) & 0xFF;
                    let mb = px & 0xFF;
                    let cov = ((mr * 77 + mg * 150 + mb * 29 + 128) >> 8).min(255) as u8;
                    if cov > 0 {
                        self.canvas[row + x] =
                            blend_over_premul(self.canvas[row + x], fg_r, fg_g, fg_b, cov);
                    }
                }
            }
        }

        // --------------------------------------------------------------------
        // Widget Layout Painters (Small / Medium / Large)
        // --------------------------------------------------------------------

        #[allow(clippy::too_many_arguments)]
        unsafe fn draw_status_dot_pill(
            &mut self,
            left: f32,
            top: f32,
            w: f32,
            h: f32,
            text: &str,
            dot_col: Color32,
            triad: crate::theme::MacaronTriad,
        ) {
            let rect = FRect::from_xywh(left, top, w, h);
            self.fill_rounded_rect(rect, h * 0.5, triad.wash, Some((1.0, triad.border)), None);
            self.fill_circle(rect.x0 + 8.0, rect.cy(), 2.6, dot_col, None);
            let txt_rect = FRect::new(
                rect.x0 + 13.5,
                rect.y0,
                (rect.x1 - 4.0).max(rect.x0 + 16.0),
                rect.y1,
            );
            self.composite_gdi_text(
                self.font_micro_bold,
                text,
                txt_rect,
                DT_LEFT,
                triad.ink,
                None,
            );
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_power_button(
            &mut self,
            cx: f32,
            cy: f32,
            radius: f32,
            snap: &UiSnapshot,
            palette: &ThemePalette,
            tokens: &WidgetSurfaceTokens,
            hovered: bool,
        ) {
            let protected = is_proxy_protected(snap);
            let active_accent = if snap.mihomo_config.tun.enable {
                tokens.matcha_solid
            } else {
                tokens.lavender_solid
            };
            if protected {
                let boost = if hovered { 1.18 } else { 1.0 };
                self.fill_circle(
                    cx,
                    cy,
                    radius + 6.5,
                    tint_fill(active_accent, 0.10 * boost),
                    None,
                );
                self.fill_circle(
                    cx,
                    cy,
                    radius + 3.0,
                    tint_fill(active_accent, 0.18 * boost),
                    None,
                );
            }
            let base_fill = if protected {
                active_accent
            } else {
                tokens.recessed_bg
            };
            let fill = if hovered {
                lerp_c32(
                    base_fill,
                    if protected {
                        Color32::from_rgb(0xFF, 0xFD, 0xF9)
                    } else {
                        palette.accent_primary
                    },
                    0.10,
                )
            } else {
                base_fill
            };
            let rim_col = if protected {
                tint_fill(tokens.power_icon_on, 0.28)
            } else if hovered {
                palette.border_strong
            } else {
                tokens.recessed_border
            };
            self.fill_circle(cx, cy, radius, fill, None);
            self.stroke_circle(cx, cy, radius - 0.65, 1.3, rim_col, None);
            if !protected {
                self.stroke_circle(
                    cx,
                    cy,
                    radius - 2.4,
                    1.0,
                    tint_fill(tokens.inner_sheen, 0.7),
                    None,
                );
            }
            let glyph_col = if protected {
                tokens.power_icon_on
            } else if hovered {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            self.draw_power_icon(cx, cy, radius * 0.44, glyph_col);
        }

        unsafe fn draw_sparkline(
            &mut self,
            chart_rect: FRect,
            snap: &UiSnapshot,
            palette: &ThemePalette,
        ) {
            self.fill_rounded_rect(
                chart_rect,
                10.0,
                palette.bg_input,
                Some((1.0, palette.border_subtle)),
                None,
            );
            let clip = chart_rect.shrink(1.0, 1.0);
            let plot = chart_rect.shrink(4.0, 5.0);
            if plot.width() <= 8.0 || plot.height() <= 8.0 {
                return;
            }
            let mid_y = plot.y1 - plot.height() * 0.5;
            self.draw_line(
                plot.x0,
                mid_y,
                plot.x1,
                mid_y,
                0.75,
                tint_fill(palette.border_subtle, 0.7),
                Some(clip),
            );

            let mut padded = [TrafficSample::default(); TRAFFIC_CHART_SLOTS];
            let len = snap.traffic_history.len();
            let take = len.min(TRAFFIC_CHART_SLOTS);
            let skip = len.saturating_sub(take);
            let offset = TRAFFIC_CHART_SLOTS - take;
            for (i, sample) in snap.traffic_history.iter().skip(skip).enumerate() {
                padded[offset + i] = *sample;
            }
            if take == 0 && (snap.traffic_current.down > 0 || snap.traffic_current.up > 0) {
                padded[TRAFFIC_CHART_SLOTS - 1] = snap.traffic_current;
            }

            let max_observed = padded.iter().map(|s| s.down.max(s.up)).max().unwrap_or(0);
            if max_observed == 0 {
                let base_y = plot.y1 - 0.5;
                self.draw_line(
                    plot.x0,
                    base_y,
                    plot.x1,
                    base_y,
                    1.0,
                    tint_fill(palette.border_strong, 0.6),
                    Some(clip),
                );
                return;
            }

            let peak = max_observed.max(1024);
            let peak_f = (peak as f32) * 1.12;
            let step_x = plot.width() / ((TRAFFIC_CHART_SLOTS - 1) as f32);

            let build_pts = |extract: fn(&TrafficSample) -> u64| -> Vec<(f32, f32)> {
                padded
                    .iter()
                    .enumerate()
                    .map(|(slot, s)| {
                        let x = plot.x0 + (slot as f32) * step_x;
                        let ratio = (extract(s) as f32 / peak_f).clamp(0.0, 1.0);
                        let y = plot.y1 - ratio * plot.height();
                        (x, y)
                    })
                    .collect()
            };

            let down_pts = smooth_curve_tuples(&build_pts(|s| s.down), plot.y0, plot.y1);
            let up_pts = smooth_curve_tuples(&build_pts(|s| s.up), plot.y0, plot.y1);

            let down_fill = tint_fill(palette.mint.ink, if palette.is_dark { 0.24 } else { 0.22 });
            let up_fill = tint_fill(
                palette.lavender.ink,
                if palette.is_dark { 0.20 } else { 0.18 },
            );

            self.fill_area_under_curve(&down_pts, plot.y1, down_fill, clip);
            self.fill_area_under_curve(&up_pts, plot.y1, up_fill, clip);
            self.draw_polyline(&down_pts, 1.55, palette.mint.ink, Some(clip));
            self.draw_polyline(&up_pts, 1.25, palette.lavender.ink, Some(clip));

            let peak_rc = FRect::new(
                chart_rect.x0 + 4.0,
                chart_rect.y0 + 1.5,
                chart_rect.x1 - 4.5,
                chart_rect.y0 + 14.5,
            );
            self.composite_gdi_text(
                self.font_mono_xs,
                &format_speed(peak),
                peak_rc,
                DT_RIGHT,
                palette.text_muted,
                Some(clip),
            );
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn render_small(
            &mut self,
            card: FRect,
            snap: &UiSnapshot,
            palette: &ThemePalette,
            tokens: &WidgetSurfaceTokens,
            i18n: I18n,
            hovered_action: Option<&HitAction>,
        ) {
            let inner = card.shrink(12.0, 12.0);
            let locked = snap.app_config.desktop_widget_locked;
            let pin_desktop = snap.app_config.desktop_widget_pin_desktop;

            // Top bar
            self.draw_mascot_badge(inner.x0 + 9.5, inner.y0 + 10.0, 9.5, palette);

            let size_btn = FRect::from_xywh(inner.x1 - 22.0, inner.y0 + 1.0, 22.0, 18.0);
            let size_hov = matches!(hovered_action, Some(HitAction::CycleSize));
            self.fill_rounded_rect(
                size_btn,
                9.0,
                if size_hov {
                    palette.lavender.wash
                } else {
                    palette.bg_panel
                },
                Some((
                    1.0,
                    if size_hov {
                        palette.lavender.border
                    } else {
                        palette.border_subtle
                    },
                )),
                None,
            );
            let dot_col = if size_hov {
                palette.lavender.ink
            } else {
                palette.text_muted
            };
            for dx in [-4.5_f32, 0.0, 4.5] {
                self.fill_circle(size_btn.cx() + dx, size_btn.cy(), 1.45, dot_col, None);
            }

            let pin_btn = FRect::from_xywh(size_btn.x0 - 21.0, inner.y0 + 1.0, 18.0, 18.0);
            let pin_hov = matches!(hovered_action, Some(HitAction::TogglePinToDesktop));
            self.draw_pin_button(pin_btn, pin_desktop, pin_hov, palette);

            let mut status_right_limit = pin_btn.x0 - 3.0;
            if locked {
                let lock_rect = FRect::from_xywh(pin_btn.x0 - 14.0, inner.y0 + 2.0, 12.0, 16.0);
                self.draw_lock_icon(lock_rect.shrink(1.5, 1.5), true, palette.text_muted);
                status_right_limit = lock_rect.x0 - 2.0;
            }

            let (status_text, status_triad, status_dot) =
                resolve_small_status_badge(snap, palette, i18n);
            let status_left = inner.x0 + 23.0;
            let max_pill_w = (status_right_limit - status_left).max(34.0);
            let pill_w =
                (estimate_text_width(status_text, 10.6, false) + 20.0).clamp(38.0, max_pill_w);
            self.draw_status_dot_pill(
                status_left,
                inner.y0 + 1.0,
                pill_w,
                18.0,
                status_text,
                status_dot,
                status_triad,
            );

            // Center Power Button
            let power_hov = matches!(hovered_action, Some(HitAction::TogglePrimaryProxy));
            self.draw_power_button(
                card.cx(),
                inner.y0 + 60.0,
                27.0,
                snap,
                palette,
                tokens,
                power_hov,
            );

            // Bottom Row A: Mode pill + active node
            let row_a_top = inner.y1 - 45.0;
            let mode = snap.mihomo_config.mode;
            let mode_lbl = i18n.mode_label(mode);
            let mode_w = (estimate_text_width(mode_lbl, 10.5, false) + 14.0).clamp(32.0, 48.0);
            let mode_rect = FRect::from_xywh(inner.x0, row_a_top, mode_w, 18.0);
            let m_triad = mode_triad(mode, palette);
            let mode_hov = matches!(hovered_action, Some(HitAction::CycleMode));
            self.fill_rounded_rect(
                mode_rect,
                9.0,
                m_triad.wash,
                Some((
                    1.0,
                    if mode_hov {
                        m_triad.ink
                    } else {
                        m_triad.border
                    },
                )),
                None,
            );
            self.composite_gdi_text(
                self.font_micro_bold,
                mode_lbl,
                mode_rect,
                DT_CENTER,
                m_triad.ink,
                None,
            );

            let active_node = resolve_active_node_summary(snap, i18n, None);
            let node_rect = FRect::new(mode_rect.x1 + 5.0, row_a_top, inner.x1, row_a_top + 18.0);
            self.composite_gdi_text(
                self.font_caption_bold,
                &active_node.display_name,
                node_rect,
                DT_LEFT,
                palette.text_primary,
                None,
            );

            // Bottom Row B: Frosted speed strip
            let speed_rect = FRect::new(inner.x0, inner.y1 - 21.0, inner.x1, inner.y1);
            self.fill_rounded_rect(
                speed_rect,
                10.0,
                palette.bg_panel,
                Some((1.0, palette.border_subtle)),
                None,
            );
            let mid_x = speed_rect.cx();
            let cy = speed_rect.cy();
            self.draw_speed_arrow(speed_rect.x0 + 10.0, cy, true, palette.mint.ink);
            self.composite_gdi_text(
                self.font_mono_xs,
                &format_speed(snap.traffic_current.down),
                FRect::new(
                    speed_rect.x0 + 16.0,
                    speed_rect.y0,
                    mid_x - 2.0,
                    speed_rect.y1,
                ),
                DT_LEFT,
                palette.mint.ink,
                None,
            );
            self.draw_speed_arrow(mid_x + 6.0, cy, false, palette.lavender.ink);
            self.composite_gdi_text(
                self.font_mono_xs,
                &format_speed(snap.traffic_current.up),
                FRect::new(
                    mid_x + 12.0,
                    speed_rect.y0,
                    speed_rect.x1 - 5.0,
                    speed_rect.y1,
                ),
                DT_LEFT,
                palette.lavender.ink,
                None,
            );
        }

        fn draw_pin_button(
            &mut self,
            rect: FRect,
            pin_desktop: bool,
            hovered: bool,
            palette: &ThemePalette,
        ) {
            let always_on_top = !pin_desktop;
            let (fill, border, fg) = if always_on_top {
                (
                    palette.lavender.wash,
                    if hovered {
                        palette.lavender.ink
                    } else {
                        palette.lavender.border
                    },
                    palette.lavender.ink,
                )
            } else if hovered {
                (
                    palette.bg_card_hover,
                    palette.border_strong,
                    palette.text_primary,
                )
            } else {
                (palette.bg_panel, palette.border_subtle, palette.text_muted)
            };
            self.fill_rounded_rect(rect, 9.0, fill, Some((1.0, border)), None);
            self.draw_pin_icon(rect.shrink(3.2, 3.2), always_on_top, fg);
        }

        fn draw_lock_button(
            &mut self,
            rect: FRect,
            locked: bool,
            hovered: bool,
            palette: &ThemePalette,
        ) {
            let (fill, border, fg) = if locked {
                (palette.peach.wash, palette.peach.border, palette.peach.ink)
            } else if hovered {
                (
                    palette.bg_card_hover,
                    palette.border_strong,
                    palette.text_primary,
                )
            } else {
                (palette.bg_panel, palette.border_subtle, palette.text_muted)
            };
            self.fill_rounded_rect(rect, 9.0, fill, Some((1.0, border)), None);
            self.draw_lock_icon(rect.shrink(3.5, 3.5), locked, fg);
        }

        unsafe fn draw_size_tag_button(
            &mut self,
            rect: FRect,
            tag: &str,
            hovered: bool,
            palette: &ThemePalette,
        ) {
            let (fill, border, fg) = if hovered {
                (
                    palette.lavender.wash,
                    palette.lavender.border,
                    palette.lavender.ink,
                )
            } else {
                (
                    palette.bg_panel,
                    palette.border_subtle,
                    palette.text_secondary,
                )
            };
            self.fill_rounded_rect(rect, 9.0, fill, Some((1.0, border)), None);
            self.composite_gdi_text(self.font_mono_sm, tag, rect, DT_CENTER, fg, None);
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn render_dual_console(
            &mut self,
            area: FRect,
            snap: &UiSnapshot,
            palette: &ThemePalette,
            tokens: &WidgetSurfaceTokens,
            i18n: I18n,
            testing_single_node: Option<&str>,
            show_utility_footer: bool,
            hovered_action: Option<&HitAction>,
        ) {
            let left_w = 172.0_f32;
            let div_x = area.x0 + left_w + 8.0;
            let right_left = div_x + 8.0;
            let right_w = (area.x1 - right_left).max(120.0);
            let left_col = FRect::from_xywh(area.x0, area.y0, left_w, area.height());
            let right_col = FRect::from_xywh(right_left, area.y0, right_w, area.height());

            // Vertical divider
            self.draw_line(
                div_x,
                area.y0 + 4.0,
                div_x,
                area.y1 - 4.0,
                1.0,
                palette.border_subtle,
                None,
            );

            // LEFT COLUMN Row 1: Mascot + Macaron + Protection pill
            let hdr_cy = left_col.y0 + 10.0;
            self.draw_mascot_badge(left_col.x0 + 8.5, hdr_cy, 8.5, palette);
            self.composite_gdi_text(
                self.font_caption_bold,
                "Macaron",
                FRect::from_xywh(left_col.x0 + 21.0, left_col.y0, 74.0, 20.0),
                DT_LEFT,
                palette.text_primary,
                None,
            );

            let protected = is_proxy_protected(snap);
            let (prot_txt, prot_triad, prot_dot) = if !snap.core_running {
                (
                    i18n.tr(TextKey::CoreStopped),
                    palette.sakura,
                    palette.sakura.ink,
                )
            } else if protected {
                (
                    i18n.tr(TextKey::DesktopWidgetProtected),
                    palette.mint,
                    palette.mint.ink,
                )
            } else {
                (
                    i18n.tr(TextKey::DesktopWidgetStandby),
                    crate::theme::MacaronTriad {
                        ink: palette.text_muted,
                        border: palette.border_subtle,
                        wash: palette.bg_panel,
                    },
                    palette.text_muted,
                )
            };
            let prot_pill_w = (estimate_text_width(prot_txt, 10.6, false) + 22.0).clamp(48.0, 78.0);
            self.draw_status_dot_pill(
                left_col.x1 - prot_pill_w,
                left_col.y0 + 1.0,
                prot_pill_w,
                18.0,
                prot_txt,
                prot_dot,
                prot_triad,
            );

            // LEFT COLUMN Row 2: 3-segment mode pill
            let seg_rect =
                FRect::from_xywh(left_col.x0, left_col.y0 + 28.0, left_col.width(), 26.0);
            self.fill_rounded_rect(
                seg_rect,
                13.0,
                palette.bg_panel,
                Some((1.0, palette.border_subtle)),
                None,
            );
            let pad = 3.0_f32;
            let gap = 2.0_f32;
            let seg_w = (seg_rect.width() - pad * 2.0 - gap * 2.0) / 3.0;
            let seg_h = seg_rect.height() - pad * 2.0;
            for (idx, mode) in [
                OutboundMode::Rule,
                OutboundMode::Global,
                OutboundMode::Direct,
            ]
            .into_iter()
            .enumerate()
            {
                let x = seg_rect.x0 + pad + (idx as f32) * (seg_w + gap);
                let r = FRect::from_xywh(x, seg_rect.y0 + pad, seg_w, seg_h);
                let active = snap.mihomo_config.mode == mode;
                let hovered = hovered_action == Some(&HitAction::SetMode(mode));
                let triad = mode_triad(mode, palette);
                let (fill, border, fg) = if active {
                    (triad.wash, Some((1.0, triad.border)), triad.ink)
                } else if hovered {
                    (palette.bg_card_hover, None, palette.text_primary)
                } else {
                    (Color32::TRANSPARENT, None, palette.text_secondary)
                };
                if fill.a() > 0 || border.is_some() {
                    self.fill_rounded_rect(r, 10.0, fill, border, None);
                }
                self.composite_gdi_text(
                    if active {
                        self.font_micro_bold
                    } else {
                        self.font_micro
                    },
                    i18n.mode_label(mode),
                    r,
                    DT_CENTER,
                    fg,
                    None,
                );
            }

            // LEFT COLUMN Row 3: Power circle + group + node + latency pill
            let row3_top = seg_rect.y1 + 12.0;
            let row3_cy = (row3_top + left_col.y1) * 0.5;
            let power_hov = matches!(hovered_action, Some(HitAction::TogglePrimaryProxy));
            self.draw_power_button(
                left_col.x0 + 26.0,
                row3_cy,
                24.0,
                snap,
                palette,
                tokens,
                power_hov,
            );

            let info_left = left_col.x0 + 58.0;
            let info_w = (left_col.x1 - info_left).max(48.0);
            let active_node = resolve_active_node_summary(snap, i18n, testing_single_node);

            let group_caption = active_node
                .group_name
                .as_deref()
                .unwrap_or_else(|| i18n.mode_label(snap.mihomo_config.mode));
            self.composite_gdi_text(
                self.font_micro,
                group_caption,
                FRect::from_xywh(info_left, row3_top + 2.0, info_w, 15.0),
                DT_LEFT,
                palette.text_muted,
                None,
            );
            self.composite_gdi_text(
                self.font_body_bold,
                &active_node.display_name,
                FRect::from_xywh(info_left, row3_top + 18.0, info_w, 19.0),
                DT_LEFT,
                palette.text_primary,
                None,
            );

            let delay_text = format_delay_label(
                active_node.alive,
                active_node.delay_ms,
                active_node.testing,
                i18n,
            );
            let (delay_fg, delay_bg) =
                palette.delay_badge_colors(active_node.alive, active_node.delay_ms);
            let delay_w = (estimate_text_width(&delay_text, 10.5, true) + 24.0).clamp(54.0, info_w);
            let delay_rect = FRect::from_xywh(info_left, row3_top + 43.0, delay_w, 20.0);
            let delay_clickable = snap.core_running
                && active_node.group_name.is_some()
                && active_node.test_node_name.is_some()
                && !active_node.testing;
            let delay_hov =
                delay_clickable && matches!(hovered_action, Some(HitAction::TestNodeDelay { .. }));
            let stroke_col = if delay_hov {
                delay_fg
            } else {
                tint_fill(delay_fg, 0.35)
            };
            self.fill_rounded_rect(delay_rect, 10.0, delay_bg, Some((1.0, stroke_col)), None);
            self.draw_zap_icon(delay_rect.x0 + 10.0, delay_rect.cy(), 9.5, delay_fg);
            self.composite_gdi_text(
                self.font_mono_sm,
                &delay_text,
                FRect::new(
                    delay_rect.x0 + 17.5,
                    delay_rect.y0,
                    delay_rect.x1 - 4.0,
                    delay_rect.y1,
                ),
                DT_LEFT,
                if delay_clickable {
                    delay_fg
                } else {
                    palette.text_muted
                },
                None,
            );

            // RIGHT COLUMN Row 1: SysProxy & TUN chips
            let chip_gap = 6.0_f32;
            let chip_w = ((right_col.width() - chip_gap) * 0.5).floor();
            let sys_rect = FRect::from_xywh(right_col.x0, right_col.y0, chip_w, 24.0);
            let tun_rect = FRect::from_xywh(sys_rect.x1 + chip_gap, right_col.y0, chip_w, 24.0);

            let sys_lbl = if i18n.is_zh() {
                "系统代理"
            } else {
                "Proxy"
            };
            self.draw_quick_toggle_chip(
                sys_rect,
                sys_lbl,
                snap.app_config.sys_proxy.enable,
                matches!(hovered_action, Some(HitAction::ToggleSysProxy)),
                palette.lavender,
                palette,
            );
            self.draw_quick_toggle_chip(
                tun_rect,
                "TUN",
                snap.mihomo_config.tun.enable,
                matches!(hovered_action, Some(HitAction::ToggleTun)),
                palette.mint,
                palette,
            );

            // RIGHT COLUMN Row 2: Sparkline
            let chart_h = if show_utility_footer { 46.0 } else { 62.0 };
            let chart_rect =
                FRect::from_xywh(right_col.x0, sys_rect.y1 + 8.0, right_col.width(), chart_h);
            self.draw_sparkline(chart_rect, snap, palette);

            // RIGHT COLUMN Row 3: DL & UL speed rows
            let speeds_top = chart_rect.y1 + 7.0;
            let dl_rect = FRect::from_xywh(right_col.x0, speeds_top, right_col.width(), 15.0);
            let ul_rect =
                FRect::from_xywh(right_col.x0, speeds_top + 16.0, right_col.width(), 15.0);
            self.draw_speed_row(
                dl_rect,
                true,
                &format_speed(snap.traffic_current.down),
                palette.mint.ink,
                palette.text_primary,
            );
            self.draw_speed_row(
                ul_rect,
                false,
                &format_speed(snap.traffic_current.up),
                palette.lavender.ink,
                palette.text_secondary,
            );

            // RIGHT COLUMN Row 4 (Medium only): Utility footer
            if show_utility_footer {
                let foot_h = 20.0;
                let foot_top = right_col.y1 - foot_h;
                let open_rect = FRect::from_xywh(right_col.x1 - 20.0, foot_top, 20.0, foot_h);
                let size_rect = FRect::from_xywh(open_rect.x0 - 25.0, foot_top, 22.0, foot_h);
                let lock_rect = FRect::from_xywh(size_rect.x0 - 23.0, foot_top, 20.0, foot_h);
                let pin_rect = FRect::from_xywh(lock_rect.x0 - 23.0, foot_top, 20.0, foot_h);
                let conn_rect = FRect::new(
                    right_col.x0,
                    foot_top,
                    (pin_rect.x0 - 4.0).max(right_col.x0 + 20.0),
                    right_col.y1,
                );
                let conn_txt = format!(
                    "{} {}",
                    snap.connections.connections.len(),
                    i18n.tr(TextKey::DesktopWidgetConnections)
                );
                self.composite_gdi_text(
                    self.font_micro,
                    &conn_txt,
                    conn_rect,
                    DT_LEFT,
                    palette.text_muted,
                    None,
                );
                self.draw_pin_button(
                    pin_rect,
                    snap.app_config.desktop_widget_pin_desktop,
                    matches!(hovered_action, Some(HitAction::TogglePinToDesktop)),
                    palette,
                );
                self.draw_lock_button(
                    lock_rect,
                    snap.app_config.desktop_widget_locked,
                    matches!(hovered_action, Some(HitAction::ToggleLocked)),
                    palette,
                );
                self.draw_size_tag_button(
                    size_rect,
                    "M",
                    matches!(hovered_action, Some(HitAction::CycleSize)),
                    palette,
                );
                let open_hov = matches!(hovered_action, Some(HitAction::OpenMainWindow));
                self.fill_rounded_rect(
                    open_rect,
                    9.0,
                    if open_hov {
                        palette.lavender.wash
                    } else {
                        palette.bg_panel
                    },
                    Some((
                        1.0,
                        if open_hov {
                            palette.lavender.border
                        } else {
                            palette.border_subtle
                        },
                    )),
                    None,
                );
                self.draw_external_link_icon(
                    open_rect.cx(),
                    open_rect.cy(),
                    11.0,
                    if open_hov {
                        palette.lavender.ink
                    } else {
                        palette.text_secondary
                    },
                );
            }
        }

        unsafe fn draw_quick_toggle_chip(
            &mut self,
            rect: FRect,
            label: &str,
            active: bool,
            hovered: bool,
            triad: crate::theme::MacaronTriad,
            palette: &ThemePalette,
        ) {
            let (fill, border_col, fg, dot_col) = if active {
                (triad.wash, triad.border, triad.ink, triad.ink)
            } else if hovered {
                (
                    palette.bg_card_hover,
                    palette.border_strong,
                    palette.text_primary,
                    palette.text_muted,
                )
            } else {
                (
                    palette.bg_panel,
                    palette.border_subtle,
                    palette.text_secondary,
                    palette.border_strong,
                )
            };
            self.fill_rounded_rect(rect, 12.0, fill, Some((1.0, border_col)), None);
            let txt_w =
                estimate_text_width(label, 10.6, false).min((rect.width() - 20.0).max(16.0));
            let cluster_w = 5.5 + 4.5 + txt_w;
            let start_x = rect.cx() - cluster_w * 0.5;
            self.fill_circle(start_x + 2.75, rect.cy(), 2.75, dot_col, None);
            let txt_rc = FRect::new(start_x + 10.0, rect.y0, rect.x1 - 4.0, rect.y1);
            self.composite_gdi_text(
                if active {
                    self.font_micro_bold
                } else {
                    self.font_micro
                },
                label,
                txt_rc,
                DT_LEFT,
                fg,
                None,
            );
        }

        unsafe fn draw_speed_row(
            &mut self,
            rect: FRect,
            is_down: bool,
            speed: &str,
            accent: Color32,
            value_col: Color32,
        ) {
            self.draw_speed_arrow(rect.x0 + 4.5, rect.cy(), is_down, accent);
            let tag = if is_down { "DL" } else { "UL" };
            self.composite_gdi_text(
                self.font_micro_bold,
                tag,
                FRect::from_xywh(rect.x0 + 11.0, rect.y0, 22.0, rect.height()),
                DT_LEFT,
                accent,
                None,
            );
            self.composite_gdi_text(
                self.font_mono_sm,
                speed,
                FRect::new(rect.x0 + 34.0, rect.y0, rect.x1, rect.y1),
                DT_RIGHT,
                value_col,
                None,
            );
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn render_large(
            &mut self,
            card: FRect,
            snap: &UiSnapshot,
            palette: &ThemePalette,
            tokens: &WidgetSurfaceTokens,
            i18n: I18n,
            testing_single_node: Option<&str>,
            scroll_offset: f32,
            hovered_action: Option<&HitAction>,
        ) {
            let inner = card.shrink(14.0, 12.0);
            let upper = FRect::from_xywh(inner.x0, inner.y0, inner.width(), 144.0);
            self.render_dual_console(
                upper,
                snap,
                palette,
                tokens,
                i18n,
                testing_single_node,
                false,
                hovered_action,
            );

            // Divider 1
            let div1_y = upper.y1 + 7.0;
            self.draw_line(
                inner.x0 + 2.0,
                div1_y,
                inner.x1 - 2.0,
                div1_y,
                1.0,
                palette.border_subtle,
                None,
            );

            let footer_h = 24.0;
            let div2_y = inner.y1 - footer_h - 8.0;
            let mid_rect = FRect::new(inner.x0, div1_y + 7.0, inner.x1, div2_y - 6.0);
            self.render_large_node_switcher(
                card,
                mid_rect,
                snap,
                palette,
                i18n,
                scroll_offset,
                hovered_action,
            );

            // Divider 2
            self.draw_line(
                inner.x0 + 2.0,
                div2_y,
                inner.x1 - 2.0,
                div2_y,
                1.0,
                palette.border_subtle,
                None,
            );

            // Footer
            let foot_rect = FRect::new(inner.x0, inner.y1 - footer_h, inner.x1, inner.y1);
            self.render_large_footer(foot_rect, snap, palette, i18n, hovered_action);
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn render_large_node_switcher(
            &mut self,
            card: FRect,
            area: FRect,
            snap: &UiSnapshot,
            palette: &ThemePalette,
            i18n: I18n,
            scroll_offset: f32,
            hovered_action: Option<&HitAction>,
        ) {
            let primary_group = resolve_primary_group(snap);
            let hdr_rect = FRect::from_xywh(area.x0, area.y0, area.width(), 22.0);
            let hdr_cy = hdr_rect.cy();
            self.draw_layers_icon(hdr_rect.x0 + 7.0, hdr_cy, 12.0, palette.accent_primary);

            let test_btn_w = if i18n.is_zh() { 54.0 } else { 56.0 };
            let test_btn = FRect::from_xywh(
                hdr_rect.x1 - test_btn_w,
                hdr_rect.y0 + 1.0,
                test_btn_w,
                20.0,
            );

            let title_text = match primary_group {
                Some(g) => g.name.as_str(),
                None => i18n.mode_label(snap.mihomo_config.mode),
            };
            let count_text = primary_group.map(|g| g.all.len().to_string());
            let count_w = count_text
                .as_deref()
                .map(|c| (estimate_text_width(c, 10.0, true) + 12.0).max(20.0))
                .unwrap_or(0.0);

            let title_left = hdr_rect.x0 + 18.0;
            let title_max_w = (test_btn.x0 - title_left - count_w - 10.0).max(40.0);
            let title_w = estimate_text_width(title_text, 12.0, false).min(title_max_w);
            self.composite_gdi_text(
                self.font_caption_bold,
                title_text,
                FRect::from_xywh(title_left, hdr_rect.y0, title_max_w, hdr_rect.height()),
                DT_LEFT,
                palette.text_primary,
                None,
            );

            if let Some(cnt) = count_text {
                let badge_rect =
                    FRect::from_xywh(title_left + title_w + 6.0, hdr_cy - 8.5, count_w, 17.0);
                self.fill_rounded_rect(
                    badge_rect,
                    8.0,
                    palette.bg_panel,
                    Some((1.0, palette.border_subtle)),
                    None,
                );
                self.composite_gdi_text(
                    self.font_mono_xs,
                    &cnt,
                    badge_rect,
                    DT_CENTER,
                    palette.text_muted,
                    None,
                );
            }

            if let Some(group) = primary_group {
                let enabled = !group.testing;
                let test_lbl = if group.testing {
                    "..."
                } else if i18n.is_zh() {
                    "测速"
                } else {
                    "Test"
                };
                let hovered =
                    enabled && matches!(hovered_action, Some(HitAction::TestGroupDelay { .. }));
                let (fill, border, fg) = if !enabled {
                    (
                        palette.btn_disabled_bg,
                        palette.btn_disabled_border,
                        palette.btn_disabled_fg,
                    )
                } else if hovered {
                    (
                        palette.lavender.wash,
                        palette.lavender.ink,
                        palette.lavender.ink,
                    )
                } else {
                    (
                        palette.lavender.wash,
                        palette.lavender.border,
                        palette.lavender.ink,
                    )
                };
                self.fill_rounded_rect(test_btn, 10.0, fill, Some((1.0, border)), None);
                self.draw_zap_icon(test_btn.x0 + 11.0, test_btn.cy(), 10.0, fg);
                self.composite_gdi_text(
                    self.font_micro_bold,
                    test_lbl,
                    FRect::new(
                        test_btn.x0 + 18.0,
                        test_btn.y0,
                        test_btn.x1 - 4.0,
                        test_btn.y1,
                    ),
                    DT_CENTER,
                    fg,
                    None,
                );
            }

            // Scrollable node list
            let list_rect = large_node_list_frect(card);
            if snap.mihomo_config.mode == OutboundMode::Direct {
                self.composite_gdi_text(
                    self.font_micro,
                    i18n.tr(TextKey::DesktopWidgetDirectNotice),
                    list_rect,
                    DT_CENTER,
                    palette.text_muted,
                    Some(list_rect),
                );
                return;
            }
            let Some(group) = primary_group else {
                self.composite_gdi_text(
                    self.font_micro,
                    i18n.tr(TextKey::DesktopWidgetNoNodes),
                    list_rect,
                    DT_CENTER,
                    palette.text_muted,
                    Some(list_rect),
                );
                return;
            };
            let visible = select_all_visible_nodes(group, snap.app_config.hide_unavailable_proxies);
            if visible.is_empty() {
                self.composite_gdi_text(
                    self.font_micro,
                    i18n.tr(TextKey::DesktopWidgetNoNodes),
                    list_rect,
                    DT_CENTER,
                    palette.text_muted,
                    Some(list_rect),
                );
                return;
            }

            let selectable = is_manual_selectable_group(&group.group_type);
            let max_scroll = compute_max_scroll(visible.len(), list_rect.height());
            let clamped = scroll_offset.clamp(0.0, max_scroll);
            let need_bar = max_scroll > 0.5;
            let right_pad = if need_bar { 7.0 } else { 0.0 };
            let row_w = (list_rect.width() - right_pad).max(120.0);

            let first_idx = (clamped / LARGE_NODE_ROW_PITCH).floor().max(0.0) as usize;
            for (idx, node) in visible.iter().enumerate().skip(first_idx) {
                let ry = list_rect.y0 + (idx as f32) * LARGE_NODE_ROW_PITCH - clamped;
                if ry >= list_rect.y1 {
                    break;
                }
                let row_rect = FRect::from_xywh(list_rect.x0, ry, row_w, LARGE_NODE_ROW_H);
                let is_active = node.name == group.now;
                let is_hovered = selectable
                    && matches!(
                        hovered_action,
                        Some(HitAction::SelectProxy { proxy, .. }) if proxy == &node.name
                    );
                let (fill, border) = if is_active {
                    (palette.lavender.wash, Some((1.0, palette.lavender.border)))
                } else if is_hovered {
                    (palette.bg_card_hover, Some((1.0, palette.border_subtle)))
                } else {
                    (
                        tint_fill(palette.bg_panel, if palette.is_dark { 0.55 } else { 0.65 }),
                        None,
                    )
                };
                self.fill_rounded_rect(row_rect, 9.0, fill, border, Some(list_rect));

                let cy = row_rect.cy();
                if is_active {
                    let accent_bar =
                        FRect::new(row_rect.x0 + 3.0, cy - 6.5, row_rect.x0 + 5.5, cy + 6.5);
                    self.fill_rounded_rect(
                        accent_bar,
                        2.0,
                        palette.accent_primary,
                        None,
                        Some(list_rect),
                    );
                    self.fill_circle(
                        row_rect.x0 + 13.5,
                        cy,
                        3.0,
                        palette.accent_primary,
                        Some(list_rect),
                    );
                } else {
                    self.stroke_circle(
                        row_rect.x0 + 13.5,
                        cy,
                        2.8,
                        1.1,
                        palette.border_strong,
                        Some(list_rect),
                    );
                }

                let delay_txt = format_delay_label(node.alive, node.delay_ms, false, i18n);
                let (delay_fg, delay_bg) = palette.delay_badge_colors(node.alive, node.delay_ms);
                let badge_w = 50.0_f32;
                let badge_h = 18.0_f32;
                let badge_rect = FRect::from_xywh(
                    row_rect.x1 - badge_w - 5.0,
                    cy - badge_h * 0.5,
                    badge_w,
                    badge_h,
                );
                self.fill_rounded_rect(badge_rect, 9.0, delay_bg, None, Some(list_rect));
                self.composite_gdi_text(
                    self.font_mono_xs,
                    &delay_txt,
                    badge_rect,
                    DT_CENTER,
                    delay_fg,
                    Some(list_rect),
                );

                let name_rect = FRect::new(
                    row_rect.x0 + 23.0,
                    row_rect.y0,
                    (badge_rect.x0 - 6.0).max(row_rect.x0 + 40.0),
                    row_rect.y1,
                );
                self.composite_gdi_text(
                    if is_active {
                        self.font_caption_bold
                    } else {
                        self.font_caption
                    },
                    &node.name,
                    name_rect,
                    DT_LEFT,
                    if is_active {
                        palette.lavender.ink
                    } else {
                        palette.text_primary
                    },
                    Some(list_rect),
                );
            }

            // Thin floating scrollbar indicator when list overflows
            if need_bar {
                let total_h = max_scroll + list_rect.height();
                let track_x = list_rect.x1 - 4.0;
                let thumb_h = ((list_rect.height() / total_h) * list_rect.height())
                    .clamp(18.0, list_rect.height());
                let travel = (list_rect.height() - thumb_h).max(1.0);
                let thumb_y = list_rect.y0 + (clamped / max_scroll) * travel;
                let thumb = FRect::from_xywh(track_x, thumb_y, 3.5, thumb_h);
                self.fill_rounded_rect(
                    thumb,
                    1.75,
                    tint_fill(palette.border_strong, 0.78),
                    None,
                    Some(list_rect),
                );
            }
        }

        unsafe fn render_large_footer(
            &mut self,
            foot_rect: FRect,
            snap: &UiSnapshot,
            palette: &ThemePalette,
            i18n: I18n,
            hovered_action: Option<&HitAction>,
        ) {
            let cy = foot_rect.cy();
            let btn_h = 22.0;
            let btn_top = cy - btn_h * 0.5;
            let open_lbl = i18n.tr(TextKey::DesktopWidgetOpenMain);
            let open_w = (estimate_text_width(open_lbl, 10.5, false) + 26.0).clamp(74.0, 104.0);
            let open_rect = FRect::from_xywh(foot_rect.x1 - open_w, btn_top, open_w, btn_h);
            let size_rect = FRect::from_xywh(open_rect.x0 - 4.0 - 24.0, btn_top, 24.0, btn_h);
            let lock_rect = FRect::from_xywh(size_rect.x0 - 4.0 - 22.0, btn_top, 22.0, btn_h);
            let pin_rect = FRect::from_xywh(lock_rect.x0 - 4.0 - 22.0, btn_top, 22.0, btn_h);

            let left_limit = (pin_rect.x0 - 6.0).max(foot_rect.x0 + 48.0);
            let (is_ip, left_col, left_text) = match snap.network_probe.ip_info.as_ref() {
                Some(info) if !info.ip.trim().is_empty() => {
                    let label = match info
                        .country_code
                        .as_deref()
                        .or(info.country.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(cc) => format!("{cc} {}", info.ip.trim()),
                        None => info.ip.trim().to_string(),
                    };
                    (true, palette.sky.ink, label)
                }
                _ => (
                    false,
                    palette.mint.ink,
                    format!(
                        "{} {}",
                        snap.connections.connections.len(),
                        i18n.tr(TextKey::DesktopWidgetConnections)
                    ),
                ),
            };
            if is_ip {
                self.draw_globe_icon(foot_rect.x0 + 6.5, cy, 12.0, left_col);
            } else {
                self.draw_activity_icon(foot_rect.x0 + 6.5, cy, 12.0, left_col);
            }
            let info_rect = FRect::new(foot_rect.x0 + 17.0, foot_rect.y0, left_limit, foot_rect.y1);
            self.composite_gdi_text(
                if is_ip {
                    self.font_mono_xs
                } else {
                    self.font_micro
                },
                &left_text,
                info_rect,
                DT_LEFT,
                palette.text_secondary,
                None,
            );

            self.draw_pin_button(
                pin_rect,
                snap.app_config.desktop_widget_pin_desktop,
                matches!(hovered_action, Some(HitAction::TogglePinToDesktop)),
                palette,
            );
            self.draw_lock_button(
                lock_rect,
                snap.app_config.desktop_widget_locked,
                matches!(hovered_action, Some(HitAction::ToggleLocked)),
                palette,
            );
            self.draw_size_tag_button(
                size_rect,
                "L",
                matches!(hovered_action, Some(HitAction::CycleSize)),
                palette,
            );

            let open_hov = matches!(hovered_action, Some(HitAction::OpenMainWindow));
            self.fill_rounded_rect(
                open_rect,
                10.0,
                palette.lavender.wash,
                Some((
                    1.0,
                    if open_hov {
                        palette.lavender.ink
                    } else {
                        palette.lavender.border
                    },
                )),
                None,
            );
            self.draw_external_link_icon(
                open_rect.x0 + 12.0,
                open_rect.cy(),
                10.0,
                palette.lavender.ink,
            );
            self.composite_gdi_text(
                self.font_micro_bold,
                open_lbl,
                FRect::new(
                    open_rect.x0 + 19.0,
                    open_rect.y0,
                    open_rect.x1 - 5.0,
                    open_rect.y1,
                ),
                DT_CENTER,
                palette.lavender.ink,
                None,
            );
        }

        #[allow(clippy::too_many_arguments)]
        pub(super) unsafe fn render_to_canvas(
            &mut self,
            snap: &UiSnapshot,
            is_dark: bool,
            testing_single_node: Option<&str>,
            scroll_offset: f32,
            hovered_action: Option<&HitAction>,
        ) {
            let palette = ThemePalette::for_dark_flag(is_dark);
            let tokens = WidgetSurfaceTokens::from_palette(&palette);
            let i18n = I18n::new(snap.app_config.language);
            let (lw, lh) = self.size.dimensions();
            let card = FRect::from_xywh(0.0, 0.0, lw, lh);

            self.fill_card_shell(card, &palette, &tokens);
            match self.size {
                DesktopWidgetSize::Small => {
                    self.render_small(card, snap, &palette, &tokens, i18n, hovered_action);
                }
                DesktopWidgetSize::Medium => {
                    let inner = card.shrink(14.0, 12.0);
                    self.render_dual_console(
                        inner,
                        snap,
                        &palette,
                        &tokens,
                        i18n,
                        testing_single_node,
                        true,
                        hovered_action,
                    );
                }
                DesktopWidgetSize::Large => {
                    self.render_large(
                        card,
                        snap,
                        &palette,
                        &tokens,
                        i18n,
                        testing_single_node,
                        scroll_offset,
                        hovered_action,
                    );
                }
            }
        }

        pub(super) unsafe fn present_to_hwnd(&mut self, hwnd: HWND) {
            let dib_slice =
                std::slice::from_raw_parts_mut(self.bits_ptr, (self.phys_w * self.phys_h) as usize);
            dib_slice.copy_from_slice(&self.canvas);

            let size = SIZE {
                cx: self.phys_w,
                cy: self.phys_h,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                null_mut(),
                null(),
                &size,
                self.mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
    }

    impl Drop for Win32WidgetSurface {
        fn drop(&mut self) {
            unsafe {
                if !self.prev_bmp.is_null() && !self.mem_dc.is_null() {
                    let _ = SelectObject(self.mem_dc, self.prev_bmp);
                }
                for font in [
                    self.font_body_bold,
                    self.font_caption,
                    self.font_caption_bold,
                    self.font_micro,
                    self.font_micro_bold,
                    self.font_mono_sm,
                    self.font_mono_xs,
                ] {
                    if !font.is_null() {
                        let _ = DeleteObject(font as HGDIOBJ);
                    }
                }
                if !self.dib.is_null() {
                    let _ = DeleteObject(self.dib as HGDIOBJ);
                }
                if !self.mem_dc.is_null() {
                    let _ = DeleteDC(self.mem_dc);
                }
            }
        }
    }

    fn smooth_curve_tuples(pts: &[(f32, f32)], min_y: f32, max_y: f32) -> Vec<(f32, f32)> {
        if pts.len() < 3 {
            return pts.to_vec();
        }
        const SUBS: usize = 2;
        let mut out = Vec::with_capacity((pts.len() - 1) * SUBS + 1);
        for i in 0..pts.len() - 1 {
            let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
            let p1 = pts[i];
            let p2 = pts[i + 1];
            let p3 = if i + 2 < pts.len() {
                pts[i + 2]
            } else {
                pts[pts.len() - 1]
            };
            for s in 0..SUBS {
                let t = s as f32 / SUBS as f32;
                let t2 = t * t;
                let t3 = t2 * t;
                let x = p1.0 + (p2.0 - p1.0) * t;
                let y = 0.5
                    * ((2.0 * p1.1)
                        + (-p0.1 + p2.1) * t
                        + (2.0 * p0.1 - 5.0 * p1.1 + 4.0 * p2.1 - p3.1) * t2
                        + (-p0.1 + 3.0 * p1.1 - 3.0 * p2.1 + p3.1) * t3);
                out.push((x, y.clamp(min_y, max_y)));
            }
        }
        if let Some(&last) = pts.last() {
            out.push(last);
        }
        out
    }

    // ------------------------------------------------------------------------
    // Window State, Z-Order, DPI Reconciliation & Event Dispatch
    // ------------------------------------------------------------------------

    struct WidgetWndContext {
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
        want_visible: Arc<AtomicBool>,
        want_dark: Arc<AtomicBool>,
        surface: Option<Win32WidgetSurface>,
        current_scale: f32,
        saved_state: DesktopWidgetSavedState,
        is_shown: bool,
        applied_pin_desktop: Option<bool>,
        scroll_offset: f32,
        last_group_name: Option<String>,
        hits: ComputedWidgetHits,
        hover_idx: Option<usize>,
        tracking_mouse_leave: bool,
        testing_single_node: Option<(String, u64, Instant)>,
        test_timer_active: bool,
        last_render_key: Option<WidgetRenderKey>,
    }

    impl WidgetWndContext {
        unsafe fn ensure_test_timer(&mut self, hwnd: HWND, active: bool) {
            if active && !self.test_timer_active {
                let _ = SetTimer(hwnd, TIMER_ID_TEST_TIMEOUT, TEST_TIMEOUT_POLL_MS, None);
                self.test_timer_active = true;
            } else if !active && self.test_timer_active {
                let _ = KillTimer(hwnd, TIMER_ID_TEST_TIMEOUT);
                self.test_timer_active = false;
            }
        }

        fn active_single_node_testing(&mut self, delay_update_seq: u64) -> Option<String> {
            let (node, start_seq, started_at) = self.testing_single_node.as_ref()?;
            if delay_update_seq != *start_seq
                || Instant::now().saturating_duration_since(*started_at) >= SINGLE_NODE_TEST_TIMEOUT
            {
                self.testing_single_node = None;
                return None;
            }
            Some(node.clone())
        }

        unsafe fn apply_z_order(&mut self, hwnd: HWND, pin_to_desktop: bool, force: bool) {
            if !force && self.applied_pin_desktop == Some(pin_to_desktop) {
                return;
            }
            if pin_to_desktop {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = SetWindowPos(
                    hwnd,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            } else {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            self.applied_pin_desktop = Some(pin_to_desktop);
        }

        unsafe fn ensure_surface_and_bounds(
            &mut self,
            hwnd: HWND,
            size: DesktopWidgetSize,
            explicit_dpi: Option<u32>,
            suggested_rect: Option<RECT>,
        ) -> bool {
            let (target_scale, work_rect) =
                query_widget_display_metrics(Some(hwnd), explicit_dpi, suggested_rect);
            let need_rebuild = match self.surface.as_ref() {
                None => true,
                Some(s) => s.size != size || (s.scale - target_scale).abs() >= 0.02,
            };

            if need_rebuild {
                let Ok(new_surface) = Win32WidgetSurface::create(size, target_scale) else {
                    return false;
                };
                let new_w = new_surface.phys_w;
                let new_h = new_surface.phys_h;
                self.current_scale = target_scale;
                self.surface = Some(new_surface);
                self.last_render_key = None;

                let (next_x, next_y) = if let Some(sr) = suggested_rect {
                    clamp_rect_to_work_area(sr.left, sr.top, new_w, new_h, work_rect)
                } else {
                    let mut cur_rc = RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                    let (raw_x, raw_y) = if self.is_shown && GetWindowRect(hwnd, &mut cur_rc) != 0 {
                        (cur_rc.left, cur_rc.top)
                    } else {
                        resolve_initial_position(&self.saved_state, new_w, new_h, target_scale)
                    };
                    clamp_rect_to_work_area(raw_x, raw_y, new_w, new_h, work_rect)
                };

                let _ = SetWindowPos(
                    hwnd,
                    null_mut(),
                    next_x,
                    next_y,
                    new_w,
                    new_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                return true;
            }

            if suggested_rect.is_some() {
                return true;
            }

            if let Some(surface) = self.surface.as_ref() {
                let mut cur_rc = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if GetWindowRect(hwnd, &mut cur_rc) != 0 {
                    let (cx, cy) = clamp_rect_to_work_area(
                        cur_rc.left,
                        cur_rc.top,
                        surface.phys_w,
                        surface.phys_h,
                        work_rect,
                    );
                    if cx != cur_rc.left || cy != cur_rc.top {
                        let _ = SetWindowPos(
                            hwnd,
                            null_mut(),
                            cx,
                            cy,
                            surface.phys_w,
                            surface.phys_h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        self.persist_current_rect(hwnd);
                    }
                }
            }
            true
        }

        unsafe fn paint_if_dirty(&mut self, hwnd: HWND, is_dark: bool) {
            let (delay_seq, cur_group) = {
                let s = self.snapshot.read();
                (
                    s.delay_update_seq,
                    resolve_primary_group(&s).map(|g| g.name.clone()),
                )
            };
            if cur_group != self.last_group_name {
                self.scroll_offset = 0.0;
                self.last_group_name = cur_group;
            }
            let testing_node = self.active_single_node_testing(delay_seq);
            self.ensure_test_timer(hwnd, testing_node.is_some());

            // Borrow `UiSnapshot` under read lock strictly during layout + paint (zero deep clone!).
            let snap_guard = self.snapshot.read();
            let i18n = I18n::new(snap_guard.app_config.language);
            let hits = compute_widget_hit_regions(
                &snap_guard,
                i18n,
                testing_node.as_deref(),
                self.scroll_offset,
            );
            self.scroll_offset = hits.clamped_scroll;
            if self.hover_idx.is_some_and(|i| i >= hits.regions.len()) {
                self.hover_idx = None;
            }
            let next_key = WidgetRenderKey::from_state(
                &snap_guard,
                is_dark,
                testing_node.as_deref(),
                self.scroll_offset,
                self.hover_idx,
            );
            self.hits = hits;

            if self.last_render_key.as_ref() != Some(&next_key) {
                let hovered_action = self
                    .hover_idx
                    .and_then(|i| self.hits.regions.get(i))
                    .map(|r| &r.action);
                if let Some(surface) = self.surface.as_mut() {
                    surface.render_to_canvas(
                        &snap_guard,
                        is_dark,
                        testing_node.as_deref(),
                        self.scroll_offset,
                        hovered_action,
                    );
                    surface.present_to_hwnd(hwnd);
                    self.last_render_key = Some(next_key);
                }
            }
        }

        unsafe fn sync_visibility_and_paint(&mut self, hwnd: HWND) {
            let should_show = self.want_visible.load(Ordering::Acquire);
            let is_dark = self.want_dark.load(Ordering::Acquire);

            if should_show {
                let (size, pin_desktop) = {
                    let s = self.snapshot.read();
                    (
                        s.app_config.desktop_widget_size,
                        s.app_config.desktop_widget_pin_desktop,
                    )
                };
                // Only rebuild/clamp surface bounds when showing from hidden, allocating surface,
                // or switching S/M/L preset size. Never clamp mid-drag on steady-state 1s ticks.
                let need_bounds_sync =
                    !self.is_shown || self.surface.as_ref().is_none_or(|surf| surf.size != size);
                if need_bounds_sync && !self.ensure_surface_and_bounds(hwnd, size, None, None) {
                    return;
                }
                let was_shown = self.is_shown;
                self.paint_if_dirty(hwnd, is_dark);
                if !was_shown {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    self.is_shown = true;
                }
                self.apply_z_order(hwnd, pin_desktop, !was_shown);
            } else {
                self.ensure_test_timer(hwnd, false);
                if self.is_shown {
                    self.persist_current_rect(hwnd);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    self.is_shown = false;
                }
                // Release DIB & canvas immediately when hidden so zero RAM lingers.
                self.surface = None;
                self.last_render_key = None;
                self.hover_idx = None;
                self.applied_pin_desktop = None;
            }
        }

        unsafe fn persist_current_rect(&mut self, hwnd: HWND) {
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut rc) != 0
                && is_valid_saved_position(rc.left, rc.top)
                && (self.saved_state.x != Some(rc.left) || self.saved_state.y != Some(rc.top))
            {
                self.saved_state.x = Some(rc.left);
                self.saved_state.y = Some(rc.top);
                let _ = save_widget_state(&self.data_dir, &self.saved_state);
            }
        }

        unsafe fn execute_hit_action(&mut self, hwnd: HWND, action: HitAction) {
            let mut wake_main_if_visible = false;
            match action {
                HitAction::TogglePrimaryProxy => {
                    let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                        WidgetAction::TogglePrimaryProxy,
                    ));
                    wake_main_if_visible = true;
                }
                HitAction::SetMode(mode) => {
                    let changed = self.snapshot.read().mihomo_config.mode != mode;
                    if changed {
                        let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                            WidgetAction::SetMode { mode },
                        ));
                        wake_main_if_visible = true;
                    }
                }
                HitAction::CycleMode => {
                    let next_mode = cycle_outbound_mode(self.snapshot.read().mihomo_config.mode);
                    let _ =
                        self.cmd_tx
                            .send(CoreCommand::ExecuteWidgetAction(WidgetAction::SetMode {
                                mode: next_mode,
                            }));
                    wake_main_if_visible = true;
                }
                HitAction::ToggleSysProxy => {
                    let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                        WidgetAction::ToggleSysProxy,
                    ));
                    wake_main_if_visible = true;
                }
                HitAction::ToggleTun => {
                    let _ = self
                        .cmd_tx
                        .send(CoreCommand::ExecuteWidgetAction(WidgetAction::ToggleTun));
                    wake_main_if_visible = true;
                }
                HitAction::TestNodeDelay { group, node } => {
                    let seq = self.snapshot.read().delay_update_seq;
                    self.testing_single_node = Some((node.clone(), seq, Instant::now()));
                    self.ensure_test_timer(hwnd, true);
                    let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                        WidgetAction::TestNodeDelay { group, node },
                    ));
                    let is_dark = self.want_dark.load(Ordering::Acquire);
                    self.paint_if_dirty(hwnd, is_dark);
                    wake_main_if_visible = true;
                }
                HitAction::TestGroupDelay { group } => {
                    let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                        WidgetAction::TestGroupDelay { group },
                    ));
                    wake_main_if_visible = true;
                }
                HitAction::SelectProxy { group, proxy } => {
                    let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                        WidgetAction::SelectProxy { group, proxy },
                    ));
                    wake_main_if_visible = true;
                }
                HitAction::TogglePinToDesktop => {
                    let next_cfg = {
                        let mut w = self.snapshot.write();
                        w.app_config.desktop_widget_pin_desktop =
                            !w.app_config.desktop_widget_pin_desktop;
                        w.app_config.clone()
                    };
                    let _ = self.cmd_tx.send(prefs_command_from_config(&next_cfg));
                    self.apply_z_order(hwnd, next_cfg.desktop_widget_pin_desktop, true);
                    let is_dark = self.want_dark.load(Ordering::Acquire);
                    self.paint_if_dirty(hwnd, is_dark);
                    wake_main_if_visible = true;
                }
                HitAction::ToggleLocked => {
                    let next_cfg = {
                        let mut w = self.snapshot.write();
                        w.app_config.desktop_widget_locked = !w.app_config.desktop_widget_locked;
                        w.app_config.clone()
                    };
                    let _ = self.cmd_tx.send(prefs_command_from_config(&next_cfg));
                    let is_dark = self.want_dark.load(Ordering::Acquire);
                    self.paint_if_dirty(hwnd, is_dark);
                    wake_main_if_visible = true;
                }
                HitAction::CycleSize => {
                    let next_cfg = {
                        let mut w = self.snapshot.write();
                        w.app_config.desktop_widget_size =
                            w.app_config.desktop_widget_size.cycle_next();
                        w.app_config.clone()
                    };
                    let _ = self.cmd_tx.send(prefs_command_from_config(&next_cfg));
                    self.hover_idx = None;
                    self.sync_visibility_and_paint(hwnd);
                    wake_main_if_visible = true;
                }
                HitAction::OpenMainWindow => {
                    let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(
                        WidgetAction::OpenMainWindow,
                    ));
                    self.win_ctrl.show_and_focus();
                    let _ = self.cmd_tx.send(CoreCommand::RefreshAll);
                }
            }

            // Never wake a hidden hibernated main window; only repaint if already visible.
            if wake_main_if_visible && self.win_ctrl.is_visible() {
                self.win_ctrl.request_repaint();
            }
        }
    }

    #[inline]
    unsafe fn get_widget_userdata<T>(hwnd: HWND) -> *const T {
        #[cfg(target_pointer_width = "64")]
        {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
                as *const T
        }
        #[cfg(target_pointer_width = "32")]
        {
            (windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongW(hwnd, GWLP_USERDATA)
                as isize) as *const T
        }
    }

    #[inline]
    unsafe fn set_widget_userdata(hwnd: HWND, ptr_val: isize) {
        #[cfg(target_pointer_width = "64")]
        {
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                ptr_val,
            );
        }
        #[cfg(target_pointer_width = "32")]
        {
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongW(
                hwnd,
                GWLP_USERDATA,
                ptr_val as i32,
            );
        }
    }

    unsafe fn handle_widget_left_down(
        cell: &RefCell<WidgetWndContext>,
        hwnd: HWND,
        lparam: LPARAM,
    ) {
        let px = (lparam as u32 & 0xFFFF) as i16 as f32;
        let py = ((lparam as u32 >> 16) & 0xFFFF) as i16 as f32;

        enum ClickDecision {
            Action(HitAction),
            Drag,
            Ignore,
        }

        let decision = {
            let Ok(ctx) = cell.try_borrow() else {
                return;
            };
            let inv_scale = 1.0 / ctx.current_scale.max(0.5);
            let lx = px * inv_scale;
            let ly = py * inv_scale;
            if let Some(hit_idx) = hit_test_regions(&ctx.hits.regions, lx, ly) {
                ClickDecision::Action(ctx.hits.regions[hit_idx].action.clone())
            } else {
                let locked = ctx.snapshot.read().app_config.desktop_widget_locked;
                let in_list = ctx.hits.node_list_rect.is_some_and(|r| r.contains(lx, ly));
                if !locked && !in_list {
                    ClickDecision::Drag
                } else {
                    ClickDecision::Ignore
                }
            }
        };

        match decision {
            ClickDecision::Action(action) => {
                if let Ok(mut ctx) = cell.try_borrow_mut() {
                    ctx.execute_hit_action(hwnd, action);
                }
            }
            ClickDecision::Drag => {
                // `RefCell` MUST be unborrowed across modal `WM_NCLBUTTONDOWN(HTCAPTION)` drag loop.
                let mut before_rc = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                let _ = GetWindowRect(hwnd, &mut before_rc);

                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);

                let mut after_rc = before_rc;
                let _ = GetWindowRect(hwnd, &mut after_rc);
                if let Ok(mut ctx) = cell.try_borrow_mut() {
                    if after_rc.left != before_rc.left || after_rc.top != before_rc.top {
                        ctx.persist_current_rect(hwnd);
                    }
                    // Unconditionally re-sink pinned-to-desktop widgets after `WM_NCLBUTTONDOWN`
                    // (even when clicked without dragging) so they never stay raised above apps.
                    if ctx.is_shown && ctx.snapshot.read().app_config.desktop_widget_pin_desktop {
                        ctx.apply_z_order(hwnd, true, true);
                    }
                }
            }
            ClickDecision::Ignore => {}
        }
    }

    unsafe fn handle_widget_context_menu(cell: &RefCell<WidgetWndContext>, hwnd: HWND) {
        let (zh, size, pin_desktop, locked, mode, sys_on, tun_on) = {
            let Ok(ctx) = cell.try_borrow() else {
                return;
            };
            let s = ctx.snapshot.read();
            (
                I18n::new(s.app_config.language).is_zh(),
                s.app_config.desktop_widget_size,
                s.app_config.desktop_widget_pin_desktop,
                s.app_config.desktop_widget_locked,
                s.mihomo_config.mode,
                s.app_config.sys_proxy.enable,
                s.mihomo_config.tun.enable,
            )
        };

        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            return;
        }

        let append_item = |id: usize, checked: bool, text: &str| {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let flags = MF_STRING | if checked { MF_CHECKED } else { 0 };
            let _ = AppendMenuW(hmenu, flags, id, wide.as_ptr());
        };

        append_item(
            MENU_CMD_SIZE_S,
            size == DesktopWidgetSize::Small,
            if zh {
                "小尺寸 (170x170)"
            } else {
                "Small (170x170)"
            },
        );
        append_item(
            MENU_CMD_SIZE_M,
            size == DesktopWidgetSize::Medium,
            if zh {
                "中尺寸 (364x170)"
            } else {
                "Medium (364x170)"
            },
        );
        append_item(
            MENU_CMD_SIZE_L,
            size == DesktopWidgetSize::Large,
            if zh {
                "大尺寸 (364x364)"
            } else {
                "Large (364x364)"
            },
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        append_item(
            MENU_CMD_LAYER_TOP,
            !pin_desktop,
            if zh { "全局置顶" } else { "Always on Top" },
        );
        append_item(
            MENU_CMD_LAYER_DESKTOP,
            pin_desktop,
            if zh { "贴靠桌面" } else { "Pin to Desktop" },
        );
        append_item(
            MENU_CMD_LOCK,
            locked,
            if zh { "锁定位置" } else { "Lock Position" },
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        append_item(
            MENU_CMD_MODE_RULE,
            mode == OutboundMode::Rule,
            if zh { "规则模式" } else { "Rule Mode" },
        );
        append_item(
            MENU_CMD_MODE_GLOBAL,
            mode == OutboundMode::Global,
            if zh { "全局模式" } else { "Global Mode" },
        );
        append_item(
            MENU_CMD_MODE_DIRECT,
            mode == OutboundMode::Direct,
            if zh { "直连模式" } else { "Direct Mode" },
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        append_item(
            MENU_CMD_SYS_PROXY,
            sys_on,
            if zh { "系统代理" } else { "System Proxy" },
        );
        append_item(
            MENU_CMD_TUN,
            tun_on,
            if zh {
                "TUN 虚拟网卡"
            } else {
                "TUN Virtual NIC"
            },
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        append_item(
            MENU_CMD_OPEN_MAIN,
            false,
            if zh {
                "打开主界面"
            } else {
                "Open Main Window"
            },
        );
        append_item(
            MENU_CMD_CLOSE,
            false,
            if zh {
                "关闭桌面小组件"
            } else {
                "Close Desktop Widget"
            },
        );

        // `RefCell` is completely unborrowed while `TrackPopupMenu` runs its modal loop.
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            hmenu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as usize;
        let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
        let _ = DestroyMenu(hmenu);

        if chosen == 0 {
            if let Ok(mut ctx) = cell.try_borrow_mut() {
                if ctx.is_shown && ctx.snapshot.read().app_config.desktop_widget_pin_desktop {
                    ctx.apply_z_order(hwnd, true, true);
                }
            }
            return;
        }

        if let Ok(mut ctx) = cell.try_borrow_mut() {
            let mut repaint_main_if_visible = false;
            match chosen {
                MENU_CMD_SIZE_S | MENU_CMD_SIZE_M | MENU_CMD_SIZE_L => {
                    let target = match chosen {
                        MENU_CMD_SIZE_S => DesktopWidgetSize::Small,
                        MENU_CMD_SIZE_M => DesktopWidgetSize::Medium,
                        _ => DesktopWidgetSize::Large,
                    };
                    let next_cfg = {
                        let mut w = ctx.snapshot.write();
                        w.app_config.desktop_widget_size = target;
                        w.app_config.clone()
                    };
                    let _ = ctx.cmd_tx.send(prefs_command_from_config(&next_cfg));
                    ctx.hover_idx = None;
                    ctx.sync_visibility_and_paint(hwnd);
                    repaint_main_if_visible = true;
                }
                MENU_CMD_LAYER_TOP | MENU_CMD_LAYER_DESKTOP => {
                    let next_pin = chosen == MENU_CMD_LAYER_DESKTOP;
                    let next_cfg = {
                        let mut w = ctx.snapshot.write();
                        w.app_config.desktop_widget_pin_desktop = next_pin;
                        w.app_config.clone()
                    };
                    let _ = ctx.cmd_tx.send(prefs_command_from_config(&next_cfg));
                    ctx.apply_z_order(hwnd, next_pin, true);
                    let is_dark = ctx.want_dark.load(Ordering::Acquire);
                    ctx.paint_if_dirty(hwnd, is_dark);
                    repaint_main_if_visible = true;
                }
                MENU_CMD_LOCK => {
                    ctx.execute_hit_action(hwnd, HitAction::ToggleLocked);
                }
                MENU_CMD_MODE_RULE => {
                    ctx.execute_hit_action(hwnd, HitAction::SetMode(OutboundMode::Rule));
                }
                MENU_CMD_MODE_GLOBAL => {
                    ctx.execute_hit_action(hwnd, HitAction::SetMode(OutboundMode::Global));
                }
                MENU_CMD_MODE_DIRECT => {
                    ctx.execute_hit_action(hwnd, HitAction::SetMode(OutboundMode::Direct));
                }
                MENU_CMD_SYS_PROXY => {
                    ctx.execute_hit_action(hwnd, HitAction::ToggleSysProxy);
                }
                MENU_CMD_TUN => {
                    ctx.execute_hit_action(hwnd, HitAction::ToggleTun);
                }
                MENU_CMD_OPEN_MAIN => {
                    ctx.execute_hit_action(hwnd, HitAction::OpenMainWindow);
                }
                MENU_CMD_CLOSE => {
                    ctx.want_visible.store(false, Ordering::Release);
                    let next_cfg = {
                        let mut w = ctx.snapshot.write();
                        w.app_config.show_desktop_widget = false;
                        w.app_config.clone()
                    };
                    let _ = ctx.cmd_tx.send(prefs_command_from_config(&next_cfg));
                    ctx.sync_visibility_and_paint(hwnd);
                    repaint_main_if_visible = true;
                }
                _ => {}
            }
            // Restore desktop-level Z-order after `SetForegroundWindow(hwnd)` whenever still pinned.
            if ctx.is_shown && ctx.snapshot.read().app_config.desktop_widget_pin_desktop {
                ctx.apply_z_order(hwnd, true, true);
            }
            if repaint_main_if_visible && ctx.win_ctrl.is_visible() {
                ctx.win_ctrl.request_repaint();
            }
        }
    }

    unsafe extern "system" fn widget_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_APP_WIDGET_QUIT {
            let _ = EndMenu();
            let _ = SendMessageW(hwnd, WM_CANCELMODE, 0, 0);
            PostQuitMessage(0);
            return 0;
        }

        let cell_ptr = get_widget_userdata::<RefCell<WidgetWndContext>>(hwnd);
        if !cell_ptr.is_null() {
            let cell = &*cell_ptr;
            match msg {
                WM_APP_WIDGET_SYNC => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.sync_visibility_and_paint(hwnd);
                    }
                    return 0;
                }
                WM_TIMER if wparam == TIMER_ID_TEST_TIMEOUT => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        if ctx.is_shown {
                            let is_dark = ctx.want_dark.load(Ordering::Acquire);
                            ctx.paint_if_dirty(hwnd, is_dark);
                        } else {
                            ctx.ensure_test_timer(hwnd, false);
                        }
                    }
                    return 0;
                }
                WM_MOUSEMOVE => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        if !ctx.tracking_mouse_leave {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            if TrackMouseEvent(&mut tme) != 0 {
                                ctx.tracking_mouse_leave = true;
                            }
                        }
                        let px = (lparam as u32 & 0xFFFF) as i16 as f32;
                        let py = ((lparam as u32 >> 16) & 0xFFFF) as i16 as f32;
                        let inv_s = 1.0 / ctx.current_scale.max(0.5);
                        let next_hover =
                            hit_test_regions(&ctx.hits.regions, px * inv_s, py * inv_s);
                        if next_hover != ctx.hover_idx {
                            ctx.hover_idx = next_hover;
                            let is_dark = ctx.want_dark.load(Ordering::Acquire);
                            ctx.paint_if_dirty(hwnd, is_dark);
                        }
                    }
                    return 0;
                }
                WM_MOUSELEAVE => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.tracking_mouse_leave = false;
                        if ctx.hover_idx.is_some() {
                            ctx.hover_idx = None;
                            let is_dark = ctx.want_dark.load(Ordering::Acquire);
                            ctx.paint_if_dirty(hwnd, is_dark);
                        }
                    }
                    return 0;
                }
                WM_SETCURSOR => {
                    let over_interactive = cell
                        .try_borrow()
                        .ok()
                        .is_some_and(|ctx| ctx.hover_idx.is_some());
                    let cursor_id = if over_interactive {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    let hcur = LoadCursorW(null_mut(), cursor_id);
                    if !hcur.is_null() {
                        let _ = SetCursor(hcur);
                        return 1;
                    }
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wparam >> 16) as u16 as i16) as f32;
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        if ctx.hits.max_scroll > 0.5 && delta.abs() > 0.0 {
                            let step = -(delta / 120.0) * 44.0;
                            let next = (ctx.scroll_offset + step).clamp(0.0, ctx.hits.max_scroll);
                            if (next - ctx.scroll_offset).abs() >= 0.5 {
                                ctx.scroll_offset = next;
                                // Clear stale hit index before rebuilding scrolled row regions.
                                ctx.hover_idx = None;
                                let is_dark = ctx.want_dark.load(Ordering::Acquire);
                                ctx.paint_if_dirty(hwnd, is_dark);
                            }
                        }
                    }
                    return 0;
                }
                WM_LBUTTONDOWN => {
                    handle_widget_left_down(cell, hwnd, lparam);
                    return 0;
                }
                WM_RBUTTONUP => {
                    handle_widget_context_menu(cell, hwnd);
                    return 0;
                }
                WM_EXITSIZEMOVE => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        let (size, pin_desktop) = {
                            let s = ctx.snapshot.read();
                            (
                                s.app_config.desktop_widget_size,
                                s.app_config.desktop_widget_pin_desktop,
                            )
                        };
                        let _ = ctx.ensure_surface_and_bounds(hwnd, size, None, None);
                        ctx.persist_current_rect(hwnd);
                        if ctx.is_shown {
                            if pin_desktop {
                                ctx.apply_z_order(hwnd, true, true);
                            }
                            let is_dark = ctx.want_dark.load(Ordering::Acquire);
                            ctx.paint_if_dirty(hwnd, is_dark);
                        }
                    }
                    return 0;
                }
                WM_DPICHANGED => {
                    let new_dpi = (wparam & 0xFFFF) as u32;
                    let suggested = if lparam != 0 {
                        Some(*(lparam as *const RECT))
                    } else {
                        None
                    };
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        let size = ctx.snapshot.read().app_config.desktop_widget_size;
                        let _ = ctx.ensure_surface_and_bounds(hwnd, size, Some(new_dpi), suggested);
                        if ctx.is_shown || ctx.want_visible.load(Ordering::Acquire) {
                            let is_dark = ctx.want_dark.load(Ordering::Acquire);
                            ctx.paint_if_dirty(hwnd, is_dark);
                        }
                    }
                    return 0;
                }
                WM_DISPLAYCHANGE => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        if ctx.is_shown {
                            let size = ctx.snapshot.read().app_config.desktop_widget_size;
                            let _ = ctx.ensure_surface_and_bounds(hwnd, size, None, None);
                            let is_dark = ctx.want_dark.load(Ordering::Acquire);
                            ctx.paint_if_dirty(hwnd, is_dark);
                        }
                    }
                    return 0;
                }
                WM_DESTROY => {
                    if let Ok(mut ctx) = cell.try_borrow_mut() {
                        ctx.ensure_test_timer(hwnd, false);
                    }
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn ensure_widget_class() -> u16 {
        *WIDGET_CLASS_ATOM.get_or_init(|| {
            let class_name: Vec<u16> = "ClashMacaronNativeWidgetWnd\0".encode_utf16().collect();
            unsafe {
                let hinst = GetModuleHandleW(null());
                let cursor = LoadCursorW(null_mut(), IDC_ARROW);
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(widget_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: cursor,
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: class_name.as_ptr(),
                    hIconSm: null_mut(),
                };
                RegisterClassExW(&wc)
            }
        })
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) struct BridgeSyncSig {
        visible: bool,
        is_dark: bool,
        size: DesktopWidgetSize,
        pin_to_desktop: bool,
        locked: bool,
        language: AppLanguage,
        hide_unavailable: bool,
        core_running: bool,
        sys_proxy: bool,
        tun: bool,
        mode: OutboundMode,
        up_bps: u64,
        down_bps: u64,
        history_hash: u64,
        connections_len: usize,
        delay_update_seq: u64,
        primary_visual_hash: u64,
        exit_ip: Option<String>,
    }

    impl BridgeSyncSig {
        pub(super) fn from_snapshot(s: &UiSnapshot, visible: bool, is_dark: bool) -> Self {
            Self {
                visible,
                is_dark,
                size: s.app_config.desktop_widget_size,
                pin_to_desktop: s.app_config.desktop_widget_pin_desktop,
                locked: s.app_config.desktop_widget_locked,
                language: s.app_config.language,
                hide_unavailable: s.app_config.hide_unavailable_proxies,
                core_running: s.core_running,
                sys_proxy: s.app_config.sys_proxy.enable,
                tun: s.mihomo_config.tun.enable,
                mode: s.mihomo_config.mode,
                up_bps: s.traffic_current.up,
                down_bps: s.traffic_current.down,
                history_hash: compute_traffic_history_hash(s),
                connections_len: s.connections.connections.len(),
                delay_update_seq: s.delay_update_seq,
                primary_visual_hash: compute_primary_group_visual_hash(s, None),
                exit_ip: format_exit_ip_label(s),
            }
        }
    }

    pub(super) struct Win32WidgetBridge {
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
        hwnd_raw: Arc<AtomicIsize>,
        want_visible: Arc<AtomicBool>,
        want_dark: Arc<AtomicBool>,
        alive: Arc<AtomicBool>,
        last_sync_sig: Option<BridgeSyncSig>,
        join_handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Win32WidgetBridge {
        pub(super) fn new(
            snapshot: Arc<RwLock<UiSnapshot>>,
            cmd_tx: UnboundedSender<CoreCommand>,
            data_dir: PathBuf,
            win_ctrl: Arc<dyn WindowController>,
        ) -> Self {
            Self {
                snapshot,
                cmd_tx,
                data_dir,
                win_ctrl,
                hwnd_raw: Arc::new(AtomicIsize::new(0)),
                want_visible: Arc::new(AtomicBool::new(false)),
                want_dark: Arc::new(AtomicBool::new(false)),
                alive: Arc::new(AtomicBool::new(true)),
                last_sync_sig: None,
                join_handle: None,
            }
        }

        pub(super) fn resolve_dark_for_mode(&self, mode: ThemeMode) -> bool {
            match mode {
                ThemeMode::Dark => true,
                ThemeMode::Light => false,
                ThemeMode::System => self.want_dark.load(Ordering::Acquire),
            }
        }

        fn capture_sync_sig(&self, visible: bool, is_dark: bool) -> BridgeSyncSig {
            let s = self.snapshot.read();
            BridgeSyncSig::from_snapshot(&s, visible, is_dark)
        }

        fn spawn_thread_if_needed(&mut self) {
            if self.join_handle.is_some() {
                return;
            }

            let snapshot = Arc::clone(&self.snapshot);
            let cmd_tx = self.cmd_tx.clone();
            let data_dir = self.data_dir.clone();
            let win_ctrl = Arc::clone(&self.win_ctrl);
            let hwnd_slot = Arc::clone(&self.hwnd_raw);
            let want_visible = Arc::clone(&self.want_visible);
            let want_dark = Arc::clone(&self.want_dark);
            let alive = Arc::clone(&self.alive);

            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);

            if let Ok(handle) = std::thread::Builder::new()
                .name("cp-win32-widget".to_string())
                .spawn(move || {
                    unsafe {
                        let _ = SetThreadDpiAwarenessContext(
                            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                        );
                    }
                    let _ = ensure_widget_class();
                    let (scale, _) = unsafe { query_widget_display_metrics(None, None, None) };
                    let (init_size, init_pin) = {
                        let s = snapshot.read();
                        (
                            s.app_config.desktop_widget_size,
                            s.app_config.desktop_widget_pin_desktop,
                        )
                    };
                    let (lw, lh) = init_size.dimensions();
                    let phys_w = (lw * scale).round().max(120.0) as i32;
                    let phys_h = (lh * scale).round().max(120.0) as i32;
                    let saved_state = load_saved_widget_state(&data_dir);
                    let (init_x, init_y) =
                        resolve_initial_position(&saved_state, phys_w, phys_h, scale);

                    let class_name: Vec<u16> =
                        "ClashMacaronNativeWidgetWnd\0".encode_utf16().collect();
                    let title: Vec<u16> = DESKTOP_WIDGET_WINDOW_TITLE
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();

                    let ex_style = WS_EX_LAYERED
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE
                        | if init_pin { 0 } else { WS_EX_TOPMOST };

                    let hwnd = unsafe {
                        let hinst = GetModuleHandleW(null());
                        CreateWindowExW(
                            ex_style,
                            class_name.as_ptr(),
                            title.as_ptr(),
                            WS_POPUP,
                            init_x,
                            init_y,
                            phys_w,
                            phys_h,
                            null_mut(),
                            null_mut(),
                            hinst,
                            null(),
                        )
                    };

                    if hwnd.is_null() {
                        tracing::warn!("CreateWindowExW failed for Win32 desktop widget");
                        let _ = ready_tx.send(());
                        return;
                    }

                    let wnd_ctx = Box::new(RefCell::new(WidgetWndContext {
                        snapshot,
                        cmd_tx,
                        data_dir,
                        win_ctrl,
                        want_visible,
                        want_dark,
                        surface: None,
                        current_scale: scale,
                        saved_state,
                        is_shown: false,
                        applied_pin_desktop: None,
                        scroll_offset: 0.0,
                        last_group_name: None,
                        hits: ComputedWidgetHits {
                            regions: Vec::new(),
                            node_list_rect: None,
                            clamped_scroll: 0.0,
                            max_scroll: 0.0,
                        },
                        hover_idx: None,
                        tracking_mouse_leave: false,
                        testing_single_node: None,
                        test_timer_active: false,
                        last_render_key: None,
                    }));

                    unsafe {
                        set_widget_userdata(
                            hwnd,
                            (&*wnd_ctx as *const RefCell<WidgetWndContext>) as isize,
                        );
                        if let Ok(mut guard) = wnd_ctx.try_borrow_mut() {
                            guard.sync_visibility_and_paint(hwnd);
                        }
                    }

                    hwnd_slot.store(hwnd as isize, Ordering::Release);
                    let _ = ready_tx.send(());

                    unsafe {
                        let mut msg: MSG = std::mem::zeroed();
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            if msg.message == WM_APP_WIDGET_QUIT || !alive.load(Ordering::Acquire) {
                                break;
                            }
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }

                        hwnd_slot.store(0, Ordering::Release);
                        set_widget_userdata(hwnd, 0);
                        let _ = DestroyWindow(hwnd);
                    }
                    drop(wnd_ctx);
                })
            {
                let _ = ready_rx.recv();
                self.join_handle = Some(handle);
            }
        }

        pub(super) fn sync(&mut self, visible: bool, is_dark: bool) {
            if !visible && self.join_handle.is_none() {
                self.want_visible.store(false, Ordering::Release);
                self.want_dark.store(is_dark, Ordering::Release);
                self.last_sync_sig = None;
                return;
            }

            let was_visible = self.want_visible.swap(visible, Ordering::AcqRel);
            let was_dark = self.want_dark.swap(is_dark, Ordering::AcqRel);
            let next_sig = self.capture_sync_sig(visible, is_dark);

            if visible && self.join_handle.is_none() {
                self.last_sync_sig = Some(next_sig);
                self.spawn_thread_if_needed();
                return;
            }

            let changed = was_visible != visible
                || was_dark != is_dark
                || self.last_sync_sig.as_ref() != Some(&next_sig);
            self.last_sync_sig = Some(next_sig);

            if changed {
                let raw = self.hwnd_raw.load(Ordering::Acquire);
                if raw != 0 {
                    unsafe {
                        let _ = PostMessageW(raw as HWND, WM_APP_WIDGET_SYNC, 0, 0);
                    }
                }
            }
        }
    }

    impl Drop for Win32WidgetBridge {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Release);
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(raw as HWND, WM_APP_WIDGET_QUIT, 0, 0);
                }
            }
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.join();
            }
        }
    }
}

// ============================================================================
// Public Cross-Platform Controller & Tray Notification Hook
// ============================================================================

#[cfg(windows)]
type WidgetBridgeWeak = std::sync::Weak<parking_lot::Mutex<win32_widget::Win32WidgetBridge>>;

#[cfg(target_os = "macos")]
type WidgetBridgeWeak =
    std::sync::Weak<parking_lot::Mutex<crate::macos_desktop_widget::MacosWidgetBridge>>;

#[cfg(any(windows, target_os = "macos"))]
static ACTIVE_WIDGET_BRIDGE: std::sync::OnceLock<parking_lot::Mutex<Option<WidgetBridgeWeak>>> =
    std::sync::OnceLock::new();

/// Immediately notifies the active standalone Desktop Widget when visibility is toggled
/// from the system tray so the widget appears or hides with zero latency even while hibernated.
pub fn notify_desktop_widget_visibility_changed(visible: bool, theme_mode: ThemeMode) {
    #[cfg(any(windows, target_os = "macos"))]
    {
        if let Some(slot) = ACTIVE_WIDGET_BRIDGE.get() {
            let weak = slot.lock().clone();
            if let Some(arc) = weak.and_then(|w| w.upgrade()) {
                let mut bridge = arc.lock();
                let is_dark = bridge.resolve_dark_for_mode(theme_mode);
                bridge.sync(visible, is_dark);
            }
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (visible, theme_mode);
    }
}

/// Standalone OS Desktop Widget controller (pure-native Win32 layered DIB window on Windows;
/// pure-native AppKit transparent NSPanel on macOS; deferred multi-viewport on Linux).
#[derive(Clone)]
pub struct DesktopWidgetController {
    #[cfg(windows)]
    inner: Arc<parking_lot::Mutex<win32_widget::Win32WidgetBridge>>,
    #[cfg(target_os = "macos")]
    inner: Arc<parking_lot::Mutex<crate::macos_desktop_widget::MacosWidgetBridge>>,
}

impl DesktopWidgetController {
    pub fn new(
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        win_ctrl: Arc<dyn WindowController>,
    ) -> Self {
        #[cfg(windows)]
        {
            let inner = Arc::new(parking_lot::Mutex::new(
                win32_widget::Win32WidgetBridge::new(snapshot, cmd_tx, data_dir, win_ctrl),
            ));
            let slot = ACTIVE_WIDGET_BRIDGE.get_or_init(|| parking_lot::Mutex::new(None));
            *slot.lock() = Some(Arc::downgrade(&inner));
            Self { inner }
        }
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::new(parking_lot::Mutex::new(
                crate::macos_desktop_widget::MacosWidgetBridge::new(
                    snapshot, cmd_tx, data_dir, win_ctrl,
                ),
            ));
            let slot = ACTIVE_WIDGET_BRIDGE.get_or_init(|| parking_lot::Mutex::new(None));
            *slot.lock() = Some(Arc::downgrade(&inner));
            Self { inner }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (snapshot, cmd_tx, data_dir, win_ctrl);
            Self {}
        }
    }

    pub fn sync(&mut self, visible: bool, is_dark: bool) {
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.inner.lock().sync(visible, is_dark);
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (visible, is_dark);
        }
    }

    pub fn shutdown(&mut self) {
        #[cfg(target_os = "macos")]
        crate::macos_desktop_widget::teardown();
    }
}

// ============================================================================
// Unit Tests (Cross-Platform Pure Logic + Windows Live DIB Surface Render)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{ProxyGroupView, ProxyNodeView};

    fn sample_snapshot(size: DesktopWidgetSize) -> UiSnapshot {
        let mut snap = UiSnapshot {
            core_running: true,
            ..UiSnapshot::default()
        };
        snap.app_config.show_desktop_widget = true;
        snap.app_config.desktop_widget_size = size;
        snap.app_config.sys_proxy.enable = true;
        snap.mihomo_config.mode = OutboundMode::Rule;
        snap.traffic_current = TrafficSample {
            up: 12_400,
            down: 540_000,
        };
        snap.traffic_history.push_back(TrafficSample {
            up: 4_096,
            down: 128_000,
        });
        snap.traffic_history.push_back(snap.traffic_current);
        snap.groups = Arc::new(vec![ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "HK-01".to_string(),
            all: (1..=12)
                .map(|i| ProxyNodeView {
                    name: format!("HK-{i:02}"),
                    proxy_type: "Shadowsocks".to_string(),
                    alive: true,
                    delay_ms: Some(30 + i * 10),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                })
                .collect(),
            testing: false,
            tested_count: 12,
            total_test_count: 12,
            hidden: false,
        }]);
        snap
    }

    #[test]
    fn hit_regions_cover_small_medium_and_large_interactive_controls() {
        let i18n = I18n::new(AppLanguage::ZhCn);

        let small =
            compute_widget_hit_regions(&sample_snapshot(DesktopWidgetSize::Small), i18n, None, 0.0);
        assert!(small
            .regions
            .iter()
            .any(|r| r.action == HitAction::TogglePrimaryProxy));
        assert!(small
            .regions
            .iter()
            .any(|r| r.action == HitAction::CycleMode));
        assert!(small
            .regions
            .iter()
            .any(|r| r.action == HitAction::TogglePinToDesktop));
        assert!(small
            .regions
            .iter()
            .any(|r| r.action == HitAction::CycleSize));
        assert_eq!(
            hit_test_regions(&small.regions, 85.0, 72.0).map(|i| &small.regions[i].action),
            Some(&HitAction::TogglePrimaryProxy)
        );

        let med = compute_widget_hit_regions(
            &sample_snapshot(DesktopWidgetSize::Medium),
            i18n,
            None,
            0.0,
        );
        assert!(med
            .regions
            .iter()
            .any(|r| r.action == HitAction::ToggleSysProxy));
        assert!(med.regions.iter().any(|r| r.action == HitAction::ToggleTun));
        assert!(med
            .regions
            .iter()
            .any(|r| r.action == HitAction::OpenMainWindow));
        assert!(med
            .regions
            .iter()
            .any(|r| matches!(r.action, HitAction::TestNodeDelay { .. })));

        let large =
            compute_widget_hit_regions(&sample_snapshot(DesktopWidgetSize::Large), i18n, None, 0.0);
        assert!(large.node_list_rect.is_some());
        assert!(
            large.max_scroll > 0.0,
            "12 nodes must exceed Large viewport height"
        );
        assert!(large
            .regions
            .iter()
            .any(|r| matches!(r.action, HitAction::TestGroupDelay { .. })));
        assert!(large.regions.iter().any(
            |r| matches!(r.action, HitAction::SelectProxy { ref proxy, .. } if proxy == "HK-01")
        ));

        // Scrolling reveals deeper rows and clamps strictly inside [0, max_scroll]
        let scrolled = compute_widget_hit_regions(
            &sample_snapshot(DesktopWidgetSize::Large),
            i18n,
            None,
            9999.0,
        );
        assert!((scrolled.clamped_scroll - scrolled.max_scroll).abs() < 0.01);
        assert!(scrolled.regions.iter().any(
            |r| matches!(r.action, HitAction::SelectProxy { ref proxy, .. } if proxy == "HK-12")
        ));
    }

    #[test]
    fn render_key_deduplicates_idle_state_and_tracks_live_changes() {
        let mut snap = sample_snapshot(DesktopWidgetSize::Large);
        let k1 = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        let k2 = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        assert_eq!(k1, k2);

        let k_hover = WidgetRenderKey::from_state(&snap, false, None, 0.0, Some(0));
        assert_ne!(k1, k_hover);

        let k_scroll = WidgetRenderKey::from_state(&snap, false, None, 32.0, None);
        assert_ne!(k1, k_scroll);

        snap.traffic_current.down += 1024;
        let k_traffic = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        assert_ne!(k1, k_traffic);

        // Steady-state 60-sample ring shift with unchanged current speed MUST still invalidate hash
        snap.traffic_history.clear();
        for i in 0..60u64 {
            snap.traffic_history.push_back(cp_types::TrafficSample {
                up: 0,
                down: if i == 37 { 900_000 } else { 0 },
            });
        }
        snap.traffic_current = cp_types::TrafficSample { up: 0, down: 0 };
        let k_ring_a = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        snap.traffic_history.pop_front();
        snap.traffic_history
            .push_back(cp_types::TrafficSample { up: 0, down: 0 });
        assert_eq!(snap.traffic_history.len(), 60);
        let k_ring_b = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        assert_ne!(
            k_ring_a, k_ring_b,
            "scrolling sparkline burst in full 60-sample ring must invalidate render key even at 0 B/s"
        );

        // Background group delay refresh without delay_update_seq bump must invalidate render key
        let mut groups_next = (*snap.groups).clone();
        groups_next[0].all[0].delay_ms = Some(999);
        snap.groups = Arc::new(groups_next);
        let k_delay = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        assert_ne!(k_ring_b, k_delay);

        // Exit IP country code update for same IP must invalidate render key
        snap.network_probe.ip_info = Some(cp_types::IpGeoInfo {
            ip: "203.0.113.8".to_string(),
            country_code: Some("US".to_string()),
            ..Default::default()
        });
        let k_ip_us = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        snap.network_probe.ip_info = Some(cp_types::IpGeoInfo {
            ip: "203.0.113.8".to_string(),
            country_code: Some("JP".to_string()),
            ..Default::default()
        });
        let k_ip_jp = WidgetRenderKey::from_state(&snap, false, None, 0.0, None);
        assert_ne!(k_ip_us, k_ip_jp);
    }

    #[test]
    fn win32_desktop_widget_source_has_zero_emoji_and_zero_rtl() {
        let src = include_str!("win32_desktop_widget.rs");
        let needle_rtl = ["right", "to", "left"].join("_");
        assert!(
            !src.contains(&needle_rtl),
            "win32_desktop_widget.rs must not contain reverse horizontal layout"
        );
        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(
                !forbidden,
                "forbidden symbol U+{cp:04X} ('{ch}') in win32_desktop_widget.rs"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn win32_bridge_sync_sig_tracks_steady_state_history_and_controller_lifecycle_is_clean() {
        struct NoopWinCtrl;
        impl WindowController for NoopWinCtrl {
            fn show_and_focus(&self) {}
            fn hide_to_tray(&self, _trim_working_set: bool) {}
            fn toggle_visibility(&self, _trim_working_set: bool) {}
            fn is_visible(&self) -> bool {
                false
            }
            fn request_repaint(&self) {}
            fn request_close(&self) {}
            fn copy_to_clipboard(&self, _text: &str) -> bool {
                false
            }
        }

        let mut snap = sample_snapshot(DesktopWidgetSize::Medium);
        snap.traffic_history.clear();
        for i in 0..60u64 {
            snap.traffic_history.push_back(cp_types::TrafficSample {
                up: 0,
                down: if i == 40 { 256_000 } else { 0 },
            });
        }
        snap.traffic_current = cp_types::TrafficSample { up: 0, down: 0 };
        let sig_a = win32_widget::BridgeSyncSig::from_snapshot(&snap, true, false);
        snap.traffic_history.pop_front();
        snap.traffic_history
            .push_back(cp_types::TrafficSample { up: 0, down: 0 });
        let sig_b = win32_widget::BridgeSyncSig::from_snapshot(&snap, true, false);
        assert_ne!(
            sig_a, sig_b,
            "BridgeSyncSig must detect steady-state rolling history shifts when len == 60"
        );

        let snap_lock = Arc::new(RwLock::new(snap));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let win_ctrl: Arc<dyn WindowController> = Arc::new(NoopWinCtrl);
        let mut ctrl =
            DesktopWidgetController::new(Arc::clone(&snap_lock), cmd_tx, PathBuf::new(), win_ctrl);
        // Lazy hidden sync does not spawn thread; Drop completes immediately without hang
        ctrl.sync(false, false);
        notify_desktop_widget_visibility_changed(false, ThemeMode::Light);
        drop(ctrl);
    }

    #[cfg(windows)]
    #[test]
    fn win32_widget_surface_renders_all_sizes_and_hidpi_scales_with_transparent_corners() {
        for (size, scale) in [
            (DesktopWidgetSize::Small, 1.0_f32),
            (DesktopWidgetSize::Medium, 1.25_f32),
            (DesktopWidgetSize::Large, 2.0_f32),
        ] {
            let snap = sample_snapshot(size);
            let mut surface = unsafe {
                win32_widget::Win32WidgetSurface::create(size, scale)
                    .expect("DIB surface creation must succeed")
            };
            let (lw, lh) = size.dimensions();
            assert_eq!(surface.phys_w, (lw * scale).round() as i32);
            assert_eq!(surface.phys_h, (lh * scale).round() as i32);

            for is_dark in [false, true] {
                unsafe {
                    surface.render_to_canvas(&snap, is_dark, None, 0.0, None);
                }
                // Corner pixel (0, 0) outside 22pt rounded card MUST remain fully transparent (zero black corners!)
                assert_eq!(
                    surface.canvas[0], 0,
                    "top-left corner must be alpha=0 for {size:?} at {scale}x dark={is_dark}"
                );
                // Center pixel must be opaque card/control content
                let center_idx = ((surface.phys_h as usize) / 2) * (surface.phys_w as usize)
                    + (surface.phys_w as usize) / 2;
                assert!(
                    (surface.canvas[center_idx] >> 24) >= 240,
                    "center pixel must be visibly painted for {size:?} at {scale}x dark={is_dark}"
                );
            }
        }
    }
}
