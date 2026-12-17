use crate::i18n::{I18n, TextKey};
use crate::icons::{paint_icon, VectorIcon};
use crate::macaron_art::paint_mascot_badge;
use crate::theme::{tint_fill, MacaronTriad, ThemePalette, FONT_BODY, FONT_CAPTION, FONT_MICRO};
use crate::views::{is_group_visible_for_mode, is_manual_selectable_group};
use cp_types::{
    format_speed, DesktopWidgetSavedState, DesktopWidgetSize, OutboundMode, ProxyGroupView,
    ProxyNodeView, TrafficSample, UiSnapshot, WidgetAction, WindowController,
    DESKTOP_WIDGET_WINDOW_TITLE,
};
use egui::{
    epaint::{Mesh, Vertex, WHITE_UV},
    pos2, vec2, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Order,
    Painter, PointerButton, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, TextStyle,
    TextWrapMode, Ui, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId, WidgetText,
    WindowLevel,
};
use std::f32::consts::{PI, TAU};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DESKTOP_WIDGET_VIEWPORT_KEY: &str = "clash_macaron_desktop_widget";
const WIDGET_STATE_FILE_NAME: &str = "desktop-widget.yaml";
const POSITION_SAVE_DEBOUNCE: Duration = Duration::from_millis(600);
const CARD_CORNER_RADIUS: u8 = 22;
const TRAFFIC_CHART_SLOTS: usize = 24;
const LARGE_VISIBLE_NODES: usize = 4;

/// Actions emitted by the Desktop Widget UI for `ClashPartyNativeApp` to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopWidgetUiAction {
    CoreWidget(WidgetAction),
    SetSize(DesktopWidgetSize),
    CycleSize,
    SetPinToDesktop(bool),
    SetLocked(bool),
    CloseWidget,
}

/// Persistent lifecycle and viewport sync state owned by `ClashPartyNativeApp`.
pub struct DesktopWidgetState {
    initialized_from_disk: bool,
    initial_pos: Option<Pos2>,
    saved_state: DesktopWidgetSavedState,
    last_persisted_pos: Option<(i32, i32)>,
    last_save_at: Instant,
    was_visible: bool,
    last_synced_size: Option<DesktopWidgetSize>,
    last_synced_pin: Option<bool>,
    native_layer_sync_frames: u8,
}

impl Default for DesktopWidgetState {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            initialized_from_disk: false,
            initial_pos: None,
            saved_state: DesktopWidgetSavedState::default(),
            last_persisted_pos: None,
            last_save_at: now.checked_sub(Duration::from_secs(5)).unwrap_or(now),
            was_visible: false,
            last_synced_size: None,
            last_synced_pin: None,
            native_layer_sync_frames: 0,
        }
    }
}

impl DesktopWidgetState {
    /// Returns `true` while the secondary desktop widget viewport is currently open.
    pub fn is_open(&self) -> bool {
        self.was_visible
    }

    /// Immediately closes the secondary desktop widget viewport if currently open and resets sync state.
    pub fn close_viewport(&mut self, ctx: &Context) {
        if self.was_visible {
            ctx.send_viewport_cmd_to(desktop_widget_viewport_id(), ViewportCommand::Close);
            if let Some((px, py)) = self.last_persisted_pos {
                self.initial_pos = Some(pos2(px as f32, py as f32));
            }
            self.was_visible = false;
            self.last_synced_size = None;
            self.last_synced_pin = None;
            self.native_layer_sync_frames = 0;
        }
    }

    fn ensure_loaded_from_disk(&mut self, data_dir: &Path) {
        if self.initialized_from_disk {
            return;
        }
        self.initialized_from_disk = true;
        self.saved_state = load_saved_widget_state(data_dir);
        if let (Some(x), Some(y)) = (self.saved_state.x, self.saved_state.y) {
            if is_valid_saved_position(x, y) {
                self.initial_pos = Some(pos2(x as f32, y as f32));
                self.last_persisted_pos = Some((x, y));
            }
        }
    }

    fn maybe_persist_position(&mut self, data_dir: &Path, x: i32, y: i32) {
        if !is_valid_saved_position(x, y) {
            return;
        }
        if self.last_persisted_pos == Some((x, y)) {
            return;
        }
        if self.last_save_at.elapsed() < POSITION_SAVE_DEBOUNCE {
            return;
        }
        self.saved_state.x = Some(x);
        self.saved_state.y = Some(y);
        if save_widget_state(data_dir, &self.saved_state) {
            self.last_persisted_pos = Some((x, y));
            self.last_save_at = Instant::now();
        }
    }
}

fn is_valid_saved_position(x: i32, y: i32) -> bool {
    (-16_000..=32_000).contains(&x) && (-16_000..=32_000).contains(&y)
}

fn load_saved_widget_state(data_dir: &Path) -> DesktopWidgetSavedState {
    if data_dir.as_os_str().is_empty() {
        return DesktopWidgetSavedState::default();
    }
    let path = data_dir.join(WIDGET_STATE_FILE_NAME);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_yaml_ng::from_str::<DesktopWidgetSavedState>(&raw).ok())
        .unwrap_or_default()
}

fn save_widget_state(data_dir: &Path, state: &DesktopWidgetSavedState) -> bool {
    if data_dir.as_os_str().is_empty() {
        return false;
    }
    let Ok(yaml) = serde_yaml_ng::to_string(state) else {
        return false;
    };
    let path = data_dir.join(WIDGET_STATE_FILE_NAME);
    let tmp = data_dir.join(format!(
        ".{WIDGET_STATE_FILE_NAME}.tmp.{}",
        std::process::id()
    ));
    if std::fs::write(&tmp, yaml.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, &path).is_ok() {
            return true;
        }
        let ok = std::fs::write(&path, yaml.as_bytes()).is_ok();
        let _ = std::fs::remove_file(&tmp);
        return ok;
    }
    false
}

fn desktop_widget_viewport_id() -> ViewportId {
    ViewportId::from_hash_of(DESKTOP_WIDGET_VIEWPORT_KEY)
}

fn resolve_window_level(pin_to_desktop: bool) -> WindowLevel {
    if pin_to_desktop {
        // On macOS, native `sync_desktop_widget_layer(true)` pins the NSWindow to desktop level,
        // so use Normal here to avoid fighting AppKit. On Windows/Linux, AlwaysOnBottom nestles
        // the widget behind normal windows close to the desktop wallpaper.
        if cfg!(target_os = "macos") {
            WindowLevel::Normal
        } else {
            WindowLevel::AlwaysOnBottom
        }
    } else {
        WindowLevel::AlwaysOnTop
    }
}

/// Manages and renders the standalone Clash Macaron Desktop Widget secondary viewport.
pub fn show_desktop_widget(
    ctx: &Context,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    data_dir: &Path,
    state: &mut DesktopWidgetState,
    win_ctrl: &Arc<dyn WindowController>,
) -> Vec<DesktopWidgetUiAction> {
    let vp_id = desktop_widget_viewport_id();

    if !snap.app_config.show_desktop_widget {
        state.close_viewport(ctx);
        return Vec::new();
    }

    state.ensure_loaded_from_disk(data_dir);

    let size = snap.app_config.desktop_widget_size;
    let (w, h) = size.dimensions();
    let pin_to_desktop = snap.app_config.desktop_widget_pin_desktop;
    let window_level = resolve_window_level(pin_to_desktop);

    let just_opened = !state.was_visible;
    let size_changed = state.last_synced_size != Some(size);
    let pin_changed = state.last_synced_pin != Some(pin_to_desktop);

    if just_opened || pin_changed {
        state.native_layer_sync_frames = 6;
    }

    let mut builder = ViewportBuilder::default()
        .with_title(DESKTOP_WIDGET_WINDOW_TITLE)
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_taskbar(false)
        .with_inner_size(vec2(w, h))
        .with_min_inner_size(vec2(w, h))
        .with_max_inner_size(vec2(w, h))
        .with_window_level(window_level);
    if let Some(pos) = state.initial_pos {
        builder = builder.with_position(pos);
    }

    let mut actions = Vec::new();

    ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, class| {
        if class == ViewportClass::Embedded {
            egui::Area::new(Id::new("cp_embedded_desktop_widget"))
                .order(Order::Foreground)
                .anchor(Align2::RIGHT_TOP, vec2(-20.0, 64.0))
                .show(vp_ctx, |ui| {
                    render_desktop_widget_contents_inner(
                        ui,
                        snap,
                        palette,
                        i18n,
                        &mut actions,
                        false,
                    );
                });
        } else {
            if vp_ctx.input(|i| i.viewport().close_requested()) {
                actions.push(DesktopWidgetUiAction::CloseWidget);
                return;
            }

            if !just_opened && size_changed {
                let target = vec2(w, h);
                vp_ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(target));
                vp_ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(target));
                vp_ctx.send_viewport_cmd(ViewportCommand::InnerSize(target));
            }
            if !just_opened && pin_changed {
                vp_ctx.send_viewport_cmd(ViewportCommand::WindowLevel(window_level));
            }

            if let Some(outer_rect) = vp_ctx.input(|i| i.viewport().outer_rect) {
                let cur_x = outer_rect.min.x.round() as i32;
                let cur_y = outer_rect.min.y.round() as i32;
                state.maybe_persist_position(data_dir, cur_x, cur_y);
            }

            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(Color32::TRANSPARENT))
                .show(vp_ctx, |ui| {
                    render_desktop_widget_contents_inner(
                        ui,
                        snap,
                        palette,
                        i18n,
                        &mut actions,
                        true,
                    );
                });
        }
    });

    state.was_visible = true;
    state.last_synced_size = Some(size);
    state.last_synced_pin = Some(pin_to_desktop);

    if state.native_layer_sync_frames > 0 {
        win_ctrl.sync_desktop_widget_layer(pin_to_desktop);
        state.native_layer_sync_frames -= 1;
        if state.native_layer_sync_frames > 0 {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }

    actions
}

/// Pure widget card renderer usable directly inside headless `egui` unit tests without spawning
/// a native secondary OS viewport.
pub fn render_desktop_widget_contents(
    ui: &mut Ui,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    render_desktop_widget_contents_inner(ui, snap, palette, i18n, actions, false);
}

#[derive(Debug, Clone)]
struct ActiveNodeSummary {
    group_name: Option<String>,
    display_name: String,
    alive: bool,
    delay_ms: Option<u32>,
    testing: bool,
}

#[derive(Debug, Clone, Copy)]
struct WidgetSurfaceTokens {
    card_bg: Color32,
    card_border: Color32,
    inner_sheen: Color32,
    glow_top: Color32,
    glow_bottom: Color32,
    matcha_solid: Color32,
    lavender_solid: Color32,
    power_icon_on: Color32,
    recessed_bg: Color32,
    recessed_border: Color32,
}

