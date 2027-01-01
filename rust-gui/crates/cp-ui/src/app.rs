use crate::command_palette::{CommandPaletteState, PaletteOutcome};
use crate::desktop_widget::{
    desktop_widget_viewport_id, show_desktop_widget, DesktopWidgetState, DesktopWidgetUiAction,
};
use crate::floating_pill::{apply_pill_action, show_floating_pill};
use crate::i18n::{I18n, TextKey};
use crate::icons::{
    icon_ghost_button, icon_primary_button, icon_secondary_button, paint_icon, ui_icon, VectorIcon,
};
use crate::macaron_art::{paint_ambient_glows, paint_mascot_badge};
use crate::primitives::macaron_pill_badge;
use crate::theme::{
    apply_theme, install_system_fonts, resolve_is_dark, tint_fill, ThemePalette, CONTROL_HEIGHT,
    FONT_BODY, FONT_CAPTION, FONT_MICRO, FONT_TITLE,
};
use crate::views::{
    connections::ConnectionsViewState, network::NetworkViewState, overrides::OverridesViewState,
    prefs_command_from_config, profiles::ProfilesViewState, proxies::ProxiesViewState,
    rules::RulesViewState, settings::SettingsViewState, toggle_switch,
    traffic_logs::TrafficLogsViewState,
};
use cp_types::{
    format_bytes, format_speed, AppLanguage, AppUpdateStatus, CoreCommand, NavPage, ThemeMode,
    ToastLevel, ToastMessage, TrafficSample, UiSnapshot, WindowController,
};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Label,
    LayerId, Layout, Margin, Modifiers, Order, PointerButton, Pos2, Rect, ResizeDirection,
    RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, UiBuilder,
    ViewportCommand, WidgetText,
};
use parking_lot::{Mutex, RwLock};
use std::collections::HashSet;
use std::hash::Hash;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::UnboundedSender;

const WAKE_MINIMIZE_GRACE: Duration = Duration::from_millis(700);

const fn has_active_secondary_viewport(
    show_desktop_widget: bool,
    show_floating_window: bool,
) -> bool {
    !cfg!(any(windows, target_os = "macos")) && (show_desktop_widget || show_floating_window)
}

fn is_update_modal_screen_usable(screen: Rect) -> bool {
    screen.width() >= 320.0 && screen.height() >= 240.0
}

#[cfg(any(target_os = "linux", test))]
pub fn is_wayland_env(
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    winit_unix_backend: Option<&str>,
) -> bool {
    let has_wayland = wayland_display.is_some_and(|v| !v.trim().is_empty())
        || wayland_socket.is_some_and(|v| !v.trim().is_empty());
    let forced_x11 = winit_unix_backend.is_some_and(|v| v.trim().eq_ignore_ascii_case("x11"));
    has_wayland && !forced_x11
}

/// Windows iconic (`IsIconic`) root windows receive the same hidden `WM_PAINT` flush pulses and
/// offer no interactive surface, so with `releaseWindowOnClose` enabled a minimized main window
/// enters the same full hibernation (CJK atlas purge, view cache release, delayed working-set
/// trims) as close-to-tray instead of holding the full visible resident set while minimized.
fn should_minimized_full_hibernate(minimized: bool, release_window_on_close: bool) -> bool {
    cfg!(windows) && minimized && release_window_on_close
}

/// Returns `true` on Linux when running under a Wayland session (matching `winit 0.30`'s
/// `WAYLAND_DISPLAY` / `WAYLAND_SOCKET` / `WINIT_UNIX_BACKEND=x11` selection), cached once.
#[cfg(target_os = "linux")]
pub fn is_linux_wayland_session() -> bool {
    static CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        let display = std::env::var("WAYLAND_DISPLAY").ok();
        let socket = std::env::var("WAYLAND_SOCKET").ok();
        let backend = std::env::var("WINIT_UNIX_BACKEND").ok();
        is_wayland_env(display.as_deref(), socket.as_deref(), backend.as_deref())
    })
}

/// Always returns `false` on non-Linux platforms.
#[cfg(not(target_os = "linux"))]
pub const fn is_linux_wayland_session() -> bool {
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HibernationPurgeLevel {
    None,
    MainWindowHiddenOnly,
    FullHibernation,
}

struct LocalUiToast {
    text: String,
    expires_unix_ms: u64,
}

/// Pure-Rust native GPU desktop GUI for Clash Macaron (`egui` / `eframe` 0.31).
pub struct ClashPartyNativeApp {
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    data_dir: PathBuf,
    current_page: NavPage,
    palette: ThemePalette,
    applied_theme_key: Option<(ThemeMode, bool)>,
    last_use_window_frame: Option<bool>,
    floating_pill_was_visible: bool,
    floating_pill_layer_sync_frames: u8,
    fonts_purged_for_hibernation: bool,
    hibernation_purge_level: HibernationPurgeLevel,
    hibernation_purge_flush_frames: u8,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    macos_pre_hibernate_size: Option<egui::Vec2>,
    macos_pending_show_after_resize: bool,
    tray_available: Arc<AtomicBool>,
    hidden_to_tray: bool,
    last_wake_at: Option<Instant>,
    ui_hibernating: Arc<AtomicBool>,
    win_ctrl: Arc<dyn WindowController>,
    shutdown_dispatched: bool,
    desktop_widget: DesktopWidgetState,
    command_palette: CommandPaletteState,
    proxies_view: ProxiesViewState,
    profiles_view: ProfilesViewState,
    overrides_view: OverridesViewState,
    connections_view: ConnectionsViewState,
    rules_view: RulesViewState,
    network_view: NetworkViewState,
    traffic_logs_view: TrafficLogsViewState,
    settings_view: SettingsViewState,
    dismissed_toast_ids: HashSet<u64>,
    local_toast: Option<LocalUiToast>,
    update_modal_open: bool,
    update_modal_detached: bool,
    seen_update_popup_seq: u64,
    detached_update: DetachedUpdateState,
}

const UPDATE_WINDOW_VIEWPORT_KEY: &str = "clash_macaron_update_window";

/// Returns the stable `ViewportId` for the detachable update dialog deferred viewport.
pub fn update_window_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of(UPDATE_WINDOW_VIEWPORT_KEY)
}

#[derive(Clone, Default)]
struct DetachedUpdateState {
    open: Arc<AtomicBool>,
    detached: Arc<AtomicBool>,
    is_embedded: Arc<AtomicBool>,
    root_hidden_or_min: Arc<AtomicBool>,
    pending_actions: Arc<Mutex<Vec<UpdateDialogActions>>>,
}

