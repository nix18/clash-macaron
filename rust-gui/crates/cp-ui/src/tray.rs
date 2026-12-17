use crate::i18n::{I18n, TextKey};
use crate::views::{
    is_group_visible_for_mode, is_manual_selectable_group, prefs_command_from_config,
};
use anyhow::Context as _;
use cp_types::{
    format_speed, AppLanguage, CoreCommand, OpenDirTarget, OutboundMode, ShellEnvKind, UiSnapshot,
    WindowController,
};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Type alias for shared UI snapshot handle (`Arc<parking_lot::RwLock<UiSnapshot>>`).
pub type SharedUiSnapshot = Arc<RwLock<UiSnapshot>>;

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
        "Clash Party v{} ({})\n{} | {}\nDL {}   UL {}",
        snap.display_version,
        mode_txt,
        sys_flag,
        tun_flag,
        format_speed(snap.traffic_current.down),
        format_speed(snap.traffic_current.up),
    )
}

fn escape_mnemonic(raw: &str) -> String {
    if raw.contains('&') {
        raw.replace('&', "&&")
    } else {
        raw.to_string()
    }
}

#[derive(Debug, Clone)]
enum TrayAction {
    ToggleOrShowWindow,
    ToggleFloatingCapsule,
    OpenCommandPalette,
    SetMode(OutboundMode),
    ToggleSysProxy,
    ToggleTun,
    TestGroupDelay { group: String },
    SelectProxy { group: String, proxy: String },
    ActivateProfile { id: String },
    UpdateAllProfiles,
    OpenDir(OpenDirTarget),
    CopyProxyEnv(ShellEnvKind),
    ReloadCore,
    LightweightMode,
    RestartAsAdmin,
    RestartApp,
    QuitApp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayGroupSig {
    name: String,
    group_type: String,
    now: String,
    testing: bool,
    nodes: Vec<(String, bool, Option<u32>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayDynamicSignature {
    lang: AppLanguage,
    window_visible: bool,
    mode: OutboundMode,
    sys_proxy: bool,
    tun: bool,
    floating: bool,
    is_elevated: bool,
    proxy_in_tray: bool,
    show_current_proxy_in_tray: bool,
    tray_group_style_submenu: bool,
    hide_unavailable_proxies: bool,
    current_profile: Option<String>,
    profiles: Vec<(String, String)>,
    groups: Vec<TrayGroupSig>,
}

impl TrayDynamicSignature {
    fn from_snapshot(snap: &UiSnapshot, window_visible: bool) -> Self {
        let mode = snap.mihomo_config.mode;
        let hide_unavail = snap.app_config.hide_unavailable_proxies;
        let groups = if snap.app_config.proxy_in_tray && mode != OutboundMode::Direct {
            snap.groups
                .iter()
                .filter(|g| is_group_visible_for_mode(g, mode))
                .map(|g| {
                    let nodes = g
                        .all
                        .iter()
                        .filter(|n| !hide_unavail || n.alive || n.name == g.now)
                        .map(|n| (n.name.clone(), n.alive, n.delay_ms))
                        .collect();
                    TrayGroupSig {
                        name: g.name.clone(),
                        group_type: g.group_type.clone(),
                        now: g.now.clone(),
                        testing: g.testing,
                        nodes,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let profiles = snap
            .profiles
            .items
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();

        Self {
            lang: snap.app_config.language,
            window_visible,
            mode,
            sys_proxy: snap.app_config.sys_proxy.enable,
            tun: snap.mihomo_config.tun.enable,
            floating: snap.app_config.show_floating_window,
            is_elevated: snap.metrics.is_elevated,
            proxy_in_tray: snap.app_config.proxy_in_tray,
            show_current_proxy_in_tray: snap.app_config.show_current_proxy_in_tray,
            tray_group_style_submenu: snap
                .app_config
                .tray_proxy_group_style
                .trim()
                .eq_ignore_ascii_case("submenu"),
            hide_unavailable_proxies: hide_unavail,
            current_profile: snap.profiles.current.clone(),
            profiles,
            groups,
        }
    }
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

fn build_dynamic_tray_menu(
    snap: &UiSnapshot,
    window_visible: bool,
) -> anyhow::Result<(Menu, HashMap<MenuId, TrayAction>)> {
    let i18n = I18n::new(snap.app_config.language);
    let zh = i18n.is_zh();
    let mode = snap.mihomo_config.mode;

    let menu = Menu::new();
    let mut actions = HashMap::with_capacity(64);

    // 1. Show / Hide Main Window
    let win_label = if window_visible {
        if zh {
            "隐藏主窗口"
        } else {
            "Hide Main Window"
        }
    } else {
        i18n.tr(TextKey::TrayShowWindow)
    };
    let item_show_hide = MenuItem::new(win_label, true, None);
    actions.insert(item_show_hide.id().clone(), TrayAction::ToggleOrShowWindow);
    menu.append(&item_show_hide)?;

    // 2. Show Floating Window
    let item_floating = CheckMenuItem::new(
        if zh {
            "显示悬浮窗"
        } else {
            "Show Floating Window"
        },
        true,
        snap.app_config.show_floating_window,
        None,
    );
    actions.insert(
        item_floating.id().clone(),
        TrayAction::ToggleFloatingCapsule,
    );
    menu.append(&item_floating)?;

    // 3. Command Palette (Ctrl+K)
    let item_palette = MenuItem::new(i18n.tr(TextKey::TrayCommandPalette), true, None);
    actions.insert(item_palette.id().clone(), TrayAction::OpenCommandPalette);
    menu.append(&item_palette)?;

    // 4. Separator
    menu.append(&PredefinedMenuItem::separator())?;

    // 5. Rule / Global / Direct Modes
    let item_mode_rule = CheckMenuItem::new(
        if zh { "规则模式" } else { "Rule Mode" },
        true,
        mode == OutboundMode::Rule,
        None,
    );
    actions.insert(
        item_mode_rule.id().clone(),
        TrayAction::SetMode(OutboundMode::Rule),
    );
    let item_mode_global = CheckMenuItem::new(
        if zh { "全局模式" } else { "Global Mode" },
        true,
        mode == OutboundMode::Global,
        None,
    );
    actions.insert(
        item_mode_global.id().clone(),
        TrayAction::SetMode(OutboundMode::Global),
    );
    let item_mode_direct = CheckMenuItem::new(
        if zh { "直连模式" } else { "Direct Mode" },
        true,
        mode == OutboundMode::Direct,
        None,
    );
    actions.insert(
        item_mode_direct.id().clone(),
        TrayAction::SetMode(OutboundMode::Direct),
    );
    menu.append_items(&[&item_mode_rule, &item_mode_global, &item_mode_direct])?;

    // 6. Separator
    menu.append(&PredefinedMenuItem::separator())?;

    // 7. System Proxy
    let item_sys_proxy = CheckMenuItem::new(
        i18n.tr(TextKey::SysProxy),
        true,
        snap.app_config.sys_proxy.enable,
        None,
    );
    actions.insert(item_sys_proxy.id().clone(), TrayAction::ToggleSysProxy);

    // 8. TUN Virtual NIC
    let item_tun = CheckMenuItem::new(
        if zh {
            "TUN 虚拟网卡"
        } else {
            "TUN Virtual NIC"
        },
        true,
        snap.mihomo_config.tun.enable,
        None,
    );
    actions.insert(item_tun.id().clone(), TrayAction::ToggleTun);
    menu.append_items(&[&item_sys_proxy, &item_tun])?;

    // 9. Separator
    menu.append(&PredefinedMenuItem::separator())?;

    // 10. Dynamic Policy Groups & Proxy Nodes Switcher
    if snap.app_config.proxy_in_tray && mode != OutboundMode::Direct {
        let visible_groups: Vec<_> = snap
            .groups
            .iter()
            .filter(|g| is_group_visible_for_mode(g, mode))
            .collect();

        if !visible_groups.is_empty() {
            let mut group_submenus = Vec::with_capacity(visible_groups.len());
            for group in visible_groups {
                let now_trimmed = group.now.trim();
                let title = if snap.app_config.show_current_proxy_in_tray && !now_trimmed.is_empty()
                {
                    format!(
                        "{}  [{}]",
                        escape_mnemonic(&group.name),
                        escape_mnemonic(now_trimmed)
                    )
                } else {
                    escape_mnemonic(&group.name)
                };

                let group_sub = Submenu::new(title, true);
                let bench_label = if group.testing {
                    if zh {
                        "测速中..."
                    } else {
                        "Testing..."
                    }
                } else if zh {
                    "延迟测试"
                } else {
                    "Latency Test"
                };
                let item_bench = MenuItem::new(bench_label, !group.testing, None);
                actions.insert(
                    item_bench.id().clone(),
                    TrayAction::TestGroupDelay {
                        group: group.name.clone(),
                    },
                );
                group_sub.append(&item_bench)?;
                group_sub.append(&PredefinedMenuItem::separator())?;

                let selectable = is_manual_selectable_group(&group.group_type);
                for node in &group.all {
                    if snap.app_config.hide_unavailable_proxies
                        && !node.alive
                        && node.name != group.now
                    {
                        continue;
                    }
                    let is_now = node.name == group.now;
                    let node_label = match (node.alive, node.delay_ms) {
                        (true, Some(ms)) if ms > 0 => {
                            format!("{}  ({ms}ms)", escape_mnemonic(&node.name))
                        }
                        (false, _) => format!(
                            "{}  ({})",
                            escape_mnemonic(&node.name),
                            if zh { "超时" } else { "Timeout" }
                        ),
                        _ => escape_mnemonic(&node.name),
                    };
                    let item_node = CheckMenuItem::new(node_label, selectable, is_now, None);
                    if selectable {
                        actions.insert(
                            item_node.id().clone(),
                            TrayAction::SelectProxy {
                                group: group.name.clone(),
                                proxy: node.name.clone(),
                            },
                        );
                    }
                    group_sub.append(&item_node)?;
                }

                group_submenus.push(group_sub);
            }

            if snap
                .app_config
                .tray_proxy_group_style
                .trim()
                .eq_ignore_ascii_case("submenu")
            {
                let wrapper = Submenu::new(if zh { "代理分组" } else { "Proxy Groups" }, true);
                for sub in &group_submenus {
                    wrapper.append(sub)?;
                }
                menu.append(&wrapper)?;
            } else {
                for sub in &group_submenus {
                    menu.append(sub)?;
                }
            }

            menu.append(&PredefinedMenuItem::separator())?;
        }
    }

    // 11. Profiles Submenu
    let profiles_sub = Submenu::new(if zh { "订阅配置" } else { "Profiles" }, true);
    if snap.profiles.items.is_empty() {
        let empty = MenuItem::new(
            if zh {
                "暂无订阅配置"
            } else {
                "No Profiles"
            },
            false,
            None,
        );
        profiles_sub.append(&empty)?;
    } else {
        for prof in &snap.profiles.items {
            let is_current = snap.profiles.current.as_deref() == Some(prof.id.as_str());
            let disp_name = if prof.name.trim().is_empty() {
                prof.id.as_str()
            } else {
                prof.name.trim()
            };
            let p_item = CheckMenuItem::new(escape_mnemonic(disp_name), true, is_current, None);
            actions.insert(
                p_item.id().clone(),
                TrayAction::ActivateProfile {
                    id: prof.id.clone(),
                },
            );
            profiles_sub.append(&p_item)?;
        }
        profiles_sub.append(&PredefinedMenuItem::separator())?;
        let item_upd_all = MenuItem::new(
            if zh {
                "更新全部订阅"
            } else {
                "Update All Profiles"
            },
            true,
            None,
        );
        actions.insert(item_upd_all.id().clone(), TrayAction::UpdateAllProfiles);
        profiles_sub.append(&item_upd_all)?;
    }
    menu.append(&profiles_sub)?;

    // 12. Separator
    menu.append(&PredefinedMenuItem::separator())?;

    // 13. Open Directory Submenu
    let dirs_sub = Submenu::new(if zh { "打开目录" } else { "Open Directory" }, true);
    let dir_entries: &[(&str, &str, OpenDirTarget)] = &[
        ("应用数据目录", "App Data Directory", OpenDirTarget::Data),
        (
            "工作目录 (work)",
            "Work Directory (work)",
            OpenDirTarget::Work,
        ),
        (
            "内核目录 (cores)",
            "Core Directory (cores)",
            OpenDirTarget::Core,
        ),
        (
            "日志目录 (logs)",
            "Logs Directory (logs)",
            OpenDirTarget::Logs,
        ),
    ];
    for &(zh_lbl, en_lbl, target) in dir_entries {
        let d_item = MenuItem::new(if zh { zh_lbl } else { en_lbl }, true, None);
        actions.insert(d_item.id().clone(), TrayAction::OpenDir(target));
        dirs_sub.append(&d_item)?;
    }
    menu.append(&dirs_sub)?;

    // 14. Copy Proxy Env Submenu
    let env_sub = Submenu::new(
        if zh {
            "复制环境变量"
        } else {
            "Copy Proxy Env"
        },
        true,
    );
    for kind in ShellEnvKind::ALL {
        let e_item = MenuItem::new(kind.display_name(), true, None);
        actions.insert(e_item.id().clone(), TrayAction::CopyProxyEnv(kind));
        env_sub.append(&e_item)?;
    }
    menu.append(&env_sub)?;

    // 15. Separator
    menu.append(&PredefinedMenuItem::separator())?;

    // 16. Reload Core
    let item_reload = MenuItem::new(if zh { "重载内核" } else { "Reload Core" }, true, None);
    actions.insert(item_reload.id().clone(), TrayAction::ReloadCore);

    // 17. Lightweight Mode (Exit UI, Keep Core)
    let item_lightweight = MenuItem::new(
        if zh {
            "轻量模式 (退出界面保留内核)"
        } else {
            "Lightweight Mode (Keep Core)"
        },
        true,
        None,
    );
    actions.insert(item_lightweight.id().clone(), TrayAction::LightweightMode);
    menu.append_items(&[&item_reload, &item_lightweight])?;

    // 18. Restart as Administrator (shown only when not elevated)
    if !snap.metrics.is_elevated {
        let item_admin = MenuItem::new(
            if zh {
                "以管理员身份重启"
            } else {
                "Restart as Administrator"
            },
            true,
            None,
        );
        actions.insert(item_admin.id().clone(), TrayAction::RestartAsAdmin);
        menu.append(&item_admin)?;
    }

    // 19. Restart Application
    let item_restart_app = MenuItem::new(
        if zh {
            "重启应用"
        } else {
            "Restart Application"
        },
        true,
        None,
    );
    actions.insert(item_restart_app.id().clone(), TrayAction::RestartApp);

    // 20. Quit Application
    let item_quit = MenuItem::new(
        if zh {
            "退出应用"
        } else {
            "Quit Application"
        },
        true,
        None,
    );
    actions.insert(item_quit.id().clone(), TrayAction::QuitApp);
    menu.append_items(&[&item_restart_app, &item_quit])?;

    Ok((menu, actions))
}

struct TrayCoreState {
    tray_icon: TrayIcon,
    icons: PreloadedTrayIcons,
    _menu: Menu,
    actions: Arc<RwLock<HashMap<MenuId, TrayAction>>>,
    win_ctrl: Arc<dyn WindowController>,
    menu_dirty: Arc<AtomicBool>,
    last_visual_state: TrayVisualState,
    last_visible: bool,
    last_signature: TrayDynamicSignature,
    last_tooltip: String,
}

impl TrayCoreState {
    fn new(
        initial_snap: &UiSnapshot,
        actions: Arc<RwLock<HashMap<MenuId, TrayAction>>>,
        win_ctrl: Arc<dyn WindowController>,
        menu_dirty: Arc<AtomicBool>,
    ) -> anyhow::Result<(Self, tray_icon::TrayIconId)> {
        let icons = PreloadedTrayIcons::load_all()?;
        let visual_state = resolve_tray_visual_state(
            initial_snap.app_config.sys_proxy.enable,
            initial_snap.mihomo_config.tun.enable,
        );
        let initial_tooltip = format_tray_tooltip(initial_snap);
        let initial_visible = !initial_snap.app_config.disable_tray;
        let win_visible = win_ctrl.is_visible();

        let (menu, initial_actions) = build_dynamic_tray_menu(initial_snap, win_visible)
            .context("failed to assemble dynamic system tray menu")?;
        *actions.write() = initial_actions;

        let initial_sig = TrayDynamicSignature::from_snapshot(initial_snap, win_visible);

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

        let tray_id = tray_icon.id().clone();
        Ok((
            Self {
                tray_icon,
                icons,
                _menu: menu,
                actions,
                win_ctrl,
                menu_dirty,
                last_visual_state: visual_state,
                last_visible: initial_visible,
                last_signature: initial_sig,
                last_tooltip: initial_tooltip,
            },
            tray_id,
        ))
    }

    fn sync(&mut self, snap: &UiSnapshot) {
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

        let dirty = self.menu_dirty.swap(false, Ordering::AcqRel);
        let win_visible = self.win_ctrl.is_visible();
        let next_sig = TrayDynamicSignature::from_snapshot(snap, win_visible);

        if dirty || next_sig != self.last_signature {
            if let Ok((new_menu, new_actions)) = build_dynamic_tray_menu(snap, win_visible) {
                *self.actions.write() = new_actions;
                self.tray_icon.set_menu(Some(Box::new(new_menu.clone())));
                self._menu = new_menu;
                self.last_signature = next_sig;
            }
        }

        let tooltip = format_tray_tooltip(snap);
        if tooltip != self.last_tooltip {
            let _ = self.tray_icon.set_tooltip(Some(&tooltip));
            self.last_tooltip = tooltip;
        }
    }
}

fn dispatch_tray_action(
    action: TrayAction,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    cmd_tx: &UnboundedSender<CoreCommand>,
    win_ctrl: &Arc<dyn WindowController>,
) {
    match action {
        TrayAction::ToggleOrShowWindow => {
            let release_on_close = snapshot.read().app_config.release_window_on_close;
            if win_ctrl.is_visible() {
                win_ctrl.hide_to_tray(release_on_close);
            } else {
                win_ctrl.show_and_focus();
            }
        }
        TrayAction::ToggleFloatingCapsule => {
            let cfg = {
                let mut w = snapshot.write();
                w.app_config.show_floating_window = !w.app_config.show_floating_window;
                w.app_config.clone()
            };
            let _ = cmd_tx.send(prefs_command_from_config(&cfg));
            win_ctrl.request_repaint();
        }
        TrayAction::OpenCommandPalette => {
            {
                let mut w = snapshot.write();
                w.show_window_requested = true;
                w.open_command_palette_requested = true;
            }
            win_ctrl.show_and_focus();
        }
        TrayAction::SetMode(mode) => {
            let _ = cmd_tx.send(CoreCommand::SetOutboundMode(mode));
            win_ctrl.request_repaint();
        }
        TrayAction::ToggleSysProxy => {
            let next = !snapshot.read().app_config.sys_proxy.enable;
            let _ = cmd_tx.send(CoreCommand::ToggleSystemProxy(next));
            win_ctrl.request_repaint();
        }
        TrayAction::ToggleTun => {
            let next = !snapshot.read().mihomo_config.tun.enable;
            let _ = cmd_tx.send(CoreCommand::ToggleTun(next));
            win_ctrl.request_repaint();
        }
        TrayAction::TestGroupDelay { group } => {
            let _ = cmd_tx.send(CoreCommand::TestGroupDelay { group });
            win_ctrl.request_repaint();
        }
        TrayAction::SelectProxy { group, proxy } => {
            let _ = cmd_tx.send(CoreCommand::SelectProxy { group, proxy });
            win_ctrl.request_repaint();
        }
        TrayAction::ActivateProfile { id } => {
            let _ = cmd_tx.send(CoreCommand::ActivateProfile { id });
            win_ctrl.request_repaint();
        }
        TrayAction::UpdateAllProfiles => {
            let _ = cmd_tx.send(CoreCommand::UpdateAllProfiles);
            win_ctrl.request_repaint();
        }
        TrayAction::OpenDir(target) => {
            let _ = cmd_tx.send(CoreCommand::OpenDirectory(target));
        }
        TrayAction::CopyProxyEnv(shell_kind) => {
            let (host, port) = {
                let s = snapshot.read();
                let h = s.app_config.sys_proxy.resolved_host().to_string();
                let p = if s.mihomo_config.mixed_port > 0 {
                    s.mihomo_config.mixed_port
                } else if s.mihomo_config.port > 0 {
                    s.mihomo_config.port
                } else {
                    7890
                };
                (h, p)
            };
            let snippet = shell_kind.format_env_snippet(&host, port);
            let _ = win_ctrl.copy_to_clipboard(&snippet);
        }
        TrayAction::ReloadCore => {
            let _ = cmd_tx.send(CoreCommand::RestartCore);
            win_ctrl.request_repaint();
        }
        TrayAction::LightweightMode => {
            snapshot.write().quit_requested = true;
            let _ = cmd_tx.send(CoreCommand::QuitWithoutCore);
            win_ctrl.request_close();
        }
        TrayAction::RestartAsAdmin => {
            let _ = cmd_tx.send(CoreCommand::RequestAdminRestart);
        }
        TrayAction::RestartApp => {
            let _ = cmd_tx.send(CoreCommand::RestartApp);
        }
        TrayAction::QuitApp => {
            snapshot.write().quit_requested = true;
            let _ = cmd_tx.send(CoreCommand::Shutdown);
            win_ctrl.request_close();
        }
    }
}

fn process_menu_action_id(
    id: &MenuId,
    actions: &RwLock<HashMap<MenuId, TrayAction>>,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    cmd_tx: &UnboundedSender<CoreCommand>,
    win_ctrl: &Arc<dyn WindowController>,
    menu_dirty: &AtomicBool,
) -> bool {
    let matched = actions.read().get(id).cloned();
    if let Some(action) = matched {
        menu_dirty.store(true, Ordering::Release);
        dispatch_tray_action(action, snapshot, cmd_tx, win_ctrl);
        true
    } else {
        false
    }
}

fn process_tray_icon_event(
    event: &TrayIconEvent,
    expected_tray_id: &tray_icon::TrayIconId,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    win_ctrl: &Arc<dyn WindowController>,
    menu_dirty: &AtomicBool,
) -> bool {
    if event.id() != expected_tray_id {
        return false;
    }
    match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } => {
            let (is_toggle, release_on_close) = {
                let s = snapshot.read();
                (
                    s.app_config
                        .trigger_main_window_behavior
                        .trim()
                        .eq_ignore_ascii_case("toggle"),
                    s.app_config.release_window_on_close,
                )
            };
            if is_toggle {
                win_ctrl.toggle_visibility(release_on_close);
            } else {
                win_ctrl.show_and_focus();
            }
            menu_dirty.store(true, Ordering::Release);
            true
        }
        TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => {
            let is_toggle = snapshot
                .read()
                .app_config
                .trigger_main_window_behavior
                .trim()
                .eq_ignore_ascii_case("toggle");
            if !is_toggle {
                win_ctrl.show_and_focus();
                menu_dirty.store(true, Ordering::Release);
                return true;
            }
            false
        }
        _ => false,
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn drain_queued_tray_events(
    expected_tray_id: &tray_icon::TrayIconId,
    actions: &RwLock<HashMap<MenuId, TrayAction>>,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    cmd_tx: &UnboundedSender<CoreCommand>,
    win_ctrl: &Arc<dyn WindowController>,
    menu_dirty: &AtomicBool,
) -> bool {
    let mut handled = false;
    while let Ok(event) = MenuEvent::receiver().try_recv() {
        if process_menu_action_id(&event.id, actions, snapshot, cmd_tx, win_ctrl, menu_dirty) {
            handled = true;
        }
    }
    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
        if process_tray_icon_event(&event, expected_tray_id, snapshot, win_ctrl, menu_dirty) {
            handled = true;
        }
    }
    handled
}

#[cfg(not(any(windows, target_os = "linux")))]
type TraySyncWake = Arc<dyn Fn() + Send + Sync>;

#[cfg(not(any(windows, target_os = "linux")))]
fn spawn_menu_event_listener(
    actions: Arc<RwLock<HashMap<MenuId, TrayAction>>>,
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    win_ctrl: Arc<dyn WindowController>,
    menu_dirty: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    tray_sync_wake: Option<TraySyncWake>,
) {
    let _ = std::thread::Builder::new()
        .name("cp-tray-menu-events".to_string())
        .spawn(move || {
            let rx = MenuEvent::receiver();
            while let Ok(event) = rx.recv() {
                if !alive.load(Ordering::Acquire) {
                    break;
                }
                if process_menu_action_id(
                    &event.id,
                    &actions,
                    &snapshot,
                    &cmd_tx,
                    &win_ctrl,
                    &menu_dirty,
                ) {
                    if let Some(ref wake) = tray_sync_wake {
                        wake();
                    }
                }
            }
        });
}

#[cfg(not(any(windows, target_os = "linux")))]
fn spawn_tray_click_listener(
    expected_tray_id: tray_icon::TrayIconId,
    snapshot: Arc<RwLock<UiSnapshot>>,
    win_ctrl: Arc<dyn WindowController>,
    menu_dirty: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    tray_sync_wake: Option<TraySyncWake>,
) {
    let _ = std::thread::Builder::new()
        .name("cp-tray-icon-events".to_string())
        .spawn(move || {
            let rx = TrayIconEvent::receiver();
            while let Ok(event) = rx.recv() {
                if !alive.load(Ordering::Acquire) {
                    break;
                }
                if process_tray_icon_event(
                    &event,
                    &expected_tray_id,
                    &snapshot,
                    &win_ctrl,
                    &menu_dirty,
                ) {
                    if let Some(ref wake) = tray_sync_wake {
                        wake();
                    }
                }
            }
        });
}

#[cfg(windows)]
mod win32_tray_runner {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EndMenu, GetMessageW,
        PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW, TranslateMessage,
        GWLP_USERDATA, HWND_MESSAGE, MSG, PM_REMOVE, WM_APP, WM_QUIT, WNDCLASSEXW,
    };

    pub(super) const WM_APP_TRAY_SYNC: u32 = WM_APP + 0x41;
    pub(super) const WM_APP_TRAY_QUIT: u32 = WM_APP + 0x42;

    static BRIDGE_CLASS_ATOM: OnceLock<u16> = OnceLock::new();

    #[inline]
    unsafe fn get_bridge_userdata<T>(hwnd: HWND) -> *const T {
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
    unsafe fn set_bridge_userdata(hwnd: HWND, ptr_val: isize) {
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

    unsafe extern "system" fn tray_bridge_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_APP_TRAY_QUIT {
            let _ = EndMenu();
            PostQuitMessage(0);
            return 0;
        }
        if msg == WM_APP_TRAY_SYNC {
            let ptr = get_bridge_userdata::<AtomicBool>(hwnd);
            if !ptr.is_null() {
                (*ptr).store(true, Ordering::Release);
            }
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn ensure_bridge_class() -> u16 {
        *BRIDGE_CLASS_ATOM.get_or_init(|| {
            let class_name: Vec<u16> = "ClashPartyTraySyncBridge\0".encode_utf16().collect();
            // SAFETY: Registers a lightweight message-only Win32 window class once per process.
            unsafe {
                let hinst = GetModuleHandleW(null());
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(tray_bridge_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: null_mut(),
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: class_name.as_ptr(),
                    hIconSm: null_mut(),
                };
                RegisterClassExW(&wc)
            }
        })
    }

    pub(super) fn post_bridge_message(wake_hwnd_raw: isize, msg: u32) {
        if wake_hwnd_raw != 0 {
            // SAFETY: `PostMessageW` is thread-safe and non-blocking on a message-only `HWND`.
            unsafe {
                let _ = PostMessageW(wake_hwnd_raw as HWND, msg, 0, 0);
            }
        }
    }

    pub(super) fn spawn_win32_tray_thread(
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        win_ctrl: Arc<dyn WindowController>,
        alive: Arc<AtomicBool>,
        sync_queued: Arc<AtomicBool>,
        pending_snap: Arc<RwLock<Option<UiSnapshot>>>,
    ) -> anyhow::Result<(isize, std::thread::JoinHandle<()>)> {
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<anyhow::Result<isize>>(1);
        let alive_thread = Arc::clone(&alive);
        let sync_thread = Arc::clone(&sync_queued);
        let pending_thread = Arc::clone(&pending_snap);

        let join_handle = std::thread::Builder::new()
            .name("cp-win32-tray".to_string())
            .spawn(move || {
                let _ = ensure_bridge_class();
                let class_name: Vec<u16> = "ClashPartyTraySyncBridge\0".encode_utf16().collect();

                // SAFETY: Creates a thread-local `HWND_MESSAGE` window used strictly to wake
                // `GetMessageW` for lock-free tray icon & menu synchronization.
                let wake_hwnd = unsafe {
                    let hinst = GetModuleHandleW(null());
                    CreateWindowExW(
                        0,
                        class_name.as_ptr(),
                        null(),
                        0,
                        0,
                        0,
                        0,
                        0,
                        HWND_MESSAGE,
                        null_mut(),
                        hinst,
                        null(),
                    )
                };

                if wake_hwnd.is_null() {
                    let _ = init_tx.send(Err(anyhow::anyhow!(
                        "failed to create Win32 tray message bridge window"
                    )));
                    return;
                }

                // Point `GWLP_USERDATA` to `sync_thread` (`Arc<AtomicBool>` kept alive across the loop)
                // so `WM_APP_TRAY_SYNC` dispatched inside `TrackPopupMenu` modal loops defers menu
                // replacement safely until the popup closes and queued `WM_COMMAND` is dispatched.
                let sync_flag_ptr = Arc::as_ptr(&sync_thread) as isize;
                unsafe {
                    set_bridge_userdata(wake_hwnd, sync_flag_ptr);
                }

                let actions = Arc::new(RwLock::new(HashMap::new()));
                let menu_dirty = Arc::new(AtomicBool::new(false));
                let initial_snap = snapshot.read().clone();

                let (mut core, tray_id) = match TrayCoreState::new(
                    &initial_snap,
                    Arc::clone(&actions),
                    Arc::clone(&win_ctrl),
                    Arc::clone(&menu_dirty),
                ) {
                    Ok(pair) => pair,
                    Err(err) => {
                        unsafe {
                            let _ = DestroyWindow(wake_hwnd);
                        }
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                let wake_raw = wake_hwnd as isize;
                let _ = init_tx.send(Ok(wake_raw));

                // SAFETY: Standard Win32 message pump driving `TrayIcon` and `muda::Menu` on the
                // owning thread, completely decoupled from main window `WS_VISIBLE` hibernation.
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        let mut should_quit = false;
                        let mut need_sync = false;

                        if msg.hwnd == wake_hwnd && msg.message == WM_APP_TRAY_QUIT {
                            should_quit = true;
                        } else if msg.hwnd == wake_hwnd && msg.message == WM_APP_TRAY_SYNC {
                            need_sync = true;
                        } else {
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }

                        // Drain ALL queued Win32 messages (crucially `WM_COMMAND` posted by
                        // `TrackPopupMenu` on menu click!) BEFORE `core.sync` rebuilds `muda::Menu`
                        // or overwrites `actions`.
                        while !should_quit
                            && PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0
                        {
                            if msg.message == WM_QUIT
                                || (msg.hwnd == wake_hwnd && msg.message == WM_APP_TRAY_QUIT)
                            {
                                should_quit = true;
                                break;
                            } else if msg.hwnd == wake_hwnd && msg.message == WM_APP_TRAY_SYNC {
                                need_sync = true;
                            } else {
                                let _ = TranslateMessage(&msg);
                                let _ = DispatchMessageW(&msg);
                            }
                        }

                        if drain_queued_tray_events(
                            &tray_id,
                            &actions,
                            &snapshot,
                            &cmd_tx,
                            &win_ctrl,
                            &menu_dirty,
                        ) {
                            need_sync = true;
                        }

                        if should_quit || !alive_thread.load(Ordering::Acquire) {
                            break;
                        }

                        if need_sync
                            || sync_thread.swap(false, Ordering::AcqRel)
                            || menu_dirty.load(Ordering::Acquire)
                        {
                            let explicit = pending_thread.write().take();
                            if let Some(ref s) = explicit {
                                core.sync(s);
                            } else {
                                let latest = snapshot.read().clone();
                                core.sync(&latest);
                            }
                        }
                    }

                    drop(core);
                    set_bridge_userdata(wake_hwnd, 0);
                    let _ = DestroyWindow(wake_hwnd);
                }
            })
            .context("failed to spawn Win32 system tray thread")?;

        let wake_hwnd_raw = init_rx
            .recv()
            .context("Win32 system tray thread exited during initialization")??;

        Ok((wake_hwnd_raw, join_handle))
    }
}

#[cfg(target_os = "linux")]
mod linux_gtk_tray_runner {
    use super::*;
    use std::time::Duration;

    fn ensure_linux_gtk_and_indicator_ready() -> anyhow::Result<()> {
        const CANDIDATES: &[&str] = &[
            "libayatana-appindicator3.so.1",
            "libappindicator3.so.1",
            "libayatana-appindicator3.so",
            "libappindicator3.so",
        ];

        let mut indicator_loaded = false;
        for candidate in CANDIDATES {
            // SAFETY: Pre-probes whether an AppIndicator shared library is installed on the host
            // before `libappindicator-sys`'s `Lazy::new` attempts initialization (which otherwise
            // panics/aborts when missing). `mem::forget` keeps GType registrations resident.
            if let Ok(lib) = unsafe { libloading::Library::new(candidate) } {
                std::mem::forget(lib);
                indicator_loaded = true;
                break;
            }
        }

        if !indicator_loaded {
            anyhow::bail!(
                "missing libayatana-appindicator3 / libappindicator3 shared library for Linux system tray"
            );
        }

        gtk::init().context("gtk::init() failed on Linux display")?;
        Ok(())
    }

    pub(super) fn spawn_linux_tray_thread(
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        win_ctrl: Arc<dyn WindowController>,
        alive: Arc<AtomicBool>,
        sync_queued: Arc<AtomicBool>,
        pending_snap: Arc<RwLock<Option<UiSnapshot>>>,
    ) -> anyhow::Result<std::thread::JoinHandle<()>> {
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<anyhow::Result<()>>(1);
        let alive_thread = Arc::clone(&alive);
        let sync_thread = Arc::clone(&sync_queued);
        let pending_thread = Arc::clone(&pending_snap);

        let join_handle = std::thread::Builder::new()
            .name("cp-linux-gtk-tray".to_string())
            .spawn(move || {
                if let Err(err) = ensure_linux_gtk_and_indicator_ready() {
                    let _ = init_tx.send(Err(err));
                    return;
                }

                let actions = Arc::new(RwLock::new(HashMap::new()));
                let menu_dirty = Arc::new(AtomicBool::new(false));
                let initial_snap = snapshot.read().clone();

                let (mut core, tray_id) = match TrayCoreState::new(
                    &initial_snap,
                    Arc::clone(&actions),
                    Arc::clone(&win_ctrl),
                    Arc::clone(&menu_dirty),
                ) {
                    Ok(pair) => pair,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                let _ = init_tx.send(Ok(()));

                while alive_thread.load(Ordering::Acquire) {
                    while gtk::events_pending() {
                        let _ = gtk::main_iteration_do(false);
                    }

                    let mut need_sync = drain_queued_tray_events(
                        &tray_id,
                        &actions,
                        &snapshot,
                        &cmd_tx,
                        &win_ctrl,
                        &menu_dirty,
                    );

                    if sync_thread.swap(false, Ordering::AcqRel)
                        || menu_dirty.load(Ordering::Acquire)
                    {
                        need_sync = true;
                    }

                    if need_sync {
                        let explicit = pending_thread.write().take();
                        if let Some(ref s) = explicit {
                            core.sync(s);
                        } else {
                            let latest = snapshot.read().clone();
                            core.sync(&latest);
                        }
                        while gtk::events_pending() {
                            let _ = gtk::main_iteration_do(false);
                        }
                    }

                    if !alive_thread.load(Ordering::Acquire) {
                        break;
                    }

                    std::thread::park_timeout(Duration::from_millis(40));
                }

                drop(core);
                while gtk::events_pending() {
                    let _ = gtk::main_iteration_do(false);
                }
            })
            .context("failed to spawn Linux GTK system tray thread")?;

        init_rx
            .recv()
            .context("Linux GTK system tray thread exited during initialization")??;

        Ok(join_handle)
    }
}

/// Native OS system tray controller managing dynamic 4-color state icons and full-featured `muda` context menu.
#[cfg(windows)]
pub struct SystemTrayController {
    wake_hwnd: isize,
    sync_queued: Arc<AtomicBool>,
    pending_snap: Arc<RwLock<Option<UiSnapshot>>>,
    alive: Arc<AtomicBool>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
pub struct SystemTrayController {
    sync_queued: Arc<AtomicBool>,
    pending_snap: Arc<RwLock<Option<UiSnapshot>>>,
    alive: Arc<AtomicBool>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(any(windows, target_os = "linux")))]
pub struct SystemTrayController {
    core: TrayCoreState,
    alive: Arc<AtomicBool>,
}

impl Drop for SystemTrayController {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        #[cfg(windows)]
        {
            win32_tray_runner::post_bridge_message(
                self.wake_hwnd,
                win32_tray_runner::WM_APP_TRAY_QUIT,
            );
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.join();
            }
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(handle) = self.join_handle.take() {
                handle.thread().unpark();
                let _ = handle.join();
            }
        }
    }
}

pub fn init_system_tray(
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: UnboundedSender<CoreCommand>,
    win_ctrl: Arc<dyn WindowController>,
) -> anyhow::Result<SystemTrayController> {
    #[cfg(windows)]
    {
        let alive = Arc::new(AtomicBool::new(true));
        let sync_queued = Arc::new(AtomicBool::new(false));
        let pending_snap = Arc::new(RwLock::new(None));
        let (wake_hwnd, join_handle) = win32_tray_runner::spawn_win32_tray_thread(
            snapshot,
            cmd_tx,
            win_ctrl,
            Arc::clone(&alive),
            Arc::clone(&sync_queued),
            Arc::clone(&pending_snap),
        )?;
        Ok(SystemTrayController {
            wake_hwnd,
            sync_queued,
            pending_snap,
            alive,
            join_handle: Some(join_handle),
        })
    }

    #[cfg(target_os = "linux")]
    {
        let alive = Arc::new(AtomicBool::new(true));
        let sync_queued = Arc::new(AtomicBool::new(false));
        let pending_snap = Arc::new(RwLock::new(None));
        let join_handle = linux_gtk_tray_runner::spawn_linux_tray_thread(
            snapshot,
            cmd_tx,
            win_ctrl,
            Arc::clone(&alive),
            Arc::clone(&sync_queued),
            Arc::clone(&pending_snap),
        )?;
        Ok(SystemTrayController {
            sync_queued,
            pending_snap,
            alive,
            join_handle: Some(join_handle),
        })
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let actions = Arc::new(RwLock::new(HashMap::new()));
        let menu_dirty = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let initial_snap = snapshot.read().clone();

        let (core, tray_id) = TrayCoreState::new(
            &initial_snap,
            Arc::clone(&actions),
            Arc::clone(&win_ctrl),
            Arc::clone(&menu_dirty),
        )?;

        let sync_wake: TraySyncWake = {
            let wc = Arc::clone(&win_ctrl);
            Arc::new(move || {
                wc.request_repaint();
            })
        };

        spawn_menu_event_listener(
            actions,
            Arc::clone(&snapshot),
            cmd_tx,
            Arc::clone(&win_ctrl),
            Arc::clone(&menu_dirty),
            Arc::clone(&alive),
            Some(Arc::clone(&sync_wake)),
        );
        spawn_tray_click_listener(
            tray_id,
            snapshot,
            win_ctrl,
            menu_dirty,
            Arc::clone(&alive),
            Some(sync_wake),
        );

        Ok(SystemTrayController { core, alive })
    }
}

impl SystemTrayController {
    /// Differentially synchronizes tray icon color, dynamic submenus, check states, localized labels,
    /// and throughput tooltip summary without redundant per-frame OS calls.
    pub fn sync_from_snapshot(&mut self, snap: &UiSnapshot) {
        #[cfg(windows)]
        {
            *self.pending_snap.write() = Some(snap.clone());
            if !self.sync_queued.swap(true, Ordering::AcqRel) {
                win32_tray_runner::post_bridge_message(
                    self.wake_hwnd,
                    win32_tray_runner::WM_APP_TRAY_SYNC,
                );
            }
        }

        #[cfg(target_os = "linux")]
        {
            *self.pending_snap.write() = Some(snap.clone());
            if !self.sync_queued.swap(true, Ordering::AcqRel) {
                if let Some(ref handle) = self.join_handle {
                    handle.thread().unpark();
                }
            }
        }

        #[cfg(not(any(windows, target_os = "linux")))]
        {
            self.core.sync(snap);
        }
    }

    /// Lightweight wake hook for background telemetry notifications on Windows and Linux (reads latest
    /// `UiSnapshot` directly on the dedicated tray thread without cloning on the caller thread).
    #[cfg(any(windows, target_os = "linux"))]
    pub fn notify_background_sync(&self) {
        #[cfg(windows)]
        if !self.sync_queued.swap(true, Ordering::AcqRel) {
            win32_tray_runner::post_bridge_message(
                self.wake_hwnd,
                win32_tray_runner::WM_APP_TRAY_SYNC,
            );
        }

        #[cfg(target_os = "linux")]
        if !self.sync_queued.swap(true, Ordering::AcqRel) {
            if let Some(ref handle) = self.join_handle {
                handle.thread().unpark();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{ProxyGroupView, ProxyNodeView};

    struct MockWinCtrl {
        visible: AtomicBool,
        show_calls: std::sync::atomic::AtomicUsize,
        hide_calls: std::sync::atomic::AtomicUsize,
    }

    impl MockWinCtrl {
        fn new(initial_visible: bool) -> Self {
            Self {
                visible: AtomicBool::new(initial_visible),
                show_calls: std::sync::atomic::AtomicUsize::new(0),
                hide_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl WindowController for MockWinCtrl {
        fn show_and_focus(&self) {
            self.visible.store(true, Ordering::Release);
            self.show_calls
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }

        fn hide_to_tray(&self, _trim_working_set: bool) {
            self.visible.store(false, Ordering::Release);
            self.hide_calls
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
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
        fn request_close(&self) {}
        fn copy_to_clipboard(&self, _text: &str) -> bool {
            true
        }
    }

    #[test]
    fn tray_menu_show_hide_action_round_trip_and_proxy_title_respect_flags() {
        let mut snap = UiSnapshot::default();
        snap.app_config.proxy_in_tray = true;
        snap.app_config.show_current_proxy_in_tray = false;
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "HK-01".to_string(),
            all: vec![ProxyNodeView {
                name: "HK-01".to_string(),
                proxy_type: "VLESS".to_string(),
                alive: true,
                delay_ms: Some(28),
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden: false,
            testing: false,
        });

        let sig_hidden = TrayDynamicSignature::from_snapshot(&snap, false);
        let sig_visible = TrayDynamicSignature::from_snapshot(&snap, true);
        assert_ne!(
            sig_hidden, sig_visible,
            "window visibility change must invalidate tray dynamic signature"
        );

        let snapshot = Arc::new(RwLock::new(snap.clone()));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock_ctrl = Arc::new(MockWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = mock_ctrl.clone();
        let menu_dirty = AtomicBool::new(false);

        // 1. Build menu while window is visible -> click Show/Hide item -> must hide window
        let (_menu_vis, actions_vis) =
            build_dynamic_tray_menu(&snap, win_ctrl.is_visible()).expect("build visible tray menu");
        let show_hide_id_vis = actions_vis
            .iter()
            .find_map(|(id, act)| matches!(act, TrayAction::ToggleOrShowWindow).then(|| id.clone()))
            .expect("ToggleOrShowWindow action in visible menu");
        let actions_lock = RwLock::new(actions_vis);

        assert!(process_menu_action_id(
            &show_hide_id_vis,
            &actions_lock,
            &snapshot,
            &cmd_tx,
            &win_ctrl,
            &menu_dirty,
        ));
        assert!(menu_dirty.swap(false, Ordering::AcqRel));
        assert!(!win_ctrl.is_visible());
        assert_eq!(
            mock_ctrl
                .hide_calls
                .load(std::sync::atomic::Ordering::Acquire),
            1
        );

        // 2. Rebuild menu while window is hidden -> click Show/Hide item -> must show & focus window
        let (_menu_hid, actions_hid) =
            build_dynamic_tray_menu(&snap, win_ctrl.is_visible()).expect("build hidden tray menu");
        let show_hide_id_hid = actions_hid
            .iter()
            .find_map(|(id, act)| matches!(act, TrayAction::ToggleOrShowWindow).then(|| id.clone()))
            .expect("ToggleOrShowWindow action in hidden menu");
        *actions_lock.write() = actions_hid;

        assert!(process_menu_action_id(
            &show_hide_id_hid,
            &actions_lock,
            &snapshot,
            &cmd_tx,
            &win_ctrl,
            &menu_dirty,
        ));
        assert!(menu_dirty.load(Ordering::Acquire));
        assert!(win_ctrl.is_visible());
        assert_eq!(
            mock_ctrl
                .show_calls
                .load(std::sync::atomic::Ordering::Acquire),
            1
        );
    }
}