impl WidgetSurfaceTokens {
    fn from_palette(palette: &ThemePalette) -> Self {
        if palette.is_dark {
            Self {
                card_bg: Color32::from_rgba_unmultiplied(0x26, 0x21, 0x31, 248),
                card_border: Color32::from_rgb(0x52, 0x48, 0x66),
                inner_sheen: Color32::from_rgba_unmultiplied(0xE8, 0xDF, 0xF5, 14),
                glow_top: palette.lavender.ink,
                glow_bottom: palette.mint.ink,
                matcha_solid: Color32::from_rgb(0x5A, 0xAD, 0x8C),
                lavender_solid: Color32::from_rgb(0x9E, 0x8D, 0xD4),
                power_icon_on: Color32::from_rgb(0x1D, 0x19, 0x24),
                recessed_bg: Color32::from_rgb(0x32, 0x2C, 0x3F),
                recessed_border: Color32::from_rgb(0x4E, 0x45, 0x62),
            }
        } else {
            Self {
                card_bg: Color32::from_rgba_unmultiplied(0xFF, 0xFD, 0xF9, 250),
                card_border: Color32::from_rgb(0xDF, 0xCE, 0xBA),
                inner_sheen: Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 96),
                glow_top: Color32::from_rgb(0xE8, 0x92, 0x7C),
                glow_bottom: Color32::from_rgb(0x8E, 0x7C, 0xC3),
                matcha_solid: Color32::from_rgb(0x4A, 0x9E, 0x7D),
                lavender_solid: Color32::from_rgb(0x8E, 0x7C, 0xC3),
                power_icon_on: Color32::from_rgb(0xFF, 0xFD, 0xF9),
                recessed_bg: Color32::from_rgb(0xF0, 0xE8, 0xDD),
                recessed_border: Color32::from_rgb(0xD8, 0xC9, 0xB8),
            }
        }
    }
}

fn render_desktop_widget_contents_inner(
    ui: &mut Ui,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
    is_standalone_viewport: bool,
) {
    let size = snap.app_config.desktop_widget_size;
    let (w, h) = size.dimensions();
    let (card_rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());

    // Register background drag + right-click context menu BEFORE child controls so interactive
    // controls layered on top naturally win pointer hits while blank card space drags smoothly.
    let bg_resp = ui.interact(
        card_rect,
        Id::new(("cp_desktop_widget_bg", size.as_str())),
        Sense::click_and_drag(),
    );
    if is_standalone_viewport
        && !snap.app_config.desktop_widget_locked
        && bg_resp.drag_started_by(PointerButton::Primary)
    {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }

    bg_resp.context_menu(|menu_ui| {
        render_widget_context_menu(menu_ui, snap, i18n, actions);
    });

    if !ui.is_rect_visible(card_rect) {
        return;
    }

    let tokens = WidgetSurfaceTokens::from_palette(palette);
    paint_macaron_card_shell(ui, card_rect, palette, &tokens);

    match size {
        DesktopWidgetSize::Small => {
            render_small_layout(ui, card_rect, snap, palette, &tokens, i18n, actions);
        }
        DesktopWidgetSize::Medium => {
            render_medium_layout(ui, card_rect, snap, palette, &tokens, i18n, actions);
        }
        DesktopWidgetSize::Large => {
            render_large_layout(ui, card_rect, snap, palette, &tokens, i18n, actions);
        }
    }
}

fn paint_macaron_card_shell(
    ui: &Ui,
    card_rect: Rect,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
) {
    let painter = ui.painter_at(card_rect);
    let outer = card_rect.shrink(0.5);
    let radius = CornerRadius::same(CARD_CORNER_RADIUS);

    // Base frosted patisserie card fill
    painter.rect_filled(outer, radius, tokens.card_bg);

    // Soft pastel radial ambient glows strictly clipped inside card bounds
    let inner_clip = outer.shrink(1.0);
    let glow_painter = painter.with_clip_rect(ui.clip_rect().intersect(inner_clip));
    let glow_r = (card_rect.width().max(card_rect.height()) * 0.52).clamp(72.0, 180.0);
    paint_soft_radial_glow(
        &glow_painter,
        pos2(
            outer.left() + outer.width() * 0.14,
            outer.top() + outer.height() * 0.14,
        ),
        glow_r,
        tokens.glow_top,
        if palette.is_dark { 0.085 } else { 0.075 },
    );
    paint_soft_radial_glow(
        &glow_painter,
        pos2(
            outer.right() - outer.width() * 0.14,
            outer.bottom() - outer.height() * 0.14,
        ),
        glow_r * 0.92,
        tokens.glow_bottom,
        if palette.is_dark { 0.08 } else { 0.07 },
    );

    // Delicate inner frosted highlight rim + crisp 1px outer caramel/lavender hairline border
    painter.rect_stroke(
        outer.shrink(1.0),
        CornerRadius::same(CARD_CORNER_RADIUS.saturating_sub(1)),
        Stroke::new(1.0_f32, tokens.inner_sheen),
        StrokeKind::Inside,
    );
    painter.rect_stroke(
        outer,
        radius,
        Stroke::new(1.0_f32, tokens.card_border),
        StrokeKind::Inside,
    );
}

fn paint_soft_radial_glow(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    base_color: Color32,
    peak_alpha: f32,
) {
    if radius <= 2.0 || peak_alpha <= 0.001 {
        return;
    }
    const STEPS: u32 = 24;
    let center_col = tint_fill(base_color, peak_alpha);
    let mid_col = tint_fill(base_color, peak_alpha * 0.35);
    let edge_col = Color32::TRANSPARENT;

    let mut mesh = Mesh::default();
    mesh.vertices.reserve(1 + (STEPS as usize) * 2);
    mesh.indices.reserve((STEPS as usize) * 9);
    mesh.vertices.push(Vertex {
        pos: center,
        uv: WHITE_UV,
        color: center_col,
    });

    let mid_r = radius * 0.5;
    for i in 0..STEPS {
        let a = (i as f32 / STEPS as f32) * TAU;
        mesh.vertices.push(Vertex {
            pos: pos2(center.x + mid_r * a.cos(), center.y + mid_r * a.sin()),
            uv: WHITE_UV,
            color: mid_col,
        });
    }
    for i in 0..STEPS {
        let a = (i as f32 / STEPS as f32) * TAU;
        mesh.vertices.push(Vertex {
            pos: pos2(center.x + radius * a.cos(), center.y + radius * a.sin()),
            uv: WHITE_UV,
            color: edge_col,
        });
    }
    for i in 0..STEPS {
        let next = (i + 1) % STEPS;
        let m0 = 1 + i;
        let m1 = 1 + next;
        let o0 = 1 + STEPS + i;
        let o1 = 1 + STEPS + next;
        mesh.indices.extend_from_slice(&[0, m0, m1]);
        mesh.indices.extend_from_slice(&[m0, o0, o1]);
        mesh.indices.extend_from_slice(&[m0, o1, m1]);
    }
    painter.add(Shape::mesh(mesh));
}

fn resolve_primary_group(snap: &UiSnapshot) -> Option<&ProxyGroupView> {
    let mode = snap.mihomo_config.mode;
    if mode == OutboundMode::Direct {
        return None;
    }
    if mode == OutboundMode::Global {
        if let Some(g) = snap
            .groups
            .iter()
            .find(|g| g.name.eq_ignore_ascii_case("GLOBAL"))
        {
            return Some(g);
        }
    }
    snap.groups
        .iter()
        .find(|g| is_group_visible_for_mode(g, mode) && is_manual_selectable_group(&g.group_type))
        .or_else(|| {
            snap.groups
                .iter()
                .find(|g| is_group_visible_for_mode(g, mode))
        })
}

fn resolve_leaf_node_delay(
    snap: &UiSnapshot,
    start_group: &ProxyGroupView,
    node_name: &str,
) -> (bool, Option<u32>) {
    let mut current_group = start_group;
    let mut target_name = node_name;

    for _ in 0..3 {
        if let Some(node) = current_group.all.iter().find(|n| n.name == target_name) {
            if node.delay_ms.is_some() || !node.alive {
                return (node.alive, node.delay_ms);
            }
            if let Some(sub) = snap.groups.iter().find(|g| g.name == node.name) {
                if !sub.now.trim().is_empty() && sub.now != target_name {
                    current_group = sub;
                    target_name = sub.now.as_str();
                    continue;
                }
            }
            return (node.alive, node.delay_ms);
        }
        break;
    }
    (true, None)
}

fn resolve_active_node_summary(snap: &UiSnapshot, i18n: I18n) -> ActiveNodeSummary {
    if snap.mihomo_config.mode == OutboundMode::Direct {
        return ActiveNodeSummary {
            group_name: None,
            display_name: if i18n.is_zh() {
                "直连出站".to_string()
            } else {
                "DIRECT".to_string()
            },
            alive: true,
            delay_ms: None,
            testing: false,
        };
    }

    if let Some(group) = resolve_primary_group(snap) {
        let now_trimmed = group.now.trim();
        let display_name = if now_trimmed.is_empty() {
            group.name.clone()
        } else {
            now_trimmed.to_string()
        };
        let (alive, delay_ms) = if now_trimmed.is_empty() {
            (true, None)
        } else {
            resolve_leaf_node_delay(snap, group, now_trimmed)
        };
        ActiveNodeSummary {
            group_name: Some(group.name.clone()),
            display_name,
            alive,
            delay_ms,
            testing: group.testing,
        }
    } else {
        ActiveNodeSummary {
            group_name: None,
            display_name: "--".to_string(),
            alive: true,
            delay_ms: None,
            testing: false,
        }
    }
}

fn is_proxy_protected(snap: &UiSnapshot) -> bool {
    snap.core_running && (snap.app_config.sys_proxy.enable || snap.mihomo_config.tun.enable)
}

fn resolve_small_status_badge(
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
) -> (&'static str, MacaronTriad, Color32) {
    let zh = i18n.is_zh();
    if !snap.core_running {
        (
            if zh { "内核停止" } else { "Stopped" },
            palette.sakura,
            palette.sakura.ink,
        )
    } else if snap.mihomo_config.tun.enable && snap.app_config.sys_proxy.enable {
        (
            if zh { "双开" } else { "DUAL" },
            palette.lavender,
            palette.lavender.ink,
        )
    } else if snap.mihomo_config.tun.enable {
        ("TUN", palette.mint, palette.mint.ink)
    } else if snap.app_config.sys_proxy.enable {
        (
            if zh { "代理" } else { "Proxy" },
            palette.lavender,
            palette.lavender.ink,
        )
    } else {
        (
            if zh { "未开启" } else { "Idle" },
            MacaronTriad {
                ink: palette.text_muted,
                border: palette.border_subtle,
                wash: palette.bg_panel,
            },
            palette.text_muted,
        )
    }
}

fn cycle_outbound_mode(mode: OutboundMode) -> OutboundMode {
    match mode {
        OutboundMode::Rule => OutboundMode::Global,
        OutboundMode::Global => OutboundMode::Direct,
        OutboundMode::Direct => OutboundMode::Rule,
    }
}

fn mode_triad(mode: OutboundMode, palette: &ThemePalette) -> MacaronTriad {
    match mode {
        OutboundMode::Rule => palette.sky,
        OutboundMode::Global => palette.lavender,
        OutboundMode::Direct => palette.peach,
    }
}

fn format_delay_label(alive: bool, delay_ms: Option<u32>, testing: bool, i18n: I18n) -> String {
    if testing {
        return "...".to_string();
    }
    match (alive, delay_ms) {
        (false, _) => i18n.tr(TextKey::TimeoutOrOffline).to_string(),
        (true, Some(ms)) if ms > 0 => format!("{ms} ms"),
        _ => "--".to_string(),
    }
}