impl ClashPartyNativeApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        data_dir: PathBuf,
        tray_available: Arc<AtomicBool>,
        initial_hidden: bool,
        ui_hibernating: Arc<AtomicBool>,
        win_ctrl: Arc<dyn WindowController>,
    ) -> Self {
        cc.egui_ctx
            .options_mut(|opts| opts.reduce_texture_memory = true);

        let (initial_theme_mode, initial_show_floating, initial_show_desktop_widget) = {
            let s = snapshot.read();
            (
                s.app_config.app_theme,
                s.app_config.show_floating_window,
                s.app_config.show_desktop_widget,
            )
        };
        let is_dark = resolve_is_dark(initial_theme_mode, cc.egui_ctx.system_theme());
        #[cfg(target_os = "macos")]
        if let Some(sys_theme) = cc.egui_ctx.system_theme() {
            crate::macos_objc::seed_macos_system_dark(matches!(sys_theme, egui::Theme::Dark));
        }
        let palette = apply_theme(&cc.egui_ctx, initial_theme_mode);

        let effective_hidden = initial_hidden && tray_available.load(Ordering::Acquire);
        let initial_hibernating = effective_hidden
            && !has_active_secondary_viewport(initial_show_desktop_widget, initial_show_floating);
        let initial_release_on_close = snapshot.read().app_config.release_window_on_close;
        let skip_initial_fonts =
            cfg!(any(windows, target_os = "macos")) && effective_hidden && initial_release_on_close;
        if !skip_initial_fonts {
            install_system_fonts(&cc.egui_ctx);
        }
        ui_hibernating.store(initial_hibernating, Ordering::Release);

        Self {
            snapshot,
            cmd_tx,
            data_dir,
            current_page: NavPage::Proxies,
            palette,
            applied_theme_key: Some((initial_theme_mode, is_dark)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: skip_initial_fonts,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available,
            hidden_to_tray: effective_hidden,
            last_wake_at: None,
            ui_hibernating,
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        }
    }

    fn sync_theme_if_needed(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        let sys_theme = ctx.system_theme();
        #[cfg(target_os = "macos")]
        if let Some(sys) = sys_theme {
            crate::macos_objc::seed_macos_system_dark(matches!(sys, egui::Theme::Dark));
        }
        let is_dark = resolve_is_dark(mode, sys_theme);
        let key = (mode, is_dark);
        if self.applied_theme_key != Some(key) {
            self.palette = apply_theme(ctx, mode);
            self.applied_theme_key = Some(key);
        }
    }

    fn sync_window_frame_if_needed(&mut self, ctx: &egui::Context, use_window_frame: bool) {
        if self.last_use_window_frame != Some(use_window_frame) {
            #[cfg(target_os = "macos")]
            {
                let _ = ctx;
                self.win_ctrl.sync_window_frame_chrome(use_window_frame);
            }
            #[cfg(not(target_os = "macos"))]
            {
                ctx.send_viewport_cmd(ViewportCommand::Decorations(use_window_frame));
            }
            self.last_use_window_frame = Some(use_window_frame);
        }
    }

    fn sync_floating_pill_native_layer(&mut self, ctx: &egui::Context, visible: bool) {
        // `win_ctrl.sync_floating_pill_window()` is a no-op outside legacy non-native macOS builds,
        // and both Windows & macOS now use standalone native OS floating capsules, so skip on all
        // platforms to avoid pointless 80ms root repaints (especially harmful on Linux Wayland).
        let _ = (ctx, visible);
        self.floating_pill_was_visible = false;
        self.floating_pill_layer_sync_frames = 0;
    }

    fn ensure_fonts_loaded(&mut self, ctx: &egui::Context) {
        if self.fonts_purged_for_hibernation {
            install_system_fonts(ctx);
            self.fonts_purged_for_hibernation = false;
        }
    }

    #[cfg(target_os = "macos")]
    fn shrink_macos_main_window_if_needed(&mut self, ctx: &egui::Context) {
        if self.macos_pre_hibernate_size.is_none() {
            let cur_size = ctx.input(|i| {
                i.viewport()
                    .inner_rect
                    .map(|r| r.size())
                    .unwrap_or_else(|| i.screen_rect().size())
            });
            if cur_size.x >= 320.0 && cur_size.y >= 240.0 {
                self.macos_pre_hibernate_size = Some(cur_size);
            }
        }
        // Lower min_inner_size first so AppKit does not clamp 64x64 back to 840x560,
        // shrinking the hidden macOS Retina OpenGL/IOSurface backing store from ~45 MB to ~64 KB.
        self.win_ctrl.set_hibernated_shrink(true);
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(64.0, 64.0)));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(64.0, 64.0)));
    }

    /// Releases main-window image/layout caches and triggers a soft working-set trim when the
    /// main window hides to tray while a secondary viewport (such as the Desktop Widget) stays
    /// open. Preserves the loaded CJK font atlas so the active widget keeps rendering cleanly.
    fn purge_main_window_resources(&mut self, ctx: &egui::Context, release_window_on_close: bool) {
        if self.hibernation_purge_level != HibernationPurgeLevel::None {
            return;
        }
        self.hibernation_purge_level = HibernationPurgeLevel::MainWindowHiddenOnly;
        ctx.forget_all_images();
        ctx.memory_mut(|mem| {
            let _ = std::mem::take(&mut mem.caches);
        });
        #[cfg(target_os = "macos")]
        if release_window_on_close {
            self.shrink_macos_main_window_if_needed(ctx);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = release_window_on_close;
        self.win_ctrl.trim_memory();
    }

    fn purge_resources_for_hibernation(
        &mut self,
        ctx: &egui::Context,
        release_window_on_close: bool,
    ) {
        if self.hibernation_purge_level == HibernationPurgeLevel::FullHibernation {
            return;
        }
        self.hibernation_purge_level = HibernationPurgeLevel::FullHibernation;
        ctx.forget_all_images();
        ctx.memory_mut(|mem| {
            let _ = std::mem::take(&mut mem.caches);
        });
        self.proxies_view.clear_caches();
        self.connections_view.clear_caches();
        self.network_view.clear_caches();
        self.profiles_view.clear_caches();
        self.overrides_view.clear_caches();
        if let Some(mut snap_w) = self.snapshot.try_write() {
            if !snap_w.editing_profile_yaml.is_empty()
                && self.profiles_view.editor_profile_id.is_none()
            {
                snap_w.editing_profile_yaml = Arc::new(String::new());
            }
            if !snap_w.editing_override_yaml.is_empty()
                && self.overrides_view.editor_override_id.is_none()
            {
                snap_w.editing_override_yaml = Arc::new(String::new());
            }
            if !snap_w.runtime_config_yaml.is_empty() && !self.profiles_view.runtime_preview_open {
                snap_w.runtime_config_yaml = Arc::new(String::new());
            }
        }

        if release_window_on_close {
            if !self.fonts_purged_for_hibernation {
                // Replace heavy CJK glyph atlas with the tiny built-in fallback while hidden so
                // epaint/egui_glow frees the 2x Retina CJK texture (32-64 MB) on the next flush.
                ctx.set_fonts(egui::FontDefinitions::default());
                self.fonts_purged_for_hibernation = true;
            }
            #[cfg(target_os = "macos")]
            {
                self.shrink_macos_main_window_if_needed(ctx);
                self.hibernation_purge_flush_frames = 2;
                // On macOS, `winit`'s `pending_redraw` always delivers `RedrawRequested` even while
                // `NSWindow` is hidden, flushing the shrunk 64x64 Retina IOSurface & font atlas.
                ctx.request_repaint_after(Duration::from_millis(80));
            }
            #[cfg(windows)]
            {
                self.hibernation_purge_flush_frames = 2;
                // On Windows, `NativeWindowWaker` drives the 2 hidden flush frames via explicit
                // `PostMessageW(WM_PAINT)` pulses so `eframe` never enters `ControlFlow::Poll`.
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                // On Linux (especially Wayland where hidden surfaces stop receiving
                // `wl_surface.frame` callbacks), avoid scheduling `request_repaint_after` on a
                // hidden root viewport so `eframe` never spins in `ControlFlow::Poll`.
                self.hibernation_purge_flush_frames = 0;
                self.win_ctrl.trim_memory();
            }
        } else {
            self.win_ctrl.trim_memory();
        }
    }

    fn step_hibernation_flush_frame(&mut self, ctx: &egui::Context) {
        if self.hibernation_purge_flush_frames > 0 {
            self.hibernation_purge_flush_frames -= 1;
            if self.hibernation_purge_flush_frames == 0 {
                self.win_ctrl.trim_memory();
            } else {
                #[cfg(target_os = "macos")]
                ctx.request_repaint_after(Duration::from_millis(80));
                #[cfg(not(target_os = "macos"))]
                let _ = ctx;
            }
        }
    }

    fn has_native_detached_update_window(&self) -> bool {
        self.update_modal_open
            && self.update_modal_detached
            && !self.detached_update.is_embedded.load(Ordering::Acquire)
    }

    fn sync_update_window_flags(&self) {
        self.detached_update
            .open
            .store(self.update_modal_open, Ordering::Release);
        self.detached_update
            .detached
            .store(self.update_modal_detached, Ordering::Release);
        self.win_ctrl
            .set_update_window_open(self.has_native_detached_update_window());
    }

    fn open_or_focus_update_modal(&mut self, ctx: &egui::Context) {
        if self.has_native_detached_update_window() {
            let vp_id = update_window_viewport_id();
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(vp_id, ViewportCommand::Focus);
        } else {
            self.update_modal_open = true;
            self.sync_update_window_flags();
        }
    }

    fn prepare_active_frame_resources(
        &mut self,
        ctx: &egui::Context,
        woke_this_frame: bool,
        is_minimized: bool,
        show_desktop_widget_enabled: bool,
        show_floating_window: bool,
    ) {
        let active_secondary_now =
            has_active_secondary_viewport(show_desktop_widget_enabled, show_floating_window)
                || self.has_native_detached_update_window();
        let suppressed = self.hidden_to_tray || is_minimized;
        if woke_this_frame || !suppressed || active_secondary_now {
            self.ensure_fonts_loaded(ctx);
        }
        if woke_this_frame || !suppressed {
            self.hibernation_purge_level = HibernationPurgeLevel::None;
        } else if self.hibernation_purge_level == HibernationPurgeLevel::FullHibernation {
            self.hibernation_purge_level = HibernationPurgeLevel::MainWindowHiddenOnly;
        }
        self.hibernation_purge_flush_frames = 0;
        self.ui_hibernating.store(false, Ordering::Release);
    }

    fn advance_full_hibernation(
        &mut self,
        ctx: &egui::Context,
        release_window_on_close: bool,
        effective_minimized: bool,
        step_flush: bool,
    ) {
        let minimized_full_hibernation = should_minimized_full_hibernate(
            effective_minimized && !self.hidden_to_tray,
            release_window_on_close,
        );
        let entering_full_hibernation =
            self.hibernation_purge_level != HibernationPurgeLevel::FullHibernation;
        let full_hibernate = self.hidden_to_tray || minimized_full_hibernation;
        if full_hibernate {
            self.purge_resources_for_hibernation(ctx, release_window_on_close);
        }
        if step_flush {
            self.step_hibernation_flush_frame(ctx);
        }
        let was_hibernating = self.ui_hibernating.swap(true, Ordering::AcqRel);
        if full_hibernate && entering_full_hibernation {
            // Entering full hibernation (first minimized frame with `releaseWindowOnClose`, or
            // upgrading from a main-window-only purge after the last secondary viewport closes):
            // fonts/caches were just purged above; run the same settled hidden-paint flushes and
            // delayed working-set trims used by close-to-tray hibernation.
            self.win_ctrl
                .schedule_hibernation_trim(release_window_on_close);
        } else if cfg!(windows) && effective_minimized && !self.hidden_to_tray && !was_hibernating {
            // Collapse any pre-minimize `WaitUntil` repaint timer (e.g. 1000ms telemetry/toast
            // tick) before returning so `eframe` never spins in `ControlFlow::Poll` while iconic.
            self.win_ctrl.schedule_hibernation_trim(false);
        }
    }

    fn finish_hidden_or_minimized_frame(
        &mut self,
        ctx: &egui::Context,
        snap: &UiSnapshot,
        is_minimized: bool,
        woke_this_frame: bool,
    ) -> bool {
        let effective_minimized = self.is_minimized_for_hibernation(is_minimized);
        if woke_this_frame || !(self.hidden_to_tray || effective_minimized) {
            return false;
        }
        let minimized_requested = effective_minimized && !self.hidden_to_tray;
        let release_window_on_close = snap.app_config.release_window_on_close;
        let minimized_wants_full =
            should_minimized_full_hibernate(minimized_requested, release_window_on_close);

        if has_active_secondary_viewport(
            snap.app_config.show_desktop_widget,
            snap.app_config.show_floating_window,
        ) || self.has_native_detached_update_window()
        {
            if self.hidden_to_tray || minimized_wants_full {
                self.purge_main_window_resources(ctx, release_window_on_close);
            }
            // Desktop widget and detached update window run as independent
            // `ViewportClass::Deferred` viewports with their own repaint timers, so root stays at
            // 0Hz while hidden/minimized (avoiding Windows & Linux Wayland `ControlFlow::Poll`
            // spin). Only the Linux X11 immediate floating pill requires periodic root ticks.
            if !cfg!(any(windows, target_os = "macos"))
                && !is_linux_wayland_session()
                && snap.app_config.show_floating_window
            {
                ctx.request_repaint_after(Duration::from_millis(1000));
            }
        } else {
            self.advance_full_hibernation(ctx, release_window_on_close, effective_minimized, false);
        }
        true
    }

    fn is_tray_available(&self) -> bool {
        self.tray_available.load(Ordering::Acquire)
    }

    /// Reads OS `close_requested()` at the very start of `update()` and unconditionally emits
    /// `ViewportCommand::CancelClose` whenever tray-hide is active, before any hibernation/wake
    /// early-return guard can short-circuit the frame.
    fn pre_check_os_close(&self, ctx: &egui::Context, quit_req: bool, disable_tray: bool) -> bool {
        let os_close_requested = ctx.input(|i| i.viewport().close_requested());
        if os_close_requested && !quit_req && self.is_tray_available() && !disable_tray {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        os_close_requested
    }

    fn should_early_return_full_hibernation(
        woke_this_frame: bool,
        hidden_to_tray: bool,
        effective_minimized: bool,
        needs_secondary_viewport: bool,
        quit_req: bool,
        os_close_requested: bool,
    ) -> bool {
        !woke_this_frame
            && (hidden_to_tray || effective_minimized)
            && !needs_secondary_viewport
            && !quit_req
            && !os_close_requested
    }

    fn handle_close_action(
        &mut self,
        ctx: &egui::Context,
        snap: &mut UiSnapshot,
        from_os_close_event: bool,
    ) {
        let tray_available = self.is_tray_available();
        let disable_tray = snap.app_config.disable_tray;
        if tray_available && !disable_tray {
            tracing::info!(
                from_os_close_event,
                release_window_on_close = snap.app_config.release_window_on_close,
                "main window close intercepted: hiding to system tray"
            );
            if from_os_close_event {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
            self.hidden_to_tray = true;
            self.last_wake_at = None;
            self.macos_pending_show_after_resize = false;
            self.command_palette.close();
            self.win_ctrl
                .hide_to_tray(snap.app_config.release_window_on_close);
            self.snapshot.write().hide_window_requested = false;
            snap.hide_window_requested = false;
            let should_hibernate = !has_active_secondary_viewport(
                snap.app_config.show_desktop_widget,
                snap.app_config.show_floating_window,
            ) && !self.has_native_detached_update_window();
            if should_hibernate {
                self.purge_resources_for_hibernation(ctx, snap.app_config.release_window_on_close);
            } else {
                self.purge_main_window_resources(ctx, snap.app_config.release_window_on_close);
            }
            self.ui_hibernating
                .store(should_hibernate, Ordering::Release);
        } else {
            tracing::info!(
                tray_available,
                disable_tray,
                from_os_close_event,
                "main window close exiting application (tray unavailable or disabled)"
            );
            if !self.shutdown_dispatched {
                self.shutdown_dispatched = true;
                let _ = self.cmd_tx.send(CoreCommand::Shutdown);
            }
            if !from_os_close_event {
                self.win_ctrl.request_close();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn wake_main_window(&mut self, ctx: &egui::Context) {
        self.ensure_fonts_loaded(ctx);
        self.hibernation_purge_level = HibernationPurgeLevel::None;
        self.hibernation_purge_flush_frames = 0;

        #[cfg(target_os = "macos")]
        let deferred_show = if let Some(saved_size) = self.macos_pre_hibernate_size {
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(840.0, 560.0)));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(saved_size));
            self.macos_pending_show_after_resize = true;
            true
        } else {
            self.win_ctrl.set_hibernated_shrink(false);
            false
        };
        #[cfg(not(target_os = "macos"))]
        let deferred_show = false;

        if !deferred_show {
            // Restore OS window visibility & focus first, then clear wake request flags so
            // `WindowController::show_and_focus` setting `show_window_requested = true` is consumed once.
            self.win_ctrl.show_and_focus();
        }
        {
            let mut w = self.snapshot.write();
            w.show_window_requested = false;
            w.hide_window_requested = false;
            w.open_command_palette_requested = false;
        }
        self.hidden_to_tray = false;
        self.last_wake_at = Some(Instant::now());
        self.ui_hibernating.store(false, Ordering::Release);
        if deferred_show {
            ctx.request_repaint();
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    fn is_minimized_for_hibernation(&self, is_minimized: bool) -> bool {
        is_minimized
            && !self
                .last_wake_at
                .is_some_and(|t| t.elapsed() < WAKE_MINIMIZE_GRACE)
    }

    fn minimized_grace_repaint_delay(
        &self,
        is_minimized: bool,
        effective_minimized: bool,
        has_secondary_viewport: bool,
        release_window_on_close: bool,
    ) -> Option<Duration> {
        if !is_minimized
            || effective_minimized
            || self.hidden_to_tray
            || has_secondary_viewport
            || !should_minimized_full_hibernate(true, release_window_on_close)
        {
            return None;
        }
        let elapsed = self.last_wake_at?.elapsed();
        WAKE_MINIMIZE_GRACE
            .checked_sub(elapsed)
            .filter(|remaining| !remaining.is_zero())
    }

    fn apply_desktop_widget_actions(
        &mut self,
        ctx: &egui::Context,
        snap: &mut UiSnapshot,
        actions: Vec<DesktopWidgetUiAction>,
    ) -> bool {
        let mut woke = false;
        let mut prefs_dirty = false;
        let mut next_cfg = snap.app_config.clone();

        for action in actions {
            match action {
                DesktopWidgetUiAction::CoreWidget(wa) => {
                    let wakes = wa.wakes_main_window();
                    let _ = self.cmd_tx.send(CoreCommand::ExecuteWidgetAction(wa));
                    if wakes {
                        self.wake_main_window(ctx);
                        woke = true;
                    }
                }
                DesktopWidgetUiAction::SetSize(sz) => {
                    if next_cfg.desktop_widget_size != sz {
                        next_cfg.desktop_widget_size = sz;
                        prefs_dirty = true;
                    }
                }
                DesktopWidgetUiAction::CycleSize => {
                    next_cfg.desktop_widget_size = next_cfg.desktop_widget_size.cycle_next();
                    prefs_dirty = true;
                }
                DesktopWidgetUiAction::SetPinToDesktop(pin) => {
                    if next_cfg.desktop_widget_pin_desktop != pin {
                        next_cfg.desktop_widget_pin_desktop = pin;
                        prefs_dirty = true;
                    }
                }
                DesktopWidgetUiAction::SetLocked(locked) => {
                    if next_cfg.desktop_widget_locked != locked {
                        next_cfg.desktop_widget_locked = locked;
                        prefs_dirty = true;
                    }
                }
                DesktopWidgetUiAction::CloseWidget => {
                    if next_cfg.show_desktop_widget {
                        next_cfg.show_desktop_widget = false;
                        prefs_dirty = true;
                    }
                    self.desktop_widget.close_viewport(ctx, &self.data_dir);
                    self.win_ctrl.set_desktop_widget_open(false);
                    if !cfg!(windows) || !self.hidden_to_tray {
                        ctx.request_repaint();
                    }
                }
            }
        }

        if prefs_dirty {
            snap.app_config = next_cfg.clone();
            {
                let mut w = self.snapshot.write();
                w.app_config = next_cfg.clone();
            }
            let _ = self.cmd_tx.send(prefs_command_from_config(&next_cfg));
            if !cfg!(windows) || !self.hidden_to_tray {
                ctx.request_repaint();
            }
            if !cfg!(windows) && next_cfg.show_desktop_widget {
                ctx.request_repaint_of(desktop_widget_viewport_id());
            }
        }

        woke
    }

    fn apply_external_hide_to_tray(&mut self, ctx: &egui::Context) {
        let (release_window_on_close, has_secondary) = {
            let mut w = self.snapshot.write();
            w.hide_window_requested = false;
            (
                w.app_config.release_window_on_close,
                has_active_secondary_viewport(
                    w.app_config.show_desktop_widget,
                    w.app_config.show_floating_window,
                ) || self.has_native_detached_update_window(),
            )
        };
        self.hidden_to_tray = true;
        self.last_wake_at = None;
        self.macos_pending_show_after_resize = false;
        self.command_palette.close();
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        if !has_secondary {
            self.purge_resources_for_hibernation(ctx, release_window_on_close);
        } else {
            self.purge_main_window_resources(ctx, release_window_on_close);
        }
        self.ui_hibernating.store(!has_secondary, Ordering::Release);
    }

    fn handle_window_lifecycle(&mut self, ctx: &egui::Context, snap: &mut UiSnapshot) -> bool {
        // 1. Check tray/IPC wakeup or command palette requests
        if snap.show_window_requested || snap.open_command_palette_requested {
            let open_palette = snap.open_command_palette_requested;
            snap.show_window_requested = false;
            snap.hide_window_requested = false;
            snap.open_command_palette_requested = false;

            self.wake_main_window(ctx);
            if open_palette {
                self.command_palette.open_fresh();
            }
        } else if snap.hide_window_requested
            && self.is_tray_available()
            && !snap.app_config.disable_tray
        {
            snap.hide_window_requested = false;
            self.apply_external_hide_to_tray(ctx);
        }

        // 2. Check explicit quit request from tray / QuitWithoutCore / RestartApp
        if snap.quit_requested {
            if !self.shutdown_dispatched {
                self.shutdown_dispatched = true;
                let _ = self.cmd_tx.send(CoreCommand::Shutdown);
            }
            self.win_ctrl.request_close();
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return false;
        }

        // 3. Intercept OS window close button -> Close-to-tray zero-repaint hibernation
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested {
            self.handle_close_action(ctx, snap, true);
        }

        true
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context) {
        let mut toggle_palette = false;
        let mut refresh_all = false;

        ctx.input_mut(|input| {
            if input.consume_key(Modifiers::COMMAND, Key::K)
                || input.consume_key(Modifiers::CTRL, Key::K)
            {
                toggle_palette = true;
            }
            if input.consume_key(Modifiers::NONE, Key::F5) {
                refresh_all = true;
            }
        });

        if toggle_palette {
            self.command_palette.toggle();
        }
        if refresh_all {
            let _ = self.cmd_tx.send(CoreCommand::RefreshAll);
        }
    }

    fn render_sidebar(
        &mut self,
        ctx: &egui::Context,
        snap: &UiSnapshot,
        i18n: I18n,
        is_maximized: bool,
    ) {
        let palette = self.palette;
        let frameless = !snap.app_config.use_window_frame;
        let sidebar_w = snap.app_config.sider_width.clamp(190.0, 250.0);

        egui::SidePanel::left("cp_left_navigation_sidebar")
            .exact_width(sidebar_w)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(palette.bg_sidebar).inner_margin(Margin {
                left: 12,
                right: 12,
                top: 6,
                bottom: 12,
            }))
            .show(ctx, |ui| {
                let inner_max = ui.max_rect();
                let panel_outer = Rect::from_min_max(
                    pos2(inner_max.left() - 12.0, inner_max.top() - 6.0),
                    pos2(inner_max.right() + 12.0, inner_max.bottom() + 12.0),
                );
                let border_x = panel_outer.right() - 0.5;
                ui.painter().line_segment(
                    [
                        pos2(border_x, panel_outer.top()),
                        pos2(border_x, panel_outer.bottom()),
                    ],
                    Stroke::new(1.0_f32, palette.border_subtle),
                );

                // Fixed-height bottom telemetry & mini live traffic chart footer
                egui::TopBottomPanel::bottom("cp_sidebar_status_footer")
                    .resizable(false)
                    .show_separator_line(false)
                    .exact_height(132.0)
                    .frame(Frame::NONE.inner_margin(Margin {
                        left: 0,
                        right: 0,
                        top: 6,
                        bottom: 0,
                    }))
                    .show_inside(ui, |ui| {
                        if render_sidebar_traffic_footer_card(ui, snap, &palette, i18n).clicked() {
                            self.current_page = NavPage::TrafficLogs;
                        }
                    });

                // Top brand header: draggable left zone (mascot + title + Sky version pill) + refined update button
                let brand_row_w = ui.available_width();
                let (brand_full_rect, _) =
                    ui.allocate_exact_size(vec2(brand_row_w, 42.0), Sense::hover());
                let upd_btn_size = 26.0;
                let upd_btn_rect = Rect::from_min_size(
                    pos2(
                        brand_full_rect.right() - upd_btn_size,
                        brand_full_rect.center().y - upd_btn_size * 0.5,
                    ),
                    vec2(upd_btn_size, upd_btn_size),
                );
                let brand_rect = Rect::from_min_max(
                    brand_full_rect.min,
                    pos2(
                        (upd_btn_rect.left() - 6.0).max(brand_full_rect.left() + 60.0),
                        brand_full_rect.bottom(),
                    ),
                );
                let brand_sense = if frameless {
                    Sense::click_and_drag()
                } else {
                    Sense::hover()
                };
                let brand_resp =
                    ui.interact(brand_rect, Id::new("cp_brand_drag_area"), brand_sense);
                if frameless {
                    if brand_resp.drag_started_by(PointerButton::Primary) {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                    if brand_resp.double_clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                    }
                }
                if ui.is_rect_visible(brand_rect) {
                    let painter = ui.painter_at(brand_rect);
                    let mascot_r = 16.0;
                    let mascot_center =
                        pos2(brand_rect.left() + mascot_r + 1.0, brand_rect.center().y);
                    paint_mascot_badge(&painter, mascot_center, mascot_r, 0.0, &palette);

                    let text_left = brand_rect.left() + mascot_r * 2.0 + 10.0;
                    let max_text_w = (brand_rect.right() - text_left).max(40.0);

                    let title_galley = WidgetText::from(
                        RichText::new(i18n.tr(TextKey::AppTitle))
                            .size(FONT_TITLE)
                            .strong()
                            .color(palette.text_primary),
                    )
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Truncate),
                        max_text_w,
                        TextStyle::Heading,
                    );

                    let raw_ver = snap.display_version.trim().trim_start_matches('v');
                    let ver_label = if raw_ver.is_empty() {
                        "Rust v2.0.5".to_string()
                    } else {
                        format!("Rust v{raw_ver}")
                    };
                    let ver_galley = WidgetText::from(
                        RichText::new(ver_label)
                            .size(FONT_MICRO)
                            .strong()
                            .monospace()
                            .color(palette.sky.ink),
                    )
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Truncate),
                        (max_text_w - 12.0).max(28.0),
                        TextStyle::Monospace,
                    );

                    let pill_h = 17.0;
                    let stack_gap = 2.5;
                    let stack_h = title_galley.size().y + stack_gap + pill_h;
                    let top_y = brand_rect.center().y - stack_h * 0.5;

                    painter.galley(
                        pos2(text_left, top_y),
                        title_galley.clone(),
                        palette.text_primary,
                    );

                    let pill_w = (ver_galley.size().x + 12.0).ceil().min(max_text_w);
                    let pill_rect = Rect::from_min_size(
                        pos2(text_left, top_y + title_galley.size().y + stack_gap),
                        vec2(pill_w, pill_h),
                    );
                    painter.rect(
                        pill_rect,
                        CornerRadius::same(9),
                        palette.sky.wash,
                        Stroke::new(1.0_f32, palette.sky.border),
                        StrokeKind::Inside,
                    );
                    painter.galley(
                        pos2(
                            pill_rect.center().x - ver_galley.size().x * 0.5,
                            pill_rect.center().y - ver_galley.size().y * 0.5,
                        ),
                        ver_galley,
                        palette.sky.ink,
                    );
                }

                // Harmonious check-for-updates icon button beside the logo
                let upd_btn_resp =
                    render_brand_update_button(ui, ctx, upd_btn_rect, snap, &palette, i18n);
                if upd_btn_resp.clicked() {
                    match snap.app_update.status {
                        AppUpdateStatus::Checking => {}
                        AppUpdateStatus::Available
                        | AppUpdateStatus::Downloading
                        | AppUpdateStatus::Verifying
                        | AppUpdateStatus::Installing
                        | AppUpdateStatus::ReadyManual => {
                            self.open_or_focus_update_modal(ctx);
                        }
                        AppUpdateStatus::Idle
                        | AppUpdateStatus::UpToDate
                        | AppUpdateStatus::Error => {
                            let _ = self
                                .cmd_tx
                                .send(CoreCommand::CheckAppUpdate { manual: true });
                        }
                    }
                }

                ui.add_space(10.0);

                // 8 primary navigation items with crisp 34px Macaron rows and 3px rhythm
                let nav_items: &[(NavPage, VectorIcon, Option<usize>)] = &[
                    (NavPage::Proxies, VectorIcon::Globe, None),
                    (
                        NavPage::Profiles,
                        VectorIcon::Package,
                        Some(snap.profiles.items.len()),
                    ),
                    (NavPage::Overrides, VectorIcon::Layers, None),
                    (
                        NavPage::Connections,
                        VectorIcon::Activity,
                        Some(snap.connections.connections.len()),
                    ),
                    (NavPage::Rules, VectorIcon::GitBranch, None),
                    (NavPage::Network, VectorIcon::Radar, None),
                    (NavPage::TrafficLogs, VectorIcon::BarChart, None),
                    (NavPage::Settings, VectorIcon::Sliders, None),
                ];

                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for &(page, icon, count_badge) in nav_items {
                        let active = self.current_page == page;
                        if render_sidebar_nav_button(
                            ui,
                            icon,
                            i18n.nav_label(page),
                            count_badge,
                            active,
                            &palette,
                        )
                        .clicked()
                        {
                            self.current_page = page;
                        }
                    }
                });
            });
    }

    fn render_top_header(
        &mut self,
        ctx: &egui::Context,
        snap: &UiSnapshot,
        i18n: I18n,
        is_maximized: bool,
    ) -> (bool, bool) {
        let palette = self.palette;
        let frameless = !snap.app_config.use_window_frame;
        let right_margin: i8 = if frameless { 12 } else { 20 };
        let mut close_clicked = false;
        let mut minimize_clicked = false;

        egui::TopBottomPanel::top("cp_top_status_header")
            .exact_height(48.0)
            .show_separator_line(false)
            .frame(Frame::new().fill(palette.bg_topbar).inner_margin(Margin {
                left: 20,
                right: right_margin,
                top: 9,
                bottom: 9,
            }))
            .show(ctx, |ui| {
                let inner_max = ui.max_rect();
                let header_outer = Rect::from_min_max(
                    pos2(inner_max.left() - 20.0, inner_max.top() - 9.0),
                    pos2(
                        inner_max.right() + f32::from(right_margin),
                        inner_max.bottom() + 9.0,
                    ),
                );
                let border_y = header_outer.bottom() - 0.5;
                ui.painter().line_segment(
                    [
                        pos2(header_outer.left(), border_y),
                        pos2(header_outer.right(), border_y),
                    ],
                    Stroke::new(1.0_f32, palette.border_subtle),
                );

                // Register unoccupied topbar drag/double-click zone BEFORE child buttons so controls
                // naturally receive pointer hits on top while all open titlebar space drags smoothly.
                if frameless {
                    let drag_rect = if is_maximized {
                        header_outer
                    } else {
                        Rect::from_min_max(
                            pos2(header_outer.left(), header_outer.top() + 5.0),
                            pos2(header_outer.right() - 5.0, header_outer.bottom()),
                        )
                    };
                    let drag_resp = ui.interact(
                        drag_rect,
                        Id::new("cp_topbar_window_drag_area"),
                        Sense::click_and_drag(),
                    );
                    if drag_resp.drag_started_by(PointerButton::Primary) {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                    if drag_resp.double_clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                    }
                }

                let sys_text = i18n.tr(TextKey::SysProxy);
                let lang_tag = match snap.app_config.language {
                    AppLanguage::ZhCn => "EN",
                    AppLanguage::EnUs => "中",
                };

                let sys_w = WidgetText::from(RichText::new(sys_text).size(FONT_CAPTION))
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Body,
                    )
                    .size()
                    .x
                    .ceil();
                let tun_w = WidgetText::from(RichText::new("TUN").size(FONT_CAPTION))
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Body,
                    )
                    .size()
                    .x
                    .ceil();
                let lang_txt_w = WidgetText::from(RichText::new(lang_tag).size(FONT_CAPTION))
                    .into_galley(
                        ui,
                        Some(TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Button,
                    )
                    .size()
                    .x;
                let lang_btn_w = (22.0 + lang_txt_w).ceil().max(32.0);

                let tun_pending_auth = snap.tun_pending_auth();
                let tun_auth_pill_lbl = if i18n.is_zh() { "待授权" } else { "Auth" };
                let tun_auth_pill_w = if tun_pending_auth {
                    measure_compact_pill_width(ui, tun_auth_pill_lbl)
                } else {
                    0.0
                };
                let tun_auth_reserve = if tun_pending_auth {
                    6.0 + tun_auth_pill_w
                } else {
                    0.0
                };

                // Exact right control cluster width (pure left_to_right, zero reverse horizontal layout):
                // sys_label + 6 + 36(toggle) + 10 + tun_label + 6 + 36(toggle) [+ 6 + tun_auth_pill]
                // + 10 + 1(div) + 6 + 30(theme) + 4 + lang_btn
                // [+ frameless window controls: 8 + 1(div) + 8 + 28 + 3 + 28 + 3 + 28]
                let win_ctrl_w = if frameless {
                    8.0 + 1.0 + 8.0 + 28.0 + 3.0 + 28.0 + 3.0 + 28.0
                } else {
                    0.0
                };
                let right_w = sys_w
                    + 6.0
                    + 36.0
                    + 10.0
                    + tun_w
                    + 6.0
                    + 36.0
                    + tun_auth_reserve
                    + 10.0
                    + 1.0
                    + 6.0
                    + 30.0
                    + 4.0
                    + lang_btn_w
                    + win_ctrl_w;

                let avail_w = ui.available_width();
                let origin = ui.cursor().min;
                let zone_gap = 10.0;
                // Never clamp `left_w` above the remaining space, so `right_rect` never overflows
                // past the window edge or clips frameless window controls at `840x560`.
                let left_w = (avail_w - right_w - zone_gap).floor().max(0.0);
                let eff_right_w = right_w.min(avail_w.max(0.0));

                let left_rect = Rect::from_min_size(origin, vec2(left_w, CONTROL_HEIGHT));
                let right_rect = Rect::from_min_size(
                    pos2((origin.x + avail_w - eff_right_w).max(origin.x), origin.y),
                    vec2(eff_right_w, CONTROL_HEIGHT),
                );

                // Optional Lavender Macaron app update badge when a newer non-ignored release is available
                let is_latest_ignored = {
                    let ig = snap
                        .app_config
                        .ignored_update_version
                        .trim()
                        .trim_start_matches('v');
                    let lv = snap
                        .app_update
                        .latest_version
                        .as_deref()
                        .or(snap.app_update.release_tag.as_deref())
                        .unwrap_or("")
                        .trim()
                        .trim_start_matches('v');
                    !ig.is_empty() && ig.eq_ignore_ascii_case(lv)
                };
                let update_label =
                    if snap.app_update.status == AppUpdateStatus::Available && !is_latest_ignored {
                        let ver_raw = snap
                            .app_update
                            .latest_version
                            .as_deref()
                            .or(snap.app_update.release_tag.as_deref())
                            .unwrap_or("")
                            .trim()
                            .trim_start_matches('v');
                        Some(if i18n.is_zh() {
                            if ver_raw.is_empty() {
                                "发现新版本".to_string()
                            } else {
                                format!("新版本 v{ver_raw}")
                            }
                        } else if ver_raw.is_empty() {
                            "Update Ready".to_string()
                        } else {
                            format!("Update v{ver_raw}")
                        })
                    } else {
                        None
                    };

                // Left zone: Current page title + Command Palette trigger capsule + optional update pill
                let mut left_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt("cp_top_header_left")
                        .max_rect(left_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                left_ui.set_clip_rect(ui.clip_rect().intersect(left_rect.expand(2.0)));
                left_ui.spacing_mut().item_spacing.x = 0.0;

                left_ui.add(
                    Label::new(
                        RichText::new(i18n.nav_label(self.current_page))
                            .size(FONT_TITLE)
                            .strong()
                            .color(palette.text_primary),
                    )
                    .truncate(),
                );

                let update_pill_w = update_label
                    .as_deref()
                    .map(|lbl| measure_update_pill_width(&left_ui, lbl))
                    .unwrap_or(0.0);
                let update_reserve = if update_label.is_some() {
                    update_pill_w + 8.0
                } else {
                    0.0
                };

                let search_avail = left_ui.available_width() - update_reserve;
                if search_avail >= 108.0 {
                    let trigger_w = (search_avail - 12.0).clamp(96.0, 236.0);
                    left_ui.add_space(12.0);
                    if render_command_palette_trigger(
                        &mut left_ui,
                        trigger_w,
                        i18n.tr(TextKey::SearchCommandHint),
                        &palette,
                    )
                    .clicked()
                    {
                        self.command_palette.open_fresh();
                    }
                } else if search_avail >= 38.0 {
                    left_ui.add_space(8.0);
                    if render_command_palette_trigger(
                        &mut left_ui,
                        CONTROL_HEIGHT,
                        i18n.tr(TextKey::SearchCommandHint),
                        &palette,
                    )
                    .on_hover_text(format!("{} (Ctrl+K)", i18n.tr(TextKey::SearchCommandHint)))
                    .clicked()
                    {
                        self.command_palette.open_fresh();
                    }
                }

                if let Some(ref label) = update_label {
                    let rem = left_ui.available_width();
                    if rem >= 58.0 {
                        left_ui.add_space(8.0);
                        let max_pill_w = (rem - 8.0).max(50.0);
                        let tip = if i18n.is_zh() {
                            "查看新版本更新内容"
                        } else {
                            "View release notes and update"
                        };
                        if render_update_available_pill(&mut left_ui, label, max_pill_w, &palette)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            self.open_or_focus_update_modal(ctx);
                        }
                    }
                }

                // Right zone: Pure left_to_right control cluster (zero reverse horizontal layout)
                let mut right_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt("cp_top_header_right")
                        .max_rect(right_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                right_ui.spacing_mut().item_spacing.x = 0.0;

                // System Proxy label + switch
                let mut sys_on = snap.app_config.sys_proxy.enable;
                right_ui.label(RichText::new(sys_text).size(FONT_CAPTION).color(if sys_on {
                    palette.text_primary
                } else {
                    palette.text_secondary
                }));
                right_ui.add_space(6.0);
                if toggle_switch(&mut right_ui, &mut sys_on, &palette).changed() {
                    let _ = self.cmd_tx.send(CoreCommand::ToggleSystemProxy(sys_on));
                }

                right_ui.add_space(10.0);

                // TUN label + switch (+ warning pill when enabled in config but awaiting authorization)
                let core_op_busy = snap.core_update.installing_clash_rs
                    || snap.core_update.installing_tag.is_some()
                    || snap.core_update.upgrading;
                let mut tun_on = snap.mihomo_config.tun.enable && !tun_pending_auth;
                let tun_tip = if tun_pending_auth {
                    if i18n.is_zh() {
                        "TUN 配置为开启，但当前内核尚未授权（虚拟网卡未启动）。点击开关或「待授权」立即授权，也可在设置中关闭。"
                    } else {
                        "TUN is enabled in config, but the core lacks privileges so TUN is not running. Click to authorize, or turn off in Settings."
                    }
                } else if i18n.is_zh() {
                    "切换 TUN 虚拟网卡模式"
                } else {
                    "Toggle TUN virtual network mode"
                };
                let tun_lbl_col = if tun_pending_auth {
                    palette.peach.ink
                } else if tun_on {
                    palette.text_primary
                } else {
                    palette.text_secondary
                };
                right_ui
                    .label(RichText::new("TUN").size(FONT_CAPTION).color(tun_lbl_col))
                    .on_hover_text(tun_tip);
                right_ui.add_space(6.0);
                right_ui.add_enabled_ui(!core_op_busy, |ui| {
                    if toggle_switch(ui, &mut tun_on, &palette)
                        .on_hover_text(tun_tip)
                        .changed()
                    {
                        if tun_pending_auth {
                            let _ = self.cmd_tx.send(CoreCommand::RequestAdminRestart);
                        } else {
                            let _ = self.cmd_tx.send(CoreCommand::ToggleTun(tun_on));
                        }
                    }
                });
                if tun_pending_auth {
                    right_ui.add_space(6.0);
                    right_ui.add_enabled_ui(!core_op_busy, |ui| {
                        if render_tun_pending_auth_pill(
                            ui,
                            tun_auth_pill_lbl,
                            tun_auth_pill_w,
                            &palette,
                        )
                        .on_hover_text(tun_tip)
                        .clicked()
                        {
                            let _ = self.cmd_tx.send(CoreCommand::RequestAdminRestart);
                        }
                    });
                }

                right_ui.add_space(10.0);

                // 1px x 16px hairline vertical divider
                let (div_rect, _) = right_ui.allocate_exact_size(vec2(1.0, 16.0), Sense::hover());
                right_ui.painter().line_segment(
                    [
                        pos2(div_rect.center().x, div_rect.center().y - 8.0),
                        pos2(div_rect.center().x, div_rect.center().y + 8.0),
                    ],
                    Stroke::new(1.0_f32, palette.border_subtle),
                );

                right_ui.add_space(6.0);

                // 30x30 Theme mode icon ghost button
                let theme_icon = match snap.app_config.app_theme {
                    ThemeMode::System => VectorIcon::Contrast,
                    ThemeMode::Dark => VectorIcon::Moon,
                    ThemeMode::Light => VectorIcon::Sun,
                };
                if icon_ghost_button(&mut right_ui, Some(theme_icon), "", &palette)
                    .on_hover_text(i18n.theme_label(snap.app_config.app_theme))
                    .clicked()
                {
                    let mut cfg = snap.app_config.clone();
                    cfg.app_theme = match cfg.app_theme {
                        ThemeMode::System => ThemeMode::Dark,
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::System,
                    };
                    if let Some(mut w) = self.snapshot.try_write() {
                        w.app_config.app_theme = cfg.app_theme;
                    }
                    let _ = self.cmd_tx.send(prefs_command_from_config(&cfg));
                }

                right_ui.add_space(4.0);

                // 30x30 Language switch ghost button
                if icon_ghost_button(&mut right_ui, None, lang_tag, &palette).clicked() {
                    let mut cfg = snap.app_config.clone();
                    cfg.language = match cfg.language {
                        AppLanguage::ZhCn => AppLanguage::EnUs,
                        AppLanguage::EnUs => AppLanguage::ZhCn,
                    };
                    if let Some(mut w) = self.snapshot.try_write() {
                        w.app_config.language = cfg.language;
                    }
                    let _ = self.cmd_tx.send(prefs_command_from_config(&cfg));
                }

                // Custom frameless window controls (Minimize / Maximize-Restore / Close)
                if frameless {
                    right_ui.add_space(8.0);
                    let (wdiv_rect, _) =
                        right_ui.allocate_exact_size(vec2(1.0, 16.0), Sense::hover());
                    right_ui.painter().line_segment(
                        [
                            pos2(wdiv_rect.center().x, wdiv_rect.center().y - 8.0),
                            pos2(wdiv_rect.center().x, wdiv_rect.center().y + 8.0),
                        ],
                        Stroke::new(1.0_f32, palette.border_subtle),
                    );
                    right_ui.add_space(8.0);

                    let min_tip = if i18n.is_zh() {
                        "最小化"
                    } else {
                        "Minimize"
                    };
                    if render_window_control_button(
                        &mut right_ui,
                        VectorIcon::WindowMinimize,
                        false,
                        &palette,
                    )
                    .on_hover_text(min_tip)
                    .clicked()
                    {
                        self.last_wake_at = None;
                        minimize_clicked = true;
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    }

                    right_ui.add_space(3.0);

                    let max_icon = if is_maximized {
                        VectorIcon::WindowRestore
                    } else {
                        VectorIcon::WindowMaximize
                    };
                    let max_tip = if i18n.is_zh() {
                        if is_maximized {
                            "还原窗口"
                        } else {
                            "最大化"
                        }
                    } else if is_maximized {
                        "Restore"
                    } else {
                        "Maximize"
                    };
                    if render_window_control_button(&mut right_ui, max_icon, false, &palette)
                        .on_hover_text(max_tip)
                        .clicked()
                    {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                    }

                    right_ui.add_space(3.0);

                    let close_tip = if self.is_tray_available() && !snap.app_config.disable_tray {
                        if i18n.is_zh() {
                            "隐藏到系统托盘"
                        } else {
                            "Hide to Tray"
                        }
                    } else if i18n.is_zh() {
                        "关闭窗口"
                    } else {
                        "Close"
                    };
                    if render_window_control_button(
                        &mut right_ui,
                        VectorIcon::Close,
                        true,
                        &palette,
                    )
                    .on_hover_text(close_tip)
                    .clicked()
                    {
                        close_clicked = true;
                    }
                }

                ui.allocate_rect(
                    Rect::from_min_size(origin, vec2(avail_w, CONTROL_HEIGHT)),
                    Sense::hover(),
                );
            });

        (close_clicked, minimize_clicked)
    }

    fn render_central_panel(&mut self, ctx: &egui::Context, snap: &UiSnapshot, i18n: I18n) {
        let palette = self.palette;
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(palette.bg_canvas)
                    .inner_margin(Margin::symmetric(20, 14)),
            )
            .show(ctx, |ui| {
                let inner_max = ui.max_rect();
                let canvas_rect = Rect::from_min_max(
                    pos2(inner_max.left() - 20.0, inner_max.top() - 14.0),
                    pos2(inner_max.right() + 20.0, inner_max.bottom() + 14.0),
                );
                paint_ambient_glows(ui.painter(), canvas_rect, &palette);

                match self.current_page {
                    NavPage::Proxies => {
                        self.proxies_view
                            .show(ui, snap, &palette, i18n, &self.cmd_tx);
                    }
                    NavPage::Profiles => {
                        self.profiles_view
                            .show(ctx, ui, snap, &palette, i18n, &self.cmd_tx);
                    }
                    NavPage::Overrides => {
                        self.overrides_view
                            .show(ctx, ui, snap, &palette, i18n, &self.cmd_tx);
                    }
                    NavPage::Connections => {
                        self.connections_view
                            .show(ctx, ui, snap, &palette, i18n, &self.cmd_tx);
                    }
                    NavPage::Rules => {
                        self.rules_view.show(ui, snap, &palette, i18n, &self.cmd_tx);
                    }
                    NavPage::Network => {
                        self.network_view.show(
                            ui,
                            snap,
                            &palette,
                            i18n,
                            &self.cmd_tx,
                            &self.win_ctrl,
                        );
                    }
                    NavPage::TrafficLogs => {
                        self.traffic_logs_view
                            .show(ui, snap, &palette, i18n, &self.cmd_tx);
                    }
                    NavPage::Settings => {
                        self.settings_view.show(
                            ui,
                            snap,
                            &self.snapshot,
                            &palette,
                            i18n,
                            &self.cmd_tx,
                        );
                    }
                }
            });
    }

    fn render_frameless_resize_borders(&self, ctx: &egui::Context, is_maximized: bool) {
        if is_maximized {
            return;
        }
        let r = ctx.screen_rect();
        const BORDER: f32 = 5.0;
        const CORNER: f32 = 8.0;
        if r.width() <= CORNER * 2.0 + 4.0 || r.height() <= CORNER * 2.0 + 4.0 {
            return;
        }

        // Crisp 1px outer frameless window hairline so light/dark surfaces separate cleanly from desktop
        let outline_painter = ctx.layer_painter(LayerId::new(
            Order::Foreground,
            Id::new("cp_frameless_window_outline"),
        ));
        outline_painter.rect_stroke(
            r,
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, self.palette.border),
            StrokeKind::Inside,
        );

        if self.command_palette.open {
            return;
        }

        let edges: [(&str, Rect, ResizeDirection, CursorIcon); 8] = [
            (
                "nw",
                Rect::from_min_max(
                    pos2(r.left(), r.top()),
                    pos2(r.left() + CORNER, r.top() + CORNER),
                ),
                ResizeDirection::NorthWest,
                CursorIcon::ResizeNwSe,
            ),
            (
                "ne",
                Rect::from_min_max(
                    pos2(r.right() - CORNER, r.top()),
                    pos2(r.right(), r.top() + CORNER),
                ),
                ResizeDirection::NorthEast,
                CursorIcon::ResizeNeSw,
            ),
            (
                "sw",
                Rect::from_min_max(
                    pos2(r.left(), r.bottom() - CORNER),
                    pos2(r.left() + CORNER, r.bottom()),
                ),
                ResizeDirection::SouthWest,
                CursorIcon::ResizeNeSw,
            ),
            (
                "se",
                Rect::from_min_max(
                    pos2(r.right() - CORNER, r.bottom() - CORNER),
                    pos2(r.right(), r.bottom()),
                ),
                ResizeDirection::SouthEast,
                CursorIcon::ResizeNwSe,
            ),
            (
                "n",
                Rect::from_min_max(
                    pos2(r.left() + CORNER, r.top()),
                    pos2(r.right() - CORNER, r.top() + BORDER),
                ),
                ResizeDirection::North,
                CursorIcon::ResizeVertical,
            ),
            (
                "s",
                Rect::from_min_max(
                    pos2(r.left() + CORNER, r.bottom() - BORDER),
                    pos2(r.right() - CORNER, r.bottom()),
                ),
                ResizeDirection::South,
                CursorIcon::ResizeVertical,
            ),
            (
                "w",
                Rect::from_min_max(
                    pos2(r.left(), r.top() + CORNER),
                    pos2(r.left() + BORDER, r.bottom() - CORNER),
                ),
                ResizeDirection::West,
                CursorIcon::ResizeHorizontal,
            ),
            (
                "e",
                Rect::from_min_max(
                    pos2(r.right() - BORDER, r.top() + CORNER),
                    pos2(r.right(), r.bottom() - CORNER),
                ),
                ResizeDirection::East,
                CursorIcon::ResizeHorizontal,
            ),
        ];

        let primary_pressed = ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary));
        for (suffix, edge_rect, dir, cursor) in edges {
            egui::Area::new(Id::new(("cp_frameless_resize_edge", suffix)))
                .order(Order::Foreground)
                .fixed_pos(edge_rect.min)
                .constrain(false)
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let (_, resp) =
                        ui.allocate_exact_size(edge_rect.size(), Sense::click_and_drag());
                    if resp.hovered() || resp.is_pointer_button_down_on() {
                        ctx.set_cursor_icon(cursor);
                    }
                    if primary_pressed && resp.is_pointer_button_down_on() {
                        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
                    }
                });
        }
    }

    fn apply_update_dialog_actions(
        &mut self,
        ctx: &egui::Context,
        snap: &UiSnapshot,
        is_minimized: bool,
        actions: UpdateDialogActions,
    ) -> bool {
        let mut woke_main = false;
        let should_wake_main = self.hidden_to_tray || is_minimized;
        let raw_latest = snap
            .app_update
            .latest_version
            .as_deref()
            .or(snap.app_update.release_tag.as_deref())
            .unwrap_or("")
            .trim()
            .trim_start_matches('v')
            .to_string();

        if actions.open_release_page {
            let _ = self.cmd_tx.send(CoreCommand::OpenReleasePage);
        }
        if actions.open_installer {
            let _ = self.cmd_tx.send(CoreCommand::OpenDownloadedInstaller);
        }
        if actions.start_download {
            let _ = self.cmd_tx.send(CoreCommand::DownloadAndInstallAppUpdate);
            ctx.request_repaint();
        }
        if actions.retry_check {
            let _ = self
                .cmd_tx
                .send(CoreCommand::CheckAppUpdate { manual: true });
            ctx.request_repaint();
        }
        if actions.open_settings {
            self.current_page = NavPage::Settings;
            self.update_modal_open = false;
            self.update_modal_detached = false;
            if should_wake_main {
                self.wake_main_window(ctx);
                woke_main = true;
            }
            self.sync_update_window_flags();
            ctx.request_repaint();
        } else if actions.ignore_version {
            if !raw_latest.is_empty() {
                if let Some(mut w) = self.snapshot.try_write() {
                    w.app_config.ignored_update_version = raw_latest.clone();
                }
                let _ = self
                    .cmd_tx
                    .send(CoreCommand::IgnoreUpdateVersion(Some(raw_latest)));
            }
            self.update_modal_open = false;
            self.update_modal_detached = false;
            self.sync_update_window_flags();
            if !(self.hidden_to_tray || is_minimized) {
                ctx.request_repaint();
            }
        } else if actions.close_skip {
            self.update_modal_open = false;
            self.update_modal_detached = false;
            self.sync_update_window_flags();
            if !(self.hidden_to_tray || is_minimized) {
                ctx.request_repaint();
            }
        } else if actions.toggle_detached {
            self.update_modal_detached = !self.update_modal_detached;
            if self.update_modal_detached {
                self.detached_update
                    .is_embedded
                    .store(false, Ordering::Release);
            } else if should_wake_main {
                self.wake_main_window(ctx);
                woke_main = true;
            }
            self.sync_update_window_flags();
            ctx.request_repaint();
        }
        woke_main
    }

    fn render_detached_update_window(
        &mut self,
        ctx: &egui::Context,
        snap: &UiSnapshot,
        i18n: I18n,
        is_minimized: bool,
    ) -> bool {
        let mut woke_main = false;
        let drained: Vec<UpdateDialogActions> = {
            let mut q = self.detached_update.pending_actions.lock();
            std::mem::take(&mut *q)
        };
        for act in drained {
            if self.apply_update_dialog_actions(ctx, snap, is_minimized, act) {
                woke_main = true;
            }
        }

        if !(self.update_modal_open && self.update_modal_detached) {
            self.sync_update_window_flags();
            return woke_main;
        }

        self.detached_update.root_hidden_or_min.store(
            self.hidden_to_tray || self.is_minimized_for_hibernation(is_minimized),
            Ordering::Release,
        );
        self.sync_update_window_flags();

        let vp_id = update_window_viewport_id();
        let builder = egui::ViewportBuilder::default()
            .with_title(if i18n.is_zh() {
                "Clash Macaron 更新"
            } else {
                "Clash Macaron Update"
            })
            .with_inner_size([540.0, 560.0])
            .with_min_inner_size([440.0, 440.0])
            .with_resizable(true)
            .with_decorations(true);

        let snapshot_clone = Arc::clone(&self.snapshot);
        let cmd_tx_clone = self.cmd_tx.clone();
        let win_ctrl_clone = Arc::clone(&self.win_ctrl);
        let state_clone = self.detached_update.clone();

        ctx.show_viewport_deferred(vp_id, builder, move |vp_ctx, class| {
            render_detached_update_viewport_frame(
                vp_ctx,
                class,
                &snapshot_clone,
                &cmd_tx_clone,
                &win_ctrl_clone,
                &state_clone,
            );
        });

        woke_main
    }

    fn render_update_modal(
        &mut self,
        ctx: &egui::Context,
        snap: &UiSnapshot,
        i18n: I18n,
        is_minimized: bool,
    ) {
        if !self.update_modal_open {
            self.update_modal_detached = false;
            self.sync_update_window_flags();
            return;
        }
        if self.update_modal_detached {
            return;
        }
        let palette = self.palette;
        let mut actions = UpdateDialogActions::default();

        let screen = ctx.available_rect();
        if !is_update_modal_screen_usable(screen) {
            return;
        }
        let esc_pressed = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        // Account for outer card padding (20 * 2) + 1px border on each side.
        let modal_w = (screen.width() - 32.0 - 42.0).clamp(260.0, 520.0);
        let max_notes_cap = (screen.height() - 280.0).clamp(90.0, 320.0);
        let max_card_h = (screen.height() - 56.0).max(160.0);
        let card_outer_w = modal_w + 42.0;
        let card_outer_h = max_card_h + 42.0;

        // Translucent backdrop scrim
        let scrim_resp = egui::Area::new(Id::new("cp_update_modal_scrim"))
            .order(Order::Foreground)
            .movable(false)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(
                        palette.text_primary.r(),
                        palette.text_primary.g(),
                        palette.text_primary.b(),
                        if palette.is_dark { 115 } else { 58 },
                    ),
                );
                resp
            })
            .inner;

        actions.close_skip = esc_pressed || scrim_resp.clicked();

        egui::Area::new(Id::new("cp_update_modal_card"))
            .order(Order::Foreground)
            .movable(false)
            .constrain_to(screen)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                // The Area's own available width is capped by its previous frame size. Allocate the
                // intended card width explicitly so a tiny frame (e.g. macOS 64x64 hibernation
                // shrink) can never trap the card at a collapsed width on later frames.
                ui.allocate_ui_with_layout(
                    vec2(card_outer_w, card_outer_h),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        Frame::new()
                            .fill(palette.bg_panel)
                            .stroke(Stroke::new(1.0_f32, palette.border_strong))
                            .corner_radius(CornerRadius::same(16))
                            .shadow(egui::epaint::Shadow {
                                offset: [0, 10],
                                blur: 28,
                                spread: 0,
                                color: Color32::from_black_alpha(if palette.is_dark {
                                    110
                                } else {
                                    32
                                }),
                            })
                            .inner_margin(Margin::same(20))
                            .show(ui, |ui| {
                                ScrollArea::vertical()
                                    .id_salt("cp_update_modal_outer_scroll")
                                    .max_width(modal_w)
                                    .max_height(max_card_h)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        let inner_w = ui.available_width().min(modal_w).max(120.0);
                                        let out = render_update_dialog_body(
                                            ui,
                                            snap,
                                            &palette,
                                            i18n,
                                            inner_w,
                                            Some(max_notes_cap),
                                            false,
                                            false,
                                            true,
                                        );
                                        actions.merge(out);
                                    });
                            });
                    },
                );
            });

        let _ = self.apply_update_dialog_actions(ctx, snap, is_minimized, actions);
    }

    fn render_toasts(&mut self, ctx: &egui::Context, snap: &UiSnapshot) {
        let now_ms = current_unix_ms();
        let palette = self.palette;

        // Auto-expire local toast
        if let Some(ref local) = self.local_toast {
            if now_ms >= local.expires_unix_ms {
                self.local_toast = None;
            }
        }

        // Prune dismissed IDs no longer in snapshot
        self.dismissed_toast_ids
            .retain(|id| snap.toasts.iter().any(|t| &t.id == id));

        // Auto-dismiss snapshot toasts older than 4.5s
        let mut active_toasts: Vec<&ToastMessage> = Vec::new();
        for toast in &snap.toasts {
            if self.dismissed_toast_ids.contains(&toast.id) {
                continue;
            }
            if toast.created_unix_ms > 0 && now_ms.saturating_sub(toast.created_unix_ms) > 4500 {
                self.dismissed_toast_ids.insert(toast.id);
                let _ = self.cmd_tx.send(CoreCommand::DismissToast(toast.id));
                continue;
            }
            active_toasts.push(toast);
        }

        if active_toasts.is_empty() && self.local_toast.is_none() {
            return;
        }

        let mut manual_dismiss: Vec<u64> = Vec::new();
        let mut clear_local = false;

        egui::Area::new(Id::new("cp_toast_notification_stack"))
            .order(Order::Tooltip)
            .movable(false)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -18.0))
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    if let Some(ref local) = self.local_toast {
                        if render_single_toast_card(
                            ui,
                            ("cp_toast_local", 0u64),
                            ToastLevel::Success,
                            &local.text,
                            &palette,
                        ) {
                            clear_local = true;
                        }
                    }

                    for toast in active_toasts.iter().rev().take(4) {
                        if render_single_toast_card(
                            ui,
                            ("cp_toast_snap", toast.id),
                            toast.level,
                            &toast.text,
                            &palette,
                        ) {
                            manual_dismiss.push(toast.id);
                        }
                    }
                });
            });

        if clear_local {
            self.local_toast = None;
        }
        for id in manual_dismiss {
            self.dismissed_toast_ids.insert(id);
            let _ = self.cmd_tx.send(CoreCommand::DismissToast(id));
        }
    }
}

