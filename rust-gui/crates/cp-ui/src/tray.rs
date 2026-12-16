use crate::i18n::{I18n, TextKey};
use anyhow::Context as _;
use cp_types::{format_speed, AppLanguage, CoreCommand, OutboundMode, UiSnapshot};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const ICON_DEFAULT_PNG: &[u8] = include_bytes!("../../../../resources/icon.png");
const ICON_BLUE_PNG: &[u8] = include_bytes!("../../../../resources/icon_blue.png");
const ICON_GREEN_PNG: &[u8] = include_bytes!("../../../../resources/icon_green.png");
const ICON_RED_PNG: &[u8] = include_bytes!("../../../../resources/icon_red.png");

/// Visual color state of the system tray icon reflecting active proxy interception modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayVisualState {
    /// Neither System Proxy nor TUN is enabled (`icon.png`).
    IdleDefault,
    /// Only System Proxy is enabled (`icon_blue.png`).
    SysProxyBlue,
    /// Only TUN Virtual NIC is enabled (`icon_green.png`).
    TunGreen,
    /// Both System Proxy and TUN are simultaneously enabled (`icon_red.png`).
    DualTurboRed,
}

pub const fn resolve_tray_visual_state(
    sys_proxy_enabled: bool,
    tun_enabled: bool,
) -> TrayVisualState {
    match (sys_proxy_enabled, tun_enabled) {
        (false, false) => TrayVisualState::IdleDefault,
        (true, false) => TrayVisualState::SysProxyBlue,
        (false, true) => TrayVisualState::TunGreen,
        (true, true) => TrayVisualState::DualTurboRed,
    }
}

pub fn decode_png_rgba(png_bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    Some((img.into_raw(), w, h))
}

/// Decodes the embedded primary application icon (`resources/icon.png`) into `(rgba, width, height)`.
pub fn load_app_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    decode_png_rgba(ICON_DEFAULT_PNG)
}

/// Decodes the embedded PNG bytes for a specific [`TrayVisualState`] into `(rgba, width, height)`.
pub fn decode_tray_state_rgba(state: TrayVisualState) -> Option<(Vec<u8>, u32, u32)> {
    let raw = match state {
        TrayVisualState::IdleDefault => ICON_DEFAULT_PNG,
        TrayVisualState::SysProxyBlue => ICON_BLUE_PNG,
        TrayVisualState::TunGreen => ICON_GREEN_PNG,
        TrayVisualState::DualTurboRed => ICON_RED_PNG,
    };
    decode_png_rgba(raw)
}

fn load_tray_icon(state: TrayVisualState) -> anyhow::Result<Icon> {
    let (rgba, w, h) = decode_tray_state_rgba(state)
        .with_context(|| format!("failed to decode embedded tray PNG for {state:?}"))?;
    Icon::from_rgba(rgba, w, h).with_context(|| format!("invalid RGBA buffer for {state:?}"))
}

pub fn format_tray_tooltip(snap: &UiSnapshot) -> String {
    let i18n = I18n::new(snap.app_config.language);
    let mode_txt = i18n.mode_label(snap.mihomo_config.mode);
    let sys_flag = if snap.app_config.sys_proxy.enable {
        "SYS:ON"
    } else {
        "SYS:OFF"
    };
    let tun_flag = if snap.mihomo_config.tun.enable {
        "TUN:ON"
    } else {
        "TUN:OFF"
    };
    format!(
        "Clash Party v{} ({})\n{} | {}\n↓ {}   ↑ {}",
        snap.display_version,
        mode_txt,
        sys_flag,
        tun_flag,
        format_speed(snap.traffic_current.down),
        format_speed(snap.traffic_current.up),
    )
}

#[derive(Clone)]
struct TrayMenuIds {
    show_window: MenuId,
    command_palette: MenuId,
    mode_rule: MenuId,
    mode_global: MenuId,
    mode_direct: MenuId,
    sys_proxy: MenuId,
    tun_mode: MenuId,
    floating_pill: MenuId,
    reload_core: MenuId,
    open_data_dir: MenuId,
    quit: MenuId,
}

struct PreloadedTrayIcons {
    default_icon: Icon,
    blue_icon: Icon,
    green_icon: Icon,
    red_icon: Icon,
}

impl PreloadedTrayIcons {
    fn load_all() -> anyhow::Result<Self> {
        Ok(Self {
            default_icon: load_tray_icon(TrayVisualState::IdleDefault)?,
            blue_icon: load_tray_icon(TrayVisualState::SysProxyBlue)?,
            green_icon: load_tray_icon(TrayVisualState::TunGreen)?,
            red_icon: load_tray_icon(TrayVisualState::DualTurboRed)?,
        })
    }