// ============================================================================
// Small (170x170): Shadowrocket One-Tap Macaron Power Card
// ============================================================================

fn render_small_layout(
    ui: &mut Ui,
    card_rect: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    let painter = ui.painter_at(card_rect);
    let inner = card_rect.shrink2(vec2(12.0, 12.0));
    let locked = snap.app_config.desktop_widget_locked;

    // 1. Top bar (y: +0..+20): Mini mascot + proxy status pill + optional lock + size cycle pip
    let top_cy = inner.top() + 10.0;
    paint_mascot_badge(
        &painter,
        pos2(inner.left() + 9.5, top_cy),
        9.5,
        0.0,
        palette,
    );

    let size_btn_rect = Rect::from_min_size(
        pos2(inner.right() - 22.0, inner.top() + 1.0),
        vec2(22.0, 18.0),
    );
    if render_size_dots_button(ui, size_btn_rect, palette, i18n) {
        actions.push(DesktopWidgetUiAction::CycleSize);
    }

    let mut status_right_limit = size_btn_rect.left() - 4.0;
    if locked {
        let lock_rect = Rect::from_min_size(
            pos2(size_btn_rect.left() - 16.0, inner.top() + 2.0),
            vec2(14.0, 16.0),
        );
        paint_lock_icon(&painter, lock_rect.shrink(2.0), true, palette.text_muted);
        status_right_limit = lock_rect.left() - 3.0;
    }

    let (status_text, status_triad, dot_col) = resolve_small_status_badge(snap, palette, i18n);
    let status_left = inner.left() + 23.0;
    let max_pill_w = (status_right_limit - status_left).max(34.0);
    paint_status_dot_pill(
        ui,
        &painter,
        pos2(status_left, inner.top() + 1.0),
        max_pill_w,
        18.0,
        status_text,
        dot_col,
        status_triad,
    );

    // 2. Center Focus: Tactile Shadowrocket-style Macaron Power Circle (56x56)
    let power_center = pos2(card_rect.center().x, inner.top() + 60.0);
    if render_tactile_power_button(ui, power_center, 27.0, snap, palette, tokens, i18n) {
        actions.push(DesktopWidgetUiAction::CoreWidget(
            WidgetAction::TogglePrimaryProxy,
        ));
    }

    // 3. Bottom Info Row A (y: +100..+119): Outbound mode micro-pill + active node name
    let row_a_top = inner.bottom() - 45.0;
    let mode = snap.mihomo_config.mode;
    let mode_lbl = i18n.mode_label(mode);
    let mode_w = measure_micro_pill_width(ui, mode_lbl).clamp(32.0, 48.0);
    let mode_rect = Rect::from_min_size(pos2(inner.left(), row_a_top), vec2(mode_w, 18.0));
    if render_clickable_mode_pill(ui, mode_rect, mode_lbl, mode_triad(mode, palette), i18n) {
        actions.push(DesktopWidgetUiAction::CoreWidget(WidgetAction::SetMode {
            mode: cycle_outbound_mode(mode),
        }));
    }

    let active_node = resolve_active_node_summary(snap, i18n);
    let node_rect = Rect::from_min_max(
        pos2(mode_rect.right() + 5.0, row_a_top),
        pos2(inner.right(), row_a_top + 18.0),
    );
    paint_truncated_label(
        ui,
        node_rect,
        &active_node.display_name,
        FONT_CAPTION,
        true,
        palette.text_primary,
    );

    // 4. Bottom Info Row B (y: +124..+145): Frosted speed strip (Down Matcha | Up Lavender)
    let speed_rect = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 21.0), inner.max);
    painter.rect(
        speed_rect,
        CornerRadius::same(10),
        palette.bg_panel,
        Stroke::new(1.0_f32, palette.border_subtle),
        StrokeKind::Inside,
    );
    let mid_x = speed_rect.center().x;
    let down_zone = Rect::from_min_max(
        pos2(speed_rect.left() + 6.0, speed_rect.top()),
        pos2(mid_x - 2.0, speed_rect.bottom()),
    );
    let up_zone = Rect::from_min_max(
        pos2(mid_x + 2.0, speed_rect.top()),
        pos2(speed_rect.right() - 6.0, speed_rect.bottom()),
    );
    paint_compact_speed_cell(
        ui,
        down_zone,
        true,
        &format_speed(snap.traffic_current.down),
        palette.mint.ink,
        9.6,
    );
    paint_compact_speed_cell(
        ui,
        up_zone,
        false,
        &format_speed(snap.traffic_current.up),
        palette.lavender.ink,
        9.6,
    );
}

// ============================================================================
// Medium (364x170): Shadowrocket Classic Dual-Column Macaron Dashboard
// ============================================================================

fn render_medium_layout(
    ui: &mut Ui,
    card_rect: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    let inner = card_rect.shrink2(vec2(14.0, 12.0));
    render_dual_console_block(ui, inner, snap, palette, tokens, i18n, true, actions);
}

#[allow(clippy::too_many_arguments)]
fn render_dual_console_block(
    ui: &mut Ui,
    area: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    i18n: I18n,
    show_utility_footer: bool,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    let painter = ui.painter_at(area);
    let left_w = 172.0_f32;
    let div_x = area.left() + left_w + 8.0;
    let right_left = div_x + 8.0;
    let right_w = (area.right() - right_left).max(120.0);

    let left_col = Rect::from_min_size(area.min, vec2(left_w, area.height()));
    let right_col = Rect::from_min_size(pos2(right_left, area.top()), vec2(right_w, area.height()));

    // Soft 1px vertical separator
    painter.line_segment(
        [
            pos2(div_x, area.top() + 4.0),
            pos2(div_x, area.bottom() - 4.0),
        ],
        Stroke::new(1.0_f32, palette.border_subtle),
    );

    // ---- LEFT COLUMN ----
    // Row 1: Mini mascot + Brand title + Live protection status capsule
    let hdr_cy = left_col.top() + 10.0;
    paint_mascot_badge(
        &painter,
        pos2(left_col.left() + 8.5, hdr_cy),
        8.5,
        0.0,
        palette,
    );
    painter.text(
        pos2(left_col.left() + 21.0, hdr_cy),
        Align2::LEFT_CENTER,
        "Macaron",
        FontId::proportional(FONT_CAPTION),
        palette.text_primary,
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
            MacaronTriad {
                ink: palette.text_muted,
                border: palette.border_subtle,
                wash: palette.bg_panel,
            },
            palette.text_muted,
        )
    };
    let prot_pill_w = measure_dot_pill_width(ui, prot_txt).min(78.0);
    paint_status_dot_pill(
        ui,
        &painter,
        pos2(left_col.right() - prot_pill_w, left_col.top() + 1.0),
        prot_pill_w,
        18.0,
        prot_txt,
        prot_dot,
        prot_triad,
    );

    // Row 2: 3-segment Macaron mode selector (Rule / Global / Direct)
    let seg_rect = Rect::from_min_size(
        pos2(left_col.left(), left_col.top() + 28.0),
        vec2(left_col.width(), 26.0),
    );
    if let Some(next_mode) =
        render_mode_segmented_pill(ui, seg_rect, snap.mihomo_config.mode, palette, i18n)
    {
        actions.push(DesktopWidgetUiAction::CoreWidget(WidgetAction::SetMode {
            mode: next_mode,
        }));
    }

    // Row 3: Power circle (left) + Active node & clickable latency pill (right)
    let row3_top = seg_rect.bottom() + 12.0;
    let row3_cy = (row3_top + left_col.bottom()) * 0.5;
    let power_center = pos2(left_col.left() + 26.0, row3_cy);
    if render_tactile_power_button(ui, power_center, 24.0, snap, palette, tokens, i18n) {
        actions.push(DesktopWidgetUiAction::CoreWidget(
            WidgetAction::TogglePrimaryProxy,
        ));
    }

    let info_left = left_col.left() + 58.0;
    let info_w = (left_col.right() - info_left).max(48.0);
    let active_node = resolve_active_node_summary(snap, i18n);

    let group_caption = active_node
        .group_name
        .as_deref()
        .unwrap_or_else(|| i18n.mode_label(snap.mihomo_config.mode));
    let grp_rect = Rect::from_min_size(pos2(info_left, row3_top + 2.0), vec2(info_w, 15.0));
    paint_truncated_label(
        ui,
        grp_rect,
        group_caption,
        FONT_MICRO - 0.5,
        false,
        palette.text_muted,
    );

    let node_rect = Rect::from_min_size(pos2(info_left, row3_top + 18.0), vec2(info_w, 19.0));
    paint_truncated_label(
        ui,
        node_rect,
        &active_node.display_name,
        FONT_BODY,
        true,
        palette.text_primary,
    );

    let delay_text = format_delay_label(
        active_node.alive,
        active_node.delay_ms,
        active_node.testing,
        i18n,
    );
    let (delay_fg, delay_bg) = palette.delay_badge_colors(active_node.alive, active_node.delay_ms);
    let delay_w = (measure_mono_width(ui, &delay_text, FONT_MICRO) + 24.0).clamp(54.0, info_w);
    let delay_rect = Rect::from_min_size(pos2(info_left, row3_top + 43.0), vec2(delay_w, 20.0));
    let delay_clickable = active_node.group_name.is_some() && !active_node.testing;
    if render_delay_capsule_button(
        ui,
        delay_rect,
        &delay_text,
        delay_fg,
        delay_bg,
        delay_clickable,
        palette,
        i18n,
    ) {
        if let Some(group) = active_node.group_name {
            actions.push(DesktopWidgetUiAction::CoreWidget(
                WidgetAction::TestGroupDelay { group },
            ));
        }
    }

    // ---- RIGHT COLUMN ----
    // Row 1: Two quick-toggle Macaron chips (SysProxy | TUN)
    let chip_gap = 6.0;
    let chip_w = ((right_col.width() - chip_gap) * 0.5).floor();
    let sys_rect = Rect::from_min_size(right_col.min, vec2(chip_w, 24.0));
    let tun_rect = Rect::from_min_size(
        pos2(sys_rect.right() + chip_gap, right_col.top()),
        vec2(chip_w, 24.0),
    );

    let sys_lbl = if i18n.is_zh() {
        "系统代理"
    } else {
        "Proxy"
    };
    if render_quick_toggle_chip(
        ui,
        "cp_widget_chip_sys",
        sys_rect,
        sys_lbl,
        snap.app_config.sys_proxy.enable,
        palette.lavender,
        palette,
    ) {
        actions.push(DesktopWidgetUiAction::CoreWidget(
            WidgetAction::ToggleSysProxy,
        ));
    }
    if render_quick_toggle_chip(
        ui,
        "cp_widget_chip_tun",
        tun_rect,
        "TUN",
        snap.mihomo_config.tun.enable,
        palette.mint,
        palette,
    ) {
        actions.push(DesktopWidgetUiAction::CoreWidget(WidgetAction::ToggleTun));
    }

    // Row 2: Live dual-curve Macaron traffic area chart (last 24 samples)
    let chart_h = if show_utility_footer { 46.0 } else { 62.0 };
    let chart_rect = Rect::from_min_size(
        pos2(right_col.left(), sys_rect.bottom() + 8.0),
        vec2(right_col.width(), chart_h),
    );
    paint_macaron_traffic_sparkline(ui, chart_rect, snap, palette);

    // Row 3: Aligned Download (Matcha) & Upload (Lavender) speed readouts
    let speeds_top = chart_rect.bottom() + 7.0;
    let down_rect = Rect::from_min_size(
        pos2(right_col.left(), speeds_top),
        vec2(right_col.width(), 15.0),
    );
    let up_rect = Rect::from_min_size(
        pos2(right_col.left(), speeds_top + 16.0),
        vec2(right_col.width(), 15.0),
    );
    paint_labeled_speed_row(
        ui,
        down_rect,
        true,
        &format_speed(snap.traffic_current.down),
        palette.mint.ink,
        palette.text_primary,
    );
    paint_labeled_speed_row(
        ui,
        up_rect,
        false,
        &format_speed(snap.traffic_current.up),
        palette.lavender.ink,
        palette.text_secondary,
    );

    // Row 4 (Medium only): Compact utility bar (connections + lock + size cycle + open app)
    if show_utility_footer {
        let foot_h = 20.0;
        let foot_top = right_col.bottom() - foot_h;
        let open_rect =
            Rect::from_min_size(pos2(right_col.right() - 22.0, foot_top), vec2(22.0, foot_h));
        let size_rect =
            Rect::from_min_size(pos2(open_rect.left() - 28.0, foot_top), vec2(24.0, foot_h));
        let lock_rect =
            Rect::from_min_size(pos2(size_rect.left() - 24.0, foot_top), vec2(20.0, foot_h));

        let conn_rect = Rect::from_min_max(
            pos2(right_col.left(), foot_top),
            pos2(
                (lock_rect.left() - 4.0).max(right_col.left() + 20.0),
                right_col.bottom(),
            ),
        );
        let conn_txt = format!(
            "{} {}",
            snap.connections.connections.len(),
            i18n.tr(TextKey::DesktopWidgetConnections)
        );
        paint_truncated_label(
            ui,
            conn_rect,
            &conn_txt,
            FONT_MICRO - 0.5,
            false,
            palette.text_muted,
        );

        let locked = snap.app_config.desktop_widget_locked;
        if render_lock_toggle_button(ui, lock_rect, locked, palette, i18n) {
            actions.push(DesktopWidgetUiAction::SetLocked(!locked));
        }
        if render_size_tag_button(ui, size_rect, "M", palette, i18n) {
            actions.push(DesktopWidgetUiAction::CycleSize);
        }
        if render_icon_micro_button(
            ui,
            "cp_widget_med_open",
            open_rect,
            VectorIcon::ExternalLink,
            palette,
            i18n.tr(TextKey::DesktopWidgetOpenMain),
        ) {
            actions.push(DesktopWidgetUiAction::CoreWidget(
                WidgetAction::OpenMainWindow,
            ));
        }
    }
}