impl eframe::App for ClashPartyNativeApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(self.palette.bg_canvas).to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (
            show_window_req,
            hide_window_req,
            open_palette_req,
            quit_req,
            show_floating_window,
            show_desktop_widget_enabled,
            disable_tray,
            release_window_on_close,
        ) = {
            let s = self.snapshot.read();
            (
                s.show_window_requested,
                s.hide_window_requested,
                s.open_command_palette_requested,
                s.quit_requested,
                s.app_config.show_floating_window,
                s.app_config.show_desktop_widget,
                s.app_config.disable_tray,
                s.app_config.release_window_on_close,
            )
        };
        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let os_close_requested = self.pre_check_os_close(ctx, quit_req, disable_tray);
        let mut woke_this_frame = show_window_req || open_palette_req;

        if self.macos_pending_show_after_resize
            && !self.hidden_to_tray
            && !quit_req
            && !os_close_requested
        {
            if hide_window_req && self.is_tray_available() && !disable_tray {
                self.macos_pending_show_after_resize = false;
                woke_this_frame = false;
            } else {
                // Skip full UI layout until AppKit expands `inner_rect` past the 64x64 shrink
                // (bounded by 250 ms so a window that refuses to resize can never stay hidden).
                let cur_size = ctx.input(|i| {
                    i.viewport()
                        .inner_rect
                        .map(|r| r.size())
                        .unwrap_or_else(|| i.screen_rect().size())
                });
                let timed_out = self
                    .last_wake_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
                if !timed_out && (cur_size.x < 320.0 || cur_size.y < 240.0) {
                    ctx.request_repaint_after(Duration::from_millis(16));
                    return;
                }
                self.macos_pending_show_after_resize = false;
                self.macos_pre_hibernate_size = None;
                self.win_ctrl.set_hibernated_shrink(false);
                self.win_ctrl.show_and_focus();
                self.snapshot.write().show_window_requested = false;
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
                woke_this_frame = true;
            }
        }

        if woke_this_frame && (show_window_req || open_palette_req) {
            self.wake_main_window(ctx);
            if open_palette_req {
                self.command_palette.open_fresh();
            }
        } else if hide_window_req && self.is_tray_available() && !disable_tray {
            self.apply_external_hide_to_tray(ctx);
        }

        let effective_minimized = self.is_minimized_for_hibernation(is_minimized);
        let needs_secondary_viewport =
            has_active_secondary_viewport(show_desktop_widget_enabled, show_floating_window)
                || self.desktop_widget.is_open()
                || self.has_native_detached_update_window();
        if let Some(remaining) = self.minimized_grace_repaint_delay(
            is_minimized,
            effective_minimized,
            needs_secondary_viewport,
            release_window_on_close,
        ) {
            // A system-titlebar minimize shortly after waking lands inside the wake grace window;
            // hidden flush pulses may finish before the grace expires, so request one frame at
            // grace expiry to enter full hibernation even on pages without periodic heartbeats.
            ctx.request_repaint_after(remaining);
        }
        if Self::should_early_return_full_hibernation(
            woke_this_frame,
            self.hidden_to_tray,
            effective_minimized,
            needs_secondary_viewport,
            quit_req,
            os_close_requested,
        ) {
            self.advance_full_hibernation(ctx, release_window_on_close, effective_minimized, true);
            return;
        }
        self.prepare_active_frame_resources(
            ctx,
            woke_this_frame,
            effective_minimized,
            show_desktop_widget_enabled,
            show_floating_window,
        );

        let mut snap = self.snapshot.read().clone();
        if snap.show_window_requested || snap.open_command_palette_requested {
            woke_this_frame = true;
        }

        if !self.handle_window_lifecycle(ctx, &mut snap) {
            return;
        }

        self.sync_theme_if_needed(ctx, snap.app_config.app_theme);
        self.sync_window_frame_if_needed(ctx, snap.app_config.use_window_frame);
        let i18n = I18n::new(snap.app_config.language);
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        // Fallback floating pill viewport for non-Windows (no-op on Windows where native Win32 capsule runs)
        let pill_action = show_floating_pill(ctx, &snap, &self.palette, i18n, &self.cmd_tx);
        if pill_action.closed {
            snap.app_config.show_floating_window = false;
            if let Some(mut w) = self.snapshot.try_write() {
                w.app_config.show_floating_window = false;
            }
        }
        self.sync_floating_pill_native_layer(ctx, snap.app_config.show_floating_window);
        if apply_pill_action(pill_action, &self.cmd_tx) {
            self.wake_main_window(ctx);
            woke_this_frame = true;
        }

        // Shadowrocket-inspired Macaron Desktop Widget secondary deferred viewport
        let widget_actions = show_desktop_widget(
            ctx,
            &snap,
            &self.snapshot,
            &self.cmd_tx,
            &self.palette,
            i18n,
            &self.data_dir,
            &mut self.desktop_widget,
            &self.win_ctrl,
        );
        if !widget_actions.is_empty()
            && self.apply_desktop_widget_actions(ctx, &mut snap, widget_actions)
        {
            woke_this_frame = true;
        }
        self.win_ctrl
            .set_desktop_widget_open(self.desktop_widget.is_open());

        // Detached update window must register before early-return hibernation so hiding or
        // minimizing the main window never omits `show_viewport_deferred` and destroys it.
        if !self.update_modal_open {
            self.update_modal_detached = false;
            self.sync_update_window_flags();
        } else if (self.update_modal_detached
            || !self.detached_update.pending_actions.lock().is_empty())
            && self.render_detached_update_window(ctx, &snap, i18n, is_minimized)
        {
            woke_this_frame = true;
        }

        // Zero-repaint hibernation when main window is closed to tray or minimized
        if self.finish_hidden_or_minimized_frame(ctx, &snap, is_minimized, woke_this_frame) {
            return;
        }

        self.handle_global_shortcuts(ctx);

        self.render_sidebar(ctx, &snap, i18n, is_maximized);
        let (custom_close_clicked, custom_minimize_clicked) =
            self.render_top_header(ctx, &snap, i18n, is_maximized);
        self.render_central_panel(ctx, &snap, i18n);

        if custom_close_clicked {
            self.handle_close_action(ctx, &mut snap, false);
        } else if custom_minimize_clicked && cfg!(windows) {
            self.win_ctrl.schedule_hibernation_trim(false);
        }

        let palette = self.palette;

        // Global Ctrl+K Command Palette modal
        match self.command_palette.show(ctx, &snap, &palette, i18n) {
            PaletteOutcome::None => {}
            PaletteOutcome::DispatchCommand(cmd) => {
                if let CoreCommand::UpdateAppPreferences {
                    silent_start,
                    use_window_frame,
                    show_floating_window,
                    show_desktop_widget,
                    desktop_widget_size,
                    desktop_widget_pin_desktop,
                    desktop_widget_locked,
                    release_window_on_close,
                    ..
                } = *cmd
                {
                    if let Some(mut w) = self.snapshot.try_write() {
                        w.app_config.silent_start = silent_start;
                        w.app_config.use_window_frame = use_window_frame;
                        w.app_config.show_floating_window = show_floating_window;
                        w.app_config.show_desktop_widget = show_desktop_widget;
                        w.app_config.desktop_widget_size = desktop_widget_size;
                        w.app_config.desktop_widget_pin_desktop = desktop_widget_pin_desktop;
                        w.app_config.desktop_widget_locked = desktop_widget_locked;
                        w.app_config.release_window_on_close = release_window_on_close;
                    }
                    self.sync_window_frame_if_needed(ctx, use_window_frame);
                }
                let _ = self.cmd_tx.send(*cmd);
            }
            PaletteOutcome::DispatchBatch(cmds) => {
                for cmd in cmds {
                    let _ = self.cmd_tx.send(cmd);
                }
            }
            PaletteOutcome::DispatchAndNavigate { command, page } => {
                let _ = self.cmd_tx.send(*command);
                self.current_page = page;
            }
            PaletteOutcome::Navigate(page) => {
                self.current_page = page;
            }
            PaletteOutcome::CopiedText(ref copied) => {
                let _ = self.win_ctrl.copy_to_clipboard(copied);
                self.local_toast = Some(LocalUiToast {
                    text: i18n.tr(TextKey::CopiedToClipboard).to_string(),
                    expires_unix_ms: current_unix_ms() + 3000,
                });
            }
        }

        // Invisible 5px 8-way resize overlay + 1px hairline border when frameless on Windows/Linux
        // (macOS keeps native `NSWindowStyleMaskTitled` rounded outer corners and native resize handles)
        if !cfg!(target_os = "macos") && !snap.app_config.use_window_frame {
            self.render_frameless_resize_borders(ctx, is_maximized);
        }

        // Auto-open the update dialog when a check finds an update (held back while hidden to tray)
        if !self.hidden_to_tray
            && snap.app_update.popup_seq > self.seen_update_popup_seq
            && snap.app_update.status == AppUpdateStatus::Available
        {
            self.seen_update_popup_seq = snap.app_update.popup_seq;
            self.open_or_focus_update_modal(ctx);
        }

        // Update available / release notes modal dialog
        self.render_update_modal(ctx, &snap, i18n, is_minimized);

        // Bottom-right auto-dismissing Toast notification stack
        self.render_toasts(ctx, &snap);

        // Gentle 1s heartbeat only while live-telemetry pages, secondary viewports, or toasts are active
        let has_toasts = !snap.toasts.is_empty() || self.local_toast.is_some();
        let checking_update = snap.app_update.status == AppUpdateStatus::Checking;
        let downloading_update = matches!(
            snap.app_update.status,
            AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing
        );
        if (!self.hidden_to_tray
            && !custom_minimize_clicked
            && (has_toasts
                || checking_update
                || downloading_update
                || matches!(
                    self.current_page,
                    NavPage::Connections
                        | NavPage::Network
                        | NavPage::TrafficLogs
                        | NavPage::Settings
                )))
            || has_active_secondary_viewport(
                snap.app_config.show_desktop_widget,
                snap.app_config.show_floating_window,
            )
        {
            ctx.request_repaint_after(Duration::from_millis(if checking_update {
                if snap.app_config.disable_animations {
                    250
                } else {
                    32
                }
            } else if downloading_update {
                120
            } else {
                1000
            }));
        }
    }
}

fn paint_rotated_update_arrows(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    angle: f32,
    color: Color32,
) {
    let stroke = Stroke::new((radius * 0.22).clamp(1.25, 1.85), color);
    let arc_count = 10usize;
    for base in [0.0_f32, std::f32::consts::PI] {
        let start = base + angle + 0.35;
        let end = base + angle + std::f32::consts::PI - 0.55;
        let pts: Vec<Pos2> = (0..=arc_count)
            .map(|i| {
                let t = start + (end - start) * (i as f32 / arc_count as f32);
                pos2(center.x + radius * t.cos(), center.y + radius * t.sin())
            })
            .collect();
        if let Some(&tip) = pts.last() {
            let tangent = end + std::f32::consts::FRAC_PI_2;
            let wing = radius * 0.44;
            let left = pos2(
                tip.x - wing * (tangent - 0.72).cos(),
                tip.y - wing * (tangent - 0.72).sin(),
            );
            let right = pos2(
                tip.x - wing * (tangent + 0.72).cos(),
                tip.y - wing * (tangent + 0.72).sin(),
            );
            painter.add(Shape::line(pts, stroke));
            painter.add(Shape::line(vec![left, tip, right], stroke));
        }
    }
}

fn format_update_checked_ago(last_ms: u64, is_zh: bool) -> Option<String> {
    if last_ms == 0 {
        return None;
    }
    let now_ms = current_unix_ms();
    let elapsed_s = now_ms.saturating_sub(last_ms) / 1000;
    Some(if elapsed_s < 60 {
        if is_zh {
            "刚刚检查".to_string()
        } else {
            "Checked just now".to_string()
        }
    } else if elapsed_s < 3600 {
        let mins = elapsed_s / 60;
        if is_zh {
            format!("{mins} 分钟前检查")
        } else {
            format!("Checked {mins}m ago")
        }
    } else {
        let hrs = elapsed_s / 3600;
        if is_zh {
            format!("{hrs} 小时前检查")
        } else {
            format!("Checked {hrs}h ago")
        }
    })
}