    fn get(&self, state: TrayVisualState) -> Icon {
        match state {
            TrayVisualState::IdleDefault => self.default_icon.clone(),
            TrayVisualState::SysProxyBlue => self.blue_icon.clone(),
            TrayVisualState::TunGreen => self.green_icon.clone(),
            TrayVisualState::DualTurboRed => self.red_icon.clone(),
        }
    }
}

/// Native OS system tray controller managing dynamic 4-color state icons and `muda` context menu.
pub struct SystemTrayController {
    tray_icon: TrayIcon,
    icons: PreloadedTrayIcons,
    _menu: Menu,
    item_show_window: MenuItem,
    item_command_palette: MenuItem,
    item_mode_rule: CheckMenuItem,
    item_mode_global: CheckMenuItem,
    item_mode_direct: CheckMenuItem,
    item_sys_proxy: CheckMenuItem,
    item_tun_mode: CheckMenuItem,
    item_floating_pill: CheckMenuItem,
    item_reload_core: MenuItem,
    item_open_data_dir: MenuItem,
    item_quit: MenuItem,
    menu_dirty: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    last_visual_state: TrayVisualState,
    last_visible: bool,
    last_mode: OutboundMode,
    last_sys_proxy: bool,
    last_tun: bool,
    last_floating: bool,
    last_lang: AppLanguage,
    last_tooltip: String,
}