// ============================================================================
// Large (364x364): Shadowrocket Full Control + Policy Group Quick Node Switcher
// ============================================================================

fn render_large_layout(
    ui: &mut Ui,
    card_rect: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    let painter = ui.painter_at(card_rect);
    let inner = card_rect.shrink2(vec2(14.0, 12.0));

    // 1. Upper dual-column console (height 144px)
    let upper_rect = Rect::from_min_size(inner.min, vec2(inner.width(), 144.0));
    render_dual_console_block(ui, upper_rect, snap, palette, tokens, i18n, false, actions);

    // Soft horizontal divider 1
    let div1_y = upper_rect.bottom() + 7.0;
    painter.line_segment(
        [
            pos2(inner.left() + 2.0, div1_y),
            pos2(inner.right() - 2.0, div1_y),
        ],
        Stroke::new(1.0_f32, palette.border_subtle),
    );

    // 2. Middle section: Primary Policy Group Quick Node Switcher (y: div1_y + 7 .. bottom - 38)
    let footer_h = 24.0;
    let div2_y = inner.bottom() - footer_h - 8.0;
    let mid_rect = Rect::from_min_max(
        pos2(inner.left(), div1_y + 7.0),
        pos2(inner.right(), div2_y - 6.0),
    );
    render_large_node_switcher(ui, mid_rect, snap, palette, i18n, actions);

    // Soft horizontal divider 2
    painter.line_segment(
        [
            pos2(inner.left() + 2.0, div2_y),
            pos2(inner.right() - 2.0, div2_y),
        ],
        Stroke::new(1.0_f32, palette.border_subtle),
    );

    // 3. Bottom Footer Bar (y: bottom - 24 .. bottom): Exit IP / Connections + Lock + Size + Open Main
    let foot_rect = Rect::from_min_max(pos2(inner.left(), inner.bottom() - footer_h), inner.max);
    render_large_footer_bar(ui, foot_rect, snap, palette, i18n, actions);
}

fn select_visible_nodes(
    group: &ProxyGroupView,
    hide_unavailable: bool,
    max_items: usize,
) -> Vec<&ProxyNodeView> {
    let filtered: Vec<&ProxyNodeView> = group
        .all
        .iter()
        .filter(|n| !hide_unavailable || n.alive || n.name == group.now)
        .collect();

    if filtered.len() <= max_items {
        return filtered;
    }

    let active_pos = filtered.iter().position(|n| n.name == group.now);
    let mut out = Vec::with_capacity(max_items);
    if let Some(idx) = active_pos {
        if idx >= max_items {
            out.push(filtered[idx]);
            for (i, node) in filtered.iter().enumerate() {
                if i != idx && out.len() < max_items {
                    out.push(*node);
                }
            }
            return out;
        }
    }
    filtered.into_iter().take(max_items).collect()
}

fn render_large_node_switcher(
    ui: &mut Ui,
    area: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    let painter = ui.painter_at(area);
    let primary_group = resolve_primary_group(snap);

    // Header row (height 22px)
    let hdr_rect = Rect::from_min_size(area.min, vec2(area.width(), 22.0));
    let hdr_cy = hdr_rect.center().y;
    paint_icon(
        &painter,
        Rect::from_center_size(pos2(hdr_rect.left() + 7.0, hdr_cy), vec2(12.0, 12.0)),
        VectorIcon::Layers,
        palette.accent_primary,
    );

    let test_btn_w = if i18n.is_zh() { 54.0 } else { 56.0 };
    let test_btn_rect = Rect::from_min_size(
        pos2(hdr_rect.right() - test_btn_w, hdr_rect.top() + 1.0),
        vec2(test_btn_w, 20.0),
    );

    let title_text = match primary_group {
        Some(g) => g.name.as_str(),
        None => i18n.mode_label(snap.mihomo_config.mode),
    };
    let count_text = primary_group.map(|g| g.all.len().to_string());
    let count_w = count_text
        .as_deref()
        .map(|c| (measure_mono_width(ui, c, FONT_MICRO - 0.5) + 12.0).max(20.0))
        .unwrap_or(0.0);

    let title_left = hdr_rect.left() + 18.0;
    let title_max_w = (test_btn_rect.left() - title_left - count_w - 10.0).max(40.0);
    let title_galley = WidgetText::from(
        RichText::new(title_text)
            .size(FONT_CAPTION)
            .strong()
            .color(palette.text_primary),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        title_max_w,
        TextStyle::Body,
    );
    let title_used_w = title_galley.size().x;
    painter.galley(
        pos2(title_left, hdr_cy - title_galley.size().y * 0.5),
        title_galley,
        palette.text_primary,
    );

    if let Some(cnt) = count_text {
        let badge_rect = Rect::from_min_size(
            pos2(title_left + title_used_w + 6.0, hdr_cy - 8.5),
            vec2(count_w, 17.0),
        );
        painter.rect(
            badge_rect,
            CornerRadius::same(8),
            palette.bg_panel,
            Stroke::new(1.0_f32, palette.border_subtle),
            StrokeKind::Inside,
        );
        painter.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            cnt,
            FontId::monospace(FONT_MICRO - 0.5),
            palette.text_muted,
        );
    }

    if let Some(group) = primary_group {
        let test_lbl = if group.testing {
            "..."
        } else if i18n.is_zh() {
            "测速"
        } else {
            "Test"
        };
        if render_compact_action_pill(
            ui,
            "cp_widget_large_test_btn",
            test_btn_rect,
            Some(VectorIcon::Zap),
            test_lbl,
            !group.testing,
            palette.lavender,
            palette,
        ) {
            actions.push(DesktopWidgetUiAction::CoreWidget(
                WidgetAction::TestGroupDelay {
                    group: group.name.clone(),
                },
            ));
        }
    }

    // Node List area
    let list_top = hdr_rect.bottom() + 6.0;
    let list_rect = Rect::from_min_max(pos2(area.left(), list_top), area.max);

    if snap.mihomo_config.mode == OutboundMode::Direct {
        paint_empty_node_placeholder(
            &painter,
            list_rect,
            VectorIcon::ArrowRight,
            i18n.tr(TextKey::DesktopWidgetDirectNotice),
            palette,
        );
        return;
    }

    let Some(group) = primary_group else {
        paint_empty_node_placeholder(
            &painter,
            list_rect,
            VectorIcon::Globe,
            i18n.tr(TextKey::DesktopWidgetNoNodes),
            palette,
        );
        return;
    };

    let visible_nodes = select_visible_nodes(
        group,
        snap.app_config.hide_unavailable_proxies,
        LARGE_VISIBLE_NODES,
    );
    if visible_nodes.is_empty() {
        paint_empty_node_placeholder(
            &painter,
            list_rect,
            VectorIcon::Globe,
            i18n.tr(TextKey::DesktopWidgetNoNodes),
            palette,
        );
        return;
    }

    let selectable = is_manual_selectable_group(&group.group_type);
    let row_gap = 3.0_f32;
    let row_h = ((list_rect.height() - row_gap * ((LARGE_VISIBLE_NODES - 1) as f32))
        / (LARGE_VISIBLE_NODES as f32))
        .floor()
        .clamp(24.0, 29.0);

    for (idx, node) in visible_nodes.iter().enumerate() {
        let y = list_rect.top() + (idx as f32) * (row_h + row_gap);
        let row_rect =
            Rect::from_min_size(pos2(list_rect.left(), y), vec2(list_rect.width(), row_h));
        let is_active = node.name == group.now;

        let sense = if selectable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let mut resp = ui.interact(
            row_rect,
            Id::new(("cp_widget_large_node_row", idx, &group.name, &node.name)),
            sense,
        );
        if selectable {
            resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        }

        let (fill, stroke) = if is_active {
            (
                palette.lavender.wash,
                Stroke::new(1.0_f32, palette.lavender.border),
            )
        } else if resp.hovered() && selectable {
            (
                palette.bg_card_hover,
                Stroke::new(1.0_f32, palette.border_subtle),
            )
        } else {
            (
                tint_fill(palette.bg_panel, if palette.is_dark { 0.55 } else { 0.65 }),
                Stroke::NONE,
            )
        };

        painter.rect(
            row_rect,
            CornerRadius::same(9),
            fill,
            stroke,
            StrokeKind::Inside,
        );

        let cy = row_rect.center().y;
        if is_active {
            let accent_bar = Rect::from_min_max(
                pos2(row_rect.left() + 3.0, cy - 6.5),
                pos2(row_rect.left() + 5.5, cy + 6.5),
            );
            painter.rect_filled(accent_bar, CornerRadius::same(2), palette.accent_primary);
            painter.circle_filled(
                pos2(row_rect.left() + 13.5, cy),
                3.0,
                palette.accent_primary,
            );
        } else {
            painter.circle_stroke(
                pos2(row_rect.left() + 13.5, cy),
                2.8,
                Stroke::new(1.1_f32, palette.border_strong),
            );
        }

        // Right-aligned fixed-width latency badge
        let delay_txt = format_delay_label(node.alive, node.delay_ms, false, i18n);
        let (delay_fg, delay_bg) = palette.delay_badge_colors(node.alive, node.delay_ms);
        let badge_w = 50.0_f32;
        let badge_h = 18.0_f32;
        let badge_rect = Rect::from_min_size(
            pos2(row_rect.right() - badge_w - 5.0, cy - badge_h * 0.5),
            vec2(badge_w, badge_h),
        );
        painter.rect_filled(badge_rect, CornerRadius::same(9), delay_bg);
        painter.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            delay_txt,
            FontId::monospace(FONT_MICRO - 0.5),
            delay_fg,
        );

        // Middle node name with strict clip/truncation
        let name_rect = Rect::from_min_max(
            pos2(row_rect.left() + 23.0, row_rect.top()),
            pos2(
                (badge_rect.left() - 6.0).max(row_rect.left() + 40.0),
                row_rect.bottom(),
            ),
        );
        paint_truncated_label(
            ui,
            name_rect,
            &node.name,
            FONT_CAPTION,
            is_active,
            if is_active {
                palette.lavender.ink
            } else {
                palette.text_primary
            },
        );

        if selectable && resp.clicked() {
            actions.push(DesktopWidgetUiAction::CoreWidget(
                WidgetAction::SelectProxy {
                    group: group.name.clone(),
                    proxy: node.name.clone(),
                },
            ));
        }
    }
}