fn render_brand_update_button(
    ui: &mut Ui,
    ctx: &egui::Context,
    rect: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
) -> egui::Response {
    let is_zh = i18n.is_zh();
    let upd = &snap.app_update;
    let is_ignored_avail = {
        let ig = snap
            .app_config
            .ignored_update_version
            .trim()
            .trim_start_matches('v');
        let lv = upd
            .latest_version
            .as_deref()
            .or(upd.release_tag.as_deref())
            .unwrap_or("")
            .trim()
            .trim_start_matches('v');
        upd.status == AppUpdateStatus::Available && !ig.is_empty() && ig.eq_ignore_ascii_case(lv)
    };
    let resp = ui.interact(rect, Id::new("cp_brand_check_update_btn"), Sense::click());
    let hovered = resp.hovered() || resp.has_focus();

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let center = rect.center();
        let radius = rect.width().min(rect.height()) * 0.5;

        let (bg, border, icon_col) = match upd.status {
            AppUpdateStatus::Available if !is_ignored_avail => (
                if hovered {
                    tint_fill(palette.lavender.ink, 0.22)
                } else {
                    palette.lavender.wash
                },
                palette.lavender.border,
                palette.lavender.ink,
            ),
            AppUpdateStatus::Checking => (
                palette.lavender.wash,
                palette.lavender.border,
                palette.lavender.ink,
            ),
            AppUpdateStatus::Downloading
            | AppUpdateStatus::Verifying
            | AppUpdateStatus::Installing => {
                (palette.sky.wash, palette.sky.border, palette.sky.ink)
            }
            AppUpdateStatus::ReadyManual => {
                (palette.mint.wash, palette.mint.border, palette.mint.ink)
            }
            AppUpdateStatus::Error => (
                if hovered {
                    palette.sakura.wash
                } else {
                    Color32::TRANSPARENT
                },
                if hovered {
                    palette.sakura.border
                } else {
                    Color32::TRANSPARENT
                },
                palette.sakura.ink,
            ),
            AppUpdateStatus::Idle | AppUpdateStatus::UpToDate | AppUpdateStatus::Available => (
                if hovered {
                    palette.bg_card_hover
                } else {
                    tint_fill(palette.sky.ink, 0.06)
                },
                if hovered {
                    palette.border_strong
                } else {
                    Color32::TRANSPARENT
                },
                if hovered {
                    palette.accent_primary
                } else {
                    palette.text_muted
                },
            ),
        };

        painter.circle(center, radius, bg, Stroke::new(1.0_f32, border));

        match upd.status {
            AppUpdateStatus::Available if !is_ignored_avail => {
                paint_icon(
                    painter,
                    Rect::from_center_size(center, vec2(12.5, 12.5)),
                    VectorIcon::Download,
                    icon_col,
                );
                let dot_pos = pos2(rect.right() - 4.0, rect.top() + 4.0);
                painter.circle(
                    dot_pos,
                    3.6,
                    palette.sakura.ink,
                    Stroke::new(1.2_f32, palette.bg_sidebar),
                );
            }
            AppUpdateStatus::Checking => {
                let angle = if snap.app_config.disable_animations {
                    0.0
                } else {
                    (ctx.input(|i| i.time) as f32 * 5.2) % std::f32::consts::TAU
                };
                paint_rotated_update_arrows(painter, center, 6.2, angle, icon_col);
            }
            AppUpdateStatus::Downloading
            | AppUpdateStatus::Verifying
            | AppUpdateStatus::Installing => {
                let ratio = if upd.asset_size > 0 {
                    (upd.downloaded_bytes as f32 / upd.asset_size as f32).clamp(0.08, 1.0)
                } else {
                    0.35
                };
                let start = -std::f32::consts::FRAC_PI_2;
                let end = start + std::f32::consts::TAU * ratio;
                let ring_pts: Vec<Pos2> = (0..=20)
                    .map(|i| {
                        let t = start + (end - start) * (i as f32 / 20.0);
                        pos2(
                            center.x + (radius - 1.5) * t.cos(),
                            center.y + (radius - 1.5) * t.sin(),
                        )
                    })
                    .collect();
                painter.add(Shape::line(ring_pts, Stroke::new(2.0_f32, palette.sky.ink)));
                paint_icon(
                    painter,
                    Rect::from_center_size(center, vec2(11.5, 11.5)),
                    VectorIcon::Download,
                    icon_col,
                );
            }
            AppUpdateStatus::ReadyManual => {
                paint_icon(
                    painter,
                    Rect::from_center_size(center, vec2(13.0, 13.0)),
                    VectorIcon::CheckCircle,
                    icon_col,
                );
            }
            _ => {
                paint_rotated_update_arrows(painter, center, 6.0, 0.0, icon_col);
            }
        }
    }

    let ago = format_update_checked_ago(upd.last_checked_unix_ms, is_zh);
    let tip = match upd.status {
        AppUpdateStatus::Checking => {
            if is_zh {
                "正在检查更新...".to_string()
            } else {
                "Checking for updates...".to_string()
            }
        }
        AppUpdateStatus::Available => {
            let ver = upd
                .latest_version
                .as_deref()
                .unwrap_or("")
                .trim()
                .trim_start_matches('v');
            if is_zh {
                if ver.is_empty() {
                    "发现新版本，点击查看更新内容".to_string()
                } else {
                    format!("发现新版本 v{ver}，点击查看更新内容")
                }
            } else if ver.is_empty() {
                "Update available. Click to view release notes".to_string()
            } else {
                format!("Update v{ver} available. Click to view release notes")
            }
        }
        AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing => {
            if is_zh {
                "正在更新，点击查看进度".to_string()
            } else {
                "Update in progress. Click to view details".to_string()
            }
        }
        AppUpdateStatus::ReadyManual => {
            if is_zh {
                "更新包已就绪，点击查看".to_string()
            } else {
                "Update package ready. Click to view".to_string()
            }
        }
        AppUpdateStatus::Error => {
            if is_zh {
                "上次检查更新失败，点击重试".to_string()
            } else {
                "Last update check failed. Click to retry".to_string()
            }
        }
        AppUpdateStatus::UpToDate => {
            let base = if is_zh {
                "当前已是最新版本，点击重新检查"
            } else {
                "Up to date. Click to check again"
            };
            match ago {
                Some(a) => format!("{base} ({a})"),
                None => base.to_string(),
            }
        }
        AppUpdateStatus::Idle => {
            let base = if is_zh {
                "检查更新"
            } else {
                "Check for updates"
            };
            match ago {
                Some(a) => format!("{base} ({a})"),
                None => base.to_string(),
            }
        }
    };

    resp.on_hover_text(tip)
        .on_hover_cursor(CursorIcon::PointingHand)
}

#[derive(Clone, Default)]
struct UpdateDialogActions {
    close_skip: bool,
    ignore_version: bool,
    start_download: bool,
    open_release_page: bool,
    open_installer: bool,
    open_settings: bool,
    retry_check: bool,
    toggle_detached: bool,
}

impl UpdateDialogActions {
    fn merge(&mut self, other: Self) {
        self.close_skip |= other.close_skip;
        self.ignore_version |= other.ignore_version;
        self.start_download |= other.start_download;
        self.open_release_page |= other.open_release_page;
        self.open_installer |= other.open_installer;
        self.open_settings |= other.open_settings;
        self.retry_check |= other.retry_check;
        self.toggle_detached |= other.toggle_detached;
    }
}

fn render_detached_update_viewport_frame(
    vp_ctx: &egui::Context,
    class: egui::ViewportClass,
    snapshot_lock: &Arc<RwLock<UiSnapshot>>,
    cmd_tx: &UnboundedSender<CoreCommand>,
    win_ctrl: &Arc<dyn WindowController>,
    state: &DetachedUpdateState,
) {
    let is_embedded = class == egui::ViewportClass::Embedded;
    state.is_embedded.store(is_embedded, Ordering::Release);
    if is_embedded {
        win_ctrl.set_update_window_open(false);
    }

    if !state.open.load(Ordering::Acquire) || !state.detached.load(Ordering::Acquire) {
        win_ctrl.set_update_window_open(false);
        let root_hidden = state.root_hidden_or_min.load(Ordering::Acquire);
        if !is_embedded {
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            vp_ctx.send_viewport_cmd(ViewportCommand::Close);
            if root_hidden {
                win_ctrl.flush_hidden_root_after_secondary_close();
            } else {
                vp_ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        } else if !root_hidden {
            vp_ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        return;
    }

    if is_embedded && state.root_hidden_or_min.load(Ordering::Acquire) {
        return;
    }

    let snap_now = snapshot_lock.read().clone();
    let is_dark = resolve_is_dark(snap_now.app_config.app_theme, vp_ctx.system_theme());
    let palette = ThemePalette::for_dark_flag(is_dark);
    let i18n = I18n::new(snap_now.app_config.language);
    let mut actions = UpdateDialogActions::default();

    if is_embedded {
        let screen = vp_ctx.available_rect();
        if !is_update_modal_screen_usable(screen) {
            return;
        }
        let modal_w = (screen.width() - 74.0)
            .min(520.0)
            .max(200.0_f32.min((screen.width() - 42.0).max(120.0)));
        let max_notes_cap = (screen.height() - 280.0).clamp(90.0, 320.0);
        let max_card_h = (screen.height() - 56.0).max(160.0);
        let card_outer_w = modal_w + 42.0;
        let card_outer_h = max_card_h + 42.0;
        let esc_pressed = vp_ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let scrim_resp = egui::Area::new(Id::new("cp_update_modal_scrim"))
            .order(Order::Foreground)
            .movable(false)
            .fixed_pos(screen.min)
            .show(vp_ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(
                        palette.text_primary.r(),
                        palette.text_primary.g(),
                        palette.text_primary.b(),
                        if palette.is_dark { 115 } else { 58 },
                    ),
                );
                resp
            })
            .inner;
        actions.close_skip = esc_pressed || scrim_resp.clicked();
        egui::Area::new(Id::new("cp_update_modal_card"))
            .order(Order::Foreground)
            .movable(false)
            .constrain_to(screen)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(vp_ctx, |ui| {
                ui.allocate_ui_with_layout(
                    vec2(card_outer_w, card_outer_h),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        Frame::new()
                            .fill(palette.bg_panel)
                            .stroke(Stroke::new(1.0_f32, palette.border_strong))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(Margin::same(20))
                            .show(ui, |ui| {
                                ScrollArea::vertical()
                                    .id_salt("cp_update_embedded_outer_scroll")
                                    .max_width(modal_w)
                                    .max_height(max_card_h)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        let inner_w = ui.available_width().min(modal_w).max(120.0);
                                        let out = render_update_dialog_body(
                                            ui,
                                            &snap_now,
                                            &palette,
                                            i18n,
                                            inner_w,
                                            Some(max_notes_cap),
                                            false,
                                            false,
                                            false,
                                        );
                                        actions.merge(out);
                                    });
                            });
                    },
                );
            });
    } else if vp_ctx.input(|i| i.viewport().close_requested())
        || vp_ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        actions.close_skip = true;
    } else {
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(palette.bg_panel)
                    .inner_margin(Margin::same(18)),
            )
            .show(vp_ctx, |ui| {
                let dialog_w = ui.available_width().max(260.0);
                let avail_h = ui.available_height();
                ScrollArea::vertical()
                    .id_salt("cp_update_detached_outer_scroll")
                    .max_width(dialog_w)
                    .max_height(avail_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let inner_w = ui.available_width().max(260.0);
                        let out = render_update_dialog_body(
                            ui, &snap_now, &palette, i18n, inner_w, None, true, true, true,
                        );
                        actions.merge(out);
                    });
            });
    }

    if actions.open_release_page {
        let _ = cmd_tx.send(CoreCommand::OpenReleasePage);
    }
    if actions.open_installer {
        let _ = cmd_tx.send(CoreCommand::OpenDownloadedInstaller);
    }
    if actions.start_download {
        let _ = cmd_tx.send(CoreCommand::DownloadAndInstallAppUpdate);
        vp_ctx.request_repaint();
    }
    if actions.retry_check {
        let _ = cmd_tx.send(CoreCommand::CheckAppUpdate { manual: true });
        vp_ctx.request_repaint();
    }

    let mut close_vp = false;
    let mut wake_root = false;
    if actions.open_settings {
        state.open.store(false, Ordering::Release);
        state.detached.store(false, Ordering::Release);
        win_ctrl.set_update_window_open(false);
        state.pending_actions.lock().push(UpdateDialogActions {
            open_settings: true,
            ..Default::default()
        });
        close_vp = true;
        wake_root = true;
    } else if actions.ignore_version {
        let raw_latest = snap_now
            .app_update
            .latest_version
            .as_deref()
            .or(snap_now.app_update.release_tag.as_deref())
            .unwrap_or("")
            .trim()
            .trim_start_matches('v')
            .to_string();
        if !raw_latest.is_empty() {
            if let Some(mut w) = snapshot_lock.try_write() {
                w.app_config.ignored_update_version = raw_latest.clone();
            }
            let _ = cmd_tx.send(CoreCommand::IgnoreUpdateVersion(Some(raw_latest)));
        }
        state.open.store(false, Ordering::Release);
        state.detached.store(false, Ordering::Release);
        win_ctrl.set_update_window_open(false);
        state.pending_actions.lock().push(UpdateDialogActions {
            close_skip: true,
            ..Default::default()
        });
        close_vp = true;
    } else if actions.close_skip {
        state.open.store(false, Ordering::Release);
        state.detached.store(false, Ordering::Release);
        win_ctrl.set_update_window_open(false);
        state.pending_actions.lock().push(UpdateDialogActions {
            close_skip: true,
            ..Default::default()
        });
        close_vp = true;
    } else if actions.toggle_detached {
        state.detached.store(false, Ordering::Release);
        win_ctrl.set_update_window_open(false);
        state.pending_actions.lock().push(UpdateDialogActions {
            toggle_detached: true,
            ..Default::default()
        });
        close_vp = true;
        wake_root = !is_embedded;
    }

    if close_vp {
        let root_hidden = state.root_hidden_or_min.load(Ordering::Acquire);
        if !is_embedded {
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            vp_ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if wake_root {
            win_ctrl.show_and_focus();
            vp_ctx.request_repaint_of(egui::ViewportId::ROOT);
        } else if !is_embedded && root_hidden {
            win_ctrl.flush_hidden_root_after_secondary_close();
        } else if !root_hidden {
            vp_ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    } else if !is_embedded {
        let downloading_update = matches!(
            snap_now.app_update.status,
            AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing
        );
        let checking_update = snap_now.app_update.status == AppUpdateStatus::Checking;
        vp_ctx.request_repaint_after(Duration::from_millis(if downloading_update {
            120
        } else if checking_update {
            250
        } else {
            1000
        }));
    }
}

fn measure_link_btn_w(ui: &Ui, label: &str) -> f32 {
    let text_w = WidgetText::from(RichText::new(label).size(FONT_CAPTION))
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Button,
        )
        .size()
        .x
        .ceil();
    // `egui::Button::frame(false)` clears `button_padding` to zero.
    text_w + 4.0
}

fn compute_update_footer_layout(
    origin: egui::Pos2,
    footer_w: f32,
    left_needed: f32,
    right_needed: f32,
) -> (Rect, Rect, f32, bool) {
    let two_rows = left_needed > 0.0 && (left_needed + 12.0 + right_needed > footer_w);
    if two_rows {
        let top_h = 22.0;
        let gap = 8.0;
        let total_h = top_h + gap + CONTROL_HEIGHT;
        let left_rect = Rect::from_min_size(origin, vec2(footer_w, top_h));
        let right_rect = Rect::from_min_size(
            pos2(origin.x, origin.y + top_h + gap),
            vec2(footer_w, CONTROL_HEIGHT),
        );
        (left_rect, right_rect, total_h, true)
    } else {
        let right_w = right_needed.min(footer_w);
        let left_w = if left_needed > 0.0 {
            (footer_w - right_w - 12.0).max(0.0)
        } else {
            0.0
        };
        let left_rect = Rect::from_min_size(origin, vec2(left_w, CONTROL_HEIGHT));
        let right_rect = Rect::from_min_size(
            pos2(origin.x + footer_w - right_w, origin.y),
            vec2(right_w, CONTROL_HEIGHT),
        );
        (left_rect, right_rect, CONTROL_HEIGHT, false)
    }
}

fn measure_plain_btn_w(ui: &Ui, label: &str, with_icon: bool) -> f32 {
    let text_w = WidgetText::from(RichText::new(label).size(FONT_CAPTION).strong())
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Button,
        )
        .size()
        .x
        .ceil();
    text_w + 26.0 + if with_icon { 18.0 } else { 0.0 }
}

fn strip_inline_md(line: &str) -> String {
    line.replace("**", "").replace('`', "")
}