impl Drop for SystemTrayController {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

pub fn init_system_tray(
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
) -> anyhow::Result<SystemTrayController> {
    let icons = PreloadedTrayIcons::load_all()?;
    let initial_snap = snapshot.read().clone();
    let i18n = I18n::new(initial_snap.app_config.language);

    let visual_state = resolve_tray_visual_state(
        initial_snap.app_config.sys_proxy.enable,
        initial_snap.mihomo_config.tun.enable,
    );
    let initial_tooltip = format_tray_tooltip(&initial_snap);
    let initial_mode = initial_snap.mihomo_config.mode;
    let initial_sys = initial_snap.app_config.sys_proxy.enable;
    let initial_tun = initial_snap.mihomo_config.tun.enable;
    let initial_float = initial_snap.app_config.show_floating_window;
    let initial_visible = !initial_snap.app_config.disable_tray;

    let menu = Menu::new();
    let item_show_window = MenuItem::new(i18n.tr(TextKey::TrayShowWindow), true, None);
    let item_command_palette = MenuItem::new(i18n.tr(TextKey::TrayCommandPalette), true, None);

    let item_mode_rule = CheckMenuItem::new(
        i18n.tr(TextKey::ModeRule),
        true,
        initial_mode == OutboundMode::Rule,
        None,
    );
    let item_mode_global = CheckMenuItem::new(
        i18n.tr(TextKey::ModeGlobal),
        true,
        initial_mode == OutboundMode::Global,
        None,
    );
    let item_mode_direct = CheckMenuItem::new(
        i18n.tr(TextKey::ModeDirect),
        true,
        initial_mode == OutboundMode::Direct,
        None,
    );

    let item_sys_proxy = CheckMenuItem::new(i18n.tr(TextKey::SysProxy), true, initial_sys, None);
    let item_tun_mode = CheckMenuItem::new(i18n.tr(TextKey::TunMode), true, initial_tun, None);
    let item_floating_pill =
        CheckMenuItem::new(i18n.tr(TextKey::FloatingPill), true, initial_float, None);

    let item_reload_core = MenuItem::new(i18n.tr(TextKey::TrayReloadCore), true, None);
    let item_open_data_dir = MenuItem::new(i18n.tr(TextKey::TrayOpenDataDir), true, None);
    let item_quit = MenuItem::new(i18n.tr(TextKey::TrayQuit), true, None);

    let sep1 = PredefinedMenuItem::separator();
    let sep2 = PredefinedMenuItem::separator();
    let sep3 = PredefinedMenuItem::separator();
    let sep4 = PredefinedMenuItem::separator();

    menu.append_items(&[
        &item_show_window,
        &item_command_palette,
        &sep1,
        &item_mode_rule,
        &item_mode_global,
        &item_mode_direct,
        &sep2,
        &item_sys_proxy,
        &item_tun_mode,
        &item_floating_pill,
        &sep3,
        &item_reload_core,
        &item_open_data_dir,
        &sep4,
        &item_quit,
    ])
    .context("failed to assemble system tray menu")?;

    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(false)
        .with_tooltip(&initial_tooltip)
        .with_icon(icons.get(visual_state))
        .build()
        .context("failed to create native OS tray icon")?;

    if !initial_visible {
        let _ = tray_icon.set_visible(false);
    }

    let ids = TrayMenuIds {
        show_window: item_show_window.id().clone(),
        command_palette: item_command_palette.id().clone(),
        mode_rule: item_mode_rule.id().clone(),
        mode_global: item_mode_global.id().clone(),
        mode_direct: item_mode_direct.id().clone(),
        sys_proxy: item_sys_proxy.id().clone(),
        tun_mode: item_tun_mode.id().clone(),
        floating_pill: item_floating_pill.id().clone(),
        reload_core: item_reload_core.id().clone(),
        open_data_dir: item_open_data_dir.id().clone(),
        quit: item_quit.id().clone(),
    };

    let tray_id = tray_icon.id().clone();
    let menu_dirty = Arc::new(AtomicBool::new(false));
    let alive = Arc::new(AtomicBool::new(true));

    spawn_menu_event_listener(
        ids,
        Arc::clone(&snapshot),
        cmd_tx,
        Arc::clone(&repaint_notify),
        Arc::clone(&menu_dirty),
        Arc::clone(&alive),
    );

    spawn_tray_click_listener(tray_id, snapshot, repaint_notify, Arc::clone(&alive));

    Ok(SystemTrayController {
        tray_icon,
        icons,
        _menu: menu,
        item_show_window,
        item_command_palette,
        item_mode_rule,
        item_mode_global,
        item_mode_direct,
        item_sys_proxy,
        item_tun_mode,
        item_floating_pill,
        item_reload_core,
        item_open_data_dir,
        item_quit,
        menu_dirty,
        alive,
        last_visual_state: visual_state,
        last_visible: initial_visible,
        last_mode: initial_mode,
        last_sys_proxy: initial_sys,
        last_tun: initial_tun,
        last_floating: initial_float,
        last_lang: initial_snap.app_config.language,
        last_tooltip: initial_tooltip,
    })
}

fn spawn_menu_event_listener(
    ids: TrayMenuIds,
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
    menu_dirty: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("cp-tray-menu-events".to_string())
        .spawn(move || {
            let rx = MenuEvent::receiver();
            while let Ok(event) = rx.recv() {
                if !alive.load(Ordering::Acquire) {
                    break;
                }
                menu_dirty.store(true, Ordering::Release);
                let id = &event.id;

                if id == &ids.show_window {
                    snapshot.write().show_window_requested = true;
                } else if id == &ids.command_palette {
                    let mut w = snapshot.write();
                    w.show_window_requested = true;
                    w.open_command_palette_requested = true;
                } else if id == &ids.mode_rule {
                    let _ = cmd_tx.send(CoreCommand::SetOutboundMode(OutboundMode::Rule));
                } else if id == &ids.mode_global {
                    let _ = cmd_tx.send(CoreCommand::SetOutboundMode(OutboundMode::Global));
                } else if id == &ids.mode_direct {
                    let _ = cmd_tx.send(CoreCommand::SetOutboundMode(OutboundMode::Direct));
                } else if id == &ids.sys_proxy {
                    let next = !snapshot.read().app_config.sys_proxy.enable;
                    let _ = cmd_tx.send(CoreCommand::ToggleSystemProxy(next));
                } else if id == &ids.tun_mode {
                    let next = !snapshot.read().mihomo_config.tun.enable;
                    let _ = cmd_tx.send(CoreCommand::ToggleTun(next));
                } else if id == &ids.floating_pill {
                    let cfg = {
                        let mut w = snapshot.write();
                        w.app_config.show_floating_window = !w.app_config.show_floating_window;
                        w.app_config.clone()
                    };
                    let _ = cmd_tx.send(CoreCommand::UpdateAppPreferences {
                        theme: cfg.app_theme,
                        language: cfg.language,
                        show_floating_window: cfg.show_floating_window,
                        release_window_on_close: cfg.release_window_on_close,
                        hide_unavailable_proxies: cfg.hide_unavailable_proxies,
                        enable_smart_override: cfg.enable_smart_override,
                        smart_use_light_gbm: cfg.smart_core_use_light_gbm,
                        smart_collect_data: cfg.smart_core_collect_data,
                        smart_strategy: cfg.smart_core_strategy,
                        delay_test_url: cfg.delay_test_url,
                        delay_test_timeout: cfg.delay_test_timeout,
                        delay_test_concurrency: cfg.delay_test_concurrency,
                    });
                } else if id == &ids.reload_core {
                    let _ = cmd_tx.send(CoreCommand::RestartCore);
                } else if id == &ids.open_data_dir {
                    let _ = cmd_tx.send(CoreCommand::OpenDataDir);
                } else if id == &ids.quit {
                    snapshot.write().quit_requested = true;
                    let _ = cmd_tx.send(CoreCommand::Shutdown);
                }

                (repaint_notify)();
            }
        });
}

fn spawn_tray_click_listener(
    expected_tray_id: tray_icon::TrayIconId,
    snapshot: Arc<RwLock<UiSnapshot>>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
    alive: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("cp-tray-icon-events".to_string())
        .spawn(move || {
            let rx = TrayIconEvent::receiver();
            while let Ok(event) = rx.recv() {
                if !alive.load(Ordering::Acquire) {
                    break;
                }
                if event.id() != &expected_tray_id {
                    continue;
                }
                match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                    | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => {
                        snapshot.write().show_window_requested = true;
                        (repaint_notify)();
                    }
                    _ => {}
                }
            }
        });
}