fn render_large_footer_bar(
    ui: &mut Ui,
    foot_rect: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    let painter = ui.painter_at(foot_rect);
    let cy = foot_rect.center().y;
    let btn_h = 22.0_f32;
    let btn_top = cy - btn_h * 0.5;

    // Right-side controls laid out via exact coordinates (zero RTL)
    let open_lbl = i18n.tr(TextKey::DesktopWidgetOpenMain);
    let open_w = (measure_caption_width(ui, open_lbl, FONT_MICRO) + 28.0).clamp(76.0, 108.0);
    let size_w = 26.0_f32;
    let lock_w = 24.0_f32;

    let open_rect = Rect::from_min_size(
        pos2(foot_rect.right() - open_w, btn_top),
        vec2(open_w, btn_h),
    );
    let size_rect = Rect::from_min_size(
        pos2(open_rect.left() - 5.0 - size_w, btn_top),
        vec2(size_w, btn_h),
    );
    let lock_rect = Rect::from_min_size(
        pos2(size_rect.left() - 5.0 - lock_w, btn_top),
        vec2(lock_w, btn_h),
    );

    // Left-side exit IP / active connections telemetry
    let left_limit = (lock_rect.left() - 6.0).max(foot_rect.left() + 48.0);
    let (left_icon, left_col, left_text, use_mono) = match snap.network_probe.ip_info.as_ref() {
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
            (VectorIcon::Globe, palette.sky.ink, label, true)
        }
        _ => (
            VectorIcon::Activity,
            palette.mint.ink,
            format!(
                "{} {}",
                snap.connections.connections.len(),
                i18n.tr(TextKey::DesktopWidgetConnections)
            ),
            false,
        ),
    };

    paint_icon(
        &painter,
        Rect::from_center_size(pos2(foot_rect.left() + 6.5, cy), vec2(12.0, 12.0)),
        left_icon,
        left_col,
    );
    let info_rect = Rect::from_min_max(
        pos2(foot_rect.left() + 17.0, foot_rect.top()),
        pos2(left_limit, foot_rect.bottom()),
    );
    if use_mono {
        let galley = WidgetText::from(
            RichText::new(&left_text)
                .size(FONT_MICRO - 0.5)
                .monospace()
                .color(palette.text_secondary),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            info_rect.width().max(24.0),
            TextStyle::Monospace,
        );
        painter.galley(
            pos2(info_rect.left(), cy - galley.size().y * 0.5),
            galley,
            palette.text_secondary,
        );
    } else {
        paint_truncated_label(
            ui,
            info_rect,
            &left_text,
            FONT_MICRO,
            false,
            palette.text_secondary,
        );
    }

    let locked = snap.app_config.desktop_widget_locked;
    if render_lock_toggle_button(ui, lock_rect, locked, palette, i18n) {
        actions.push(DesktopWidgetUiAction::SetLocked(!locked));
    }
    if render_size_tag_button(ui, size_rect, "L", palette, i18n) {
        actions.push(DesktopWidgetUiAction::CycleSize);
    }
    if render_compact_action_pill(
        ui,
        "cp_widget_large_open_btn",
        open_rect,
        Some(VectorIcon::ExternalLink),
        open_lbl,
        true,
        palette.lavender,
        palette,
    ) {
        actions.push(DesktopWidgetUiAction::CoreWidget(
            WidgetAction::OpenMainWindow,
        ));
    }
}

// ============================================================================
// Context Menu
// ============================================================================

fn render_widget_context_menu(
    ui: &mut Ui,
    snap: &UiSnapshot,
    i18n: I18n,
    actions: &mut Vec<DesktopWidgetUiAction>,
) {
    let cur_size = snap.app_config.desktop_widget_size;
    let cur_pin = snap.app_config.desktop_widget_pin_desktop;
    let cur_locked = snap.app_config.desktop_widget_locked;
    let cur_mode = snap.mihomo_config.mode;
    let sys_on = snap.app_config.sys_proxy.enable;
    let tun_on = snap.mihomo_config.tun.enable;

    // 1. Size presets
    for sz in [
        DesktopWidgetSize::Small,
        DesktopWidgetSize::Medium,
        DesktopWidgetSize::Large,
    ] {
        if ui
            .selectable_label(cur_size == sz, i18n.widget_size_label(sz))
            .clicked()
        {
            actions.push(DesktopWidgetUiAction::SetSize(sz));
            ui.close_menu();
        }
    }

    ui.separator();

    // 2. Window layer (Pin to Desktop vs Float Always on Top) & Lock position
    if ui
        .selectable_label(cur_pin, i18n.tr(TextKey::DesktopWidgetPinDesktop))
        .clicked()
    {
        actions.push(DesktopWidgetUiAction::SetPinToDesktop(true));
        ui.close_menu();
    }
    if ui
        .selectable_label(!cur_pin, i18n.tr(TextKey::DesktopWidgetAlwaysOnTop))
        .clicked()
    {
        actions.push(DesktopWidgetUiAction::SetPinToDesktop(false));
        ui.close_menu();
    }
    let lock_label = if cur_locked {
        i18n.tr(TextKey::DesktopWidgetUnlockPosition)
    } else {
        i18n.tr(TextKey::DesktopWidgetLockPosition)
    };
    if ui.button(lock_label).clicked() {
        actions.push(DesktopWidgetUiAction::SetLocked(!cur_locked));
        ui.close_menu();
    }

    ui.separator();

    // 3. System Proxy & TUN toggles
    if ui
        .selectable_label(sys_on, i18n.tr(TextKey::SysProxy))
        .clicked()
    {
        actions.push(DesktopWidgetUiAction::CoreWidget(
            WidgetAction::ToggleSysProxy,
        ));
        ui.close_menu();
    }
    if ui
        .selectable_label(tun_on, i18n.tr(TextKey::TunMode))
        .clicked()
    {
        actions.push(DesktopWidgetUiAction::CoreWidget(WidgetAction::ToggleTun));
        ui.close_menu();
    }

    ui.separator();

    // 4. Outbound modes
    for mode in [
        OutboundMode::Rule,
        OutboundMode::Global,
        OutboundMode::Direct,
    ] {
        if ui
            .selectable_label(cur_mode == mode, i18n.mode_label(mode))
            .clicked()
        {
            actions.push(DesktopWidgetUiAction::CoreWidget(WidgetAction::SetMode {
                mode,
            }));
            ui.close_menu();
        }
    }

    ui.separator();

    // 5. Open Main Window / Close Desktop Widget
    if ui.button(i18n.tr(TextKey::DesktopWidgetOpenMain)).clicked() {
        actions.push(DesktopWidgetUiAction::CoreWidget(
            WidgetAction::OpenMainWindow,
        ));
        ui.close_menu();
    }
    if ui.button(i18n.tr(TextKey::DesktopWidgetClose)).clicked() {
        actions.push(DesktopWidgetUiAction::CloseWidget);
        ui.close_menu();
    }
}

// ============================================================================
// Custom Tactile Controls & Vector Primitives (Zero Emoji, Zero RTL)
// ============================================================================