#[allow(clippy::too_many_arguments)]
fn render_update_dialog_body(
    ui: &mut Ui,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
    dialog_w: f32,
    max_notes_cap: Option<f32>,
    detached: bool,
    fill_height: bool,
    allow_detach_toggle: bool,
) -> UpdateDialogActions {
    let upd = &snap.app_update;
    let is_zh = i18n.is_zh();
    let cur_ver = {
        let v = snap.display_version.trim().trim_start_matches('v');
        if v.is_empty() {
            "current".to_string()
        } else {
            format!("v{v}")
        }
    };
    let raw_latest = upd
        .latest_version
        .as_deref()
        .or(upd.release_tag.as_deref())
        .unwrap_or("")
        .trim()
        .trim_start_matches('v');
    let latest_ver_display = if raw_latest.is_empty() {
        if is_zh {
            "新版本".to_string()
        } else {
            "New Version".to_string()
        }
    } else {
        format!("v{raw_latest}")
    };

    let mut close_skip = false;
    let mut ignore_version = false;
    let mut start_download = false;
    let mut open_release_page = false;
    let mut open_installer = false;
    let mut open_settings = false;
    let mut retry_check = false;
    let mut toggle_detached = false;

    let title = match upd.status {
        AppUpdateStatus::Downloading => {
            if is_zh {
                "正在下载更新"
            } else {
                "Downloading Update"
            }
        }
        AppUpdateStatus::Verifying => {
            if is_zh {
                "正在校验安装包"
            } else {
                "Verifying Installer"
            }
        }
        AppUpdateStatus::Installing => {
            if is_zh {
                "正在启动安装"
            } else {
                "Starting Installer"
            }
        }
        AppUpdateStatus::ReadyManual => {
            if is_zh {
                "更新包已就绪"
            } else {
                "Update Ready"
            }
        }
        AppUpdateStatus::Error => {
            if is_zh {
                "更新失败"
            } else {
                "Update Failed"
            }
        }
        _ => {
            if is_zh {
                "发现新版本"
            } else {
                "Update Available"
            }
        }
    };

    let ready_has_err = upd.status == AppUpdateStatus::ReadyManual
        && upd
            .last_error
            .as_deref()
            .is_some_and(|e| !e.trim().is_empty());
    let badge_icon = match upd.status {
        AppUpdateStatus::ReadyManual if ready_has_err => VectorIcon::AlertTriangle,
        AppUpdateStatus::ReadyManual => VectorIcon::CheckCircle,
        AppUpdateStatus::Error => VectorIcon::AlertTriangle,
        AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing => {
            VectorIcon::Download
        }
        _ => VectorIcon::Sparkle,
    };
    let badge_triad = match upd.status {
        AppUpdateStatus::ReadyManual if ready_has_err => palette.peach,
        AppUpdateStatus::ReadyManual => palette.mint,
        AppUpdateStatus::Error => palette.sakura,
        AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing => {
            palette.sky
        }
        _ => palette.lavender,
    };

    ui.set_width(dialog_w);
    ui.set_max_width(dialog_w);
    ui.spacing_mut().item_spacing.y = 12.0;

    // Header row: pastel icon badge + title + version/date pills + detach/dock + close button
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (badge_rect, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
        ui.painter().circle(
            badge_rect.center(),
            19.0,
            badge_triad.wash,
            Stroke::new(1.0_f32, badge_triad.border),
        );
        paint_icon(
            ui.painter(),
            Rect::from_center_size(badge_rect.center(), vec2(18.0, 18.0)),
            badge_icon,
            badge_triad.ink,
        );

        let text_w = (dialog_w
            - 38.0
            - 26.0
            - if allow_detach_toggle {
                26.0 + 24.0
            } else {
                16.0
            })
        .max(80.0);
        ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(text_w);
            ui.set_max_width(text_w);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add(
                egui::Label::new(
                    RichText::new(title)
                        .size(FONT_TITLE + 1.0)
                        .strong()
                        .color(palette.text_primary),
                )
                .wrap(),
            );
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                macaron_pill_badge(
                    ui,
                    &format!("{cur_ver} -> {latest_ver_display}"),
                    palette.lavender,
                );
                if let Some(ref dt) = upd.release_date {
                    if !dt.trim().is_empty() {
                        macaron_pill_badge(ui, dt.trim(), palette.mint);
                    }
                }
            });
        });

        if allow_detach_toggle {
            let (pop_rect, pop_resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
            if pop_resp.hovered() {
                ui.painter()
                    .circle_filled(pop_rect.center(), 13.0, palette.bg_card_hover);
            }
            paint_icon(
                ui.painter(),
                Rect::from_center_size(pop_rect.center(), vec2(13.0, 13.0)),
                if detached {
                    VectorIcon::WindowRestore
                } else {
                    VectorIcon::ExternalLink
                },
                if pop_resp.hovered() {
                    palette.text_primary
                } else {
                    palette.text_muted
                },
            );
            if pop_resp
                .on_hover_text(if detached {
                    if is_zh {
                        "回到主窗口"
                    } else {
                        "Dock to Main Window"
                    }
                } else if is_zh {
                    "分离为独立窗口"
                } else {
                    "Pop Out Window"
                })
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                toggle_detached = true;
            }
        }

        let (close_rect, close_resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
        if close_resp.hovered() {
            ui.painter()
                .circle_filled(close_rect.center(), 13.0, palette.bg_card_hover);
        }
        paint_icon(
            ui.painter(),
            Rect::from_center_size(close_rect.center(), vec2(13.0, 13.0)),
            VectorIcon::Close,
            if close_resp.hovered() {
                palette.text_primary
            } else {
                palette.text_muted
            },
        );
        if close_resp
            .on_hover_text(if is_zh {
                "跳过本次提醒"
            } else {
                "Skip for now"
            })
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked()
        {
            close_skip = true;
        }
    });

    if let Some(ref asset) = upd.asset_name {
        let asset_txt = if upd.asset_size > 0 {
            format!("{asset}  ({})", format_bytes(upd.asset_size))
        } else {
            asset.clone()
        };
        ui.add(
            egui::Label::new(
                RichText::new(asset_txt)
                    .size(FONT_MICRO)
                    .monospace()
                    .color(palette.text_muted),
            )
            .wrap(),
        );
    }

    // Status banner for active download / verify / install / ready / error states
    match upd.status {
        AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing => {
            let ratio = if upd.asset_size > 0 {
                (upd.downloaded_bytes as f32 / upd.asset_size as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let status_line = upd.status_message.as_deref().unwrap_or(if is_zh {
                "正在处理更新..."
            } else {
                "Processing update..."
            });
            Frame::new()
                .fill(palette.sky.wash)
                .stroke(Stroke::new(1.0_f32, palette.sky.border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let bw = (dialog_w - 26.0).max(80.0);
                    ui.set_width(bw);
                    ui.set_max_width(bw);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(status_line)
                                .size(FONT_CAPTION)
                                .strong()
                                .color(palette.sky.ink),
                        )
                        .wrap(),
                    );
                    if upd.status == AppUpdateStatus::Downloading {
                        let bar = egui::ProgressBar::new(ratio)
                            .desired_height(8.0)
                            .corner_radius(CornerRadius::same(4))
                            .fill(palette.sky.ink);
                        ui.add(bar);
                        let progress_txt = if upd.asset_size > 0 {
                            format!(
                                "{} / {} ({:.0}%)",
                                format_bytes(upd.downloaded_bytes),
                                format_bytes(upd.asset_size),
                                ratio * 100.0
                            )
                        } else {
                            format_bytes(upd.downloaded_bytes)
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(progress_txt)
                                    .size(FONT_MICRO)
                                    .monospace()
                                    .color(palette.sky.ink),
                            )
                            .wrap(),
                        );
                    }
                });
        }
        AppUpdateStatus::ReadyManual => {
            let has_err = upd
                .last_error
                .as_deref()
                .is_some_and(|e| !e.trim().is_empty());
            let banner_triad = if has_err { palette.peach } else { palette.mint };
            let fallback_msg = if upd.downloaded_path.is_some() {
                if is_zh {
                    "安装包已下载并校验完成，点击下方「打开安装包」完成升级。"
                } else {
                    "Installer verified. Click \"Open Installer\" below to upgrade."
                }
            } else if is_zh {
                "安装包已下载并校验完成，请前往设置打开安装。"
            } else {
                "Installer verified. Open Settings to install."
            };
            Frame::new()
                .fill(banner_triad.wash)
                .stroke(Stroke::new(1.0_f32, banner_triad.border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let bw = (dialog_w - 26.0).max(80.0);
                    ui.set_width(bw);
                    ui.set_max_width(bw);
                    ScrollArea::vertical()
                        .id_salt(if detached {
                            "cp_update_detached_ready_banner_scroll"
                        } else {
                            "cp_update_modal_ready_banner_scroll"
                        })
                        .max_width(bw)
                        .max_height(78.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let inner_bw = (bw - 8.0).max(72.0);
                            ui.set_max_width(inner_bw);
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        upd.status_message
                                            .as_deref()
                                            .filter(|m| !m.trim().is_empty())
                                            .unwrap_or(fallback_msg),
                                    )
                                    .size(FONT_CAPTION)
                                    .color(banner_triad.ink),
                                )
                                .wrap(),
                            );
                            if let Some(err_detail) =
                                upd.last_error.as_deref().filter(|e| !e.trim().is_empty())
                            {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(err_detail)
                                            .size(FONT_MICRO)
                                            .color(palette.sakura.ink),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                });
        }
        AppUpdateStatus::Error => {
            Frame::new()
                .fill(palette.sakura.wash)
                .stroke(Stroke::new(1.0_f32, palette.sakura.border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let bw = (dialog_w - 26.0).max(80.0);
                    ui.set_width(bw);
                    ui.set_max_width(bw);
                    ui.add(
                        egui::Label::new(
                            RichText::new(upd.last_error.as_deref().unwrap_or(if is_zh {
                                "更新失败，请检查网络或镜像设置后重试。"
                            } else {
                                "Update failed. Check network or mirror settings."
                            }))
                            .size(FONT_CAPTION)
                            .color(palette.sakura.ink),
                        )
                        .wrap(),
                    );
                });
        }
        _ => {}
    }

    // Measure footer height BEFORE sizing the release notes ScrollArea so multi-line banners,
    // wrapped headers, or stacked 2-row footers never clip action buttons off the bottom.
    let footer_w = dialog_w;
    let ignore_lbl = if is_zh {
        "忽略该版本"
    } else {
        "Ignore Version"
    };
    let page_lbl = if is_zh { "发布页" } else { "Release Page" };
    let skip_lbl = if is_zh { "跳过" } else { "Skip" };
    let upd_lbl = if is_zh { "立即更新" } else { "Update Now" };
    let bg_lbl = if is_zh {
        "后台继续"
    } else {
        "Run in Background"
    };
    let close_lbl = if is_zh { "关闭" } else { "Close" };
    let open_inst_lbl = if is_zh {
        "打开安装包"
    } else {
        "Open Installer"
    };
    let set_lbl = if is_zh {
        "前往设置"
    } else {
        "Open Settings"
    };
    let has_downloaded_installer = upd.downloaded_path.is_some();
    let ready_primary_lbl = if has_downloaded_installer {
        open_inst_lbl
    } else {
        set_lbl
    };
    let retry_lbl = if is_zh { "重试" } else { "Retry" };

    let (left_needed, right_needed) = match upd.status {
        AppUpdateStatus::Available => (
            measure_link_btn_w(ui, ignore_lbl) + 10.0 + measure_link_btn_w(ui, page_lbl),
            measure_plain_btn_w(ui, skip_lbl, false)
                + 8.0
                + measure_plain_btn_w(ui, upd_lbl, true)
                + 4.0,
        ),
        AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing => {
            (0.0, measure_plain_btn_w(ui, bg_lbl, false) + 4.0)
        }
        AppUpdateStatus::ReadyManual => (
            measure_link_btn_w(ui, page_lbl),
            measure_plain_btn_w(ui, close_lbl, false)
                + 8.0
                + measure_plain_btn_w(ui, ready_primary_lbl, true)
                + 4.0,
        ),
        AppUpdateStatus::Error => (
            measure_link_btn_w(ui, page_lbl),
            measure_plain_btn_w(ui, close_lbl, false)
                + 8.0
                + measure_plain_btn_w(ui, retry_lbl, true)
                + 4.0,
        ),
        _ => (0.0, measure_plain_btn_w(ui, close_lbl, false) + 4.0),
    };
    let (_, _, total_footer_h, _) =
        compute_update_footer_layout(Pos2::ZERO, footer_w, left_needed, right_needed);
    let reserved_below = 26.0 + ui.spacing().item_spacing.y + total_footer_h + 4.0;
    let avail_for_notes = (ui.available_height() - reserved_below).max(40.0);
    let max_notes_h = match max_notes_cap {
        Some(cap) => avail_for_notes.min(cap).max(40.0),
        None => avail_for_notes,
    };

    // Scrollable release notes card strictly bounded to `dialog_w` and remaining height
    let notes_inner_w = (dialog_w - 30.0).max(100.0);
    Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(notes_inner_w);
            ui.set_max_width(notes_inner_w);
            ScrollArea::vertical()
                .id_salt(if detached {
                    "cp_update_detached_notes_scroll"
                } else {
                    "cp_update_modal_notes_scroll"
                })
                .max_width(notes_inner_w)
                .max_height(max_notes_h)
                .auto_shrink([false, !fill_height])
                .show(ui, |ui| {
                    let content_w = (notes_inner_w - 10.0).max(80.0);
                    ui.set_width(content_w);
                    ui.set_max_width(content_w);
                    if let Some(ref notes) = upd.release_notes {
                        render_release_notes_lite(ui, notes, palette, content_w);
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(if is_zh {
                                    "暂未获取到更新说明，可点击下方「发布页」在浏览器查看完整更新日志。"
                                } else {
                                    "Release notes are unavailable right now. Click Release Page below to view full details on GitHub."
                                })
                                .size(FONT_BODY)
                                .color(palette.text_muted),
                            )
                            .wrap(),
                        );
                    }
                });
        });

    // Footer action bar (pure left-to-right, stacks cleanly onto 2 rows on narrow widths)
    let footer_origin = ui.cursor().min;
    let (left_rect, right_rect, total_footer_h, _two_rows) =
        compute_update_footer_layout(footer_origin, footer_w, left_needed, right_needed);
    let _ = ui.allocate_exact_size(vec2(footer_w, total_footer_h), Sense::hover());

    let mut left_ui = ui.new_child(
        UiBuilder::new()
            .id_salt(if detached {
                "cp_update_detached_footer_left"
            } else {
                "cp_update_modal_footer_left"
            })
            .max_rect(left_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    left_ui.spacing_mut().item_spacing.x = 10.0;

    let mut right_ui = ui.new_child(
        UiBuilder::new()
            .id_salt(if detached {
                "cp_update_detached_footer_right"
            } else {
                "cp_update_modal_footer_right"
            })
            .max_rect(right_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    right_ui.spacing_mut().item_spacing.x = 8.0;

    match upd.status {
        AppUpdateStatus::Available => {
            if left_ui
                .add(
                    egui::Button::new(
                        RichText::new(ignore_lbl)
                            .size(FONT_CAPTION)
                            .color(palette.text_muted),
                    )
                    .small()
                    .frame(false),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                ignore_version = true;
            }
            if left_ui
                .add(
                    egui::Button::new(
                        RichText::new(page_lbl)
                            .size(FONT_CAPTION)
                            .color(palette.accent_primary),
                    )
                    .small()
                    .frame(false),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                open_release_page = true;
            }

            let skip_w = measure_plain_btn_w(&right_ui, skip_lbl, false);
            let upd_w = measure_plain_btn_w(&right_ui, upd_lbl, true);
            let pad = (right_ui.available_width() - skip_w - 8.0 - upd_w).max(0.0);
            right_ui.add_space(pad);
            if icon_secondary_button(&mut right_ui, None, skip_lbl, palette).clicked() {
                close_skip = true;
            }
            if icon_primary_button(&mut right_ui, Some(VectorIcon::Download), upd_lbl, palette)
                .clicked()
            {
                start_download = true;
            }
        }
        AppUpdateStatus::Downloading | AppUpdateStatus::Verifying | AppUpdateStatus::Installing => {
            let bg_w = measure_plain_btn_w(&right_ui, bg_lbl, false);
            let pad = (right_ui.available_width() - bg_w).max(0.0);
            right_ui.add_space(pad);
            if icon_secondary_button(&mut right_ui, None, bg_lbl, palette).clicked() {
                close_skip = true;
            }
        }
        AppUpdateStatus::ReadyManual => {
            if left_ui
                .add(
                    egui::Button::new(
                        RichText::new(page_lbl)
                            .size(FONT_CAPTION)
                            .color(palette.accent_primary),
                    )
                    .small()
                    .frame(false),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                open_release_page = true;
            }
            let close_w = measure_plain_btn_w(&right_ui, close_lbl, false);
            let primary_w = measure_plain_btn_w(&right_ui, ready_primary_lbl, true);
            let pad = (right_ui.available_width() - close_w - 8.0 - primary_w).max(0.0);
            right_ui.add_space(pad);
            if icon_secondary_button(&mut right_ui, None, close_lbl, palette).clicked() {
                close_skip = true;
            }
            let primary_icon = if has_downloaded_installer {
                VectorIcon::ExternalLink
            } else {
                VectorIcon::Sliders
            };
            if icon_primary_button(
                &mut right_ui,
                Some(primary_icon),
                ready_primary_lbl,
                palette,
            )
            .clicked()
            {
                if has_downloaded_installer {
                    open_installer = true;
                } else {
                    open_settings = true;
                }
            }
        }
        AppUpdateStatus::Error => {
            if left_ui
                .add(
                    egui::Button::new(
                        RichText::new(page_lbl)
                            .size(FONT_CAPTION)
                            .color(palette.accent_primary),
                    )
                    .small()
                    .frame(false),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                open_release_page = true;
            }
            let close_w = measure_plain_btn_w(&right_ui, close_lbl, false);
            let retry_w = measure_plain_btn_w(&right_ui, retry_lbl, true);
            let pad = (right_ui.available_width() - close_w - 8.0 - retry_w).max(0.0);
            right_ui.add_space(pad);
            if icon_secondary_button(&mut right_ui, None, close_lbl, palette).clicked() {
                close_skip = true;
            }
            if icon_primary_button(&mut right_ui, Some(VectorIcon::Refresh), retry_lbl, palette)
                .clicked()
            {
                retry_check = true;
            }
        }
        _ => {
            let close_w = measure_plain_btn_w(&right_ui, close_lbl, false);
            let pad = (right_ui.available_width() - close_w).max(0.0);
            right_ui.add_space(pad);
            if icon_secondary_button(&mut right_ui, None, close_lbl, palette).clicked() {
                close_skip = true;
            }
        }
    }

    UpdateDialogActions {
        close_skip,
        ignore_version,
        start_download,
        open_release_page,
        open_installer,
        open_settings,
        retry_check,
        toggle_detached,
    }
}

fn render_release_notes_lite(ui: &mut Ui, raw: &str, palette: &ThemePalette, content_w: f32) {
    ui.spacing_mut().item_spacing.y = 4.0;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            ui.add_space(4.0);
            continue;
        }
        if let Some(h) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(strip_inline_md(h.trim()))
                        .size(FONT_BODY)
                        .strong()
                        .color(palette.text_primary),
                )
                .wrap(),
            );
            continue;
        }
        if let Some(bullet) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let text_w = (content_w - 16.0).max(40.0);
            let display_text = if let Some((prefix, rest)) = bullet.trim().split_once("**：") {
                format!(
                    "{}：{}",
                    prefix.trim_start_matches("**").trim(),
                    strip_inline_md(rest.trim())
                )
            } else if let Some((prefix, rest)) = bullet.trim().split_once("**:") {
                format!(
                    "{}: {}",
                    prefix.trim_start_matches("**").trim(),
                    strip_inline_md(rest.trim())
                )
            } else {
                strip_inline_md(bullet.trim())
            };
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot_rect, _) = ui.allocate_exact_size(vec2(10.0, 15.0), Sense::hover());
                ui.painter().circle_filled(
                    pos2(dot_rect.center().x, dot_rect.top() + 8.0),
                    2.5,
                    palette.lavender.ink,
                );
                ui.allocate_ui_with_layout(
                    vec2(text_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(text_w);
                        ui.set_max_width(text_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(display_text)
                                    .size(FONT_CAPTION)
                                    .color(palette.text_secondary),
                            )
                            .wrap(),
                        );
                    },
                );
            });
            continue;
        }
        ui.add(
            egui::Label::new(
                RichText::new(strip_inline_md(trimmed))
                    .size(FONT_CAPTION)
                    .color(palette.text_secondary),
            )
            .wrap(),
        );
    }
}

fn render_window_control_button(
    ui: &mut Ui,
    icon: VectorIcon,
    is_close: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || resp.has_focus();
        let (bg, border, icon_col) = if is_close && hovered {
            (
                palette.sakura.wash,
                Stroke::new(1.0_f32, palette.sakura.border),
                palette.sakura.ink,
            )
        } else if hovered {
            (
                palette.bg_card_hover,
                Stroke::new(1.0_f32, palette.border_subtle),
                palette.text_primary,
            )
        } else {
            (Color32::TRANSPARENT, Stroke::NONE, palette.text_secondary)
        };

        ui.painter()
            .rect(rect, CornerRadius::same(8), bg, border, StrokeKind::Inside);
        paint_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(12.5, 12.5)),
            icon,
            icon_col,
        );
    }
    resp
}

fn measure_update_pill_width(ui: &Ui, label: &str) -> f32 {
    let galley = WidgetText::from(RichText::new(label).size(FONT_MICRO).strong()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    (16.0 + 12.0 + 4.5 + galley.size().x).ceil().max(64.0)
}

fn render_update_available_pill(
    ui: &mut Ui,
    label: &str,
    max_width: f32,
    palette: &ThemePalette,
) -> egui::Response {
    let desired_w = measure_update_pill_width(ui, label)
        .min(max_width)
        .max(50.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(desired_w, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || resp.has_focus();
        let border_col = if hovered {
            palette.lavender.ink
        } else {
            palette.lavender.border
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(12),
            palette.lavender.wash,
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );

        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + 8.0, rect.center().y - 6.0),
            vec2(12.0, 12.0),
        );
        paint_icon(
            ui.painter(),
            icon_rect,
            VectorIcon::Sparkle,
            palette.lavender.ink,
        );

        let text_left = icon_rect.right() + 4.5;
        let text_max_w = (rect.right() - 8.0 - text_left).max(12.0);
        let galley = WidgetText::from(
            RichText::new(label)
                .size(FONT_MICRO)
                .strong()
                .color(palette.lavender.ink),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            text_max_w,
            TextStyle::Small,
        );
        ui.painter().galley(
            pos2(text_left, rect.center().y - galley.size().y * 0.5),
            galley,
            palette.lavender.ink,
        );
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn measure_compact_pill_width(ui: &Ui, label: &str) -> f32 {
    let text_w = WidgetText::from(RichText::new(label).size(FONT_MICRO).strong())
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Small,
        )
        .size()
        .x
        .ceil();
    (text_w + 32.0).max(52.0)
}

fn render_tun_pending_auth_pill(
    ui: &mut Ui,
    label: &str,
    width: f32,
    palette: &ThemePalette,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = enabled && (resp.hovered() || resp.has_focus());
        let (fill_col, border_col, fg_col) = if enabled {
            (
                palette.peach.wash,
                if hovered {
                    palette.peach.ink
                } else {
                    palette.peach.border
                },
                palette.peach.ink,
            )
        } else {
            (
                palette.btn_disabled_bg,
                palette.btn_disabled_border,
                palette.btn_disabled_fg,
            )
        };
        let painter = if enabled {
            ui.painter().clone()
        } else {
            let mut p = ui.ctx().layer_painter(ui.layer_id());
            p.set_clip_rect(ui.clip_rect());
            p
        };
        painter.rect(
            rect,
            CornerRadius::same(11),
            fill_col,
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );
        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + 7.5, rect.center().y - 5.5),
            vec2(11.0, 11.0),
        );
        paint_icon(&painter, icon_rect, VectorIcon::Shield, fg_col);
        let text_left = icon_rect.right() + 4.0;
        let text_max_w = (rect.right() - 7.0 - text_left).max(12.0);
        let galley = WidgetText::from(RichText::new(label).size(FONT_MICRO).strong().color(fg_col))
            .into_galley(
                ui,
                Some(TextWrapMode::Truncate),
                text_max_w,
                TextStyle::Small,
            );
        painter.galley(
            pos2(text_left, rect.center().y - galley.size().y * 0.5),
            galley,
            fg_col,
        );
    }
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn render_command_palette_trigger(
    ui: &mut Ui,
    width: f32,
    hint: &str,
    palette: &ThemePalette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || resp.has_focus();
        let fill_col = if hovered {
            palette.bg_card_hover
        } else {
            palette.bg_input
        };
        let border_col = if hovered {
            palette.border_strong
        } else {
            palette.border
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            fill_col,
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );

        let icon_col = if hovered {
            palette.accent_primary
        } else {
            palette.text_muted
        };

        if rect.width() < 56.0 {
            paint_icon(
                ui.painter(),
                Rect::from_center_size(rect.center(), vec2(13.5, 13.5)),
                VectorIcon::Search,
                icon_col,
            );
            return resp;
        }

        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + 10.0, rect.center().y - 6.75),
            vec2(13.5, 13.5),
        );
        paint_icon(ui.painter(), icon_rect, VectorIcon::Search, icon_col);

        // Embedded "Ctrl K" keycap micro-badge on the right
        let kbd_galley = WidgetText::from(
            RichText::new("Ctrl K")
                .size(FONT_MICRO)
                .monospace()
                .color(palette.text_muted),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Monospace,
        );
        let kbd_w = (kbd_galley.size().x + 10.0).ceil();
        let kbd_h = 19.0;
        let show_kbd = rect.width() >= kbd_w + 56.0;
        let hint_right_limit = if show_kbd {
            let kbd_rect = Rect::from_min_size(
                pos2(rect.right() - kbd_w - 6.0, rect.center().y - kbd_h * 0.5),
                vec2(kbd_w, kbd_h),
            );
            ui.painter().rect(
                kbd_rect,
                CornerRadius::same(6),
                palette.bg_panel,
                Stroke::new(1.0_f32, palette.border_subtle),
                StrokeKind::Inside,
            );
            ui.painter().galley(
                pos2(
                    kbd_rect.center().x - kbd_galley.size().x * 0.5,
                    kbd_rect.center().y - kbd_galley.size().y * 0.5,
                ),
                kbd_galley,
                palette.text_muted,
            );
            kbd_rect.left() - 6.0
        } else {
            rect.right() - 8.0
        };

        let text_left = icon_rect.right() + 6.5;
        let max_hint_w = (hint_right_limit - text_left).max(16.0);
        let hint_col = if hovered {
            palette.text_secondary
        } else {
            palette.text_muted
        };
        let hint_galley = WidgetText::from(RichText::new(hint).size(FONT_CAPTION).color(hint_col))
            .into_galley(
                ui,
                Some(TextWrapMode::Truncate),
                max_hint_w,
                TextStyle::Body,
            );
        ui.painter().galley(
            pos2(text_left, rect.center().y - hint_galley.size().y * 0.5),
            hint_galley,
            hint_col,
        );
    }
    resp
}

fn render_sidebar_nav_button(
    ui: &mut Ui,
    icon: VectorIcon,
    label: &str,
    badge_count: Option<usize>,
    active: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let desired = vec2(ui.available_width(), 34.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let (fill, stroke) = if active {
            (palette.bg_card, Stroke::new(1.0_f32, palette.border))
        } else if resp.hovered() {
            (
                palette.bg_card_hover,
                Stroke::new(1.0_f32, palette.border_subtle),
            )
        } else {
            (Color32::TRANSPARENT, Stroke::NONE)
        };

        let painter = ui.painter_at(rect);
        painter.rect(
            rect,
            CornerRadius::same(10),
            fill,
            stroke,
            StrokeKind::Inside,
        );

        if active {
            let bar = Rect::from_min_max(
                pos2(rect.left() + 4.0, rect.center().y - 7.5),
                pos2(rect.left() + 7.0, rect.center().y + 7.5),
            );
            painter.rect_filled(bar, CornerRadius::same(2), palette.accent_primary);
        }

        let text_col = if active || resp.hovered() {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        let icon_col = if active {
            palette.accent_primary
        } else {
            text_col
        };

        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + 12.0, rect.center().y - 7.5),
            vec2(15.0, 15.0),
        );
        paint_icon(&painter, icon_rect, icon, icon_col);

        let mut label_right_limit = rect.right() - 8.0;
        if let Some(cnt) = badge_count {
            if cnt > 0 {
                let cnt_str = if cnt > 999 {
                    "999+".to_string()
                } else {
                    cnt.to_string()
                };
                let (badge_bg, badge_border, badge_fg) = if active {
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
                let cnt_galley = WidgetText::from(
                    RichText::new(cnt_str)
                        .size(FONT_MICRO)
                        .monospace()
                        .color(badge_fg),
                )
                .into_galley(
                    ui,
                    Some(TextWrapMode::Extend),
                    f32::INFINITY,
                    TextStyle::Monospace,
                );
                let badge_w = (cnt_galley.size().x + 10.0).ceil().max(20.0);
                let badge_h = 18.0;
                let b_rect = Rect::from_min_size(
                    pos2(
                        rect.right() - badge_w - 7.0,
                        rect.center().y - badge_h * 0.5,
                    ),
                    vec2(badge_w, badge_h),
                );
                painter.rect(
                    b_rect,
                    CornerRadius::same(6),
                    badge_bg,
                    Stroke::new(1.0_f32, badge_border),
                    StrokeKind::Inside,
                );
                painter.galley(
                    pos2(
                        b_rect.center().x - cnt_galley.size().x * 0.5,
                        b_rect.center().y - cnt_galley.size().y * 0.5,
                    ),
                    cnt_galley,
                    badge_fg,
                );
                label_right_limit = b_rect.left() - 6.0;
            }
        }

        let label_left = icon_rect.right() + 8.5;
        let max_label_w = (label_right_limit - label_left).max(24.0);
        let label_rt = if active {
            RichText::new(label)
                .size(FONT_BODY)
                .strong()
                .color(text_col)
        } else {
            RichText::new(label).size(FONT_BODY).color(text_col)
        };
        let label_galley = WidgetText::from(label_rt).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_label_w,
            TextStyle::Body,
        );
        painter.galley(
            pos2(label_left, rect.center().y - label_galley.size().y * 0.5),
            label_galley,
            text_col,
        );
    }

    resp
}