impl SystemTrayController {
    /// Differentially synchronizes tray icon color, check states, localized labels,
    /// and throughput tooltip summary without redundant per-frame OS calls.
    pub fn sync_from_snapshot(&mut self, snap: &UiSnapshot) {
        let visible = !snap.app_config.disable_tray;
        if visible != self.last_visible {
            let _ = self.tray_icon.set_visible(visible);
            self.last_visible = visible;
        }
        if !visible {
            return;
        }

        let next_visual = resolve_tray_visual_state(
            snap.app_config.sys_proxy.enable,
            snap.mihomo_config.tun.enable,
        );
        if next_visual != self.last_visual_state {
            let _ = self.tray_icon.set_icon(Some(self.icons.get(next_visual)));
            self.last_visual_state = next_visual;
        }

        let lang = snap.app_config.language;
        if lang != self.last_lang {
            let i18n = I18n::new(lang);
            self.item_show_window
                .set_text(i18n.tr(TextKey::TrayShowWindow));
            self.item_command_palette
                .set_text(i18n.tr(TextKey::TrayCommandPalette));
            self.item_mode_rule.set_text(i18n.tr(TextKey::ModeRule));
            self.item_mode_global.set_text(i18n.tr(TextKey::ModeGlobal));
            self.item_mode_direct.set_text(i18n.tr(TextKey::ModeDirect));
            self.item_sys_proxy.set_text(i18n.tr(TextKey::SysProxy));
            self.item_tun_mode.set_text(i18n.tr(TextKey::TunMode));
            self.item_floating_pill
                .set_text(i18n.tr(TextKey::FloatingPill));
            self.item_reload_core
                .set_text(i18n.tr(TextKey::TrayReloadCore));
            self.item_open_data_dir
                .set_text(i18n.tr(TextKey::TrayOpenDataDir));
            self.item_quit.set_text(i18n.tr(TextKey::TrayQuit));
            self.last_lang = lang;
        }

        let dirty = self.menu_dirty.swap(false, Ordering::AcqRel);
        let mode = snap.mihomo_config.mode;
        if dirty || mode != self.last_mode {
            self.item_mode_rule.set_checked(mode == OutboundMode::Rule);
            self.item_mode_global
                .set_checked(mode == OutboundMode::Global);
            self.item_mode_direct
                .set_checked(mode == OutboundMode::Direct);
            self.last_mode = mode;
        }

        let sys_on = snap.app_config.sys_proxy.enable;
        if dirty || sys_on != self.last_sys_proxy {
            self.item_sys_proxy.set_checked(sys_on);
            self.last_sys_proxy = sys_on;
        }

        let tun_on = snap.mihomo_config.tun.enable;
        if dirty || tun_on != self.last_tun {
            self.item_tun_mode.set_checked(tun_on);
            self.last_tun = tun_on;
        }

        let floating_on = snap.app_config.show_floating_window;
        if dirty || floating_on != self.last_floating {
            self.item_floating_pill.set_checked(floating_on);
            self.last_floating = floating_on;
        }

        let tooltip = format_tray_tooltip(snap);
        if tooltip != self.last_tooltip {
            let _ = self.tray_icon.set_tooltip(Some(&tooltip));
            self.last_tooltip = tooltip;
        }
    }
}