fn render_tactile_power_button(
    ui: &mut Ui,
    center: Pos2,
    radius: f32,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    tokens: &WidgetSurfaceTokens,
    i18n: I18n,
) -> bool {
    let hit_rect = Rect::from_center_size(center, vec2(radius * 2.0, radius * 2.0));
    let id = Id::new("cp_widget_power_btn");
    let tip = if is_proxy_protected(snap) {
        if i18n.is_zh() {
            "点击关闭代理保护"
        } else {
            "Click to disable proxy protection"
        }
    } else if i18n.is_zh() {
        "点击一键开启系统代理"
    } else {
        "Click to enable proxy protection"
    };

    let resp = ui
        .interact(hit_rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);

    let protected = is_proxy_protected(snap);
    let anim_t = if snap.app_config.disable_animations {
        if protected {
            1.0
        } else {
            0.0
        }
    } else {
        ui.ctx().animate_bool_responsive(id, protected)
    };

    let active_accent = if snap.mihomo_config.tun.enable {
        tokens.matcha_solid
    } else {
        tokens.lavender_solid
    };

    let painter = ui.painter();

    // Soft glowing concentric halo rings when protected
    if anim_t > 0.01 {
        let hover_boost = if resp.hovered() { 1.18 } else { 1.0 };
        painter.circle_filled(
            center,
            radius + 6.5 * anim_t,
            tint_fill(active_accent, 0.10 * anim_t * hover_boost),
        );
        painter.circle_filled(
            center,
            radius + 3.0 * anim_t,
            tint_fill(active_accent, 0.18 * anim_t * hover_boost),
        );
    }

    let base_fill = lerp_color32(tokens.recessed_bg, active_accent, anim_t);
    let fill = if resp.is_pointer_button_down_on() {
        lerp_color32(base_fill, palette.text_primary, 0.08)
    } else if resp.hovered() {
        lerp_color32(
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

    let rim_col = if anim_t > 0.5 {
        tint_fill(tokens.power_icon_on, 0.28)
    } else if resp.hovered() {
        palette.border_strong
    } else {
        tokens.recessed_border
    };

    painter.circle(center, radius, fill, Stroke::new(1.3_f32, rim_col));

    // Recessed inner ring cue when OFF for tactile Macaron shell depth
    if anim_t < 0.5 {
        painter.circle_stroke(
            center,
            radius - 2.4,
            Stroke::new(1.0_f32, tint_fill(tokens.inner_sheen, 0.7)),
        );
    }

    let glyph_col = lerp_color32(
        if resp.hovered() {
            palette.text_primary
        } else {
            palette.text_secondary
        },
        tokens.power_icon_on,
        anim_t,
    );
    paint_power_icon(painter, center, radius * 0.44, glyph_col);

    resp.clicked()
}

fn paint_power_icon(painter: &Painter, center: Pos2, r: f32, color: Color32) {
    let sw = (r * 0.21).clamp(1.7, 2.5);
    let stroke = Stroke::new(sw, color);
    // Open circular arc from -52 deg to +232 deg (leaves top gap for power stem)
    let start_a = -0.29 * PI;
    let end_a = 1.29 * PI;
    const STEPS: usize = 22;
    let pts: Vec<Pos2> = (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let a = start_a + (end_a - start_a) * t;
            pos2(center.x + r * a.cos(), center.y + r * a.sin())
        })
        .collect();
    painter.add(Shape::line(pts, stroke));

    // Vertical power stem at top
    painter.line_segment(
        [
            pos2(center.x, center.y - r * 1.12),
            pos2(center.x, center.y - r * 0.14),
        ],
        stroke,
    );
}

fn paint_lock_icon(painter: &Painter, rect: Rect, locked: bool, color: Color32) {
    let side = rect.width().min(rect.height()).max(8.0);
    let sq = Rect::from_center_size(rect.center(), vec2(side, side));
    let s = side / 16.0;
    let sw = (1.35 * s).clamp(1.05, 1.8);
    let stroke = Stroke::new(sw, color);
    let pt = |x: f32, y: f32| pos2(sq.left() + x * s, sq.top() + y * s);

    // Lock body
    let body = Rect::from_min_max(pt(3.0, 7.6), pt(13.0, 14.2));
    painter.rect_stroke(
        body,
        CornerRadius::same((2.0 * s).round().max(1.0) as u8),
        stroke,
        StrokeKind::Inside,
    );

    // Shackle arch (closed when locked, raised/open on right when unlocked)
    let arch_steps = 10usize;
    let arch_pts: Vec<Pos2> = (0..=arch_steps)
        .map(|i| {
            let t = i as f32 / arch_steps as f32;
            let a = PI + PI * t;
            let y_lift = if locked { 0.0 } else { -1.2 };
            pos2(
                sq.left() + (8.0 + 2.8 * a.cos()) * s,
                sq.top() + (5.2 + y_lift + 2.8 * a.sin()) * s,
            )
        })
        .collect();
    painter.add(Shape::line(arch_pts, stroke));
    painter.line_segment([pt(5.2, 5.2), pt(5.2, 7.6)], stroke);
    if locked {
        painter.line_segment([pt(10.8, 5.2), pt(10.8, 7.6)], stroke);
        painter.circle_filled(pt(8.0, 10.9), (1.05 * s).max(0.9), color);
    }
}

fn paint_speed_arrow(painter: &Painter, cx: f32, cy: f32, pointing_down: bool, color: Color32) {
    let half_h = 3.2_f32;
    let wing = 2.1_f32;
    let (tip_y, tail_y, wing_y) = if pointing_down {
        (cy + half_h, cy - half_h, cy + half_h - wing)
    } else {
        (cy - half_h, cy + half_h, cy - half_h + wing)
    };
    let stroke = Stroke::new(1.3_f32, color);
    painter.line_segment([pos2(cx, tail_y), pos2(cx, tip_y)], stroke);
    painter.line_segment([pos2(cx - wing, wing_y), pos2(cx, tip_y)], stroke);
    painter.line_segment([pos2(cx + wing, wing_y), pos2(cx, tip_y)], stroke);
}

fn render_mode_segmented_pill(
    ui: &mut Ui,
    rect: Rect,
    current: OutboundMode,
    palette: &ThemePalette,
    i18n: I18n,
) -> Option<OutboundMode> {
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(13),
        palette.bg_panel,
        Stroke::new(1.0_f32, palette.border_subtle),
        StrokeKind::Inside,
    );

    let modes = [
        OutboundMode::Rule,
        OutboundMode::Global,
        OutboundMode::Direct,
    ];
    let pad = 3.0_f32;
    let gap = 2.0_f32;
    let seg_w = (rect.width() - pad * 2.0 - gap * 2.0) / 3.0;
    let seg_h = rect.height() - pad * 2.0;

    let mut chosen = None;
    for (idx, mode) in modes.into_iter().enumerate() {
        let x = rect.left() + pad + (idx as f32) * (seg_w + gap);
        let seg_rect = Rect::from_min_size(pos2(x, rect.top() + pad), vec2(seg_w, seg_h));
        let active = current == mode;

        let resp = ui
            .interact(
                seg_rect,
                Id::new(("cp_widget_mode_seg", mode.as_api_str())),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);

        let triad = mode_triad(mode, palette);
        let (fill, stroke, text_col) = if active {
            (triad.wash, Stroke::new(1.0_f32, triad.border), triad.ink)
        } else if resp.hovered() {
            (palette.bg_card_hover, Stroke::NONE, palette.text_primary)
        } else {
            (Color32::TRANSPARENT, Stroke::NONE, palette.text_secondary)
        };

        painter.rect(
            seg_rect,
            CornerRadius::same(10),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            i18n.mode_label(mode),
            FontId::proportional(FONT_MICRO),
            text_col,
        );

        if resp.clicked() && !active {
            chosen = Some(mode);
        }
    }
    chosen
}