fn color_with_alpha(base: Color32, alpha: u8) -> Color32 {
    let [r, g, b, _] = base.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

fn smooth_mini_curve_points(pts: &[Pos2], min_y: f32, max_y: f32) -> Vec<Pos2> {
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

fn paint_mini_curve_area(
    painter: &egui::Painter,
    pts: &[Pos2],
    baseline_y: f32,
    fill_color: Color32,
) {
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

fn paint_sidebar_mini_traffic_chart(
    ui: &Ui,
    chart_rect: Rect,
    snap: &UiSnapshot,
    palette: &ThemePalette,
) {
    ui.painter().rect(
        chart_rect,
        CornerRadius::same(8),
        palette.bg_input,
        Stroke::new(1.0_f32, palette.border_subtle),
        StrokeKind::Inside,
    );

    let clip_rect = chart_rect.shrink(1.0);
    let plot = chart_rect.shrink2(vec2(3.0, 4.0));
    if plot.width() <= 6.0 || plot.height() <= 6.0 {
        return;
    }

    let painter = ui
        .painter()
        .with_clip_rect(ui.clip_rect().intersect(clip_rect));

    // Subtle 50% horizontal reference hairline
    let mid_y = plot.bottom() - plot.height() * 0.5;
    painter.line_segment(
        [pos2(plot.left(), mid_y), pos2(plot.right(), mid_y)],
        Stroke::new(0.75_f32, tint_fill(palette.border_subtle, 0.72)),
    );

    const MAX_SLOTS: usize = 60;
    let mut padded = [TrafficSample::default(); MAX_SLOTS];
    let len = snap.traffic_history.len();
    let take = len.min(MAX_SLOTS);
    let skip = len.saturating_sub(take);
    let offset = MAX_SLOTS - take;
    for (i, sample) in snap.traffic_history.iter().skip(skip).enumerate() {
        padded[offset + i] = *sample;
    }
    if take == 0 && (snap.traffic_current.down > 0 || snap.traffic_current.up > 0) {
        padded[MAX_SLOTS - 1] = snap.traffic_current;
    }

    let max_observed = padded.iter().map(|s| s.down.max(s.up)).max().unwrap_or(0);

    if max_observed == 0 {
        // Completely idle: flat subtle baseline at bottom
        let base_y = plot.bottom() - 0.5;
        painter.line_segment(
            [pos2(plot.left(), base_y), pos2(plot.right(), base_y)],
            Stroke::new(1.0_f32, tint_fill(palette.border_strong, 0.65)),
        );
        return;
    }

    let peak = max_observed.max(1024);
    let peak_f = (peak as f32) * 1.08;
    let step_x = plot.width() / ((MAX_SLOTS - 1) as f32);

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

    let down_pts = build_pts(|s| s.down);
    let up_pts = build_pts(|s| s.up);
    let smooth_down = smooth_mini_curve_points(&down_pts, plot.top(), plot.bottom());
    let smooth_up = smooth_mini_curve_points(&up_pts, plot.top(), plot.bottom());

    let down_fill = color_with_alpha(palette.sky.ink, if palette.is_dark { 68 } else { 75 });
    let up_fill = color_with_alpha(palette.mint.ink, if palette.is_dark { 50 } else { 55 });

    paint_mini_curve_area(&painter, &smooth_down, plot.bottom(), down_fill);
    paint_mini_curve_area(&painter, &smooth_up, plot.bottom(), up_fill);

    painter.add(Shape::line(
        smooth_down,
        Stroke::new(1.5_f32, palette.sky.ink),
    ));
    painter.add(Shape::line(
        smooth_up,
        Stroke::new(1.25_f32, palette.mint.ink),
    ));

    // Tiny top-right peak reference scale label
    painter.text(
        pos2(chart_rect.right() - 4.0, chart_rect.top() + 2.0),
        Align2::RIGHT_TOP,
        format_speed(peak),
        FontId::monospace(FONT_MICRO - 1.0),
        palette.text_muted,
    );
}

fn render_sidebar_traffic_footer_card(
    ui: &mut Ui,
    snap: &UiSnapshot,
    palette: &ThemePalette,
    i18n: I18n,
) -> egui::Response {
    let (card_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 122.0), Sense::hover());
    let bg_idx = ui.painter().add(Shape::Noop);

    if ui.is_rect_visible(card_rect) {
        let inner = card_rect.shrink2(vec2(10.0, 8.0));
        let row1_rect = Rect::from_min_max(inner.min, pos2(inner.right(), inner.top() + 20.0));
        let chart_rect = Rect::from_min_max(
            pos2(inner.left(), inner.top() + 29.0),
            pos2(inner.right(), inner.top() + 77.0),
        );
        let row3_rect = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 20.0), inner.max);

        // Row 1 (20px): 5.5px semantic dot + Core :port (non-selectable) + outbound mode micro-label
        let dot_col = if snap.core_running {
            palette.mint.ink
        } else {
            palette.sakura.ink
        };
        ui.painter().circle_filled(
            pos2(row1_rect.left() + 3.0, row1_rect.center().y),
            2.75,
            dot_col,
        );

        let mode_txt = i18n.mode_label(snap.mihomo_config.mode);
        let mode_galley = WidgetText::from(
            RichText::new(mode_txt)
                .size(FONT_MICRO)
                .color(palette.text_muted),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Small,
        );
        let mode_w = mode_galley.size().x;
        ui.painter().galley(
            pos2(
                row1_rect.right() - mode_w,
                row1_rect.center().y - mode_galley.size().y * 0.5,
            ),
            mode_galley,
            palette.text_muted,
        );

        let status_txt = if snap.core_running {
            format!(
                "{} :{}",
                i18n.tr(TextKey::CoreRunning),
                snap.mihomo_config.mixed_port
            )
        } else {
            i18n.tr(TextKey::CoreStopped).to_string()
        };
        let status_rect = Rect::from_min_max(
            pos2(row1_rect.left() + 11.5, row1_rect.top()),
            pos2(
                (row1_rect.right() - mode_w - 6.0).max(row1_rect.left() + 24.0),
                row1_rect.bottom(),
            ),
        );
        let mut status_ui = ui.new_child(
            UiBuilder::new()
                .id_salt("cp_sidebar_core_status_lbl")
                .max_rect(status_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        status_ui.add(
            Label::new(
                RichText::new(status_txt)
                    .size(FONT_CAPTION)
                    .strong()
                    .color(palette.text_primary),
            )
            .truncate()
            .selectable(false),
        );

        // Row 2 (48px): Mini live dual-curve traffic chart
        paint_sidebar_mini_traffic_chart(ui, chart_rect, snap, palette);

        // Row 3 (20px): Pure left_to_right dual-zone speed telemetry (non-selectable)
        let down_txt = format_speed(snap.traffic_current.down);
        let up_txt = format_speed(snap.traffic_current.up);
        let half_gap = 4.0;
        let mid_x = row3_rect.center().x;

        let down_rect = Rect::from_min_max(
            row3_rect.min,
            pos2(mid_x - half_gap * 0.5, row3_rect.bottom()),
        );
        let up_rect =
            Rect::from_min_max(pos2(mid_x + half_gap * 0.5, row3_rect.top()), row3_rect.max);

        let mut down_ui = ui.new_child(
            UiBuilder::new()
                .id_salt("cp_sidebar_speed_down")
                .max_rect(down_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        down_ui.spacing_mut().item_spacing.x = 3.0;
        ui_icon(&mut down_ui, VectorIcon::ArrowDown, 10.5, palette.sky.ink);
        down_ui.add(
            Label::new(
                RichText::new(down_txt)
                    .size(FONT_MICRO)
                    .monospace()
                    .color(palette.sky.ink),
            )
            .truncate()
            .selectable(false),
        );

        let up_galley = WidgetText::from(
            RichText::new(&up_txt)
                .size(FONT_MICRO)
                .monospace()
                .color(palette.mint.ink),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Monospace,
        );
        let up_cluster_w = 10.5 + 3.0 + up_galley.size().x;
        let up_lead = (up_rect.width() - up_cluster_w).max(0.0);
        let mut up_ui = ui.new_child(
            UiBuilder::new()
                .id_salt("cp_sidebar_speed_up")
                .max_rect(up_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        up_ui.spacing_mut().item_spacing.x = 0.0;
        if up_lead > 0.0 {
            up_ui.add_space(up_lead);
        }
        ui_icon(&mut up_ui, VectorIcon::ArrowUp, 10.5, palette.mint.ink);
        up_ui.add_space(3.0);
        up_ui.add(
            Label::new(
                RichText::new(up_txt)
                    .size(FONT_MICRO)
                    .monospace()
                    .color(palette.mint.ink),
            )
            .truncate()
            .selectable(false),
        );
    }

    let tip = if i18n.is_zh() {
        "点击查看详细流量与日志"
    } else {
        "Click to open Traffic & Logs"
    };
    let card_resp = ui
        .interact(
            card_rect,
            Id::new("cp_sidebar_traffic_card"),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);

    if ui.is_rect_visible(card_rect) {
        let border_col = if card_resp.hovered() {
            palette.border_strong
        } else {
            palette.border_subtle
        };
        ui.painter().set(
            bg_idx,
            Shape::Rect(egui::epaint::RectShape::new(
                card_rect,
                CornerRadius::same(12),
                palette.bg_card,
                Stroke::new(1.0_f32, border_col),
                StrokeKind::Inside,
            )),
        );
    }

    card_resp
}

/// Renders a single Macaron toast card and returns `true` if the user clicked dismiss.
fn render_single_toast_card(
    ui: &mut Ui,
    id_salt: impl Hash,
    level: ToastLevel,
    text: &str,
    palette: &ThemePalette,
) -> bool {
    render_single_toast_card_measured(ui, id_salt, level, text, palette).0
}

/// Renders a single Macaron toast card with strict fixed-budget geometry (`336px` outer width,
/// `312px` inner width, `<= 254px` wrapped text, right-anchored `20x20` vector close button)
/// so the dismiss button never overflows the right card border.
fn render_single_toast_card_measured(
    ui: &mut Ui,
    id_salt: impl Hash,
    level: ToastLevel,
    text: &str,
    palette: &ThemePalette,
) -> (bool, Rect, Rect) {
    const CARD_OUTER_W: f32 = 336.0;
    const PAD_X: i8 = 12;
    const PAD_Y: i8 = 9;
    const ICON_SIZE: f32 = 15.0;
    const ICON_GAP: f32 = 8.0;
    const CLOSE_GAP: f32 = 8.0;
    const CLOSE_SIZE: f32 = 20.0;
    const TEXT_MAX_W: f32 = 254.0;

    let mut dismissed = false;
    let mut close_rect = Rect::NOTHING;
    let triad = palette.toast_triad(level);
    let icon = match level {
        ToastLevel::Info => VectorIcon::Info,
        ToastLevel::Success => VectorIcon::Check,
        ToastLevel::Warning => VectorIcon::AlertTriangle,
        ToastLevel::Error => VectorIcon::Close,
    };

    let screen_w = ui.ctx().screen_rect().width();
    let card_outer_w = if screen_w.is_finite() && screen_w > 0.0 {
        (screen_w - 36.0).clamp(220.0, CARD_OUTER_W)
    } else {
        CARD_OUTER_W
    };
    let inner_w = (card_outer_w - f32::from(PAD_X) * 2.0 - 2.0).max(160.0);
    let text_w = (inner_w - ICON_SIZE - ICON_GAP - CLOSE_GAP - CLOSE_SIZE).clamp(40.0, TEXT_MAX_W);

    let base_id = ui.make_persistent_id(&id_salt);
    let frame_resp = Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0_f32, triad.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(PAD_X, PAD_Y))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);

            let galley = WidgetText::from(
                RichText::new(text)
                    .size(FONT_CAPTION)
                    .color(palette.text_primary),
            )
            .into_galley(ui, Some(TextWrapMode::Wrap), text_w, TextStyle::Body);

            let text_h = galley.size().y;
            let row_h = text_h.ceil().max(CLOSE_SIZE);
            let (row_rect, _) = ui.allocate_exact_size(vec2(inner_w, row_h), Sense::hover());

            let close_y = if galley.rows.len() <= 1 {
                row_rect.center().y - CLOSE_SIZE * 0.5
            } else {
                row_rect.top()
            };
            close_rect = Rect::from_min_size(
                pos2(row_rect.right() - CLOSE_SIZE, close_y),
                vec2(CLOSE_SIZE, CLOSE_SIZE),
            );

            let close_resp = ui
                .interact(close_rect, Id::new((base_id, "close")), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if close_resp.clicked() {
                dismissed = true;
            }

            if ui.is_rect_visible(row_rect) {
                let first_line_h = galley
                    .rows
                    .first()
                    .map(|row| row.rect.height())
                    .unwrap_or(ICON_SIZE);
                let icon_cy = if galley.rows.len() <= 1 {
                    row_rect.center().y
                } else {
                    row_rect.top() + (first_line_h * 0.5).max(ICON_SIZE * 0.5)
                };
                let icon_rect = Rect::from_center_size(
                    pos2(row_rect.left() + ICON_SIZE * 0.5, icon_cy),
                    vec2(ICON_SIZE, ICON_SIZE),
                );
                paint_icon(ui.painter(), icon_rect, icon, triad.ink);

                let text_left = row_rect.left() + ICON_SIZE + ICON_GAP;
                let text_right = (close_rect.left() - CLOSE_GAP).max(text_left + 16.0);
                let text_y = if text_h < row_h {
                    row_rect.center().y - text_h * 0.5
                } else {
                    row_rect.top()
                };
                let text_clip = Rect::from_min_max(
                    pos2(text_left, row_rect.top() - 1.0),
                    pos2(text_right, row_rect.bottom() + 1.0),
                );
                ui.painter()
                    .with_clip_rect(ui.clip_rect().intersect(text_clip))
                    .galley(pos2(text_left, text_y), galley, palette.text_primary);

                if close_resp.hovered() {
                    ui.painter().rect_filled(
                        close_rect,
                        CornerRadius::same(6),
                        palette.bg_card_hover,
                    );
                }
                paint_icon(
                    ui.painter(),
                    close_rect.shrink(4.2),
                    VectorIcon::Close,
                    if close_resp.hovered() {
                        palette.text_primary
                    } else {
                        palette.text_muted
                    },
                );
            }
        });

    (dismissed, frame_resp.response.rect, close_rect)
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{
        ConnectionItem, ConnectionMetadata, ConnectionSnapshot, LogEntry, LogLevel, OverrideConfig,
        ProfileConfig, ProxyGroupView, ProxyNodeView, RuleItem, ToastMessage,
    };
    use std::collections::VecDeque;

    struct HeadlessWinCtrl {
        visible: AtomicBool,
        last_trim: AtomicBool,
        close_requested_flag: AtomicBool,
        frame_chrome_syncs: parking_lot::Mutex<Vec<bool>>,
        floating_pill_sync_count: std::sync::atomic::AtomicUsize,
        trim_memory_count: std::sync::atomic::AtomicUsize,
        hibernation_trim_schedule_count: std::sync::atomic::AtomicUsize,
        last_hibernation_trim_release: AtomicBool,
        desktop_widget_open: AtomicBool,
        hibernated_shrink: AtomicBool,
    }

    impl HeadlessWinCtrl {
        fn new(visible: bool) -> Self {
            Self {
                visible: AtomicBool::new(visible),
                last_trim: AtomicBool::new(false),
                close_requested_flag: AtomicBool::new(false),
                frame_chrome_syncs: parking_lot::Mutex::new(Vec::new()),
                floating_pill_sync_count: std::sync::atomic::AtomicUsize::new(0),
                trim_memory_count: std::sync::atomic::AtomicUsize::new(0),
                hibernation_trim_schedule_count: std::sync::atomic::AtomicUsize::new(0),
                last_hibernation_trim_release: AtomicBool::new(false),
                desktop_widget_open: AtomicBool::new(false),
                hibernated_shrink: AtomicBool::new(false),
            }
        }
    }

    impl WindowController for HeadlessWinCtrl {
        fn show_and_focus(&self) {
            self.visible.store(true, Ordering::Release);
        }
        fn hide_to_tray(&self, trim_working_set: bool) {
            self.visible.store(false, Ordering::Release);
            self.last_trim.store(trim_working_set, Ordering::Release);
        }
        fn toggle_visibility(&self, trim_working_set: bool) {
            if self.is_visible() {
                self.hide_to_tray(trim_working_set);
            } else {
                self.show_and_focus();
            }
        }
        fn is_visible(&self) -> bool {
            self.visible.load(Ordering::Acquire)
        }
        fn request_repaint(&self) {}
        fn request_close(&self) {
            self.close_requested_flag.store(true, Ordering::Release);
        }
        fn copy_to_clipboard(&self, _text: &str) -> bool {
            true
        }
        fn sync_floating_pill_window(&self) {
            self.floating_pill_sync_count.fetch_add(1, Ordering::AcqRel);
        }
        fn sync_window_frame_chrome(&self, use_window_frame: bool) {
            self.frame_chrome_syncs.lock().push(use_window_frame);
        }
        fn trim_memory(&self) {
            self.trim_memory_count.fetch_add(1, Ordering::AcqRel);
        }
        fn set_desktop_widget_open(&self, open: bool) {
            self.desktop_widget_open.store(open, Ordering::Release);
        }
        fn schedule_hibernation_trim(&self, release_window_on_close: bool) {
            self.last_hibernation_trim_release
                .store(release_window_on_close, Ordering::Release);
            self.hibernation_trim_schedule_count
                .fetch_add(1, Ordering::AcqRel);
        }
        fn set_hibernated_shrink(&self, shrunk: bool) {
            self.hibernated_shrink.store(shrunk, Ordering::Release);
        }
    }

    fn build_rich_test_snapshot() -> UiSnapshot {
        let mut snap = UiSnapshot {
            core_running: true,
            core_version: "v1.19.3".to_string(),
            profiles: serde_yaml_ng::from_str::<ProfileConfig>(
                r#"
current: p1
items:
  - id: p1
    name: MESL Premium
    type: remote
    url: https://example.com/sub.yaml
    interval: 60
    updated: 1730000000
    override: [ov1]
    extra:
      upload: 1073741824
      download: 4294967296
      total: 107374182400
      expire: 1893456000
  - id: p2
    name: local_split.yaml
    type: local
    updated: 1725000000
"#,
            )
            .expect("parse test ProfileConfig"),
            overrides: serde_yaml_ng::from_str::<OverrideConfig>(
                r#"
items:
  - id: ov1
    name: Direct Override
    type: local
    ext: yaml
    global: true
    updated: 1730000000
"#,
            )
            .expect("parse test OverrideConfig"),
            ..Default::default()
        };
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "Tokyo-01".to_string(),
            all: vec![
                ProxyNodeView {
                    name: "Tokyo-01".to_string(),
                    proxy_type: "VLESS".to_string(),
                    alive: true,
                    delay_ms: Some(42),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "Offline-02".to_string(),
                    proxy_type: "Trojan".to_string(),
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
        let conn_snap = ConnectionSnapshot {
            download_total: 12_582_912,
            upload_total: 3_145_728,
            connections: vec![ConnectionItem {
                id: "c1".to_string(),
                metadata: ConnectionMetadata {
                    network: "tcp".to_string(),
                    host: "api.github.com".to_string(),
                    source_ip: "127.0.0.1".to_string(),
                    source_port: "54321".to_string(),
                    destination_port: "443".to_string(),
                    process: "git.exe".to_string(),
                    ..Default::default()
                },
                upload: 4096,
                download: 65536,
                upload_speed: 512,
                download_speed: 8192,
                start: "2026-12-17T06:00:00Z".to_string(),
                chains: vec!["Tokyo-01".to_string(), "Proxy".to_string()],
                rule: "DomainSuffix".to_string(),
                rule_payload: "github.com".to_string(),
            }],
        };
        snap.connections = Arc::new(conn_snap);
        Arc::make_mut(&mut snap.rules).push(RuleItem {
            index: 1,
            rule_type: "DomainSuffix".to_string(),
            payload: "github.com".to_string(),
            proxy: "Proxy".to_string(),
            ..Default::default()
        });
        let mut logs = VecDeque::new();
        logs.push_back(LogEntry {
            time: "14:00:01".to_string(),
            level: LogLevel::Info,
            payload: "[TCP] 127.0.0.1:54321 --> api.github.com:443 match DomainSuffix(github.com)"
                .to_string(),
        });
        snap.logs = Arc::new(logs);
        snap.toasts.push(ToastMessage {
            id: 1,
            level: ToastLevel::Info,
            text: "Long notification toast message verifying 340px wrap boundary without pushing close button off card".to_string(),
            created_unix_ms: current_unix_ms(),
        });
        snap
    }

    fn headless_test_app(
        snapshot: Arc<RwLock<UiSnapshot>>,
        ui_hibernating: Arc<AtomicBool>,
        win_ctrl: Arc<dyn WindowController>,
        hidden_to_tray: bool,
    ) -> ClashPartyNativeApp {
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        ClashPartyNativeApp {
            snapshot,
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette: ThemePalette::studio_cream_light(),
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray,
            last_wake_at: None,
            ui_hibernating,
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        }
    }

    #[test]
    fn headless_all_pages_render_at_min_and_desktop_resolutions_and_handle_tray_toggle() {
        let ctx = egui::Context::default();
        install_system_fonts(&ctx);
        let palette = apply_theme(&ctx, ThemeMode::Dark);
        let snapshot = Arc::new(RwLock::new(build_rich_test_snapshot()));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let win_ctrl: Arc<dyn WindowController> = Arc::new(HeadlessWinCtrl::new(true));

        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette,
            applied_theme_key: Some((ThemeMode::Dark, true)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl: Arc::clone(&win_ctrl),
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        let pages = [
            NavPage::Proxies,
            NavPage::Profiles,
            NavPage::Overrides,
            NavPage::Connections,
            NavPage::Rules,
            NavPage::Network,
            NavPage::TrafficLogs,
            NavPage::Settings,
        ];

        for &(w, h) in &[(840.0_f32, 560.0_f32), (1280.0_f32, 820.0_f32)] {
            for &page in &pages {
                app.current_page = page;
                // Run 2 frames per page so single-frame deferred equal-height card measurements converge
                for _ in 0..2 {
                    let raw_input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))),
                        ..Default::default()
                    };
                    let _ = ctx.run(raw_input, |ctx| {
                        let mut snap = app.snapshot.read().clone();
                        app.sync_theme_if_needed(ctx, snap.app_config.app_theme);
                        app.sync_window_frame_if_needed(ctx, snap.app_config.use_window_frame);
                        let i18n = I18n::new(snap.app_config.language);
                        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                        let _ = app.handle_window_lifecycle(ctx, &mut snap);
                        app.render_sidebar(ctx, &snap, i18n, is_maximized);
                        let _ = app.render_top_header(ctx, &snap, i18n, is_maximized);
                        app.render_central_panel(ctx, &snap, i18n);
                        if !snap.app_config.use_window_frame {
                            app.render_frameless_resize_borders(ctx, is_maximized);
                        }
                        app.render_toasts(ctx, &snap);
                    });
                }
            }
        }

        // Verify external tray hide -> show round-trip
        snapshot.write().hide_window_requested = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            let _ = app.handle_window_lifecycle(ctx, &mut snap);
        });
        assert!(app.hidden_to_tray);
        assert!(!snapshot.read().hide_window_requested);

        snapshot.write().show_window_requested = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            let _ = app.handle_window_lifecycle(ctx, &mut snap);
        });
        assert!(!app.hidden_to_tray);
        assert!(!snapshot.read().show_window_requested);
        assert!(!ui_hibernating.load(Ordering::Acquire));
    }

    #[test]
    fn frameless_window_frame_sync_close_action_and_update_badge_behave_cleanly() {
        let ctx = egui::Context::default();
        install_system_fonts(&ctx);
        let palette = apply_theme(&ctx, ThemeMode::Light);
        let mut init_snap = build_rich_test_snapshot();
        init_snap.app_config.use_window_frame = false;
        init_snap.app_config.release_window_on_close = true;
        init_snap.app_update.status = AppUpdateStatus::Available;
        init_snap.app_update.latest_version = Some("2.0.5.5".to_string());

        let snapshot = Arc::new(RwLock::new(init_snap));
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();

        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette,
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // 1. Initial sync updates window chrome (native hook on macOS without stripping rounded
        // corners via Decorations(false); ViewportCommand::Decorations on Windows/Linux).
        let out1 = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1080.0, 720.0))),
                ..Default::default()
            },
            |ctx| {
                let snap = app.snapshot.read().clone();
                app.sync_window_frame_if_needed(ctx, snap.app_config.use_window_frame);
                let i18n = I18n::new(snap.app_config.language);
                app.render_sidebar(ctx, &snap, i18n, false);
                let _ = app.render_top_header(ctx, &snap, i18n, false);
                app.render_central_panel(ctx, &snap, i18n);
                app.render_frameless_resize_borders(ctx, false);
            },
        );
        let cmds1 = &out1.viewport_output[&egui::ViewportId::ROOT].commands;
        #[cfg(target_os = "macos")]
        {
            assert!(
                !cmds1
                    .iter()
                    .any(|c| matches!(c, ViewportCommand::Decorations(_))),
                "macOS must never emit ViewportCommand::Decorations to preserve native rounded corners"
            );
            assert_eq!(ctrl_concrete.frame_chrome_syncs.lock().as_slice(), &[false]);
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(cmds1.contains(&ViewportCommand::Decorations(false)));
            assert!(ctrl_concrete.frame_chrome_syncs.lock().is_empty());
        }
        assert_eq!(app.last_use_window_frame, Some(false));

        let out2 = ctx.run(egui::RawInput::default(), |ctx| {
            app.sync_window_frame_if_needed(ctx, false);
        });
        let cmds2 = &out2.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(!cmds2
            .iter()
            .any(|c| matches!(c, ViewportCommand::Decorations(_))));
        #[cfg(target_os = "macos")]
        assert_eq!(ctrl_concrete.frame_chrome_syncs.lock().as_slice(), &[false]);

        let out3 = ctx.run(egui::RawInput::default(), |ctx| {
            app.sync_window_frame_if_needed(ctx, true);
        });
        let cmds3 = &out3.viewport_output[&egui::ViewportId::ROOT].commands;
        #[cfg(target_os = "macos")]
        {
            assert!(!cmds3
                .iter()
                .any(|c| matches!(c, ViewportCommand::Decorations(_))));
            assert_eq!(
                ctrl_concrete.frame_chrome_syncs.lock().as_slice(),
                &[false, true]
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(cmds3.contains(&ViewportCommand::Decorations(true)));
            assert!(ctrl_concrete.frame_chrome_syncs.lock().is_empty());
        }
        assert_eq!(app.last_use_window_frame, Some(true));

        // 1b. Floating pill native layer sync is now a zero-repaint no-op on all platforms
        //     (Windows/macOS use standalone native capsules; Linux avoids 80ms root repaints on Wayland)
        for _ in 0..8 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.sync_floating_pill_native_layer(ctx, true);
            });
        }
        assert_eq!(
            ctrl_concrete
                .floating_pill_sync_count
                .load(Ordering::Acquire),
            0
        );
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.sync_floating_pill_native_layer(ctx, false);
        });
        assert!(!app.floating_pill_was_visible);
        assert_eq!(app.floating_pill_layer_sync_frames, 0);
        for _ in 0..6 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.sync_floating_pill_native_layer(ctx, true);
            });
        }
        assert_eq!(
            ctrl_concrete
                .floating_pill_sync_count
                .load(Ordering::Acquire),
            0
        );

        // 2. Custom X close hides to tray with release_window_on_close trim + hibernation
        let out_hide = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            app.handle_close_action(ctx, &mut snap, false);
        });
        assert!(app.hidden_to_tray);
        assert!(!ctrl_concrete.is_visible());
        assert!(ctrl_concrete.last_trim.load(Ordering::Acquire));
        assert!(ui_hibernating.load(Ordering::Acquire));
        assert!(out_hide.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::Visible(false)));
        assert!(cmd_rx.try_recv().is_err());

        // 3. When tray is disabled, custom X dispatches Shutdown + ViewportCommand::Close
        app.hidden_to_tray = false;
        snapshot.write().app_config.disable_tray = true;
        let out_close = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            app.handle_close_action(ctx, &mut snap, false);
        });
        assert!(app.shutdown_dispatched);
        assert!(ctrl_concrete.close_requested_flag.load(Ordering::Acquire));
        assert!(out_close.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::Close));
        assert!(matches!(cmd_rx.try_recv(), Ok(CoreCommand::Shutdown)));
    }

    #[test]
    fn minimize_wake_grace_period_prevents_stale_rehibernation_and_respects_floating_pill() {
        let ctx = egui::Context::default();
        let palette = apply_theme(&ctx, ThemeMode::Light);
        let mut init_snap = build_rich_test_snapshot();
        init_snap.app_config.show_floating_window = true;
        let snapshot = Arc::new(RwLock::new(init_snap));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui_hibernating = Arc::new(AtomicBool::new(true));
        let win_ctrl: Arc<dyn WindowController> = Arc::new(HeadlessWinCtrl::new(false));

        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette,
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: true,
            last_wake_at: None,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // Waking from minimized records `last_wake_at` and suppresses stale Frame-2 `is_minimized`
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.wake_main_window(ctx);
        });
        assert!(app.last_wake_at.is_some());
        assert!(!ui_hibernating.load(Ordering::Acquire));
        assert!(!app.is_minimized_for_hibernation(true));
        assert!(!app.is_minimized_for_hibernation(false));

        // Once the 700ms grace period elapses, genuine minimization re-enables hibernation
        app.last_wake_at = Instant::now().checked_sub(Duration::from_millis(800));
        assert!(app.is_minimized_for_hibernation(true));
        assert!(!app.is_minimized_for_hibernation(false));

        // Close-to-tray hibernates immediately on Windows/macOS (native pill); stays awake on Linux
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            app.handle_close_action(ctx, &mut snap, false);
        });
        assert!(app.hidden_to_tray);
        assert_eq!(
            ui_hibernating.load(Ordering::Acquire),
            cfg!(any(windows, target_os = "macos"))
        );
    }

    #[test]
    fn minimized_release_window_on_close_enters_full_hibernation_and_restores_fonts() {
        assert!(!should_minimized_full_hibernate(true, false));
        assert!(!should_minimized_full_hibernate(false, true));
        assert_eq!(should_minimized_full_hibernate(true, true), cfg!(windows));

        let ctx = egui::Context::default();
        let mut snap = build_rich_test_snapshot();
        snap.app_config.release_window_on_close = true;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.show_floating_window = false;
        let snapshot = Arc::new(RwLock::new(snap));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();

        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette: ThemePalette::studio_cream_light(),
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        let snap_copy = app.snapshot.read().clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(app.finish_hidden_or_minimized_frame(ctx, &snap_copy, true, false));
        });
        if cfg!(windows) {
            assert_eq!(
                app.hibernation_purge_level,
                HibernationPurgeLevel::FullHibernation
            );
            assert!(app.fonts_purged_for_hibernation);
            assert!(ui_hibernating.load(Ordering::Acquire));
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                1
            );
            assert!(
                ctrl_concrete
                    .last_hibernation_trim_release
                    .load(Ordering::Acquire),
                "minimized hibernation must schedule delayed working-set trims when release is on"
            );

            // Repeated minimized frames stay idempotent (no duplicate trim scheduling).
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                assert!(app.finish_hidden_or_minimized_frame(ctx, &snap_copy, true, false));
            });
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                1
            );

            // Restoring the main window reloads system fonts and clears hibernation flags.
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.prepare_active_frame_resources(ctx, false, false, false, false);
            });
            assert!(!app.fonts_purged_for_hibernation);
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!ui_hibernating.load(Ordering::Acquire));
        } else {
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!app.fonts_purged_for_hibernation);
            assert!(ui_hibernating.load(Ordering::Acquire));
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                0
            );
        }
    }

    #[test]
    fn minimized_release_toggle_reschedules_full_hibernation_trim() {
        let ctx = egui::Context::default();
        let mut snap = build_rich_test_snapshot();
        snap.app_config.release_window_on_close = false;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.show_floating_window = false;
        let snapshot = Arc::new(RwLock::new(snap));
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();
        let mut app = headless_test_app(
            Arc::clone(&snapshot),
            Arc::clone(&ui_hibernating),
            win_ctrl,
            false,
        );
        let snap_off = app.snapshot.read().clone();

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(app.finish_hidden_or_minimized_frame(ctx, &snap_off, true, false));
        });
        if cfg!(windows) {
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!app.fonts_purged_for_hibernation);
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                1,
                "minimized without release must still schedule flush-only trim once"
            );
            assert!(!ctrl_concrete
                .last_hibernation_trim_release
                .load(Ordering::Acquire));
        } else {
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!app.fonts_purged_for_hibernation);
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                0
            );
        }
        assert!(ui_hibernating.load(Ordering::Acquire));

        // Enabling `releaseWindowOnClose` while already minimized must upgrade purge state and
        // schedule the release working-set trims even though `ui_hibernating` was already true.
        app.snapshot.write().app_config.release_window_on_close = true;
        let snap_on = app.snapshot.read().clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(app.finish_hidden_or_minimized_frame(ctx, &snap_on, true, false));
        });
        if cfg!(windows) {
            assert_eq!(
                app.hibernation_purge_level,
                HibernationPurgeLevel::FullHibernation
            );
            assert!(app.fonts_purged_for_hibernation);
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                2,
                "enabling release while minimized must schedule release trims"
            );
            assert!(ctrl_concrete
                .last_hibernation_trim_release
                .load(Ordering::Acquire));
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.prepare_active_frame_resources(ctx, false, false, false, false);
            });
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!app.fonts_purged_for_hibernation);
            assert_eq!(app.hibernation_purge_flush_frames, 0);
            assert!(!ui_hibernating.load(Ordering::Acquire));
        } else {
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!app.fonts_purged_for_hibernation);
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                0
            );
        }
    }

    #[test]
    fn minimized_with_detached_update_window_purges_main_once_and_keeps_fonts() {
        let ctx = egui::Context::default();
        let mut snap = build_rich_test_snapshot();
        snap.app_config.release_window_on_close = true;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.show_floating_window = false;
        let snapshot = Arc::new(RwLock::new(snap));
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();
        let mut app = headless_test_app(
            Arc::clone(&snapshot),
            Arc::clone(&ui_hibernating),
            win_ctrl,
            false,
        );
        app.update_modal_open = true;
        app.update_modal_detached = true;
        app.detached_update
            .is_embedded
            .store(false, Ordering::Release);
        let snap_cur = app.snapshot.read().clone();

        // Repeated minimized root frames with a detached update window must keep the purge level
        // off `None` (so `purge_main_window_resources` stays idempotent), keep CJK fonts loaded
        // for the update window, and trim memory only once.
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.prepare_active_frame_resources(ctx, false, true, false, false);
                assert!(app.finish_hidden_or_minimized_frame(ctx, &snap_cur, true, false));
            });
        }
        if cfg!(windows) {
            assert_eq!(
                app.hibernation_purge_level,
                HibernationPurgeLevel::MainWindowHiddenOnly
            );
            assert!(!app.fonts_purged_for_hibernation);
            assert_eq!(
                ctrl_concrete.trim_memory_count.load(Ordering::Acquire),
                1,
                "minimized + detached update window must trim memory once, not every frame"
            );
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                0
            );
        } else {
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!app.fonts_purged_for_hibernation);
            assert_eq!(ctrl_concrete.trim_memory_count.load(Ordering::Acquire), 0);
        }
        assert!(!ui_hibernating.load(Ordering::Acquire));

        // Restoring the main window clears the purge level and flush counters.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.prepare_active_frame_resources(ctx, false, false, false, false);
        });
        assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
        assert!(!app.fonts_purged_for_hibernation);
        assert_eq!(app.hibernation_purge_flush_frames, 0);
    }

    #[test]
    fn update_early_return_minimized_frame_enters_and_restores_hibernation() {
        let ctx = egui::Context::default();
        let mut snap = build_rich_test_snapshot();
        snap.app_config.release_window_on_close = true;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.show_floating_window = false;
        let snapshot = Arc::new(RwLock::new(snap));
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();
        let mut app = headless_test_app(
            Arc::clone(&snapshot),
            Arc::clone(&ui_hibernating),
            win_ctrl,
            false,
        );
        let mut frame = eframe::Frame::_new_kittest();
        let minimized_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            viewports: [(
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    minimized: Some(true),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let _ = ctx.run(minimized_input, |ctx| {
            eframe::App::update(&mut app, ctx, &mut frame);
        });
        if cfg!(windows) {
            assert_eq!(
                app.hibernation_purge_level,
                HibernationPurgeLevel::FullHibernation
            );
            assert!(app.fonts_purged_for_hibernation);
            assert!(ui_hibernating.load(Ordering::Acquire));
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                1
            );
            assert!(ctrl_concrete
                .last_hibernation_trim_release
                .load(Ordering::Acquire));
        } else {
            assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
            assert!(!app.fonts_purged_for_hibernation);
            assert!(ui_hibernating.load(Ordering::Acquire));
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                0
            );
        }

        let restored_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            ..Default::default()
        };
        let _ = ctx.run(restored_input, |ctx| {
            eframe::App::update(&mut app, ctx, &mut frame);
        });
        assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
        assert!(!app.fonts_purged_for_hibernation);
        assert_eq!(app.hibernation_purge_flush_frames, 0);
        assert!(!ui_hibernating.load(Ordering::Acquire));
    }

    #[test]
    fn minimized_during_wake_grace_requests_repaint_at_grace_expiry() {
        let mut snap = build_rich_test_snapshot();
        snap.app_config.release_window_on_close = true;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.show_floating_window = false;
        let snapshot = Arc::new(RwLock::new(snap));
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();
        let mut app = headless_test_app(
            Arc::clone(&snapshot),
            Arc::clone(&ui_hibernating),
            win_ctrl,
            false,
        );

        app.last_wake_at = None;
        assert_eq!(
            app.minimized_grace_repaint_delay(true, false, false, true),
            None
        );
        app.last_wake_at = Some(Instant::now());
        if cfg!(windows) {
            let remaining = app
                .minimized_grace_repaint_delay(true, false, false, true)
                .expect("minimized frame inside wake grace must schedule one repaint");
            assert!(remaining > Duration::ZERO && remaining <= WAKE_MINIMIZE_GRACE);
            assert_eq!(
                app.minimized_grace_repaint_delay(true, true, false, true),
                None
            );
            assert_eq!(
                app.minimized_grace_repaint_delay(true, false, true, true),
                None
            );
            assert_eq!(
                app.minimized_grace_repaint_delay(true, false, false, false),
                None
            );
            assert_eq!(
                app.minimized_grace_repaint_delay(false, false, false, true),
                None
            );
            app.hidden_to_tray = true;
            assert_eq!(
                app.minimized_grace_repaint_delay(true, false, false, true),
                None
            );
        } else {
            assert_eq!(
                app.minimized_grace_repaint_delay(true, false, false, true),
                None
            );
        }
    }

    #[test]
    fn toast_close_button_stays_strictly_inside_card_for_long_error_messages() {
        let ctx = egui::Context::default();
        install_system_fonts(&ctx);

        let long_cases = [
            "切换 Mihomo 内核失败：未找到目标可执行文件 C:/Users/ExampleUser/AppData/Roaming/mihomo-party/cores/mihomo-specific.exe，请检查内核目录或重新下载校验安装包",
            "https://github.com/MetaCubeX/mihomo/releases/download/v1.19.10/mihomo-windows-amd64-compatible-v1.19.10.zip?token=superlongunbrokenerrortokenthatmustneverpushtheclosebuttonoutsidecardbounds",
        ];

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = apply_theme(&ctx, mode);
            for (idx, msg) in long_cases.iter().enumerate() {
                let mut card_rect = Rect::NOTHING;
                let mut close_rect = Rect::NOTHING;

                // Run 2 frames so RIGHT_BOTTOM anchored Area settles its measured size/position
                for _ in 0..2 {
                    let raw_input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1080.0, 720.0))),
                        ..Default::default()
                    };
                    let _ = ctx.run(raw_input, |ctx| {
                        egui::Area::new(Id::new(("test_toast_area", idx)))
                            .order(Order::Tooltip)
                            .movable(false)
                            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -18.0))
                            .show(ctx, |ui| {
                                let (_, c_rect, x_rect) = render_single_toast_card_measured(
                                    ui,
                                    ("test_toast", idx),
                                    ToastLevel::Error,
                                    msg,
                                    &palette,
                                );
                                card_rect = c_rect;
                                close_rect = x_rect;
                            });
                    });
                }

                assert!(
                    card_rect.width() <= 336.5,
                    "toast card width {} must not exceed 336px",
                    card_rect.width()
                );
                assert!(
                    close_rect.right() <= card_rect.right() - 8.0,
                    "close button right ({}) overflowed card right ({}) - 8px",
                    close_rect.right(),
                    card_rect.right()
                );
                assert!(close_rect.left() >= card_rect.left() + 8.0);
                assert!(close_rect.top() >= card_rect.top());
                assert!(close_rect.bottom() <= card_rect.bottom());

                // Clicking inside close_rect must trigger dismiss
                let click_pos = close_rect.center();
                let mut dismissed = false;
                for pressed in [true, false] {
                    let click_input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1080.0, 720.0))),
                        events: vec![
                            egui::Event::PointerMoved(click_pos),
                            egui::Event::PointerButton {
                                pos: click_pos,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    };
                    let _ = ctx.run(click_input, |ctx| {
                        egui::Area::new(Id::new(("test_toast_area", idx)))
                            .order(Order::Tooltip)
                            .movable(false)
                            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -18.0))
                            .show(ctx, |ui| {
                                let (d, _, _) = render_single_toast_card_measured(
                                    ui,
                                    ("test_toast", idx),
                                    ToastLevel::Error,
                                    msg,
                                    &palette,
                                );
                                if d {
                                    dismissed = true;
                                }
                            });
                    });
                }
                assert!(dismissed, "clicking toast close button must dismiss toast");
            }
        }
    }

    #[test]
    fn sidebar_mini_traffic_chart_renders_with_empty_and_populated_history_and_navigates() {
        let ctx = egui::Context::default();
        install_system_fonts(&ctx);
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let win_ctrl: Arc<dyn WindowController> = Arc::new(HeadlessWinCtrl::new(true));

        let mut base_snap = build_rich_test_snapshot();
        base_snap.traffic_history.clear();
        base_snap.traffic_current = TrafficSample { up: 0, down: 0 };
        let snapshot = Arc::new(RwLock::new(base_snap));

        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette: apply_theme(&ctx, ThemeMode::Light),
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating,
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        fn find_rect_by_height(shape: &Shape, target_h: f32) -> Option<Rect> {
            match shape {
                Shape::Vec(children) => children
                    .iter()
                    .find_map(|c| find_rect_by_height(c, target_h)),
                Shape::Rect(rs)
                    if (rs.rect.height() - target_h).abs() < 1.0 && rs.rect.width() > 120.0 =>
                {
                    Some(rs.rect)
                }
                _ => None,
            }
        }
        fn collect_chart_primitives(
            shape: &Shape,
            chart_rect: Rect,
            paths: &mut Vec<Vec<Pos2>>,
            polygons: &mut usize,
            texts: &mut Vec<String>,
        ) {
            match shape {
                Shape::Vec(children) => {
                    for c in children {
                        collect_chart_primitives(c, chart_rect, paths, polygons, texts);
                    }
                }
                Shape::Path(p)
                    if !p.points.is_empty()
                        && p.points
                            .iter()
                            .all(|pt| chart_rect.expand(1.5).contains(*pt)) =>
                {
                    if p.closed && p.fill != Color32::TRANSPARENT {
                        *polygons += 1;
                    } else if !p.closed {
                        paths.push(p.points.clone());
                    }
                }
                Shape::Text(ts) if chart_rect.expand(2.0).contains(ts.pos) => {
                    texts.push(ts.galley.text().to_string());
                }
                _ => {}
            }
        }

        // 1. Empty traffic history (flat baseline, zero curves/area fills) in Light & Dark modes
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            app.palette = apply_theme(&ctx, mode);
            let snap = snapshot.read().clone();
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1080.0, 720.0))),
                    ..Default::default()
                },
                |ctx| {
                    app.render_sidebar(ctx, &snap, I18n::new(AppLanguage::ZhCn), false);
                },
            );
            let chart_rect = out
                .shapes
                .iter()
                .find_map(|c| find_rect_by_height(&c.shape, 48.0))
                .expect("48px sidebar mini traffic chart box must be rendered when empty");
            let mut paths = Vec::new();
            let mut polygons = 0;
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                collect_chart_primitives(
                    &clipped.shape,
                    chart_rect,
                    &mut paths,
                    &mut polygons,
                    &mut texts,
                );
            }
            assert!(
                paths.is_empty() && polygons == 0,
                "empty traffic history must draw only baseline without curves or area fills"
            );
        }

        // 2. Populated traffic history (> 60 samples) + verify curves, fills, peak text & navigation
        {
            let mut w = snapshot.write();
            for i in 0..70u64 {
                w.traffic_history.push_back(TrafficSample {
                    up: (i % 12) * 32_768,
                    down: (i % 15) * 131_072,
                });
            }
            w.traffic_current = TrafficSample {
                up: 128 * 1024,
                down: 1_536 * 1024,
            };
        }

        let snap = snapshot.read().clone();
        let out_pop = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1080.0, 720.0))),
                ..Default::default()
            },
            |ctx| {
                app.render_sidebar(ctx, &snap, I18n::new(AppLanguage::EnUs), false);
            },
        );
        let footer_card_rect = out_pop
            .shapes
            .iter()
            .find_map(|c| find_rect_by_height(&c.shape, 122.0))
            .expect("sidebar 122px mini traffic card rect must be rendered");
        let pop_chart_rect = out_pop
            .shapes
            .iter()
            .find_map(|c| find_rect_by_height(&c.shape, 48.0))
            .expect("48px sidebar mini traffic chart box must be rendered when populated");
        assert!(footer_card_rect.contains_rect(pop_chart_rect));

        let mut pop_paths = Vec::new();
        let mut pop_polygons = 0;
        let mut pop_texts = Vec::new();
        for clipped in &out_pop.shapes {
            collect_chart_primitives(
                &clipped.shape,
                pop_chart_rect,
                &mut pop_paths,
                &mut pop_polygons,
                &mut pop_texts,
            );
        }
        assert_eq!(
            pop_paths.len(),
            2,
            "populated chart must draw exactly 2 dual-series curves (down + up)"
        );
        assert!(
            pop_paths.iter().all(|pts| pts.len() >= 60),
            "each dual-series curve must cover the 60-slot rolling window"
        );
        assert!(
            pop_polygons >= 20,
            "populated chart must paint translucent area fill polygons under curves"
        );
        assert!(
            pop_texts.iter().any(|t| t.contains("MB/s")),
            "populated chart must render peak speed indicator inside chart rect, got {pop_texts:?}"
        );

        let click_pos = footer_card_rect.center();
        for pressed in [true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1080.0, 720.0))),
                    events: vec![
                        egui::Event::PointerMoved(click_pos),
                        egui::Event::PointerButton {
                            pos: click_pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    app.render_sidebar(ctx, &snap, I18n::new(AppLanguage::EnUs), false);
                },
            );
        }
        assert_eq!(
            app.current_page,
            NavPage::TrafficLogs,
            "clicking sidebar mini traffic card must navigate to TrafficLogs"
        );
    }

    #[test]
    fn desktop_widget_prevents_hibernation_when_hidden_to_tray_and_applies_actions() {
        let ctx = egui::Context::default();
        let palette = apply_theme(&ctx, ThemeMode::Light);
        let mut init_snap = build_rich_test_snapshot();
        init_snap.app_config.show_floating_window = false;
        init_snap.app_config.show_desktop_widget = true;
        init_snap.app_config.desktop_widget_size = cp_types::DesktopWidgetSize::Medium;
        let snapshot = Arc::new(RwLock::new(init_snap));
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();

        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette,
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // Closing main window to tray while desktop widget is enabled:
        // - Windows/macOS use pure-native OS DesktopWidgetController (zero OpenGL/egui),
        //   so closing main window enters FullHibernation immediately (`ui_hibernating == true`).
        // - Linux hosts Desktop Widget as an egui secondary viewport (`ui_hibernating == false`).
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            app.handle_close_action(ctx, &mut snap, false);
        });
        assert!(app.hidden_to_tray);
        if cfg!(any(windows, target_os = "macos")) {
            assert!(
                ui_hibernating.load(Ordering::Acquire),
                "native OS desktop widget on Windows/macOS must allow immediate ui_hibernating == true"
            );
        } else {
            assert!(
                !ui_hibernating.load(Ordering::Acquire),
                "Linux egui desktop widget must keep ui_hibernating == false"
            );
        }

        // Applying desktop widget actions updates snapshot optimistically and dispatches CoreCommands
        let mut woke = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap = app.snapshot.read().clone();
            woke = app.apply_desktop_widget_actions(
                ctx,
                &mut snap,
                vec![
                    DesktopWidgetUiAction::CoreWidget(cp_types::WidgetAction::TogglePrimaryProxy),
                    DesktopWidgetUiAction::CycleSize,
                    DesktopWidgetUiAction::SetPinToDesktop(false),
                    DesktopWidgetUiAction::SetLocked(true),
                    DesktopWidgetUiAction::CoreWidget(cp_types::WidgetAction::OpenMainWindow),
                ],
            );
        });
        assert!(woke, "OpenMainWindow widget action must wake main window");
        assert!(!app.hidden_to_tray);
        if cfg!(target_os = "macos") && app.macos_pending_show_after_resize {
            assert!(!ctrl_concrete.is_visible());
        } else {
            assert!(ctrl_concrete.is_visible());
        }
        assert_eq!(
            snapshot.read().app_config.desktop_widget_size,
            cp_types::DesktopWidgetSize::Large
        );
        assert!(!snapshot.read().app_config.desktop_widget_pin_desktop);
        assert!(snapshot.read().app_config.desktop_widget_locked);

        let mut emitted = Vec::new();
        while let Ok(cmd) = cmd_rx.try_recv() {
            emitted.push(cmd);
        }
        assert!(emitted.iter().any(|c| matches!(
            c,
            CoreCommand::ExecuteWidgetAction(cp_types::WidgetAction::TogglePrimaryProxy)
        )));
        assert!(emitted.iter().any(|c| matches!(
            c,
            CoreCommand::ExecuteWidgetAction(cp_types::WidgetAction::OpenMainWindow)
        )));
        assert!(emitted.iter().any(|c| matches!(
            c,
            CoreCommand::UpdateAppPreferences {
                desktop_widget_size: cp_types::DesktopWidgetSize::Large,
                desktop_widget_pin_desktop: false,
                desktop_widget_locked: true,
                ..
            }
        )));
    }

    #[test]
    fn hibernation_purge_releases_fonts_trims_memory_and_restores_on_wake() {
        let mut snap = build_rich_test_snapshot();
        snap.app_config.release_window_on_close = true;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.show_floating_window = false;
        let snapshot = Arc::new(RwLock::new(snap));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel::<CoreCommand>();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();

        let ctx = egui::Context::default();
        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette: ThemePalette::studio_cream_light(),
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // 1. Hide with release_window_on_close = true purges CJK font atlas and arms 2-frame flush.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap_copy = app.snapshot.read().clone();
            app.handle_close_action(ctx, &mut snap_copy, false);
        });
        assert!(app.hidden_to_tray);
        assert_eq!(
            app.hibernation_purge_level,
            HibernationPurgeLevel::FullHibernation
        );
        assert!(app.fonts_purged_for_hibernation);
        if cfg!(any(windows, target_os = "macos")) {
            assert_eq!(app.hibernation_purge_flush_frames, 2);
            assert_eq!(ctrl_concrete.trim_memory_count.load(Ordering::Acquire), 0);

            // 2. Two idle hidden flush steps drain TexturesDelta and trigger trim_memory() exactly once.
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.step_hibernation_flush_frame(ctx);
                assert_eq!(ctrl_concrete.trim_memory_count.load(Ordering::Acquire), 0);
                app.step_hibernation_flush_frame(ctx);
            });
            assert_eq!(ctrl_concrete.trim_memory_count.load(Ordering::Acquire), 1);
        } else {
            // Linux avoids scheduling `request_repaint_after(80ms)` flush frames on hidden surfaces
            // (preventing Wayland `ControlFlow::Poll` spin) and trims immediately.
            assert_eq!(app.hibernation_purge_flush_frames, 0);
            assert_eq!(ctrl_concrete.trim_memory_count.load(Ordering::Acquire), 1);
        }

        // 3. Re-calling purge while already purged is idempotent (no duplicate trim).
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.purge_resources_for_hibernation(ctx, true);
        });
        assert_eq!(ctrl_concrete.trim_memory_count.load(Ordering::Acquire), 1);

        // 4. Wake restores fonts and resets purge flags cleanly.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.wake_main_window(ctx);
        });
        assert!(!app.hidden_to_tray);
        assert!(!app.fonts_purged_for_hibernation);
        assert_eq!(app.hibernation_purge_level, HibernationPurgeLevel::None);
        if cfg!(target_os = "macos") && app.macos_pending_show_after_resize {
            assert!(ctrl_concrete.hibernated_shrink.load(Ordering::Acquire));
        } else {
            assert!(!ctrl_concrete.hibernated_shrink.load(Ordering::Acquire));
        }
    }

    #[test]
    fn closing_main_with_widget_and_later_closing_widget_releases_memory_progressively() {
        let mut snap = build_rich_test_snapshot();
        snap.app_config.release_window_on_close = true;
        snap.app_config.show_desktop_widget = true;
        snap.app_config.show_floating_window = false;
        let snapshot = Arc::new(RwLock::new(snap));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel::<CoreCommand>();
        let ui_hibernating = Arc::new(AtomicBool::new(false));
        let ctrl_concrete = Arc::new(HeadlessWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = ctrl_concrete.clone();

        let ctx = egui::Context::default();
        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&snapshot),
            cmd_tx,
            data_dir: PathBuf::from("."),
            current_page: NavPage::Proxies,
            palette: ThemePalette::studio_cream_light(),
            applied_theme_key: Some((ThemeMode::Light, false)),
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::clone(&ui_hibernating),
            win_ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // 1. Close main window while Desktop Widget is open:
        //    - On Windows, Desktop Widget runs as a standalone Win32 layered window with zero
        //      OpenGL/egui dependency, so closing main enters FullHibernation immediately and
        //      purges the heavy CJK font atlas right away!
        //    - On macOS/Linux, Desktop Widget runs as an egui secondary viewport, so closing main
        //      purges main caches first (MainWindowHiddenOnly) and upgrades to FullHibernation
        //      once the widget closes.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let mut snap_copy = app.snapshot.read().clone();
            app.handle_close_action(ctx, &mut snap_copy, false);
        });
        assert!(app.hidden_to_tray);
        assert!(
            ctrl_concrete.last_trim.load(Ordering::Acquire),
            "hide_to_tray must receive release_window_on_close=true to schedule delayed trims"
        );
        if cfg!(any(windows, target_os = "macos")) {
            assert_eq!(
                app.hibernation_purge_level,
                HibernationPurgeLevel::FullHibernation
            );
            assert!(
                app.fonts_purged_for_hibernation,
                "Windows/macOS must purge CJK font atlas immediately even while native widget is open"
            );
            assert_eq!(app.hibernation_purge_flush_frames, 2);
            assert!(ui_hibernating.load(Ordering::Acquire));

            // Subsequent hidden frame stays idempotent (no duplicate trim scheduling)
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                let snap_copy = app.snapshot.read().clone();
                assert!(app.finish_hidden_or_minimized_frame(ctx, &snap_copy, false, false));
            });
            assert_eq!(
                ctrl_concrete
                    .hibernation_trim_schedule_count
                    .load(Ordering::Acquire),
                0
            );

            // External tray hide with Desktop Widget open also enters FullHibernation immediately
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.wake_main_window(ctx);
                app.snapshot.write().hide_window_requested = true;
                app.apply_external_hide_to_tray(ctx);
            });
            assert!(app.hidden_to_tray);
            assert_eq!(
                app.hibernation_purge_level,
                HibernationPurgeLevel::FullHibernation
            );
            assert!(app.fonts_purged_for_hibernation);
            assert!(ui_hibernating.load(Ordering::Acquire));
            return;
        }
        assert_eq!(
            app.hibernation_purge_level,
            HibernationPurgeLevel::MainWindowHiddenOnly
        );
        assert!(
            !app.fonts_purged_for_hibernation,
            "CJK fonts must remain loaded while Desktop Widget is still open"
        );
        assert!(!ui_hibernating.load(Ordering::Acquire));
        assert_eq!(
            ctrl_concrete.trim_memory_count.load(Ordering::Acquire),
            1,
            "closing main window with active widget must immediately trim working set"
        );

        // 2. Later close Desktop Widget while main window remains hidden:
        //    must upgrade purge level to FullHibernation, drop CJK fonts, arm 2 flush frames,
        //    set ui_hibernating = true, and schedule post-teardown hibernation trim.
        app.snapshot.write().app_config.show_desktop_widget = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let snap_copy = app.snapshot.read().clone();
            let handled = app.finish_hidden_or_minimized_frame(ctx, &snap_copy, false, false);
            assert!(handled);
        });
        assert_eq!(
            app.hibernation_purge_level,
            HibernationPurgeLevel::FullHibernation
        );
        assert!(
            app.fonts_purged_for_hibernation,
            "closing last Desktop Widget while hidden must purge heavy CJK font atlas"
        );
        assert_eq!(
            app.hibernation_purge_flush_frames, 0,
            "Linux avoids hidden flush timers on Wayland and trims immediately"
        );
        assert!(ui_hibernating.load(Ordering::Acquire));
        assert_eq!(
            ctrl_concrete
                .hibernation_trim_schedule_count
                .load(Ordering::Acquire),
            1,
            "entering deep hibernation after closing widget must schedule flush + delayed trim"
        );
        assert!(
            ctrl_concrete
                .last_hibernation_trim_release
                .load(Ordering::Acquire),
            "schedule_hibernation_trim must receive release_window_on_close=true"
        );

        // 3. Repeated hidden frames while already in FullHibernation must NOT duplicate trim scheduling.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let snap_copy = app.snapshot.read().clone();
            assert!(app.finish_hidden_or_minimized_frame(ctx, &snap_copy, false, false));
        });
        assert_eq!(
            ctrl_concrete
                .hibernation_trim_schedule_count
                .load(Ordering::Acquire),
            1,
            "repeated hidden frames in FullHibernation must not reschedule hibernation trim"
        );

        // 4. Reopening Desktop Widget from FullHibernation while main stays hidden restores CJK
        //    fonts and downgrades purge level back to MainWindowHiddenOnly.
        app.snapshot.write().app_config.show_desktop_widget = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.prepare_active_frame_resources(ctx, false, false, true, false);
        });
        assert!(
            !app.fonts_purged_for_hibernation,
            "reopening Desktop Widget while main stays hidden must reload CJK fonts"
        );
        assert_eq!(
            app.hibernation_purge_level,
            HibernationPurgeLevel::MainWindowHiddenOnly
        );
        assert!(!ui_hibernating.load(Ordering::Acquire));

        // 5. External tray hide (`apply_external_hide_to_tray`) with Desktop Widget open also trims
        //    main-window caches while keeping CJK fonts warm.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.wake_main_window(ctx);
            app.snapshot.write().hide_window_requested = true;
            app.apply_external_hide_to_tray(ctx);
        });
        assert!(app.hidden_to_tray);
        assert_eq!(
            app.hibernation_purge_level,
            HibernationPurgeLevel::MainWindowHiddenOnly
        );
        assert!(!app.fonts_purged_for_hibernation);
        assert_eq!(
            ctrl_concrete.trim_memory_count.load(Ordering::Acquire),
            3,
            "external tray hide with active widget must trim main-window memory immediately (steps 1, 2, and 5)"
        );
    }

    #[test]
    fn update_modal_auto_opens_on_new_popup_seq_and_renders_cleanly() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot {
            display_version: "2.0.5.14".to_string(),
            ..Default::default()
        };
        snap.app_update.status = AppUpdateStatus::Available;
        snap.app_update.latest_version = Some("2.0.5.15".to_string());
        snap.app_update.release_date = Some("2026-12-20".to_string());
        snap.app_update.release_notes =
            Some("### 更新内容\n\n- **新增**：定时检查更新与更新弹窗\n".to_string());
        snap.app_update.asset_name = Some("clash-macaron-macos-2.0.5.15-arm64.dmg".to_string());
        snap.app_update.asset_size = 88 * 1024 * 1024;
        snap.app_update.popup_seq = 1;

        let ctrl = Arc::new(HeadlessWinCtrl::new(true));
        let mut app = ClashPartyNativeApp {
            snapshot: Arc::new(RwLock::new(snap.clone())),
            cmd_tx,
            data_dir: PathBuf::from("/tmp/cp-test-update-modal"),
            current_page: NavPage::Proxies,
            palette: ThemePalette::for_dark_flag(false),
            applied_theme_key: None,
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::new(AtomicBool::new(false)),
            win_ctrl: ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // First frame simulates opening modal automatically when popup_seq advances while visible
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            let i18n = I18n::new(AppLanguage::ZhCn);
            app.render_sidebar(ctx, &snap, i18n, false);
            if !app.hidden_to_tray
                && snap.app_update.popup_seq > app.seen_update_popup_seq
                && snap.app_update.status == AppUpdateStatus::Available
            {
                app.seen_update_popup_seq = snap.app_update.popup_seq;
                app.update_modal_open = true;
            }
            app.render_update_modal(ctx, &snap, i18n, false);
        });
        assert!(app.update_modal_open);
        assert_eq!(app.seen_update_popup_seq, 1);

        // Long release note bullets must wrap strictly inside the main window boundary
        let mut long_snap = snap.clone();
        long_snap.app_update.release_notes = Some(format!(
            "### 更新内容\n\n- **新增**：{}\n- **Added**: {}\n",
            "超长更新说明测试内容".repeat(40),
            "very_long_release_notes_bullet_without_overflow_".repeat(12)
        ));
        let narrow_screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(840.0, 560.0));
        let long_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(narrow_screen),
                ..Default::default()
            },
            |ctx| {
                app.render_update_modal(ctx, &long_snap, I18n::new(AppLanguage::ZhCn), false);
            },
        );
        let card_rect = ctx
            .memory(|mem| mem.area_rect(Id::new("cp_update_modal_card")))
            .expect("update modal card rect");
        assert!(
            card_rect.left() >= narrow_screen.left() - 1.0
                && card_rect.right() <= narrow_screen.right() + 1.0,
            "update modal card must stay inside main window bounds: card={card_rect:?}, screen={narrow_screen:?}"
        );
        let _ = long_out;

        // Multi-line Error / Downloading / ReadyManual (with & without downloaded_path / last_error)
        // banners across narrow 260..520px must stay within BOTH height and width bounds
        for (lang, status, with_dl_path, with_err) in [
            (AppLanguage::ZhCn, AppUpdateStatus::Available, false, false),
            (AppLanguage::EnUs, AppUpdateStatus::Available, false, false),
            (
                AppLanguage::EnUs,
                AppUpdateStatus::Downloading,
                false,
                false,
            ),
            (AppLanguage::ZhCn, AppUpdateStatus::Installing, true, false),
            (AppLanguage::EnUs, AppUpdateStatus::Installing, true, false),
            (AppLanguage::ZhCn, AppUpdateStatus::ReadyManual, true, false),
            (AppLanguage::EnUs, AppUpdateStatus::ReadyManual, true, true),
            (
                AppLanguage::ZhCn,
                AppUpdateStatus::ReadyManual,
                false,
                false,
            ),
            (
                AppLanguage::EnUs,
                AppUpdateStatus::ReadyManual,
                false,
                false,
            ),
            (AppLanguage::EnUs, AppUpdateStatus::Error, false, true),
        ] {
            let mut st_snap = long_snap.clone();
            st_snap.app_update.status = status;
            st_snap.app_update.downloaded_bytes = 32 * 1024 * 1024;
            st_snap.app_update.downloaded_path = with_dl_path
                .then(|| std::path::PathBuf::from("/tmp/clash-macaron-macos-arm64.dmg"));
            st_snap.app_update.status_message = Some("Downloading package from mirror fallback with long diagnostic status line to force wrapping.".to_string());
            st_snap.app_update.last_error = with_err.then(|| {
                "Failed to verify or auto-open installer after retrying mirror fallback endpoints due to transient interruption.".to_string()
            });
            for width in [260.0_f32, 324.0, 404.0, 520.0] {
                let mut used_h = 0.0_f32;
                let mut used_w = 0.0_f32;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            pos2(0.0, 0.0),
                            vec2(width + 36.0, 440.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(Frame::new().inner_margin(Margin::same(18)))
                            .show(ctx, |ui| {
                                let _ = render_update_dialog_body(
                                    ui,
                                    &st_snap,
                                    &ThemePalette::for_dark_flag(false),
                                    I18n::new(lang),
                                    width,
                                    None,
                                    true,
                                    true,
                                    true,
                                );
                                used_h = ui.min_rect().height();
                                used_w = ui.min_rect().width();
                            });
                    },
                );
                assert!(
                    used_h <= 440.0 - 36.0 + 4.0,
                    "dialog body overflowed 440px height ({used_h}) for {lang:?}/{status:?} dl={with_dl_path} err={with_err} width={width}"
                );
                assert!(
                    used_w <= width + 1.5,
                    "dialog body overflowed width ({used_w} > {width}) for {lang:?}/{status:?} dl={with_dl_path} err={with_err}"
                );
            }
        }

        // Narrow footer layout must stack into 2 non-overlapping rows instead of colliding
        let (l_narrow, r_narrow, h_narrow, stacked) =
            compute_update_footer_layout(pos2(0.0, 0.0), 324.0, 195.0, 180.0);
        assert!(stacked);
        assert!(!l_narrow.intersects(r_narrow));
        assert!(l_narrow.right() <= 324.0 + 0.1 && r_narrow.right() <= 324.0 + 0.1);
        assert!(h_narrow > CONTROL_HEIGHT);

        let (l_wide, r_wide, h_wide, wide_stacked) =
            compute_update_footer_layout(pos2(0.0, 0.0), 520.0, 195.0, 180.0);
        assert!(!wide_stacked);
        assert!(!l_wide.intersects(r_wide));
        assert!(l_wide.right() + 12.0 <= r_wide.left() + 0.1);
        assert_eq!(h_wide, CONTROL_HEIGHT);

        // External tray hide with native detached update window must keep fonts loaded (no full hibernation)
        app.update_modal_open = true;
        app.update_modal_detached = true;
        app.detached_update
            .is_embedded
            .store(false, Ordering::Release);
        app.sync_update_window_flags();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                app.apply_external_hide_to_tray(ctx);
                assert!(app.hidden_to_tray);
                assert!(!app.fonts_purged_for_hibernation);
                assert_eq!(
                    app.hibernation_purge_level,
                    HibernationPurgeLevel::MainWindowHiddenOnly
                );
                let woke = app.render_detached_update_window(
                    ctx,
                    &long_snap,
                    I18n::new(AppLanguage::EnUs),
                    false,
                );
                assert!(!woke);
                assert!(app.finish_hidden_or_minimized_frame(ctx, &long_snap, false, woke));
            },
        );
        assert!(app.update_modal_open);
        assert!(app.update_modal_detached);

        // `open_settings` and dock-back while minimized (hidden_to_tray == false) must wake main window
        app.hidden_to_tray = false;
        let mut woke_on_dock = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                woke_on_dock = app.apply_update_dialog_actions(
                    ctx,
                    &long_snap,
                    true,
                    UpdateDialogActions {
                        toggle_detached: true,
                        ..Default::default()
                    },
                );
            },
        );
        assert!(woke_on_dock);
        assert!(!app.update_modal_detached);

        app.update_modal_open = true;
        app.update_modal_detached = true;
        let mut woke_on_min_settings = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                woke_on_min_settings = app.apply_update_dialog_actions(
                    ctx,
                    &long_snap,
                    true,
                    UpdateDialogActions {
                        open_settings: true,
                        ..Default::default()
                    },
                );
            },
        );
        assert!(woke_on_min_settings);
        assert_eq!(app.current_page, NavPage::Settings);
        assert!(!app.update_modal_open);
        assert!(!app.update_modal_detached);

        // `open_settings` while hidden to tray must wake the main window and close the modal
        app.hidden_to_tray = true;
        app.update_modal_open = true;
        app.update_modal_detached = true;
        let mut woke_on_settings = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                woke_on_settings = app.apply_update_dialog_actions(
                    ctx,
                    &long_snap,
                    false,
                    UpdateDialogActions {
                        open_settings: true,
                        ..Default::default()
                    },
                );
            },
        );
        assert!(woke_on_settings);
        assert!(!app.hidden_to_tray);
        assert_eq!(app.current_page, NavPage::Settings);
        assert!(!app.update_modal_open);
        assert!(!app.update_modal_detached);

        // `open_installer` dispatches `CoreCommand::OpenDownloadedInstaller` directly
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                let _ = app.apply_update_dialog_actions(
                    ctx,
                    &long_snap,
                    false,
                    UpdateDialogActions {
                        open_installer: true,
                        ..Default::default()
                    },
                );
            },
        );
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(CoreCommand::OpenDownloadedInstaller)
        ));

        // Detached viewport ReadyManual with downloaded_path renders cleanly and does not enqueue
        // spurious pending_actions; clicking Escape still closes cleanly
        {
            let mut w = app.snapshot.write();
            w.app_update.status = AppUpdateStatus::ReadyManual;
            w.app_update.downloaded_path = Some(std::path::PathBuf::from(
                "/tmp/clash-macaron-macos-arm64.dmg",
            ));
            w.app_update.last_error = Some("auto-open test warning".to_string());
        }
        app.update_modal_open = true;
        app.update_modal_detached = true;
        app.sync_update_window_flags();
        let vp_ctx = egui::Context::default();
        let _ = vp_ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(540.0, 560.0))),
                ..Default::default()
            },
            |vp| {
                render_detached_update_viewport_frame(
                    vp,
                    egui::ViewportClass::Deferred,
                    &app.snapshot,
                    &app.cmd_tx,
                    &app.win_ctrl,
                    &app.detached_update,
                );
            },
        );
        assert!(app.detached_update.pending_actions.lock().is_empty());
        assert!(cmd_rx.try_recv().is_err());

        // Deferred viewport Escape clears open/detached via pending_actions cleanly
        let esc_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(540.0, 560.0))),
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = vp_ctx.run(esc_input, |vp| {
            render_detached_update_viewport_frame(
                vp,
                egui::ViewportClass::Deferred,
                &app.snapshot,
                &app.cmd_tx,
                &app.win_ctrl,
                &app.detached_update,
            );
        });
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                let _ = app.render_detached_update_window(
                    ctx,
                    &long_snap,
                    I18n::new(AppLanguage::ZhCn),
                    false,
                );
            },
        );
        assert!(!app.update_modal_open);
        assert!(!app.update_modal_detached);

        // Embedded fallback while hidden marks `is_embedded = true` so root is not pinned awake
        app.hidden_to_tray = true;
        app.update_modal_open = true;
        app.update_modal_detached = true;
        app.detached_update
            .root_hidden_or_min
            .store(true, Ordering::Release);
        app.sync_update_window_flags();
        let _ = vp_ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(64.0, 64.0))),
                ..Default::default()
            },
            |vp| {
                render_detached_update_viewport_frame(
                    vp,
                    egui::ViewportClass::Embedded,
                    &app.snapshot,
                    &app.cmd_tx,
                    &app.win_ctrl,
                    &app.detached_update,
                );
            },
        );
        assert!(!app.has_native_detached_update_window());
        assert!(cmd_rx.try_recv().is_err());
    }

    #[test]
    fn update_modal_skips_tiny_restore_frames_and_recovers_width_from_compact_layout() {
        let ctx = egui::Context::default();
        let mut snap = build_rich_test_snapshot();
        snap.display_version = "2.0.6.7".to_string();
        snap.app_update.status = AppUpdateStatus::Available;
        snap.app_update.latest_version = Some("2.0.6.8".to_string());
        snap.app_update.release_notes =
            Some("### 更新内容\n\n- **修复**：更新弹窗在 macOS 唤醒瞬间被压窄\n".to_string());
        let snapshot = Arc::new(RwLock::new(snap.clone()));
        let ctrl = Arc::new(HeadlessWinCtrl::new(true));
        let mut app = headless_test_app(snapshot, Arc::new(AtomicBool::new(false)), ctrl, false);
        app.update_modal_open = true;

        let render_with_root_panels =
            |ctx: &egui::Context, app: &mut ClashPartyNativeApp, snap: &UiSnapshot| {
                let i18n = I18n::new(AppLanguage::ZhCn);
                app.render_sidebar(ctx, snap, i18n, false);
                let _ = app.render_top_header(ctx, snap, i18n, false);
                app.render_update_modal(ctx, snap, i18n, false);
            };
        let tiny_input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(64.0, 64.0))),
            ..Default::default()
        };

        // 1. macOS wake-restore frame: sidebar/header consume the 64x64 rect, so available_rect
        //    collapses; the modal must not lay out into that transient frame.
        app.macos_pending_show_after_resize = true;
        let _ = ctx.run(tiny_input(), |ctx| {
            render_with_root_panels(ctx, &mut app, &snap);
        });
        assert!(
            ctx.memory(|mem| mem.area_rect(Id::new("cp_update_modal_card")))
                .is_none(),
            "modal must not lay out into the transient 64x64 macOS shrink window"
        );

        // 2. Even after the 250ms restore timeout clears the pending flag, a still-64x64 window
        //    must not create a clipped/invisible modal area; it waits for a usable window frame.
        app.macos_pending_show_after_resize = false;
        let _ = ctx.run(tiny_input(), |ctx| {
            render_with_root_panels(ctx, &mut app, &snap);
        });
        assert!(
            ctx.memory(|mem| mem.area_rect(Id::new("cp_update_modal_card")))
                .is_none(),
            "modal must not lay out into a tiny window after restore timeout"
        );

        // 3. Restoring to a full-size window renders the modal at full width inside the window.
        let full_screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 680.0));
        let full_input = || egui::RawInput {
            screen_rect: Some(full_screen),
            ..Default::default()
        };
        let _ = ctx.run(full_input(), |ctx| {
            render_with_root_panels(ctx, &mut app, &snap);
        });
        let restored_rect = ctx
            .memory(|mem| mem.area_rect(Id::new("cp_update_modal_card")))
            .expect("update modal card rect after restore");
        assert!(
            restored_rect.width() >= 520.0,
            "update modal card must render at full width after restoring: {restored_rect:?}"
        );
        assert!(
            restored_rect.left() >= full_screen.left() - 1.0
                && restored_rect.right() <= full_screen.right() + 1.0,
            "update modal card must stay inside the restored window: {restored_rect:?}"
        );

        // 4. A compact usable frame renders the intended minimum card width, and the following
        //    full-size frame must re-expand the card instead of inheriting the compact Area size.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(360.0, 300.0))),
                ..Default::default()
            },
            |ctx| {
                app.render_update_modal(ctx, &snap, I18n::new(AppLanguage::ZhCn), false);
            },
        );
        let compact_rect = ctx
            .memory(|mem| mem.area_rect(Id::new("cp_update_modal_card")))
            .expect("update modal card rect in compact frame");
        assert!(
            compact_rect.width() >= 300.0,
            "modal card must keep its intended minimum width in a compact frame: {compact_rect:?}"
        );
        let _ = ctx.run(full_input(), |ctx| {
            render_with_root_panels(ctx, &mut app, &snap);
        });
        let reexpanded_rect = ctx
            .memory(|mem| mem.area_rect(Id::new("cp_update_modal_card")))
            .expect("update modal card rect after compact frame");
        assert!(
            reexpanded_rect.width() >= 520.0,
            "update modal card must re-expand to full width after restoring from a compact frame: {reexpanded_rect:?}"
        );
        // Area anchoring uses the previous frame size for one frame, then settles to the new size.
        let _ = ctx.run(full_input(), |ctx| {
            render_with_root_panels(ctx, &mut app, &snap);
        });
        let settled_rect = ctx
            .memory(|mem| mem.area_rect(Id::new("cp_update_modal_card")))
            .expect("update modal card rect after anchor settle");
        assert!(
            settled_rect.width() >= 520.0
                && settled_rect.left() >= full_screen.left() - 1.0
                && settled_rect.right() <= full_screen.right() + 1.0,
            "update modal card must settle inside the restored window: {settled_rect:?}"
        );
    }

    #[test]
    fn top_header_fits_tun_pending_auth_pill_at_min_width() {
        let ctx = egui::Context::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = build_rich_test_snapshot();
        snap.mihomo_config.tun.enable = true;
        snap.metrics.is_elevated = false;
        snap.metrics.attached_external = false;
        snap.app_update.status = AppUpdateStatus::Available;
        snap.app_update.latest_version = Some("2.0.5.99".to_string());

        let ctrl = Arc::new(HeadlessWinCtrl::new(true));
        let mut app = ClashPartyNativeApp {
            snapshot: Arc::new(RwLock::new(snap.clone())),
            cmd_tx,
            data_dir: PathBuf::from("/tmp/cp-test-header-auth"),
            current_page: NavPage::Proxies,
            palette: ThemePalette::for_dark_flag(false),
            applied_theme_key: None,
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::new(AtomicBool::new(false)),
            win_ctrl: ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(840.0, 560.0));
        for lang in [AppLanguage::ZhCn, AppLanguage::EnUs] {
            for use_frame in [false, true] {
                for sider_w in [220.0_f32, 250.0_f32] {
                    let mut test_snap = snap.clone();
                    test_snap.app_config.language = lang;
                    test_snap.app_config.use_window_frame = use_frame;
                    test_snap.app_config.sider_width = sider_w;
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            app.render_sidebar(ctx, &test_snap, I18n::new(lang), false);
                            let _ = app.render_top_header(ctx, &test_snap, I18n::new(lang), false);
                        },
                    );
                    let max_x = out
                        .shapes
                        .iter()
                        .map(|s| s.shape.visual_bounding_rect().right())
                        .fold(0.0_f32, f32::max);
                    assert!(
                        max_x <= screen.right() + 1.0,
                        "top header overflowed 840px window: max_x={max_x}, lang={lang:?}, frame={use_frame}, sider={sider_w}"
                    );
                }
            }
        }
    }

    #[test]
    fn app_source_has_zero_emoji_and_zero_rtl() {
        let src = include_str!("app.rs");
        let needle_rtl = ["right", "to", "left"].join("_");
        assert!(
            !src.contains(&needle_rtl),
            "app.rs must not contain reverse horizontal layout"
        );
        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(!forbidden, "forbidden symbol U+{cp:04X} ('{ch}') in app.rs");
        }
    }

    #[test]
    fn os_close_while_hidden_or_minimized_still_cancels_close() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        snap.app_config.disable_tray = false;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.show_floating_window = false;
        snap.app_config.release_window_on_close = true;

        let shared_snap = Arc::new(RwLock::new(snap));
        let ctrl = Arc::new(HeadlessWinCtrl::new(false));
        let mut app = ClashPartyNativeApp {
            snapshot: Arc::clone(&shared_snap),
            cmd_tx,
            data_dir: PathBuf::from("/tmp/cp-test-os-close-hidden"),
            current_page: NavPage::Proxies,
            palette: ThemePalette::for_dark_flag(false),
            applied_theme_key: None,
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::new(AtomicBool::new(true)),
            hidden_to_tray: true,
            last_wake_at: None,
            ui_hibernating: Arc::new(AtomicBool::new(true)),
            win_ctrl: ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // Simulate OS WM_CLOSE (`close_requested = true`) while hidden/minimized hibernating.
        for (hidden, minimized) in [(true, false), (false, true)] {
            app.hidden_to_tray = hidden;
            app.last_wake_at = None;
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1024.0, 700.0))),
                ..Default::default()
            };
            let vp = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
            vp.minimized = Some(minimized);
            vp.events.push(egui::ViewportEvent::Close);

            let out = ctx.run(raw, |ctx| {
                // Exercise the actual production top-of-update guard + early-return gate + close path.
                let mut s = shared_snap.read().clone();
                let os_close = app.pre_check_os_close(ctx, s.quit_requested, s.app_config.disable_tray);
                assert!(os_close);
                assert!(
                    !ClashPartyNativeApp::should_early_return_full_hibernation(
                        false,
                        hidden,
                        minimized,
                        false,
                        s.quit_requested,
                        os_close,
                    ),
                    "full hibernation early return must yield to handle_window_lifecycle on OS close"
                );
                assert!(ClashPartyNativeApp::should_early_return_full_hibernation(
                    false,
                    hidden,
                    minimized,
                    false,
                    s.quit_requested,
                    false,
                ));
                assert!(app.handle_window_lifecycle(ctx, &mut s));
            });

            let root_cmds = &out.viewport_output[&egui::ViewportId::ROOT].commands;
            assert!(
                root_cmds.contains(&ViewportCommand::CancelClose),
                "CancelClose must be emitted for hidden={hidden}, minimized={minimized}"
            );
            assert!(
                cmd_rx.try_recv().is_err(),
                "must not emit CoreCommand::Shutdown when tray is available"
            );
            assert!(app.hidden_to_tray);
        }
    }

    #[test]
    fn dynamic_tray_available_flag_prevents_exit_once_recovered() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        snap.app_config.disable_tray = false;
        let tray_flag = Arc::new(AtomicBool::new(false));
        let ctrl = Arc::new(HeadlessWinCtrl::new(true));
        let mut app = ClashPartyNativeApp {
            snapshot: Arc::new(RwLock::new(snap.clone())),
            cmd_tx,
            data_dir: PathBuf::from("/tmp/cp-test-dynamic-tray"),
            current_page: NavPage::Proxies,
            palette: ThemePalette::for_dark_flag(false),
            applied_theme_key: None,
            last_use_window_frame: None,
            floating_pill_was_visible: false,
            floating_pill_layer_sync_frames: 0,
            fonts_purged_for_hibernation: false,
            hibernation_purge_level: HibernationPurgeLevel::None,
            hibernation_purge_flush_frames: 0,
            macos_pre_hibernate_size: None,
            macos_pending_show_after_resize: false,
            tray_available: Arc::clone(&tray_flag),
            hidden_to_tray: false,
            last_wake_at: None,
            ui_hibernating: Arc::new(AtomicBool::new(false)),
            win_ctrl: ctrl,
            shutdown_dispatched: false,
            desktop_widget: DesktopWidgetState::default(),
            command_palette: CommandPaletteState::default(),
            proxies_view: ProxiesViewState::default(),
            profiles_view: ProfilesViewState::default(),
            overrides_view: OverridesViewState::default(),
            connections_view: ConnectionsViewState::default(),
            rules_view: RulesViewState::default(),
            network_view: NetworkViewState::default(),
            traffic_logs_view: TrafficLogsViewState::default(),
            settings_view: SettingsViewState::default(),
            dismissed_toast_ids: HashSet::new(),
            local_toast: None,
            update_modal_open: false,
            update_modal_detached: false,
            seen_update_popup_seq: 0,
            detached_update: DetachedUpdateState::default(),
        };

        // Simulate tray recovering dynamically after startup.
        tray_flag.store(true, Ordering::Release);
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            app.handle_close_action(ctx, &mut snap, false);
        });
        let root_cmds = &out.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(root_cmds.contains(&ViewportCommand::Visible(false)));
        assert!(!root_cmds.contains(&ViewportCommand::Close));
        assert!(cmd_rx.try_recv().is_err());
        assert!(app.hidden_to_tray);
    }

    #[test]
    fn linux_wayland_session_detector_handles_display_socket_and_x11_override() {
        assert!(is_wayland_env(Some("wayland-0"), None, None));
        assert!(is_wayland_env(None, Some("3"), None));
        assert!(is_wayland_env(Some("wayland-1"), None, Some("wayland")));
        assert!(!is_wayland_env(Some("wayland-0"), None, Some("x11")));
        assert!(!is_wayland_env(Some("wayland-0"), None, Some(" X11 ")));
        assert!(!is_wayland_env(None, Some("3"), Some("x11")));
        assert!(!is_wayland_env(Some("  "), Some(" "), None));
        assert!(!is_wayland_env(None, None, None));
    }
}