fn render_quick_toggle_chip(
    ui: &mut Ui,
    id_salt: &str,
    rect: Rect,
    label: &str,
    active: bool,
    triad: MacaronTriad,
    palette: &ThemePalette,
) -> bool {
    let resp = ui
        .interact(rect, Id::new(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    let painter = ui.painter_at(rect);
    let (fill, border_col, fg, dot_col) = if active {
        (triad.wash, triad.border, triad.ink, triad.ink)
    } else if resp.hovered() {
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

    painter.rect(
        rect,
        CornerRadius::same(12),
        fill,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    let galley = WidgetText::from(if active {
        RichText::new(label).size(FONT_MICRO).strong().color(fg)
    } else {
        RichText::new(label).size(FONT_MICRO).color(fg)
    })
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        (rect.width() - 20.0).max(16.0),
        TextStyle::Small,
    );
    let cluster_w = 5.5 + 4.5 + galley.size().x;
    let start_x = rect.center().x - cluster_w * 0.5;
    painter.circle_filled(pos2(start_x + 2.75, rect.center().y), 2.75, dot_col);
    painter.galley(
        pos2(start_x + 10.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );

    resp.clicked()
}

#[allow(clippy::too_many_arguments)]
fn render_delay_capsule_button(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    fg: Color32,
    bg: Color32,
    clickable: bool,
    palette: &ThemePalette,
    i18n: I18n,
) -> bool {
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut resp = ui.interact(rect, Id::new("cp_widget_delay_pill"), sense);
    if clickable {
        resp = resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(i18n.tr(TextKey::TestNodeDelay));
    }

    let painter = ui.painter_at(rect);
    let stroke_col = if clickable && resp.hovered() {
        fg
    } else {
        tint_fill(fg, 0.35)
    };
    painter.rect(
        rect,
        CornerRadius::same(10),
        bg,
        Stroke::new(1.0_f32, stroke_col),
        StrokeKind::Inside,
    );

    paint_icon(
        &painter,
        Rect::from_center_size(pos2(rect.left() + 10.0, rect.center().y), vec2(9.5, 9.5)),
        VectorIcon::Zap,
        fg,
    );
    let text_left = rect.left() + 17.5;
    let text_max_w = (rect.right() - text_left - 4.0).max(16.0);
    let galley = WidgetText::from(
        RichText::new(label)
            .size(FONT_MICRO - 0.5)
            .monospace()
            .strong()
            .color(fg),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        text_max_w,
        TextStyle::Monospace,
    );
    painter.galley(
        pos2(text_left, rect.center().y - galley.size().y * 0.5),
        galley,
        if clickable { fg } else { palette.text_muted },
    );

    clickable && resp.clicked()
}

fn render_clickable_mode_pill(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    triad: MacaronTriad,
    i18n: I18n,
) -> bool {
    let tip = if i18n.is_zh() {
        "点击切换出站模式 (规则 / 全局 / 直连)"
    } else {
        "Click to cycle outbound mode"
    };
    let resp = ui
        .interact(rect, Id::new("cp_widget_small_mode_pill"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);

    let painter = ui.painter_at(rect);
    let border = if resp.hovered() {
        triad.ink
    } else {
        triad.border
    };
    painter.rect(
        rect,
        CornerRadius::same(9),
        triad.wash,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(FONT_MICRO - 0.5),
        triad.ink,
    );
    resp.clicked()
}

fn render_size_dots_button(ui: &mut Ui, rect: Rect, palette: &ThemePalette, i18n: I18n) -> bool {
    let resp = ui
        .interact(rect, Id::new("cp_widget_small_size_btn"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(i18n.tr(TextKey::DesktopWidgetCycleSize));

    let painter = ui.painter_at(rect);
    let (fill, stroke, dot_col) = if resp.hovered() {
        (
            palette.lavender.wash,
            Stroke::new(1.0_f32, palette.lavender.border),
            palette.lavender.ink,
        )
    } else {
        (
            palette.bg_panel,
            Stroke::new(1.0_f32, palette.border_subtle),
            palette.text_muted,
        )
    };
    painter.rect(
        rect,
        CornerRadius::same(9),
        fill,
        stroke,
        StrokeKind::Inside,
    );

    let cy = rect.center().y;
    let cx = rect.center().x;
    for dx in [-4.5_f32, 0.0, 4.5] {
        painter.circle_filled(pos2(cx + dx, cy), 1.45, dot_col);
    }

    resp.clicked()
}

fn render_size_tag_button(
    ui: &mut Ui,
    rect: Rect,
    tag: &str,
    palette: &ThemePalette,
    i18n: I18n,
) -> bool {
    let resp = ui
        .interact(
            rect,
            Id::new(("cp_widget_size_tag_btn", tag)),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(i18n.tr(TextKey::DesktopWidgetCycleSize));

    let painter = ui.painter_at(rect);
    let (fill, border, fg) = if resp.hovered() {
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
    painter.rect(
        rect,
        CornerRadius::same(9),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        tag,
        FontId::monospace(FONT_MICRO - 0.5),
        fg,
    );
    resp.clicked()
}

fn render_lock_toggle_button(
    ui: &mut Ui,
    rect: Rect,
    locked: bool,
    palette: &ThemePalette,
    i18n: I18n,
) -> bool {
    let tip = if locked {
        i18n.tr(TextKey::DesktopWidgetUnlockPosition)
    } else {
        i18n.tr(TextKey::DesktopWidgetLockPosition)
    };
    let resp = ui
        .interact(rect, Id::new("cp_widget_lock_btn"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);

    let painter = ui.painter_at(rect);
    let (fill, border, fg) = if locked {
        (palette.peach.wash, palette.peach.border, palette.peach.ink)
    } else if resp.hovered() {
        (
            palette.bg_card_hover,
            palette.border_strong,
            palette.text_primary,
        )
    } else {
        (palette.bg_panel, palette.border_subtle, palette.text_muted)
    };
    painter.rect(
        rect,
        CornerRadius::same(9),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    paint_lock_icon(&painter, rect.shrink(3.5), locked, fg);
    resp.clicked()
}

fn render_icon_micro_button(
    ui: &mut Ui,
    id_salt: &str,
    rect: Rect,
    icon: VectorIcon,
    palette: &ThemePalette,
    tooltip: &str,
) -> bool {
    let resp = ui
        .interact(rect, Id::new(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip);

    let painter = ui.painter_at(rect);
    let (fill, border, fg) = if resp.hovered() {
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
    painter.rect(
        rect,
        CornerRadius::same(9),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    paint_icon(
        &painter,
        Rect::from_center_size(rect.center(), vec2(11.0, 11.0)),
        icon,
        fg,
    );
    resp.clicked()
}

#[allow(clippy::too_many_arguments)]
fn render_compact_action_pill(
    ui: &mut Ui,
    id_salt: &str,
    rect: Rect,
    icon: Option<VectorIcon>,
    label: &str,
    enabled: bool,
    triad: MacaronTriad,
    palette: &ThemePalette,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut resp = ui.interact(rect, Id::new(id_salt), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let painter = ui.painter_at(rect);
    let (fill, border, fg) = if !enabled {
        (
            palette.btn_disabled_bg,
            palette.btn_disabled_border,
            palette.btn_disabled_fg,
        )
    } else if resp.hovered() {
        (triad.wash, triad.ink, triad.ink)
    } else {
        (triad.wash, triad.border, triad.ink)
    };
    painter.rect(
        rect,
        CornerRadius::same(10),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    let icon_reserve = if icon.is_some() { 13.5 } else { 0.0 };
    let galley = WidgetText::from(
        RichText::new(label)
            .size(FONT_MICRO - 0.5)
            .strong()
            .color(fg),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        (rect.width() - 10.0 - icon_reserve).max(12.0),
        TextStyle::Small,
    );
    let total_w = icon_reserve + galley.size().x;
    let start_x = rect.center().x - total_w * 0.5;
    if let Some(ic) = icon {
        paint_icon(
            &painter,
            Rect::from_center_size(pos2(start_x + 5.0, rect.center().y), vec2(10.0, 10.0)),
            ic,
            fg,
        );
    }
    painter.galley(
        pos2(
            start_x + icon_reserve,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );

    enabled && resp.clicked()
}

// ============================================================================
// Live Macaron Traffic Sparkline & Telemetry Helpers
// ============================================================================

fn paint_macaron_traffic_sparkline(
    ui: &Ui,
    chart_rect: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
) {
    ui.painter().rect(
        chart_rect,
        CornerRadius::same(10),
        palette.bg_input,
        Stroke::new(1.0_f32, palette.border_subtle),
        StrokeKind::Inside,
    );

    let clip = chart_rect.shrink(1.0);
    let plot = chart_rect.shrink2(vec2(4.0, 5.0));
    if plot.width() <= 8.0 || plot.height() <= 8.0 {
        return;
    }

    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(clip));

    // Gentle 50% horizontal reference hairline
    let mid_y = plot.bottom() - plot.height() * 0.5;
    painter.line_segment(
        [pos2(plot.left(), mid_y), pos2(plot.right(), mid_y)],
        Stroke::new(0.75_f32, tint_fill(palette.border_subtle, 0.7)),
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
        let base_y = plot.bottom() - 0.5;
        painter.line_segment(
            [pos2(plot.left(), base_y), pos2(plot.right(), base_y)],
            Stroke::new(1.0_f32, tint_fill(palette.border_strong, 0.6)),
        );
        return;
    }

    let peak = max_observed.max(1024);
    let peak_f = (peak as f32) * 1.12;
    let step_x = plot.width() / ((TRAFFIC_CHART_SLOTS - 1) as f32);

    let build_pts = |extract: fn(&TrafficSample) -> u64| -> Vec<Pos2> {
        padded
            .iter()
            .enumerate()
            .map(|(slot, s)| {
                let x = plot.left() + (slot as f32) * step_x;
                let ratio = (extract(s) as f32 / peak_f).clamp(0.0, 1.0);
                let y = plot.bottom() - ratio * plot.height();
                pos2(x, y)
            })
            .collect()
    };

    let down_pts = smooth_curve_points(&build_pts(|s| s.down), plot.top(), plot.bottom());
    let up_pts = smooth_curve_points(&build_pts(|s| s.up), plot.top(), plot.bottom());

    let down_fill = tint_fill(palette.mint.ink, if palette.is_dark { 0.24 } else { 0.22 });
    let up_fill = tint_fill(
        palette.lavender.ink,
        if palette.is_dark { 0.20 } else { 0.18 },
    );

    paint_curve_area(&painter, &down_pts, plot.bottom(), down_fill);
    paint_curve_area(&painter, &up_pts, plot.bottom(), up_fill);

    painter.add(Shape::line(
        down_pts,
        Stroke::new(1.55_f32, palette.mint.ink),
    ));
    painter.add(Shape::line(
        up_pts,
        Stroke::new(1.25_f32, palette.lavender.ink),
    ));

    painter.text(
        pos2(chart_rect.right() - 4.5, chart_rect.top() + 2.5),
        Align2::RIGHT_TOP,
        format_speed(peak),
        FontId::monospace(9.0),
        palette.text_muted,
    );
}

fn smooth_curve_points(pts: &[Pos2], min_y: f32, max_y: f32) -> Vec<Pos2> {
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
            let x = p1.x + (p2.x - p1.x) * t;
            let y = 0.5
                * ((2.0 * p1.y)
                    + (-p0.y + p2.y) * t
                    + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2
                    + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            out.push(pos2(x, y.clamp(min_y, max_y)));
        }
    }
    if let Some(&last) = pts.last() {
        out.push(last);
    }
    out
}

fn paint_curve_area(painter: &Painter, pts: &[Pos2], baseline_y: f32, fill_color: Color32) {
    if pts.len() < 2 {
        return;
    }
    for seg in pts.windows(2) {
        let p0 = seg[0];
        let p1 = seg[1];
        if (baseline_y - p0.y) <= 0.25 && (baseline_y - p1.y) <= 0.25 {
            continue;
        }
        painter.add(Shape::convex_polygon(
            vec![p0, p1, pos2(p1.x, baseline_y), pos2(p0.x, baseline_y)],
            fill_color,
            Stroke::NONE,
        ));
    }
}

fn paint_compact_speed_cell(
    ui: &Ui,
    rect: Rect,
    pointing_down: bool,
    speed_text: &str,
    color: Color32,
    font_size: f32,
) {
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    let cy = rect.center().y;
    paint_speed_arrow(&painter, rect.left() + 3.0, cy, pointing_down, color);
    let text_left = rect.left() + 8.5;
    let max_w = (rect.right() - text_left).max(12.0);
    let galley = WidgetText::from(
        RichText::new(speed_text)
            .size(font_size)
            .monospace()
            .color(color),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        max_w,
        TextStyle::Monospace,
    );
    painter.galley(pos2(text_left, cy - galley.size().y * 0.5), galley, color);
}

fn paint_labeled_speed_row(
    ui: &Ui,
    rect: Rect,
    pointing_down: bool,
    speed_text: &str,
    arrow_color: Color32,
    text_color: Color32,
) {
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    let cy = rect.center().y;
    paint_speed_arrow(&painter, rect.left() + 4.5, cy, pointing_down, arrow_color);
    let tag = if pointing_down { "DL" } else { "UL" };
    painter.text(
        pos2(rect.left() + 12.0, cy),
        Align2::LEFT_CENTER,
        tag,
        FontId::monospace(9.5),
        arrow_color,
    );
    let speed_galley = WidgetText::from(
        RichText::new(speed_text)
            .size(FONT_MICRO)
            .monospace()
            .strong()
            .color(text_color),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        (rect.width() - 32.0).max(24.0),
        TextStyle::Monospace,
    );
    painter.galley(
        pos2(
            (rect.right() - speed_galley.size().x).max(rect.left() + 30.0),
            cy - speed_galley.size().y * 0.5,
        ),
        speed_galley,
        text_color,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_status_dot_pill(
    ui: &Ui,
    painter: &Painter,
    min: Pos2,
    max_width: f32,
    height: f32,
    text: &str,
    dot_color: Color32,
    triad: MacaronTriad,
) {
    let galley = WidgetText::from(
        RichText::new(text)
            .size(FONT_MICRO - 0.5)
            .strong()
            .color(triad.ink),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        (max_width - 18.0).max(16.0),
        TextStyle::Small,
    );
    let w = (galley.size().x + 18.0).ceil().min(max_width).max(30.0);
    let rect = Rect::from_min_size(min, vec2(w, height));
    painter.rect(
        rect,
        CornerRadius::same((height * 0.5).round() as u8),
        triad.wash,
        Stroke::new(1.0_f32, triad.border),
        StrokeKind::Inside,
    );
    painter.circle_filled(pos2(rect.left() + 7.0, rect.center().y), 2.5, dot_color);
    painter.galley(
        pos2(rect.left() + 12.5, rect.center().y - galley.size().y * 0.5),
        galley,
        triad.ink,
    );
}

fn paint_empty_node_placeholder(
    painter: &Painter,
    rect: Rect,
    icon: VectorIcon,
    text: &str,
    palette: &ThemePalette,
) {
    painter.rect(
        rect,
        CornerRadius::same(12),
        tint_fill(palette.bg_panel, 0.72),
        Stroke::new(1.0_f32, palette.border_subtle),
        StrokeKind::Inside,
    );
    let cx = rect.center().x;
    let cy = rect.center().y;
    paint_icon(
        painter,
        Rect::from_center_size(pos2(cx, cy - 12.0), vec2(18.0, 18.0)),
        icon,
        palette.text_muted,
    );
    painter.text(
        pos2(cx, cy + 10.0),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(FONT_CAPTION),
        palette.text_muted,
    );
}

fn paint_truncated_label(
    ui: &Ui,
    rect: Rect,
    text: &str,
    font_size: f32,
    strong: bool,
    color: Color32,
) {
    let mut rt = RichText::new(text).size(font_size).color(color);
    if strong {
        rt = rt.strong();
    }
    let galley = WidgetText::from(rt).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        rect.width().max(12.0),
        TextStyle::Body,
    );
    let painter = ui
        .painter()
        .with_clip_rect(ui.clip_rect().intersect(rect.expand(1.0)));
    painter.galley(
        pos2(rect.left(), rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
}

fn measure_micro_pill_width(ui: &Ui, text: &str) -> f32 {
    let galley = WidgetText::from(RichText::new(text).size(FONT_MICRO - 0.5)).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    (galley.size().x + 12.0).ceil()
}

fn measure_dot_pill_width(ui: &Ui, text: &str) -> f32 {
    let galley = WidgetText::from(RichText::new(text).size(FONT_MICRO - 0.5).strong()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    (galley.size().x + 19.0).ceil()
}

fn measure_mono_width(ui: &Ui, text: &str, size: f32) -> f32 {
    WidgetText::from(RichText::new(text).size(size).monospace())
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Monospace,
        )
        .size()
        .x
        .ceil()
}

fn measure_caption_width(ui: &Ui, text: &str, size: f32) -> f32 {
    WidgetText::from(RichText::new(text).size(size).strong())
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Small,
        )
        .size()
        .x
        .ceil()
}

fn lerp_color32(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{apply_theme, install_system_fonts};
    use cp_types::{AppLanguage, IpGeoInfo, ThemeMode};
    use egui::Modifiers;

    fn build_widget_test_snapshot(size: DesktopWidgetSize) -> UiSnapshot {
        let mut snap = UiSnapshot {
            core_running: true,
            traffic_current: TrafficSample {
                up: 148 * 1024,
                down: 2_350 * 1024,
            },
            ..Default::default()
        };
        snap.app_config.show_desktop_widget = true;
        snap.app_config.desktop_widget_size = size;
        snap.app_config.sys_proxy.enable = true;
        snap.mihomo_config.tun.enable = false;
        snap.mihomo_config.mode = OutboundMode::Rule;
        snap.network_probe.ip_info = Some(IpGeoInfo {
            ip: "203.0.113.42".to_string(),
            country_code: Some("JP".to_string()),
            ..Default::default()
        });
        for i in 0..30u64 {
            snap.traffic_history.push_back(TrafficSample {
                up: (i % 10 + 1) * 16_384,
                down: (i % 12 + 2) * 131_072,
            });
        }
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "PROXY".to_string(),
            group_type: "Selector".to_string(),
            now: "Tokyo IEPL 01".to_string(),
            all: vec![
                ProxyNodeView {
                    name: "Tokyo IEPL 01".to_string(),
                    proxy_type: "VLESS".to_string(),
                    alive: true,
                    delay_ms: Some(42),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "Singapore BGP 02".to_string(),
                    proxy_type: "Trojan".to_string(),
                    alive: true,
                    delay_ms: Some(135),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "Hong Kong Direct 03".to_string(),
                    proxy_type: "Shadowsocks".to_string(),
                    alive: true,
                    delay_ms: Some(340),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "Offline Node 04".to_string(),
                    proxy_type: "VMess".to_string(),
                    alive: false,
                    delay_ms: None,
                    udp: false,
                    smart_weight: None,
                    provider_name: None,
                },
            ],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });
        snap
    }

    fn run_widget_frame(
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Vec<DesktopWidgetUiAction>) {
        let (w, h) = snap.app_config.desktop_widget_size.dimensions();
        let mut actions = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(Color32::TRANSPARENT))
                .show(ctx, |ui| {
                    render_desktop_widget_contents(ui, snap, palette, i18n, &mut actions);
                });
        });
        (out, actions)
    }

    fn click_widget_point(
        ctx: &Context,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        pt: Pos2,
    ) -> Vec<DesktopWidgetUiAction> {
        let mut collected = Vec::new();
        for pressed in [true, false] {
            let (_, mut acts) = run_widget_frame(
                ctx,
                snap,
                palette,
                i18n,
                vec![
                    egui::Event::PointerMoved(pt),
                    egui::Event::PointerButton {
                        pos: pt,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
            collected.append(&mut acts);
        }
        collected
    }

    fn collect_shapes_flat<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
        match shape {
            Shape::Vec(children) => {
                for ch in children {
                    collect_shapes_flat(ch, out);
                }
            }
            other => out.push(other),
        }
    }

    fn find_text_rect(out: &egui::FullOutput, exact: &str) -> Option<Rect> {
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            collect_shapes_flat(&clipped.shape, &mut flat);
        }
        flat.into_iter().find_map(|s| match s {
            Shape::Text(ts) if ts.galley.text() == exact => {
                Some(Rect::from_min_size(ts.pos, ts.galley.size()))
            }
            _ => None,
        })
    }

    #[test]
    fn headless_all_three_sizes_render_in_light_and_dark_within_viewport_bounds() {
        let ctx = Context::default();
        install_system_fonts(&ctx);

        for size in [
            DesktopWidgetSize::Small,
            DesktopWidgetSize::Medium,
            DesktopWidgetSize::Large,
        ] {
            let (w, h) = size.dimensions();
            let bounds = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
            for theme_mode in [ThemeMode::Light, ThemeMode::Dark] {
                let palette = apply_theme(&ctx, theme_mode);
                for lang in [AppLanguage::ZhCn, AppLanguage::EnUs] {
                    let snap = build_widget_test_snapshot(size);
                    let (out, actions) =
                        run_widget_frame(&ctx, &snap, &palette, I18n::new(lang), Vec::new());
                    assert!(
                        actions.is_empty(),
                        "passive render must not emit actions for {size:?}"
                    );
                    assert!(
                        !out.shapes.is_empty(),
                        "expected non-empty shapes for {size:?} {theme_mode:?}"
                    );

                    // Verify every clipped shape clip_rect stays strictly within viewport dimensions
                    for clipped in &out.shapes {
                        assert!(
                            clipped.clip_rect.min.x >= bounds.min.x - 1.5
                                && clipped.clip_rect.min.y >= bounds.min.y - 1.5
                                && clipped.clip_rect.max.x <= bounds.max.x + 1.5
                                && clipped.clip_rect.max.y <= bounds.max.y + 1.5,
                            "shape clip rect {:?} exceeded {:?} bounds for {size:?}",
                            clipped.clip_rect,
                            bounds
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn headless_direct_mode_and_empty_groups_render_cleanly_without_panic() {
        let ctx = Context::default();
        let palette = apply_theme(&ctx, ThemeMode::Dark);
        let i18n = I18n::new(AppLanguage::ZhCn);

        for mode in [OutboundMode::Direct, OutboundMode::Rule] {
            let mut snap = UiSnapshot::default();
            snap.app_config.show_desktop_widget = true;
            snap.app_config.desktop_widget_size = DesktopWidgetSize::Large;
            snap.mihomo_config.mode = mode;
            let (out, _) = run_widget_frame(&ctx, &snap, &palette, i18n, Vec::new());
            assert!(!out.shapes.is_empty());
        }
    }

    #[test]
    fn headless_clicks_dispatch_power_mode_and_large_node_select_actions() {
        let ctx = Context::default();
        install_system_fonts(&ctx);
        let palette = apply_theme(&ctx, ThemeMode::Light);
        let i18n = I18n::new(AppLanguage::ZhCn);

        // 1. Small: click center power button -> TogglePrimaryProxy
        let small_snap = build_widget_test_snapshot(DesktopWidgetSize::Small);
        let _ = run_widget_frame(&ctx, &small_snap, &palette, i18n, Vec::new());
        let small_acts = click_widget_point(&ctx, &small_snap, &palette, i18n, pos2(85.0, 72.0));
        assert!(
            small_acts.contains(&DesktopWidgetUiAction::CoreWidget(
                WidgetAction::TogglePrimaryProxy
            )),
            "Small power button click must emit TogglePrimaryProxy, got {small_acts:?}"
        );

        // 2. Medium: click Global mode segment -> SetMode(Global)
        let med_snap = build_widget_test_snapshot(DesktopWidgetSize::Medium);
        let (med_out, _) = run_widget_frame(&ctx, &med_snap, &palette, i18n, Vec::new());
        let global_rect =
            find_text_rect(&med_out, "全局").expect("Medium widget must render 全局 mode segment");
        let mode_acts = click_widget_point(&ctx, &med_snap, &palette, i18n, global_rect.center());
        assert!(
            mode_acts.contains(&DesktopWidgetUiAction::CoreWidget(WidgetAction::SetMode {
                mode: OutboundMode::Global,
            })),
            "Clicking 全局 segment must emit SetMode(Global), got {mode_acts:?}"
        );

        // 3. Large: click second node row -> SelectProxy { group: "PROXY", proxy: "Singapore BGP 02" }
        let large_snap = build_widget_test_snapshot(DesktopWidgetSize::Large);
        let (large_out, _) = run_widget_frame(&ctx, &large_snap, &palette, i18n, Vec::new());
        let node_rect = find_text_rect(&large_out, "Singapore BGP 02")
            .expect("Large widget must render Singapore BGP 02 node row");
        let node_acts = click_widget_point(&ctx, &large_snap, &palette, i18n, node_rect.center());
        assert!(
            node_acts.contains(&DesktopWidgetUiAction::CoreWidget(
                WidgetAction::SelectProxy {
                    group: "PROXY".to_string(),
                    proxy: "Singapore BGP 02".to_string(),
                }
            )),
            "Clicking node row must emit SelectProxy, got {node_acts:?}"
        );

        // 4. Large: click Test button -> TestGroupDelay { group: "PROXY" }
        let test_rect =
            find_text_rect(&large_out, "测速").expect("Large widget must render 测速 button");
        let test_acts = click_widget_point(&ctx, &large_snap, &palette, i18n, test_rect.center());
        assert!(
            test_acts.contains(&DesktopWidgetUiAction::CoreWidget(
                WidgetAction::TestGroupDelay {
                    group: "PROXY".to_string(),
                }
            )),
            "Clicking 测速 button must emit TestGroupDelay, got {test_acts:?}"
        );

        // 5. Large: click Open Main Window pill -> OpenMainWindow
        let open_rect = find_text_rect(&large_out, "打开主界面")
            .expect("Large widget must render 打开主界面 button");
        let open_acts = click_widget_point(&ctx, &large_snap, &palette, i18n, open_rect.center());
        assert!(
            open_acts.contains(&DesktopWidgetUiAction::CoreWidget(
                WidgetAction::OpenMainWindow
            )),
            "Clicking 打开主界面 must emit OpenMainWindow, got {open_acts:?}"
        );

        // 6. Medium: re-warm Medium rects, then click TUN chip -> ToggleTun and M badge -> CycleSize
        let (med_out2, _) = run_widget_frame(&ctx, &med_snap, &palette, i18n, Vec::new());
        let tun_rect =
            find_text_rect(&med_out2, "TUN").expect("Medium widget must render TUN chip");
        let tun_acts = click_widget_point(&ctx, &med_snap, &palette, i18n, tun_rect.center());
        assert!(
            tun_acts.contains(&DesktopWidgetUiAction::CoreWidget(WidgetAction::ToggleTun)),
            "Clicking TUN chip must emit ToggleTun, got {tun_acts:?}"
        );
        let size_rect =
            find_text_rect(&med_out2, "M").expect("Medium widget must render M size cycle tag");
        let size_acts = click_widget_point(&ctx, &med_snap, &palette, i18n, size_rect.center());
        assert!(
            size_acts.contains(&DesktopWidgetUiAction::CycleSize),
            "Clicking M size badge must emit CycleSize, got {size_acts:?}"
        );
    }

    #[test]
    fn desktop_widget_position_persistence_round_trips_yaml() {
        let dir =
            std::env::temp_dir().join(format!("cp_desktop_widget_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let saved = DesktopWidgetSavedState {
            x: Some(1280),
            y: Some(96),
            extra: Default::default(),
        };
        assert!(save_widget_state(&dir, &saved));
        let loaded = load_saved_widget_state(&dir);
        assert_eq!(loaded.x, Some(1280));
        assert_eq!(loaded.y, Some(96));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_widget_source_has_zero_emoji_and_zero_rtl() {
        let src = include_str!("desktop_widget.rs");
        let needle_rtl = ["right", "to", "left"].join("_");
        assert!(
            !src.contains(&needle_rtl),
            "desktop_widget.rs must not contain reverse horizontal layout"
        );
        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp)
                || cp == 0x200D;
            assert!(
                !forbidden,
                "forbidden symbol U+{cp:04X} ('{ch}') in desktop_widget.rs"
            );
        }
    }
}
