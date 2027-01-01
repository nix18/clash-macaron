use crate::i18n::{I18n, TextKey};
use crate::views::{is_group_visible_for_mode, is_manual_selectable_group};
use anyhow::Context as _;
use cp_types::{
    format_speed, AppConfig, AppLanguage, CoreCommand, OpenDirTarget, OutboundMode, ShellEnvKind,
    UiSnapshot, WindowController,
};
#[cfg(not(any(windows, target_os = "macos")))]
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use parking_lot::RwLock;
#[cfg(not(any(windows, target_os = "macos")))]
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
#[cfg(not(target_os = "macos"))]
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Type alias for shared UI snapshot handle (`Arc<parking_lot::RwLock<UiSnapshot>>`).
pub type SharedUiSnapshot = Arc<RwLock<UiSnapshot>>;

/// Strict upper bound for local 1-based 16-bit Win32 `WM_COMMAND` / `TPM_RETURNCMD` IDs.
/// Keeps every menu command well below `u16::MAX` (65535) regardless of proxy count or uptime.
pub const MAX_NATIVE_MENU_COMMANDS: usize = 65_000;

/// Reserved command-ID budget so core footer controls (Profiles, Open Dir, Copy Env, Restart, Exit)
/// always receive valid command IDs even with huge proxy lists.
const FOOTER_COMMAND_RESERVE: usize = 128;

const ICON_APP_PNG: &[u8] = include_bytes!("../../../assets/icons/icon.png");
const ICON_DEFAULT_PNG: &[u8] = include_bytes!("../../../assets/icons/tray_default.png");
const ICON_TEMPLATE_PNG: &[u8] = include_bytes!("../../../assets/icons/tray_template.png");
const ICON_BLUE_PNG: &[u8] = include_bytes!("../../../assets/icons/tray_blue.png");
const ICON_GREEN_PNG: &[u8] = include_bytes!("../../../assets/icons/tray_green.png");
const ICON_RED_PNG: &[u8] = include_bytes!("../../../assets/icons/tray_red.png");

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

/// Decodes the embedded primary application icon (`rust-gui/assets/icons/icon.png`) into `(rgba, width, height)`.
pub fn load_app_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    decode_png_rgba(ICON_APP_PNG)
}

/// Decodes the embedded PNG bytes for a specific [`TrayVisualState`] into `(rgba, width, height)`.
pub fn decode_tray_state_rgba(state: TrayVisualState) -> Option<(Vec<u8>, u32, u32)> {
    decode_tray_state_rgba_with_template(state, None, false)
}

/// Decodes the embedded PNG bytes for a specific [`TrayVisualState`] into `(rgba, width, height)`,
/// optionally resizing to `target_px x target_px` with `Lanczos3` filtering (used on macOS so
/// `NSStatusBarButton::setImage:` never initially sizes the status item to 256-512pt wide).
/// When `use_macos_template` is true, [`TrayVisualState::IdleDefault`] loads
/// `resources/iconTemplate.png` whose alpha mask preserves transparent eyes/paws under macOS
/// `NSImage.isTemplate = YES`.
pub(crate) fn decode_tray_state_rgba_with_template(
    state: TrayVisualState,
    target_px: Option<u32>,
    use_macos_template: bool,
) -> Option<(Vec<u8>, u32, u32)> {
    let raw = match state {
        TrayVisualState::IdleDefault if use_macos_template => ICON_TEMPLATE_PNG,
        TrayVisualState::IdleDefault => ICON_DEFAULT_PNG,
        TrayVisualState::SysProxyBlue => ICON_BLUE_PNG,
        TrayVisualState::TunGreen => ICON_GREEN_PNG,
        TrayVisualState::DualTurboRed => ICON_RED_PNG,
    };
    let img = image::load_from_memory(raw).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let resized = match target_px {
        Some(0) => return None,
        Some(sz) if w != sz || h != sz => {
            img.resize_exact(sz, sz, image::imageops::FilterType::Lanczos3)
        }
        _ => img,
    };
    let rgba = resized.into_rgba8();
    let (rw, rh) = rgba.dimensions();
    if rw == 0 || rh == 0 {
        return None;
    }
    Some((rgba.into_raw(), rw, rh))
}

#[cfg(not(target_os = "macos"))]
fn load_tray_icon(state: TrayVisualState) -> anyhow::Result<Icon> {
    let (rgba, w, h) = decode_tray_state_rgba_with_template(state, None, false)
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
    let tun_flag = if snap.tun_pending_auth() {
        if i18n.is_zh() {
            "TUN:待授权"
        } else {
            "TUN:AUTH"
        }
    } else if snap.mihomo_config.tun.enable {
        "TUN:ON"
    } else {
        "TUN:OFF"
    };
    format!(
        "Clash Macaron v{} ({})\n{} | {}\nDL {}   UL {}",
        snap.display_version,
        mode_txt,
        sys_flag,
        tun_flag,
        format_speed(snap.traffic_current.down),
        format_speed(snap.traffic_current.up),
    )
}

fn escape_mnemonic(raw: &str) -> String {
    #[cfg(any(windows, target_os = "linux"))]
    {
        if raw.contains('&') {
            raw.replace('&', "&&")
        } else {
            raw.to_string()
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        raw.to_string()
    }
}

fn build_update_prefs_cmd(cfg: &AppConfig) -> CoreCommand {
    crate::views::prefs_command_from_config(cfg)
}

/// Deterministic action dispatched when a tray menu item is activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ToggleOrShowWindow,
    ToggleFloatingCapsule,
    ToggleDesktopWidget,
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

/// Platform-agnostic pure-Rust descriptor for an item in the system tray popup menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Item {
        /// 1-based local command ID (`1..=MAX_NATIVE_MENU_COMMANDS`), or `None` for non-actionable labels.
        command_id: Option<u16>,
        label: String,
        enabled: bool,
        /// `None` for standard item, `Some(false)` for unchecked toggle, `Some(true)` for checked toggle.
        check_state: Option<bool>,
    },
    Separator,
    Submenu {
        label: String,
        enabled: bool,
        children: Vec<MenuEntry>,
    },
}

/// Supported layout styles for Proxy Groups in the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayProxyGroupStyle {
    /// Each visible policy group appears as a submenu directly in the tray root.
    Default,
    /// All visible policy group submenus are nested inside a single "Proxy Groups" submenu.
    Submenu,
    /// Policy groups and their nodes are flattened inline with disabled group headers.
    Flat,
}

impl TrayProxyGroupStyle {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("submenu") {
            Self::Submenu
        } else if trimmed.eq_ignore_ascii_case("flat") {
            Self::Flat
        } else {
            Self::Default
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayNodeData {
    pub name: String,
    pub alive: bool,
    pub delay_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayGroupData {
    pub name: String,
    pub group_type: String,
    pub now: String,
    pub testing: bool,
    pub nodes: Vec<TrayNodeData>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayProfileData {
    pub id: String,
    pub name: String,
}

/// Lightweight pure-Rust cached menu state extracted from [`UiSnapshot`].
/// Holds zero OS handles (`HMENU` / `muda::Menu`) while idle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuData {
    pub display_version: String,
    pub lang: AppLanguage,
    pub window_visible: bool,
    pub mode: OutboundMode,
    pub sys_proxy: bool,
    pub tun: bool,
    pub tun_pending_auth: bool,
    pub floating: bool,
    pub desktop_widget: bool,
    pub is_elevated: bool,
    pub core_op_busy: bool,
    pub proxy_in_tray: bool,
    pub show_current_proxy_in_tray: bool,
    pub proxy_group_style: TrayProxyGroupStyle,
    pub current_profile: Option<String>,
    pub profiles: Vec<TrayProfileData>,
    pub groups: Vec<TrayGroupData>,
}

impl TrayMenuData {
    pub fn from_snapshot(snap: &UiSnapshot, window_visible: bool) -> Self {
        Self::from_snapshot_with_groups(snap, window_visible, true)
    }

    pub fn from_snapshot_with_groups(
        snap: &UiSnapshot,
        window_visible: bool,
        include_groups: bool,
    ) -> Self {
        let mode = snap.mihomo_config.mode;
        let hide_unavail = snap.app_config.hide_unavailable_proxies;
        let groups =
            if include_groups && snap.app_config.proxy_in_tray && mode != OutboundMode::Direct {
                snap.groups
                    .iter()
                    .filter(|g| is_group_visible_for_mode(g, mode))
                    .map(|g| {
                        let nodes = g
                            .all
                            .iter()
                            .filter(|n| !hide_unavail || n.alive || n.name == g.now)
                            .map(|n| TrayNodeData {
                                name: n.name.clone(),
                                alive: n.alive,
                                delay_ms: n.delay_ms,
                            })
                            .collect();
                        TrayGroupData {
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
            .map(|p| TrayProfileData {
                id: p.id.clone(),
                name: p.name.clone(),
            })
            .collect();

        Self {
            display_version: snap.display_version.clone(),
            lang: snap.app_config.language,
            window_visible,
            mode,
            sys_proxy: snap.app_config.sys_proxy.enable,
            tun: snap.mihomo_config.tun.enable && !snap.tun_pending_auth(),
            tun_pending_auth: snap.tun_pending_auth(),
            floating: snap.app_config.show_floating_window,
            desktop_widget: snap.app_config.show_desktop_widget,
            is_elevated: snap.metrics.is_elevated,
            core_op_busy: snap.core_update.installing_clash_rs
                || snap.core_update.installing_tag.is_some()
                || snap.core_update.upgrading,
            proxy_in_tray: snap.app_config.proxy_in_tray,
            show_current_proxy_in_tray: snap.app_config.show_current_proxy_in_tray,
            proxy_group_style: TrayProxyGroupStyle::parse(&snap.app_config.tray_proxy_group_style),
            current_profile: snap.profiles.current.clone(),
            profiles,
            groups,
        }
    }
}

fn alloc_command_id(actions: &mut Vec<TrayAction>, action: TrayAction, cap: usize) -> Option<u16> {
    let hard_cap = cap.min(MAX_NATIVE_MENU_COMMANDS);
    if actions.len() >= hard_cap {
        return None;
    }
    actions.push(action);
    u16::try_from(actions.len()).ok()
}

fn format_group_title_parts(name: &str, now: &str, show_current: bool) -> String {
    let now_trimmed = now.trim();
    if show_current && !now_trimmed.is_empty() {
        format!(
            "{}  [{}]",
            escape_mnemonic(name),
            escape_mnemonic(now_trimmed)
        )
    } else {
        escape_mnemonic(name)
    }
}

fn format_group_title(group: &TrayGroupData, show_current: bool) -> String {
    format_group_title_parts(&group.name, &group.now, show_current)
}

fn format_node_label(node: &TrayNodeData, zh: bool) -> String {
    match (node.alive, node.delay_ms) {
        (true, Some(ms)) if ms > 0 => format!("{}  ({ms}ms)", escape_mnemonic(&node.name)),
        (false, _) => format!(
            "{}  ({})",
            escape_mnemonic(&node.name),
            if zh { "超时" } else { "Timeout" }
        ),
        _ => escape_mnemonic(&node.name),
    }
}

/// Builds a pure-Rust tray menu plan with deterministic local 1-based `u16` command IDs (`1..=actions.len()`).
///
/// Every invocation starts IDs fresh at `1` and enforces `<= MAX_NATIVE_MENU_COMMANDS` (65,000),
/// permanently eliminating Win32 16-bit `WM_COMMAND` overflow regardless of rebuild count or proxy count.
pub fn build_native_menu_plan(data: &TrayMenuData) -> (Vec<MenuEntry>, Vec<TrayAction>) {
    let i18n = I18n::new(data.lang);
    let zh = i18n.is_zh();
    let dynamic_cap = MAX_NATIVE_MENU_COMMANDS.saturating_sub(FOOTER_COMMAND_RESERVE);

    let mut entries = Vec::with_capacity(32);
    let mut actions = Vec::with_capacity(64);

    // 0. Disabled version header
    let version_str = if data.display_version.trim().is_empty() {
        "Clash Macaron".to_string()
    } else {
        format!("Clash Macaron v{}", data.display_version.trim())
    };
    entries.push(MenuEntry::Item {
        command_id: None,
        label: version_str,
        enabled: false,
        check_state: None,
    });
    entries.push(MenuEntry::Separator);

    // 1. Show / Hide Main Window
    let win_label = if data.window_visible {
        if zh {
            "隐藏主窗口"
        } else {
            "Hide Main Window"
        }
    } else {
        i18n.tr(TextKey::TrayShowWindow)
    };
    let show_hide_id = alloc_command_id(
        &mut actions,
        TrayAction::ToggleOrShowWindow,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: show_hide_id,
        label: win_label.to_string(),
        enabled: show_hide_id.is_some(),
        check_state: None,
    });

    // 2. Show / Hide Floating Window
    let floating_id = alloc_command_id(
        &mut actions,
        TrayAction::ToggleFloatingCapsule,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: floating_id,
        label: if zh {
            "显示悬浮窗"
        } else {
            "Show Floating Window"
        }
        .to_string(),
        enabled: floating_id.is_some(),
        check_state: Some(data.floating),
    });

    // 2b. Show / Hide Desktop Widget
    let widget_id = alloc_command_id(
        &mut actions,
        TrayAction::ToggleDesktopWidget,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: widget_id,
        label: i18n.tr(TextKey::DesktopWidgetShow).to_string(),
        enabled: widget_id.is_some(),
        check_state: Some(data.desktop_widget),
    });

    // 3. Command Palette (Ctrl+K)
    let palette_id = alloc_command_id(
        &mut actions,
        TrayAction::OpenCommandPalette,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: palette_id,
        label: i18n.tr(TextKey::TrayCommandPalette).to_string(),
        enabled: palette_id.is_some(),
        check_state: None,
    });

    // 4. Separator
    entries.push(MenuEntry::Separator);

    // 5. Outbound Modes (Rule / Global / Direct)
    let mode_specs = [
        (
            OutboundMode::Rule,
            if zh { "规则模式" } else { "Rule Mode" },
        ),
        (
            OutboundMode::Global,
            if zh { "全局模式" } else { "Global Mode" },
        ),
        (
            OutboundMode::Direct,
            if zh { "直连模式" } else { "Direct Mode" },
        ),
    ];
    for (target_mode, label) in mode_specs {
        let id = alloc_command_id(
            &mut actions,
            TrayAction::SetMode(target_mode),
            MAX_NATIVE_MENU_COMMANDS,
        );
        entries.push(MenuEntry::Item {
            command_id: id,
            label: label.to_string(),
            enabled: id.is_some(),
            check_state: Some(data.mode == target_mode),
        });
    }

    // 6. Separator
    entries.push(MenuEntry::Separator);

    // 7. System Proxy & TUN Virtual NIC
    let sys_id = alloc_command_id(
        &mut actions,
        TrayAction::ToggleSysProxy,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: sys_id,
        label: i18n.tr(TextKey::SysProxy).to_string(),
        enabled: sys_id.is_some(),
        check_state: Some(data.sys_proxy),
    });

    let tun_id = alloc_command_id(
        &mut actions,
        TrayAction::ToggleTun,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: tun_id,
        label: if data.tun_pending_auth {
            if zh {
                "TUN 虚拟网卡（未启动，待授权）"
            } else {
                "TUN Virtual NIC (Pending Auth)"
            }
        } else if zh {
            "TUN 虚拟网卡"
        } else {
            "TUN Virtual NIC"
        }
        .to_string(),
        enabled: !data.core_op_busy && tun_id.is_some(),
        check_state: Some(data.tun && !data.tun_pending_auth),
    });

    if data.tun_pending_auth {
        let auth_cmd = alloc_command_id(
            &mut actions,
            TrayAction::RestartAsAdmin,
            MAX_NATIVE_MENU_COMMANDS,
        );
        let auth_label = if cfg!(target_os = "macos") {
            if zh {
                "立即授权内核启动 TUN"
            } else {
                "Authorize Core to Start TUN"
            }
        } else if zh {
            "以管理员身份重启以启动 TUN"
        } else {
            "Restart as Admin to Start TUN"
        };
        entries.push(MenuEntry::Item {
            command_id: auth_cmd,
            label: auth_label.to_string(),
            enabled: !data.core_op_busy && auth_cmd.is_some(),
            check_state: None,
        });
    }

    // 8. Separator
    entries.push(MenuEntry::Separator);

    // 9. Dynamic Policy Groups & Proxy Nodes Switcher
    if data.proxy_in_tray && data.mode != OutboundMode::Direct && !data.groups.is_empty() {
        match data.proxy_group_style {
            TrayProxyGroupStyle::Flat => {
                for (group_idx, group) in data.groups.iter().enumerate() {
                    if group_idx > 0 {
                        entries.push(MenuEntry::Separator);
                    }
                    entries.push(MenuEntry::Item {
                        command_id: None,
                        label: format_group_title(group, data.show_current_proxy_in_tray),
                        enabled: false,
                        check_state: None,
                    });

                    let selectable = is_manual_selectable_group(&group.group_type);
                    for node in &group.nodes {
                        let is_now = node.name == group.now;
                        let node_cmd = if selectable {
                            alloc_command_id(
                                &mut actions,
                                TrayAction::SelectProxy {
                                    group: group.name.clone(),
                                    proxy: node.name.clone(),
                                },
                                dynamic_cap,
                            )
                        } else {
                            None
                        };
                        entries.push(MenuEntry::Item {
                            command_id: node_cmd,
                            label: format_node_label(node, zh),
                            enabled: selectable && node_cmd.is_some(),
                            check_state: Some(is_now),
                        });
                    }
                }
            }
            TrayProxyGroupStyle::Default | TrayProxyGroupStyle::Submenu => {
                let mut group_submenus = Vec::with_capacity(data.groups.len());
                for group in &data.groups {
                    let mut children = Vec::with_capacity(group.nodes.len() + 2);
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
                    let bench_cmd = if group.testing {
                        None
                    } else {
                        alloc_command_id(
                            &mut actions,
                            TrayAction::TestGroupDelay {
                                group: group.name.clone(),
                            },
                            dynamic_cap,
                        )
                    };
                    children.push(MenuEntry::Item {
                        command_id: bench_cmd,
                        label: bench_label.to_string(),
                        enabled: !group.testing && bench_cmd.is_some(),
                        check_state: None,
                    });
                    children.push(MenuEntry::Separator);

                    let selectable = is_manual_selectable_group(&group.group_type);
                    for node in &group.nodes {
                        let is_now = node.name == group.now;
                        let node_cmd = if selectable {
                            alloc_command_id(
                                &mut actions,
                                TrayAction::SelectProxy {
                                    group: group.name.clone(),
                                    proxy: node.name.clone(),
                                },
                                dynamic_cap,
                            )
                        } else {
                            None
                        };
                        children.push(MenuEntry::Item {
                            command_id: node_cmd,
                            label: format_node_label(node, zh),
                            enabled: selectable && node_cmd.is_some(),
                            check_state: Some(is_now),
                        });
                    }

                    group_submenus.push(MenuEntry::Submenu {
                        label: format_group_title(group, data.show_current_proxy_in_tray),
                        enabled: true,
                        children,
                    });
                }

                if data.proxy_group_style == TrayProxyGroupStyle::Submenu {
                    entries.push(MenuEntry::Submenu {
                        label: if zh { "代理分组" } else { "Proxy Groups" }.to_string(),
                        enabled: true,
                        children: group_submenus,
                    });
                } else {
                    entries.extend(group_submenus);
                }
            }
        }

        entries.push(MenuEntry::Separator);
    }

    // 10. Profiles Submenu
    let mut profile_children = Vec::new();
    if data.profiles.is_empty() {
        profile_children.push(MenuEntry::Item {
            command_id: None,
            label: if zh {
                "暂无订阅配置"
            } else {
                "No Profiles"
            }
            .to_string(),
            enabled: false,
            check_state: None,
        });
    } else {
        for prof in &data.profiles {
            let is_current = data.current_profile.as_deref() == Some(prof.id.as_str());
            let disp_name = if prof.name.trim().is_empty() {
                prof.id.as_str()
            } else {
                prof.name.trim()
            };
            let prof_cmd = alloc_command_id(
                &mut actions,
                TrayAction::ActivateProfile {
                    id: prof.id.clone(),
                },
                dynamic_cap,
            );
            profile_children.push(MenuEntry::Item {
                command_id: prof_cmd,
                label: escape_mnemonic(disp_name),
                enabled: prof_cmd.is_some(),
                check_state: Some(is_current),
            });
        }
        profile_children.push(MenuEntry::Separator);
        let upd_cmd = alloc_command_id(
            &mut actions,
            TrayAction::UpdateAllProfiles,
            MAX_NATIVE_MENU_COMMANDS,
        );
        profile_children.push(MenuEntry::Item {
            command_id: upd_cmd,
            label: if zh {
                "更新全部订阅"
            } else {
                "Update All Profiles"
            }
            .to_string(),
            enabled: upd_cmd.is_some(),
            check_state: None,
        });
    }
    entries.push(MenuEntry::Submenu {
        label: if zh { "订阅配置" } else { "Profiles" }.to_string(),
        enabled: true,
        children: profile_children,
    });

    // 11. Separator
    entries.push(MenuEntry::Separator);

    // 12. Open Directory Submenu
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
    let mut dir_children = Vec::with_capacity(dir_entries.len());
    for &(zh_lbl, en_lbl, target) in dir_entries {
        let dir_cmd = alloc_command_id(
            &mut actions,
            TrayAction::OpenDir(target),
            MAX_NATIVE_MENU_COMMANDS,
        );
        dir_children.push(MenuEntry::Item {
            command_id: dir_cmd,
            label: if zh { zh_lbl } else { en_lbl }.to_string(),
            enabled: dir_cmd.is_some(),
            check_state: None,
        });
    }
    entries.push(MenuEntry::Submenu {
        label: if zh { "打开目录" } else { "Open Directory" }.to_string(),
        enabled: true,
        children: dir_children,
    });

    // 13. Copy Proxy Env Submenu
    let mut env_children = Vec::with_capacity(ShellEnvKind::ALL.len());
    for kind in ShellEnvKind::ALL {
        let env_cmd = alloc_command_id(
            &mut actions,
            TrayAction::CopyProxyEnv(kind),
            MAX_NATIVE_MENU_COMMANDS,
        );
        env_children.push(MenuEntry::Item {
            command_id: env_cmd,
            label: kind.display_name().to_string(),
            enabled: env_cmd.is_some(),
            check_state: None,
        });
    }
    entries.push(MenuEntry::Submenu {
        label: if zh {
            "复制环境变量"
        } else {
            "Copy Proxy Env"
        }
        .to_string(),
        enabled: true,
        children: env_children,
    });

    // 14. Separator
    entries.push(MenuEntry::Separator);

    // 15. Restart Core
    let reload_cmd = alloc_command_id(
        &mut actions,
        TrayAction::ReloadCore,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: reload_cmd,
        label: if zh { "重载内核" } else { "Restart Core" }.to_string(),
        enabled: !data.core_op_busy && reload_cmd.is_some(),
        check_state: None,
    });

    // 16. Quit Without Core (Lightweight Mode)
    let lw_cmd = alloc_command_id(
        &mut actions,
        TrayAction::LightweightMode,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: lw_cmd,
        label: if zh {
            "轻量模式 (退出界面保留内核)"
        } else {
            "Quit Without Core"
        }
        .to_string(),
        enabled: lw_cmd.is_some(),
        check_state: None,
    });

    // 17. Restart as Administrator / Authorize Core (macOS setuid) (shown only when not elevated and not already shown right below TUN)
    if !data.is_elevated && !data.tun_pending_auth {
        let admin_cmd = alloc_command_id(
            &mut actions,
            TrayAction::RestartAsAdmin,
            MAX_NATIVE_MENU_COMMANDS,
        );
        let admin_label = if cfg!(target_os = "macos") {
            if zh {
                "授权内核 TUN 权限"
            } else {
                "Authorize Core (TUN)"
            }
        } else if zh {
            "以管理员身份重启"
        } else {
            "Restart as Administrator"
        };
        entries.push(MenuEntry::Item {
            command_id: admin_cmd,
            label: admin_label.to_string(),
            enabled: !data.core_op_busy && admin_cmd.is_some(),
            check_state: None,
        });
    }

    // 18. Restart Application
    let restart_cmd = alloc_command_id(
        &mut actions,
        TrayAction::RestartApp,
        MAX_NATIVE_MENU_COMMANDS,
    );
    entries.push(MenuEntry::Item {
        command_id: restart_cmd,
        label: if zh { "重启应用" } else { "Restart App" }.to_string(),
        enabled: restart_cmd.is_some(),
        check_state: None,
    });

    // 19. Exit
    let quit_cmd = alloc_command_id(&mut actions, TrayAction::QuitApp, MAX_NATIVE_MENU_COMMANDS);
    entries.push(MenuEntry::Item {
        command_id: quit_cmd,
        label: if zh { "退出应用" } else { "Exit" }.to_string(),
        enabled: quit_cmd.is_some(),
        check_state: None,
    });

    (entries, actions)
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone)]
struct PreloadedTrayIcons {
    default_icon: Icon,
    blue_icon: Icon,
    green_icon: Icon,
    red_icon: Icon,
}

#[cfg(not(target_os = "macos"))]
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

fn dispatch_tray_action(
    action: TrayAction,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    cmd_tx: &UnboundedSender<CoreCommand>,
    win_ctrl: &Arc<dyn WindowController>,
) {
    match action {
        TrayAction::ToggleOrShowWindow => {
            let release_on_close = snapshot.read().app_config.release_window_on_close;
            let was_visible = win_ctrl.is_visible();
            win_ctrl.toggle_visibility(release_on_close);
            if !was_visible {
                let _ = cmd_tx.send(CoreCommand::RefreshAll);
            }
        }
        TrayAction::ToggleFloatingCapsule => {
            let cfg = {
                let mut w = snapshot.write();
                w.app_config.show_floating_window = !w.app_config.show_floating_window;
                w.app_config.clone()
            };
            let _ = cmd_tx.send(build_update_prefs_cmd(&cfg));
            crate::floating_pill::notify_floating_visibility_changed(
                cfg.show_floating_window,
                cfg.app_theme,
            );
            win_ctrl.request_repaint();
        }
        TrayAction::ToggleDesktopWidget => {
            let cfg = {
                let mut w = snapshot.write();
                w.app_config.show_desktop_widget = !w.app_config.show_desktop_widget;
                w.app_config.clone()
            };
            let _ = cmd_tx.send(build_update_prefs_cmd(&cfg));
            crate::desktop_widget::notify_desktop_widget_visibility_changed(
                cfg.show_desktop_widget,
                cfg.app_theme,
            );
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
            let (pending_auth, cur_tun) = {
                let s = snapshot.read();
                (s.tun_pending_auth(), s.mihomo_config.tun.enable)
            };
            if pending_auth {
                let _ = cmd_tx.send(CoreCommand::RequestAdminRestart);
            } else {
                let _ = cmd_tx.send(CoreCommand::ToggleTun(!cur_tun));
            }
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

#[cfg(not(target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayIconEventOutcome {
    Ignored,
    Handled,
    #[cfg(windows)]
    OpenContextMenu,
}

#[cfg(not(target_os = "macos"))]
fn process_tray_icon_event(
    event: &TrayIconEvent,
    expected_tray_id: &tray_icon::TrayIconId,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    win_ctrl: &Arc<dyn WindowController>,
) -> TrayIconEventOutcome {
    if event.id() != expected_tray_id {
        return TrayIconEventOutcome::Ignored;
    }
    match event {
        // On macOS, left-click opens the native status-bar menu (`with_menu_on_left_click(true)`),
        // so suppress the window toggle handler here to avoid flashing the window behind the menu.
        #[cfg(not(target_os = "macos"))]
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
            TrayIconEventOutcome::Handled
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
                return TrayIconEventOutcome::Handled;
            }
            TrayIconEventOutcome::Ignored
        }
        #[cfg(windows)]
        TrayIconEvent::Click {
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
            ..
        } => TrayIconEventOutcome::OpenContextMenu,
        _ => TrayIconEventOutcome::Ignored,
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
enum MudaContainer<'a> {
    Root(&'a Menu),
    Sub(&'a Submenu),
}

#[cfg(not(any(windows, target_os = "macos")))]
impl MudaContainer<'_> {
    fn append(&self, item: &dyn muda::IsMenuItem) -> muda::Result<()> {
        match self {
            Self::Root(m) => m.append(item),
            Self::Sub(s) => s.append(item),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn append_muda_entries(
    container: MudaContainer<'_>,
    entries: &[MenuEntry],
    actions: &[TrayAction],
    id_map: &mut HashMap<MenuId, TrayAction>,
) -> anyhow::Result<()> {
    for entry in entries {
        match entry {
            MenuEntry::Separator => {
                container.append(&PredefinedMenuItem::separator())?;
            }
            MenuEntry::Item {
                command_id,
                label,
                enabled,
                check_state,
            } => {
                let action =
                    command_id.and_then(|id| actions.get((id as usize).saturating_sub(1)).cloned());
                match check_state {
                    Some(checked) => {
                        let item = CheckMenuItem::new(label, *enabled, *checked, None);
                        if let Some(act) = action {
                            id_map.insert(item.id().clone(), act);
                        }
                        container.append(&item)?;
                    }
                    None => {
                        let item = MenuItem::new(label, *enabled, None);
                        if let Some(act) = action {
                            id_map.insert(item.id().clone(), act);
                        }
                        container.append(&item)?;
                    }
                }
            }
            MenuEntry::Submenu {
                label,
                enabled,
                children,
            } => {
                let sub = Submenu::new(label, *enabled);
                append_muda_entries(MudaContainer::Sub(&sub), children, actions, id_map)?;
                container.append(&sub)?;
            }
        }
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn build_dynamic_tray_menu(
    data: &TrayMenuData,
) -> anyhow::Result<(Menu, HashMap<MenuId, TrayAction>)> {
    let (entries, actions) = build_native_menu_plan(data);
    let menu = Menu::new();
    let mut id_map = HashMap::with_capacity(actions.len());
    append_muda_entries(MudaContainer::Root(&menu), &entries, &actions, &mut id_map)?;
    Ok((menu, id_map))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn compute_profiles_hash(snap: &UiSnapshot) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    snap.profiles.items.len().hash(&mut hasher);
    for p in &snap.profiles.items {
        p.id.hash(&mut hasher);
        p.name.hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct TraySyncKey {
    display_version: String,
    groups_structure_epoch: u64,
    delay_update_seq: u64,
    any_group_testing: bool,
    profiles_hash: u64,
    current_profile: Option<String>,
    lang: AppLanguage,
    window_visible: bool,
    mode: OutboundMode,
    sys_proxy: bool,
    tun: bool,
    tun_pending_auth: bool,
    floating: bool,
    desktop_widget: bool,
    is_elevated: bool,
    core_op_busy: bool,
    proxy_in_tray: bool,
    show_current_proxy_in_tray: bool,
    proxy_group_style: TrayProxyGroupStyle,
    hide_unavailable: bool,
}

#[cfg(not(any(windows, target_os = "macos")))]
impl TraySyncKey {
    fn from_snapshot(snap: &UiSnapshot, window_visible: bool) -> Self {
        Self {
            display_version: snap.display_version.clone(),
            groups_structure_epoch: snap.groups_structure_epoch,
            delay_update_seq: snap.delay_update_seq,
            any_group_testing: snap.groups.iter().any(|g| g.testing),
            profiles_hash: compute_profiles_hash(snap),
            current_profile: snap.profiles.current.clone(),
            lang: snap.app_config.language,
            window_visible,
            mode: snap.mihomo_config.mode,
            sys_proxy: snap.app_config.sys_proxy.enable,
            tun: snap.mihomo_config.tun.enable && !snap.tun_pending_auth(),
            tun_pending_auth: snap.tun_pending_auth(),
            floating: snap.app_config.show_floating_window,
            desktop_widget: snap.app_config.show_desktop_widget,
            is_elevated: snap.metrics.is_elevated,
            core_op_busy: snap.core_update.installing_clash_rs
                || snap.core_update.installing_tag.is_some()
                || snap.core_update.upgrading,
            proxy_in_tray: snap.app_config.proxy_in_tray,
            show_current_proxy_in_tray: snap.app_config.show_current_proxy_in_tray,
            proxy_group_style: TrayProxyGroupStyle::parse(&snap.app_config.tray_proxy_group_style),
            hide_unavailable: snap.app_config.hide_unavailable_proxies,
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
struct TrayCoreState {
    tray_icon: TrayIcon,
    icons: PreloadedTrayIcons,
    _menu: Menu,
    actions: Arc<RwLock<HashMap<MenuId, TrayAction>>>,
    win_ctrl: Arc<dyn WindowController>,
    menu_dirty: Arc<AtomicBool>,
    last_visual_state: TrayVisualState,
    last_visible: bool,
    // Retain the previous `Arc` so `Arc::make_mut` always allocates a distinct instance on mutation
    // and prevents allocator address reuse (ABA) when comparing groups.
    last_groups: Arc<Vec<cp_types::ProxyGroupView>>,
    last_sync_key: TraySyncKey,
    last_menu_data: TrayMenuData,
    last_tooltip: String,
}

#[cfg(not(any(windows, target_os = "macos")))]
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
            initial_snap.mihomo_config.tun.enable && !initial_snap.tun_pending_auth(),
        );
        let initial_tooltip = format_tray_tooltip(initial_snap);
        let initial_visible = !initial_snap.app_config.disable_tray;
        let win_visible = win_ctrl.is_visible();

        let initial_sync_key = TraySyncKey::from_snapshot(initial_snap, win_visible);
        let initial_data = TrayMenuData::from_snapshot(initial_snap, win_visible);
        let (menu, initial_actions) = build_dynamic_tray_menu(&initial_data)
            .context("failed to assemble dynamic system tray menu")?;
        *actions.write() = initial_actions;

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip(&initial_tooltip)
            .with_icon(icons.get(visual_state))
            .with_menu_on_left_click(false)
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
                last_groups: Arc::clone(&initial_snap.groups),
                last_sync_key: initial_sync_key,
                last_menu_data: initial_data,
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
            snap.mihomo_config.tun.enable && !snap.tun_pending_auth(),
        );
        if next_visual != self.last_visual_state {
            let _ = self.tray_icon.set_icon(Some(self.icons.get(next_visual)));
            self.last_visual_state = next_visual;
        }

        let dirty = self.menu_dirty.swap(false, Ordering::AcqRel);
        let win_visible = self.win_ctrl.is_visible();
        let next_key = TraySyncKey::from_snapshot(snap, win_visible);
        let groups_changed = !Arc::ptr_eq(&self.last_groups, &snap.groups);
        let group_meta_unchanged = !groups_changed
            || (self.last_groups.len() == snap.groups.len()
                && self
                    .last_groups
                    .iter()
                    .zip(snap.groups.iter())
                    .all(|(a, b)| {
                        a.name == b.name
                            && a.group_type == b.group_type
                            && a.now == b.now
                            && a.testing == b.testing
                    }));
        let delay_only_while_testing = !dirty
            && next_key.any_group_testing
            && group_meta_unchanged
            && next_key.delay_update_seq != self.last_sync_key.delay_update_seq
            && next_key.display_version == self.last_sync_key.display_version
            && next_key.groups_structure_epoch == self.last_sync_key.groups_structure_epoch
            && next_key.any_group_testing == self.last_sync_key.any_group_testing
            && next_key.profiles_hash == self.last_sync_key.profiles_hash
            && next_key.current_profile == self.last_sync_key.current_profile
            && next_key.lang == self.last_sync_key.lang
            && next_key.window_visible == self.last_sync_key.window_visible
            && next_key.mode == self.last_sync_key.mode
            && next_key.sys_proxy == self.last_sync_key.sys_proxy
            && next_key.tun == self.last_sync_key.tun
            && next_key.tun_pending_auth == self.last_sync_key.tun_pending_auth
            && next_key.floating == self.last_sync_key.floating
            && next_key.desktop_widget == self.last_sync_key.desktop_widget
            && next_key.is_elevated == self.last_sync_key.is_elevated
            && next_key.core_op_busy == self.last_sync_key.core_op_busy
            && next_key.proxy_in_tray == self.last_sync_key.proxy_in_tray
            && next_key.show_current_proxy_in_tray == self.last_sync_key.show_current_proxy_in_tray
            && next_key.proxy_group_style == self.last_sync_key.proxy_group_style
            && next_key.hide_unavailable == self.last_sync_key.hide_unavailable;

        if dirty
            || (!delay_only_while_testing && (groups_changed || next_key != self.last_sync_key))
        {
            let next_data = TrayMenuData::from_snapshot(snap, win_visible);
            let mut synced_ok = true;
            if dirty || next_data != self.last_menu_data {
                if let Ok((new_menu, new_actions)) = build_dynamic_tray_menu(&next_data) {
                    *self.actions.write() = new_actions;
                    self.tray_icon.set_menu(Some(Box::new(new_menu.clone())));
                    self._menu = new_menu;
                    self.last_menu_data = next_data;
                } else {
                    synced_ok = false;
                }
            }
            if synced_ok {
                self.last_groups = Arc::clone(&snap.groups);
                self.last_sync_key = next_key;
            }
        }

        let tooltip = format_tray_tooltip(snap);
        if tooltip != self.last_tooltip {
            let _ = self.tray_icon.set_tooltip(Some(&tooltip));
            self.last_tooltip = tooltip;
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn action_mutates_menu(action: &TrayAction) -> bool {
    !matches!(
        action,
        TrayAction::OpenDir(_) | TrayAction::CopyProxyEnv(_) | TrayAction::OpenCommandPalette
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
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
        if action_mutates_menu(&action) {
            menu_dirty.store(true, Ordering::Release);
        }
        dispatch_tray_action(action, snapshot, cmd_tx, win_ctrl);
        true
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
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
        if process_tray_icon_event(&event, expected_tray_id, snapshot, win_ctrl)
            != TrayIconEventOutcome::Ignored
        {
            menu_dirty.store(true, Ordering::Release);
            handled = true;
        }
    }
    handled
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
type TraySyncWake = Arc<dyn Fn() + Send + Sync>;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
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

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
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
                if process_tray_icon_event(&event, &expected_tray_id, &snapshot, &win_ctrl)
                    != TrayIconEventOutcome::Ignored
                {
                    menu_dirty.store(true, Ordering::Release);
                    if let Some(ref wake) = tray_sync_wake {
                        wake();
                    }
                }
            }
        });
}

#[cfg(target_os = "macos")]
mod macos_tray_runner {
    use super::*;
    use crate::macos_objc::{
        autorelease_obj, class_addMethod, class_addProtocol, cls, dispatch_main_async,
        is_main_thread, ns_string, objc_allocateClassPair, objc_getProtocol, objc_lookUpClass,
        objc_msgSend, objc_registerClassPair, release_obj, retain_obj, rgba_to_ns_image,
        run_on_main_thread, sel, AutoreleasePool, MsgSend0, MsgSend0Isize, MsgSend0Void,
        MsgSend1Bool, MsgSend1F64RetPtr, MsgSend1Isize, MsgSend1Ptr, MsgSend1PtrRetPtr, OBJC_NO,
        OBJC_YES,
    };
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::{c_char, c_void, CStr};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::ptr;

    static MACOS_TRAY_SYNC_QUEUED: AtomicBool = AtomicBool::new(false);

    struct MacosTrayState {
        status_item: *mut c_void,
        root_menu: *mut c_void,
        root_delegate: *mut c_void,
        group_delegate: *mut c_void,
        action_target: *mut c_void,
        images: [*mut c_void; 4],
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        win_ctrl: Arc<dyn WindowController>,
        last_visual_state: TrayVisualState,
        last_visible: bool,
        last_tooltip: String,
        actions: Vec<TrayAction>,
        menu_open: bool,
        menu_gen: u64,
        submenu_gen: u64,
        submenu_states: HashMap<usize, (u64, bool)>,
    }

    impl MacosTrayState {
        fn visual_index(state: TrayVisualState) -> usize {
            match state {
                TrayVisualState::IdleDefault => 0,
                TrayVisualState::SysProxyBlue => 1,
                TrayVisualState::TunGreen => 2,
                TrayVisualState::DualTurboRed => 3,
            }
        }

        fn apply_snapshot_visuals(&mut self, snap: &UiSnapshot) {
            let _pool = AutoreleasePool::new();
            let visible = !snap.app_config.disable_tray;
            if visible != self.last_visible {
                unsafe {
                    let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
                    set_bool(
                        self.status_item,
                        sel(c"setVisible:"),
                        if visible { OBJC_YES } else { OBJC_NO },
                    );
                }
                self.last_visible = visible;
            }
            if !visible {
                return;
            }

            let next_visual = resolve_tray_visual_state(
                snap.app_config.sys_proxy.enable,
                snap.mihomo_config.tun.enable && !snap.tun_pending_auth(),
            );
            if next_visual != self.last_visual_state {
                unsafe {
                    let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
                    let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
                    let btn = msg0(self.status_item, sel(c"button"));
                    if !btn.is_null() {
                        set_ptr(
                            btn,
                            sel(c"setImage:"),
                            self.images[Self::visual_index(next_visual)],
                        );
                    }
                }
                self.last_visual_state = next_visual;
            }

            let tooltip = format_tray_tooltip(snap);
            if tooltip != self.last_tooltip {
                unsafe {
                    let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
                    let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
                    let btn = msg0(self.status_item, sel(c"button"));
                    if !btn.is_null() {
                        set_ptr(btn, sel(c"setToolTip:"), ns_string(&tooltip));
                    }
                }
                self.last_tooltip = tooltip;
            }
        }

        fn push_action(&mut self, action: TrayAction) -> isize {
            self.actions.push(action);
            self.actions.len() as isize
        }

        unsafe fn make_item(
            &mut self,
            label: &str,
            enabled: bool,
            checked: Option<bool>,
            action: Option<TrayAction>,
        ) -> *mut c_void {
            let item_cls = cls(c"NSMenuItem");
            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            type InitItemFn = unsafe extern "C" fn(
                *mut c_void,
                *const c_void,
                *mut c_void,
                *const c_void,
                *mut c_void,
            ) -> *mut c_void;
            let init_item: InitItemFn = std::mem::transmute(objc_msgSend as *const ());
            let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
            let set_isize: MsgSend1Isize = std::mem::transmute(objc_msgSend as *const ());
            let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());

            let fire_sel = sel(c"fireMenuAction:");
            let item = init_item(
                alloc(item_cls, sel(c"alloc")),
                sel(c"initWithTitle:action:keyEquivalent:"),
                ns_string(label),
                if enabled && action.is_some() {
                    fire_sel
                } else {
                    ptr::null()
                },
                ns_string(""),
            );
            if item.is_null() {
                return ptr::null_mut();
            }
            set_bool(
                item,
                sel(c"setEnabled:"),
                if enabled { OBJC_YES } else { OBJC_NO },
            );
            if let Some(state) = checked {
                set_isize(item, sel(c"setState:"), if state { 1 } else { 0 });
            }
            if let Some(act) = action {
                let tag = self.push_action(act);
                set_ptr(item, sel(c"setTarget:"), self.action_target);
                set_isize(item, sel(c"setTag:"), tag);
            }
            autorelease_obj(item)
        }

        unsafe fn make_separator() -> *mut c_void {
            let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            msg0(cls(c"NSMenuItem"), sel(c"separatorItem"))
        }

        unsafe fn safe_add_item(menu: *mut c_void, item: *mut c_void) {
            if menu.is_null() || item.is_null() {
                return;
            }
            let add_item: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
            add_item(menu, sel(c"addItem:"), item);
        }

        unsafe fn append_plan_entries(
            &mut self,
            menu: *mut c_void,
            entries: &[MenuEntry],
            plan_actions: &[TrayAction],
        ) {
            let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
            let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let init_menu: MsgSend1PtrRetPtr = std::mem::transmute(objc_msgSend as *const ());

            for entry in entries {
                match entry {
                    MenuEntry::Separator => {
                        Self::safe_add_item(menu, Self::make_separator());
                    }
                    MenuEntry::Item {
                        command_id,
                        label,
                        enabled,
                        check_state,
                    } => {
                        let act = command_id.and_then(|id| {
                            plan_actions.get((id as usize).saturating_sub(1)).cloned()
                        });
                        let item = self.make_item(label, *enabled, *check_state, act);
                        Self::safe_add_item(menu, item);
                    }
                    MenuEntry::Submenu {
                        label,
                        enabled,
                        children,
                    } => {
                        let sub_menu = init_menu(
                            alloc(cls(c"NSMenu"), sel(c"alloc")),
                            sel(c"initWithTitle:"),
                            ns_string(label),
                        );
                        if sub_menu.is_null() {
                            continue;
                        }
                        set_bool(sub_menu, sel(c"setAutoenablesItems:"), OBJC_NO);
                        self.append_plan_entries(sub_menu, children, plan_actions);
                        let item = self.make_item(label, *enabled, None, None);
                        if !item.is_null() {
                            set_ptr(item, sel(c"setSubmenu:"), sub_menu);
                            Self::safe_add_item(menu, item);
                        }
                        release_obj(sub_menu);
                    }
                }
            }
        }

        unsafe fn make_lazy_group_submenu_item(
            &mut self,
            label: &str,
            group_name: &str,
        ) -> *mut c_void {
            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let init_menu: MsgSend1PtrRetPtr = std::mem::transmute(objc_msgSend as *const ());
            let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
            let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());

            let sub_menu = init_menu(
                alloc(cls(c"NSMenu"), sel(c"alloc")),
                sel(c"initWithTitle:"),
                ns_string(label),
            );
            if sub_menu.is_null() {
                return ptr::null_mut();
            }
            set_bool(sub_menu, sel(c"setAutoenablesItems:"), OBJC_NO);
            set_ptr(sub_menu, sel(c"setDelegate:"), self.group_delegate);
            // Store group name on the menu itself so reordering while hovered never selects a wrong index.
            set_ptr(sub_menu, sel(c"setTitle:"), ns_string(group_name));

            let item = self.make_item(label, true, None, None);
            if !item.is_null() {
                set_ptr(item, sel(c"setSubmenu:"), sub_menu);
            }
            release_obj(sub_menu);
            item
        }

        unsafe fn populate_root_menu(&mut self, menu: *mut c_void) {
            if menu.is_null() {
                return;
            }
            let _pool = AutoreleasePool::new();
            let msg0_void: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
            let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
            let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let init_menu: MsgSend1PtrRetPtr = std::mem::transmute(objc_msgSend as *const ());

            self.menu_gen = self.menu_gen.wrapping_add(1);
            self.menu_open = true;
            self.submenu_states.clear();
            self.actions.clear();
            msg0_void(menu, sel(c"removeAllItems"));

            let win_visible = self.win_ctrl.is_visible();
            let (style, zh, show_current, skeleton_data, visible_group_headers, flat_data) = {
                let snap = self.snapshot.read();
                let style = TrayProxyGroupStyle::parse(&snap.app_config.tray_proxy_group_style);
                if style == TrayProxyGroupStyle::Flat {
                    (
                        style,
                        false,
                        false,
                        None,
                        Vec::new(),
                        Some(TrayMenuData::from_snapshot(&snap, win_visible)),
                    )
                } else {
                    let mode = snap.mihomo_config.mode;
                    let zh = I18n::new(snap.app_config.language).is_zh();
                    let show_current = snap.app_config.show_current_proxy_in_tray;
                    let mut skel =
                        TrayMenuData::from_snapshot_with_groups(&snap, win_visible, false);
                    skel.proxy_in_tray = false;
                    let headers: Vec<(String, String)> =
                        if snap.app_config.proxy_in_tray && mode != OutboundMode::Direct {
                            snap.groups
                                .iter()
                                .filter(|g| is_group_visible_for_mode(g, mode))
                                .map(|g| {
                                    (
                                        format_group_title_parts(&g.name, &g.now, show_current),
                                        g.name.clone(),
                                    )
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                    (style, zh, show_current, Some(skel), headers, None)
                }
            };
            let _ = show_current;

            if style == TrayProxyGroupStyle::Flat {
                if let Some(data) = flat_data {
                    let (entries, plan_actions) = build_native_menu_plan(&data);
                    self.append_plan_entries(menu, &entries, &plan_actions);
                }
                return;
            }

            // Build root skeleton with zero proxy node items; group submenus populate lazily on open.
            let Some(skeleton_data) = skeleton_data else {
                return;
            };
            let (entries, plan_actions) = build_native_menu_plan(&skeleton_data);
            let profiles_title = if zh { "订阅配置" } else { "Profiles" };

            let mut groups_inserted = false;
            for entry in &entries {
                if !groups_inserted
                    && !visible_group_headers.is_empty()
                    && matches!(entry, MenuEntry::Submenu { label, .. } if label == profiles_title)
                {
                    groups_inserted = true;
                    if style == TrayProxyGroupStyle::Submenu {
                        let wrapper_label = if zh { "代理分组" } else { "Proxy Groups" };
                        let wrapper_menu = init_menu(
                            alloc(cls(c"NSMenu"), sel(c"alloc")),
                            sel(c"initWithTitle:"),
                            ns_string(wrapper_label),
                        );
                        if !wrapper_menu.is_null() {
                            set_bool(wrapper_menu, sel(c"setAutoenablesItems:"), OBJC_NO);
                            for (title, name) in &visible_group_headers {
                                let sub_item = self.make_lazy_group_submenu_item(title, name);
                                Self::safe_add_item(wrapper_menu, sub_item);
                            }
                            let wrapper_item = self.make_item(wrapper_label, true, None, None);
                            if !wrapper_item.is_null() {
                                set_ptr(wrapper_item, sel(c"setSubmenu:"), wrapper_menu);
                                Self::safe_add_item(menu, wrapper_item);
                            }
                            release_obj(wrapper_menu);
                        }
                    } else {
                        for (title, name) in &visible_group_headers {
                            let sub_item = self.make_lazy_group_submenu_item(title, name);
                            Self::safe_add_item(menu, sub_item);
                        }
                    }
                    Self::safe_add_item(menu, Self::make_separator());
                }

                self.append_plan_entries(menu, std::slice::from_ref(entry), &plan_actions);
            }
        }

        unsafe fn populate_group_submenu(&mut self, submenu: *mut c_void) {
            if submenu.is_null() {
                return;
            }
            let _pool = AutoreleasePool::new();
            let msg0_void: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
            let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            type MsgSend0CStr = unsafe extern "C" fn(*mut c_void, *const c_void) -> *const c_char;
            let as_cstr: MsgSend0CStr = std::mem::transmute(objc_msgSend as *const ());

            self.submenu_gen = self.submenu_gen.wrapping_add(1);
            self.submenu_states
                .insert(submenu as usize, (self.submenu_gen, true));

            msg0_void(submenu, sel(c"removeAllItems"));

            let title_ns = msg0(submenu, sel(c"title"));
            if title_ns.is_null() {
                return;
            }
            let cstr = as_cstr(title_ns, sel(c"UTF8String"));
            if cstr.is_null() {
                return;
            }
            let group_name = CStr::from_ptr(cstr).to_string_lossy().into_owned();

            let (zh, group_opt) = {
                let snap = self.snapshot.read();
                let zh = I18n::new(snap.app_config.language).is_zh();
                let hide_unavail = snap.app_config.hide_unavailable_proxies;
                let g = snap
                    .groups
                    .iter()
                    .find(|g| g.name == group_name)
                    .map(|g| TrayGroupData {
                        name: g.name.clone(),
                        group_type: g.group_type.clone(),
                        now: g.now.clone(),
                        testing: g.testing,
                        nodes: g
                            .all
                            .iter()
                            .filter(|n| !hide_unavail || n.alive || n.name == g.now)
                            .map(|n| TrayNodeData {
                                name: n.name.clone(),
                                alive: n.alive,
                                delay_ms: n.delay_ms,
                            })
                            .collect(),
                    });
                (zh, g)
            };

            let Some(group) = group_opt else {
                let empty_lbl = if zh {
                    "分组已更新"
                } else {
                    "Group Updated"
                };
                let item = self.make_item(empty_lbl, false, None, None);
                Self::safe_add_item(submenu, item);
                return;
            };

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
            let bench_action = (!group.testing).then(|| TrayAction::TestGroupDelay {
                group: group.name.clone(),
            });
            let bench_item = self.make_item(bench_label, !group.testing, None, bench_action);
            Self::safe_add_item(submenu, bench_item);
            Self::safe_add_item(submenu, Self::make_separator());

            let selectable = is_manual_selectable_group(&group.group_type);
            for node in &group.nodes {
                let is_now = node.name == group.now;
                let act = selectable.then(|| TrayAction::SelectProxy {
                    group: group.name.clone(),
                    proxy: node.name.clone(),
                });
                let label = format_node_label(node, zh);
                let item = self.make_item(&label, selectable, Some(is_now), act);
                Self::safe_add_item(submenu, item);
            }
        }
    }

    impl Drop for MacosTrayState {
        fn drop(&mut self) {
            let _pool = AutoreleasePool::new();
            unsafe {
                let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
                let msg0_void: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
                let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());

                if !self.root_menu.is_null() {
                    set_ptr(self.root_menu, sel(c"setDelegate:"), ptr::null_mut());
                    msg0_void(self.root_menu, sel(c"removeAllItems"));
                }
                self.submenu_states.clear();
                if !self.status_item.is_null() {
                    set_ptr(self.status_item, sel(c"setMenu:"), ptr::null_mut());
                    let bar = msg0(cls(c"NSStatusBar"), sel(c"systemStatusBar"));
                    if !bar.is_null() {
                        set_ptr(bar, sel(c"removeStatusItem:"), self.status_item);
                    }
                    release_obj(self.status_item);
                }
                release_obj(self.root_menu);
                release_obj(self.root_delegate);
                release_obj(self.group_delegate);
                release_obj(self.action_target);
                for img in &mut self.images {
                    release_obj(*img);
                    *img = ptr::null_mut();
                }
            }
        }
    }

    thread_local! {
        static ACTIVE_MACOS_TRAY: RefCell<Option<MacosTrayState>> = const { RefCell::new(None) };
    }

    extern "C" fn root_menu_needs_update(
        _self: *mut c_void,
        _cmd: *const c_void,
        menu: *mut c_void,
    ) {
        if menu.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            ACTIVE_MACOS_TRAY.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        if std::ptr::eq(state.root_menu, menu) {
                            unsafe { state.populate_root_menu(menu) };
                        }
                    }
                }
            });
        }));
    }

    extern "C" fn root_menu_did_close(_self: *mut c_void, _cmd: *const c_void, menu: *mut c_void) {
        if menu.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let menu_addr = menu as usize;
            let close_gen = ACTIVE_MACOS_TRAY.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        if state.root_menu as usize == menu_addr {
                            state.menu_open = false;
                            return Some(state.menu_gen);
                        }
                    }
                }
                None
            });
            if let Some(expected_gen) = close_gen {
                // Defer clearing `actions` and items to the next main-loop turn so AppKit always
                // finishes dispatching `fireMenuAction:` for the clicked item before cleanup runs.
                dispatch_main_async(move || {
                    ACTIVE_MACOS_TRAY.with(|slot| {
                        if let Ok(mut guard) = slot.try_borrow_mut() {
                            if let Some(state) = guard.as_mut() {
                                if !state.menu_open
                                    && state.menu_gen == expected_gen
                                    && state.root_menu as usize == menu_addr
                                {
                                    unsafe {
                                        let msg0_void: MsgSend0Void =
                                            std::mem::transmute(objc_msgSend as *const ());
                                        msg0_void(state.root_menu, sel(c"removeAllItems"));
                                    }
                                    state.submenu_states.clear();
                                    state.actions.clear();
                                    state.actions.shrink_to_fit();
                                }
                            }
                        }
                    });
                });
            }
        }));
    }

    extern "C" fn group_menu_needs_update(
        _self: *mut c_void,
        _cmd: *const c_void,
        submenu: *mut c_void,
    ) {
        if submenu.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            ACTIVE_MACOS_TRAY.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        unsafe { state.populate_group_submenu(submenu) };
                    }
                }
            });
        }));
    }

    extern "C" fn group_menu_did_close(
        _self: *mut c_void,
        _cmd: *const c_void,
        submenu: *mut c_void,
    ) {
        if submenu.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let sub_addr = submenu as usize;
            let close_token = ACTIVE_MACOS_TRAY.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        let root_gen = state.menu_gen;
                        if let Some(entry) = state.submenu_states.get_mut(&sub_addr) {
                            entry.1 = false;
                            return Some((root_gen, entry.0));
                        }
                    }
                }
                None
            });
            let Some((root_gen, expected_sub_gen)) = close_token else {
                return;
            };
            unsafe {
                retain_obj(submenu);
            }
            struct ReleaseOnDrop(*mut c_void);
            impl Drop for ReleaseOnDrop {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe { release_obj(self.0) };
                    }
                }
            }
            dispatch_main_async(move || {
                let _pool = AutoreleasePool::new();
                let ptr = sub_addr as *mut c_void;
                let _guard = ReleaseOnDrop(ptr);
                let should_clear = ACTIVE_MACOS_TRAY.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut() {
                        if let Some(state) = guard.as_mut() {
                            if state.menu_open
                                && state.menu_gen == root_gen
                                && state.submenu_states.get(&sub_addr)
                                    == Some(&(expected_sub_gen, false))
                            {
                                state.submenu_states.remove(&sub_addr);
                                return true;
                            }
                        }
                    }
                    false
                });
                if should_clear {
                    unsafe {
                        let msg0_void: MsgSend0Void =
                            std::mem::transmute(objc_msgSend as *const ());
                        msg0_void(ptr, sel(c"removeAllItems"));
                    }
                }
            });
        }));
    }

    extern "C" fn fire_menu_action(_self: *mut c_void, _cmd: *const c_void, sender: *mut c_void) {
        if sender.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let tag: isize = unsafe {
                let f: MsgSend0Isize = std::mem::transmute(objc_msgSend as *const ());
                f(sender, sel(c"tag"))
            };
            if tag <= 0 {
                return;
            }
            let payload = ACTIVE_MACOS_TRAY.with(|slot| {
                let guard = slot.try_borrow().ok()?;
                let state = guard.as_ref()?;
                let action = state.actions.get((tag as usize) - 1)?.clone();
                Some((
                    action,
                    Arc::clone(&state.snapshot),
                    state.cmd_tx.clone(),
                    Arc::clone(&state.win_ctrl),
                ))
            });
            if let Some((action, snap, cmd_tx, win_ctrl)) = payload {
                dispatch_tray_action(action, &snap, &cmd_tx, &win_ctrl);
                sync_active_from_snapshot();
            }
        }));
    }

    unsafe fn ensure_delegate_class(
        name: &CStr,
        needs_update: extern "C" fn(*mut c_void, *const c_void, *mut c_void),
        did_close: extern "C" fn(*mut c_void, *const c_void, *mut c_void),
    ) -> *mut c_void {
        let existing = objc_lookUpClass(name.as_ptr());
        if !existing.is_null() {
            return existing;
        }
        let new_cls = objc_allocateClassPair(cls(c"NSObject"), name.as_ptr(), 0);
        if new_cls.is_null() {
            return cls(c"NSObject");
        }
        let proto = objc_getProtocol(c"NSMenuDelegate".as_ptr());
        if !proto.is_null() {
            class_addProtocol(new_cls, proto);
        }
        class_addMethod(
            new_cls,
            sel(c"menuNeedsUpdate:"),
            needs_update as *const () as *mut c_void,
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            new_cls,
            sel(c"menuDidClose:"),
            did_close as *const () as *mut c_void,
            c"v@:@".as_ptr(),
        );
        objc_registerClassPair(new_cls);
        new_cls
    }

    unsafe fn ensure_action_target_class() -> *mut c_void {
        const NAME: &CStr = c"CPMacaronTrayActionTarget";
        let existing = objc_lookUpClass(NAME.as_ptr());
        if !existing.is_null() {
            return existing;
        }
        let new_cls = objc_allocateClassPair(cls(c"NSObject"), NAME.as_ptr(), 0);
        if new_cls.is_null() {
            return cls(c"NSObject");
        }
        class_addMethod(
            new_cls,
            sel(c"fireMenuAction:"),
            fire_menu_action as *const () as *mut c_void,
            c"v@:@".as_ptr(),
        );
        objc_registerClassPair(new_cls);
        new_cls
    }

    fn load_ns_images() -> anyhow::Result<[*mut c_void; 4]> {
        let states = [
            (TrayVisualState::IdleDefault, true),
            (TrayVisualState::SysProxyBlue, false),
            (TrayVisualState::TunGreen, false),
            (TrayVisualState::DualTurboRed, false),
        ];
        let mut out = [ptr::null_mut(); 4];
        for (idx, (state, is_template)) in states.into_iter().enumerate() {
            let (rgba, w, h) = decode_tray_state_rgba_with_template(state, Some(36), true)
                .with_context(|| format!("failed to decode embedded tray PNG for {state:?}"))?;
            let img = unsafe {
                let raw = rgba_to_ns_image(&rgba, w, h, 18.0, 18.0, is_template);
                retain_obj(raw)
            };
            if img.is_null() {
                for prev in &mut out[..idx] {
                    unsafe { release_obj(*prev) };
                    *prev = ptr::null_mut();
                }
                anyhow::bail!("failed to build NSImage for tray state {state:?}");
            }
            out[idx] = img;
        }
        Ok(out)
    }

    pub(super) fn install(
        snapshot: Arc<RwLock<UiSnapshot>>,
        cmd_tx: UnboundedSender<CoreCommand>,
        win_ctrl: Arc<dyn WindowController>,
    ) -> anyhow::Result<()> {
        let _pool = AutoreleasePool::new();
        let images = load_ns_images()?;
        let (initial_visual, initial_visible, initial_tooltip) = {
            let initial_snap = snapshot.read();
            (
                resolve_tray_visual_state(
                    initial_snap.app_config.sys_proxy.enable,
                    initial_snap.mihomo_config.tun.enable && !initial_snap.tun_pending_auth(),
                ),
                !initial_snap.app_config.disable_tray,
                format_tray_tooltip(&initial_snap),
            )
        };

        unsafe {
            let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let init_obj: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
            let init_menu: MsgSend1PtrRetPtr = std::mem::transmute(objc_msgSend as *const ());
            let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
            let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
            let status_item_fn: MsgSend1F64RetPtr = std::mem::transmute(objc_msgSend as *const ());

            let bar = msg0(cls(c"NSStatusBar"), sel(c"systemStatusBar"));
            let status_item = retain_obj(status_item_fn(
                bar,
                sel(c"statusItemWithLength:"),
                -1.0, // NSVariableStatusItemLength
            ));
            if status_item.is_null() {
                for img in images {
                    release_obj(img);
                }
                anyhow::bail!("NSStatusBar statusItemWithLength returned nil");
            }

            let root_del_cls = ensure_delegate_class(
                c"CPMacaronTrayRootDelegate",
                root_menu_needs_update,
                root_menu_did_close,
            );
            let group_del_cls = ensure_delegate_class(
                c"CPMacaronTrayGroupDelegate",
                group_menu_needs_update,
                group_menu_did_close,
            );
            let target_cls = ensure_action_target_class();

            let root_delegate = init_obj(alloc(root_del_cls, sel(c"alloc")), sel(c"init"));
            let group_delegate = init_obj(alloc(group_del_cls, sel(c"alloc")), sel(c"init"));
            let action_target = init_obj(alloc(target_cls, sel(c"alloc")), sel(c"init"));
            if root_delegate.is_null() || group_delegate.is_null() || action_target.is_null() {
                release_obj(root_delegate);
                release_obj(group_delegate);
                release_obj(action_target);
                let bar = msg0(cls(c"NSStatusBar"), sel(c"systemStatusBar"));
                if !bar.is_null() {
                    set_ptr(bar, sel(c"removeStatusItem:"), status_item);
                }
                release_obj(status_item);
                for img in images {
                    release_obj(img);
                }
                anyhow::bail!("failed to initialize macOS tray delegate or action target");
            }

            let root_menu = init_menu(
                alloc(cls(c"NSMenu"), sel(c"alloc")),
                sel(c"initWithTitle:"),
                ns_string("Clash Macaron"),
            );
            if root_menu.is_null() {
                release_obj(root_delegate);
                release_obj(group_delegate);
                release_obj(action_target);
                let bar = msg0(cls(c"NSStatusBar"), sel(c"systemStatusBar"));
                if !bar.is_null() {
                    set_ptr(bar, sel(c"removeStatusItem:"), status_item);
                }
                release_obj(status_item);
                for img in images {
                    release_obj(img);
                }
                anyhow::bail!("NSMenu initWithTitle returned nil");
            }
            set_bool(root_menu, sel(c"setAutoenablesItems:"), OBJC_NO);
            set_ptr(root_menu, sel(c"setDelegate:"), root_delegate);

            let btn = msg0(status_item, sel(c"button"));
            if !btn.is_null() {
                set_ptr(
                    btn,
                    sel(c"setImage:"),
                    images[MacosTrayState::visual_index(initial_visual)],
                );
                set_ptr(btn, sel(c"setToolTip:"), ns_string(&initial_tooltip));
            }
            set_ptr(status_item, sel(c"setMenu:"), root_menu);
            if !initial_visible {
                set_bool(status_item, sel(c"setVisible:"), OBJC_NO);
            }

            let state = MacosTrayState {
                status_item,
                root_menu,
                root_delegate,
                group_delegate,
                action_target,
                images,
                snapshot,
                cmd_tx,
                win_ctrl,
                last_visual_state: initial_visual,
                last_visible: initial_visible,
                last_tooltip: initial_tooltip,
                actions: Vec::new(),
                menu_open: false,
                menu_gen: 0,
                submenu_gen: 0,
                submenu_states: HashMap::new(),
            };

            ACTIVE_MACOS_TRAY.with(|slot| {
                *slot.borrow_mut() = Some(state);
            });
        }
        Ok(())
    }

    pub(super) fn sync_snapshot(snap: &UiSnapshot) {
        if !is_main_thread() {
            sync_active_from_snapshot();
            return;
        }
        ACTIVE_MACOS_TRAY.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                if let Some(state) = guard.as_mut() {
                    state.apply_snapshot_visuals(snap);
                }
            }
        });
    }

    pub(super) fn sync_active_from_snapshot() {
        if MACOS_TRAY_SYNC_QUEUED.swap(true, Ordering::SeqCst) {
            return;
        }
        run_on_main_thread(|| {
            MACOS_TRAY_SYNC_QUEUED.store(false, Ordering::SeqCst);
            let busy = ACTIVE_MACOS_TRAY.with(|slot| {
                let Ok(mut guard) = slot.try_borrow_mut() else {
                    return true;
                };
                if let Some(state) = guard.as_mut() {
                    let snap_arc = Arc::clone(&state.snapshot);
                    let snap = snap_arc.read();
                    state.apply_snapshot_visuals(&snap);
                }
                false
            });
            if busy && !MACOS_TRAY_SYNC_QUEUED.swap(true, Ordering::SeqCst) {
                dispatch_main_async(|| {
                    MACOS_TRAY_SYNC_QUEUED.store(false, Ordering::SeqCst);
                    ACTIVE_MACOS_TRAY.with(|slot| {
                        if let Ok(mut guard) = slot.try_borrow_mut() {
                            if let Some(state) = guard.as_mut() {
                                let snap_arc = Arc::clone(&state.snapshot);
                                let snap = snap_arc.read();
                                state.apply_snapshot_visuals(&snap);
                            }
                        }
                    });
                });
            }
        });
    }

    pub(super) fn teardown() {
        run_on_main_thread(|| {
            let took =
                ACTIVE_MACOS_TRAY.with(|slot| slot.try_borrow_mut().ok().map(|mut g| g.take()));
            if took.is_none() {
                dispatch_main_async(|| {
                    ACTIVE_MACOS_TRAY.with(|slot| {
                        if let Ok(mut guard) = slot.try_borrow_mut() {
                            let _ = guard.take();
                        }
                    });
                });
            }
        });
    }
}

#[cfg(windows)]
mod win32_tray_runner {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyMenu, DestroyWindow, DispatchMessageW, EndMenu, GetCursorPos, GetMessageW,
        KillTimer, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW,
        RegisterWindowMessageW, SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage,
        GWLP_USERDATA, HMENU, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR,
        MF_STRING, MSG, MSGFLT_ALLOW, PM_REMOVE, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL, WM_QUIT, WM_TIMER, WNDCLASSEXW,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };

    pub(super) const WM_APP_TRAY_SYNC: u32 = WM_APP + 0x41;
    pub(super) const WM_APP_TRAY_QUIT: u32 = WM_APP + 0x42;
    const WM_APP_TRAY_RETRY: u32 = WM_APP + 0x43;
    const WM_APP_TASKBAR_CREATED: u32 = WM_APP + 0x44;
    const TRAY_RETRY_TIMER_ID: usize = 1;
    const MAX_DEFERRED_TRAY_RETRIES: u32 = 15;

    static BRIDGE_CLASS_ATOM: OnceLock<u16> = OnceLock::new();
    static TASKBAR_CREATED_MSG: OnceLock<u32> = OnceLock::new();

    fn retry_backoff_ms(attempt: u32) -> u32 {
        match attempt {
            0..=1 => 1_000,
            2..=3 => 2_000,
            4..=5 => 4_000,
            _ => 5_000,
        }
    }

    fn taskbar_created_msg() -> u32 {
        *TASKBAR_CREATED_MSG.get_or_init(|| {
            let name: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
            // SAFETY: Valid NUL-terminated UTF-16 message name broadcast by Explorer when the
            // taskbar notification area finishes starting or restarts.
            unsafe { RegisterWindowMessageW(name.as_ptr()) }
        })
    }

    /// Windows tray core state: owns `TrayIcon` without any persistent `muda::Menu` or Win32 `HMENU`.
    /// Native popup menus are built on-demand on right-click and immediately destroyed on dismiss.
    struct Win32TrayCoreState {
        tray_icon: TrayIcon,
        icons: PreloadedTrayIcons,
        cached_menu_data: TrayMenuData,
        last_visual_state: TrayVisualState,
        last_visible: bool,
        last_tooltip: String,
    }

    impl Win32TrayCoreState {
        fn new(
            icons: PreloadedTrayIcons,
            initial_snap: &UiSnapshot,
            win_visible: bool,
        ) -> anyhow::Result<(Self, tray_icon::TrayIconId)> {
            let visual_state = resolve_tray_visual_state(
                initial_snap.app_config.sys_proxy.enable,
                initial_snap.mihomo_config.tun.enable && !initial_snap.tun_pending_auth(),
            );
            let initial_tooltip = format_tray_tooltip(initial_snap);
            let initial_visible = !initial_snap.app_config.disable_tray;
            let cached_menu_data = TrayMenuData::from_snapshot(initial_snap, win_visible);

            // Build `TrayIcon` WITHOUT `.with_menu(...)` so `muda` never creates global 32-bit IDs
            // or holds resident Win32 `HMENU` objects while idle.
            let tray_icon = TrayIconBuilder::new()
                .with_menu_on_left_click(false)
                .with_tooltip(&initial_tooltip)
                .with_icon(icons.get(visual_state))
                .build()
                .context("failed to create native Win32 tray icon")?;

            if !initial_visible {
                let _ = tray_icon.set_visible(false);
            }

            let tray_id = tray_icon.id().clone();
            Ok((
                Self {
                    tray_icon,
                    icons,
                    cached_menu_data,
                    last_visual_state: visual_state,
                    last_visible: initial_visible,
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
                snap.mihomo_config.tun.enable && !snap.tun_pending_auth(),
            );
            if next_visual != self.last_visual_state {
                let _ = self.tray_icon.set_icon(Some(self.icons.get(next_visual)));
                self.last_visual_state = next_visual;
            }

            let tooltip = format_tray_tooltip(snap);
            if tooltip != self.last_tooltip {
                let _ = self.tray_icon.set_tooltip(Some(&tooltip));
                self.last_tooltip = tooltip;
            }
        }
    }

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
        if msg == WM_TIMER && wparam == TRAY_RETRY_TIMER_ID {
            let _ = PostMessageW(hwnd, WM_APP_TRAY_RETRY, 0, 0);
            return 0;
        }
        let tb_msg = taskbar_created_msg();
        if tb_msg != 0 && msg == tb_msg {
            let _ = PostMessageW(hwnd, WM_APP_TASKBAR_CREATED, 0, 0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn ensure_bridge_class() -> u16 {
        *BRIDGE_CLASS_ATOM.get_or_init(|| {
            let class_name: Vec<u16> = "ClashPartyTraySyncBridge\0".encode_utf16().collect();
            // SAFETY: Registers a lightweight hidden helper Win32 window class once per process.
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

    unsafe fn append_native_menu_entries(hmenu: HMENU, entries: &[MenuEntry]) -> bool {
        for entry in entries {
            match entry {
                MenuEntry::Separator => {
                    if AppendMenuW(hmenu, MF_SEPARATOR, 0, null()) == 0 {
                        return false;
                    }
                }
                MenuEntry::Item {
                    command_id,
                    label,
                    enabled,
                    check_state,
                } => {
                    let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                    let mut flags = MF_STRING;
                    if !enabled || command_id.is_none() {
                        flags |= MF_GRAYED | MF_DISABLED;
                    }
                    if matches!(check_state, Some(true)) {
                        flags |= MF_CHECKED;
                    }
                    let id = command_id.map(usize::from).unwrap_or(0);
                    if AppendMenuW(hmenu, flags, id, wide.as_ptr()) == 0 {
                        return false;
                    }
                }
                MenuEntry::Submenu {
                    label,
                    enabled,
                    children,
                } => {
                    let sub_hmenu = CreatePopupMenu();
                    if sub_hmenu.is_null() {
                        return false;
                    }
                    if !append_native_menu_entries(sub_hmenu, children) {
                        let _ = DestroyMenu(sub_hmenu);
                        return false;
                    }
                    let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                    let mut flags = MF_POPUP | MF_STRING;
                    if !enabled {
                        flags |= MF_GRAYED | MF_DISABLED;
                    }
                    if AppendMenuW(hmenu, flags, sub_hmenu as usize, wide.as_ptr()) == 0 {
                        let _ = DestroyMenu(sub_hmenu);
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Constructs a fresh Win32 popup `HMENU`, displays it at the cursor using `TPM_RETURNCMD`,
    /// posts `WM_NULL` per Microsoft KB Q135788, and immediately destroys the entire menu tree.
    unsafe fn show_native_win32_popup_menu(menu_hwnd: HWND, entries: &[MenuEntry]) -> Option<u16> {
        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            return None;
        }

        if !append_native_menu_entries(hmenu, entries) {
            let _ = DestroyMenu(hmenu);
            return None;
        }

        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(menu_hwnd);
        let chosen = TrackPopupMenu(
            hmenu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            menu_hwnd,
            null(),
        ) as u32;
        let _ = PostMessageW(menu_hwnd, WM_NULL, 0, 0);
        let _ = DestroyMenu(hmenu);

        if chosen > 0 {
            u16::try_from(chosen).ok()
        } else {
            None
        }
    }

    pub(super) fn post_bridge_message(wake_hwnd_raw: isize, msg: u32) {
        if wake_hwnd_raw != 0 {
            // SAFETY: `PostMessageW` is thread-safe and non-blocking on our tray helper `HWND`.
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
        tray_available: Arc<AtomicBool>,
        sync_queued: Arc<AtomicBool>,
        pending_snap: Arc<RwLock<Option<UiSnapshot>>>,
    ) -> anyhow::Result<(isize, std::thread::JoinHandle<()>)> {
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<anyhow::Result<isize>>(1);
        let alive_thread = Arc::clone(&alive);
        let tray_avail_thread = Arc::clone(&tray_available);
        let sync_thread = Arc::clone(&sync_queued);
        let pending_thread = Arc::clone(&pending_snap);

        let join_handle = std::thread::Builder::new()
            .name("cp-win32-tray".to_string())
            .spawn(move || {
                // Pre-decode embedded icons once before entering retry loops so deterministic
                // asset errors fail fast and deferred retries never re-decode PNGs.
                let preloaded_icons = match PreloadedTrayIcons::load_all() {
                    Ok(icons) => icons,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                let tb_msg = taskbar_created_msg();
                let _ = ensure_bridge_class();
                let class_name: Vec<u16> = "ClashPartyTraySyncBridge\0".encode_utf16().collect();

                // SAFETY: Creates an invisible top-level `WS_EX_TOOLWINDOW` popup owner HWND
                // (never shown, zero taskbar/Alt+Tab presence) so both cross-thread `PostMessageW`
                // wakeups AND `SetForegroundWindow` + `TrackPopupMenu` outside-click dismissal work
                // reliably on Windows 10/11 (unlike `HWND_MESSAGE` which rejects `SetForegroundWindow`).
                let bridge_hwnd = unsafe {
                    let hinst = GetModuleHandleW(null());
                    CreateWindowExW(
                        WS_EX_TOOLWINDOW,
                        class_name.as_ptr(),
                        null(),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        null_mut(),
                        null_mut(),
                        hinst,
                        null(),
                    )
                };

                if bridge_hwnd.is_null() {
                    let _ = init_tx.send(Err(anyhow::anyhow!(
                        "failed to create Win32 tray popup owner window"
                    )));
                    return;
                }

                // Allow Explorer's medium-integrity `TaskbarCreated` broadcast through UIPI when
                // Clash Macaron runs elevated (TUN mode).
                if tb_msg != 0 {
                    unsafe {
                        let _ = ChangeWindowMessageFilterEx(
                            bridge_hwnd,
                            tb_msg,
                            MSGFLT_ALLOW,
                            null_mut(),
                        );
                    }
                }

                // Point `GWLP_USERDATA` to `sync_thread` (`Arc<AtomicBool>` kept alive across the loop)
                // so `WM_APP_TRAY_SYNC` dispatched inside `TrackPopupMenu` modal loops defers cleanly.
                let sync_flag_ptr = Arc::as_ptr(&sync_thread) as isize;
                unsafe {
                    set_bridge_userdata(bridge_hwnd, sync_flag_ptr);
                }

                let initial_snap = snapshot.read().clone();
                // At Windows boot (or right after UAC elevation / Explorer restart),
                // `Shell_NotifyIconW(NIM_ADD)` can transiently fail before `Shell_TrayWnd` is
                // ready. Perform brief fast retries first, and if still unavailable, keep the tray
                // thread alive waiting on `TaskbarCreated` + an exponential-backoff timer (bounded
                // to ~60s before degrading `tray_available` on genuinely taskbar-less shells).
                let mut core_pair: Option<(Win32TrayCoreState, tray_icon::TrayIconId)> = None;
                let mut last_init_err: Option<anyhow::Error> = None;
                if !initial_snap.app_config.disable_tray {
                    for (attempt, backoff_ms) in [0_u64, 120].into_iter().enumerate() {
                        if backoff_ms > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
                            if !alive_thread.load(Ordering::Acquire) {
                                break;
                            }
                        }
                        match Win32TrayCoreState::new(
                            preloaded_icons.clone(),
                            &initial_snap,
                            win_ctrl.is_visible(),
                        ) {
                            Ok(pair) => {
                                if attempt > 0 {
                                    tracing::info!(
                                        attempt = attempt + 1,
                                        "Win32 system tray icon attached on startup retry"
                                    );
                                }
                                core_pair = Some(pair);
                                break;
                            }
                            Err(err) => {
                                last_init_err = Some(err);
                            }
                        }
                    }
                }

                let mut retry_timer_active = false;
                let mut deferred_retries: u32 = 0;
                if core_pair.is_none() && !initial_snap.app_config.disable_tray {
                    tracing::warn!(
                        error = %last_init_err
                            .as_ref()
                            .map(|e| format!("{e:#}"))
                            .unwrap_or_else(|| "unknown".to_string()),
                        "Win32 system tray registration deferred; waiting for Explorer TaskbarCreated / backoff timer"
                    );
                    // SAFETY: `bridge_hwnd` is a live window owned by this thread.
                    unsafe {
                        let _ = SetTimer(
                            bridge_hwnd,
                            TRAY_RETRY_TIMER_ID,
                            retry_backoff_ms(0),
                            None,
                        );
                    }
                    retry_timer_active = true;
                }

                tray_avail_thread.store(true, Ordering::Release);
                let bridge_raw = bridge_hwnd as isize;
                let _ = init_tx.send(Ok(bridge_raw));

                // SAFETY: Standard Win32 message pump driving `TrayIcon` and on-demand Win32 popup
                // menus on the owning thread, completely decoupled from main window hibernation.
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        let mut should_quit = false;
                        let mut need_sync = false;
                        let mut need_retry = false;
                        let mut taskbar_recreated = false;

                        if msg.hwnd == bridge_hwnd && msg.message == WM_APP_TRAY_QUIT {
                            should_quit = true;
                        } else if msg.hwnd == bridge_hwnd && msg.message == WM_APP_TRAY_SYNC {
                            need_sync = true;
                        } else if msg.hwnd == bridge_hwnd && msg.message == WM_APP_TRAY_RETRY {
                            need_retry = true;
                        } else if msg.hwnd == bridge_hwnd && msg.message == WM_APP_TASKBAR_CREATED {
                            taskbar_recreated = true;
                        } else {
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }

                        while !should_quit
                            && PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0
                        {
                            if msg.message == WM_QUIT
                                || (msg.hwnd == bridge_hwnd && msg.message == WM_APP_TRAY_QUIT)
                            {
                                should_quit = true;
                                break;
                            } else if msg.hwnd == bridge_hwnd && msg.message == WM_APP_TRAY_SYNC {
                                need_sync = true;
                            } else if msg.hwnd == bridge_hwnd && msg.message == WM_APP_TRAY_RETRY {
                                need_retry = true;
                            } else if msg.hwnd == bridge_hwnd
                                && msg.message == WM_APP_TASKBAR_CREATED
                            {
                                taskbar_recreated = true;
                            } else {
                                let _ = TranslateMessage(&msg);
                                let _ = DispatchMessageW(&msg);
                            }
                        }

                        if should_quit || !alive_thread.load(Ordering::Acquire) {
                            break;
                        }

                        if core_pair.is_none() {
                            let disabled_now = snapshot.read().app_config.disable_tray;
                            if disabled_now {
                                if retry_timer_active {
                                    let _ = KillTimer(bridge_hwnd, TRAY_RETRY_TIMER_ID);
                                    retry_timer_active = false;
                                }
                            } else if need_retry || taskbar_recreated {
                                if taskbar_recreated {
                                    deferred_retries = 0;
                                }
                                let latest = snapshot.read().clone();
                                match Win32TrayCoreState::new(
                                    preloaded_icons.clone(),
                                    &latest,
                                    win_ctrl.is_visible(),
                                ) {
                                    Ok(pair) => {
                                        core_pair = Some(pair);
                                        if retry_timer_active {
                                            let _ = KillTimer(bridge_hwnd, TRAY_RETRY_TIMER_ID);
                                            retry_timer_active = false;
                                        }
                                        tray_avail_thread.store(true, Ordering::Release);
                                        tracing::info!(
                                            retries = deferred_retries + 1,
                                            taskbar_recreated,
                                            "Win32 system tray icon attached after deferred retry"
                                        );
                                    }
                                    Err(err) => {
                                        deferred_retries = deferred_retries.saturating_add(1);
                                        if deferred_retries >= MAX_DEFERRED_TRAY_RETRIES {
                                            if retry_timer_active {
                                                let _ = KillTimer(bridge_hwnd, TRAY_RETRY_TIMER_ID);
                                                retry_timer_active = false;
                                            }
                                            tray_avail_thread.store(false, Ordering::Release);
                                            tracing::warn!(
                                                retries = deferred_retries,
                                                error = %err,
                                                "Win32 system tray unavailable after bounded retries; waiting for TaskbarCreated"
                                            );
                                        } else {
                                            let next_ms = retry_backoff_ms(deferred_retries);
                                            let _ = SetTimer(
                                                bridge_hwnd,
                                                TRAY_RETRY_TIMER_ID,
                                                next_ms,
                                                None,
                                            );
                                            retry_timer_active = true;
                                            tracing::debug!(
                                                retries = deferred_retries,
                                                next_ms,
                                                error = %err,
                                                "Win32 system tray deferred attach still pending"
                                            );
                                        }
                                    }
                                }
                            } else if need_sync
                                && !retry_timer_active
                                && deferred_retries < MAX_DEFERRED_TRAY_RETRIES
                            {
                                // Tray was re-enabled after previously being disabled while unattached.
                                let _ = SetTimer(
                                    bridge_hwnd,
                                    TRAY_RETRY_TIMER_ID,
                                    retry_backoff_ms(deferred_retries),
                                    None,
                                );
                                retry_timer_active = true;
                                tray_avail_thread.store(true, Ordering::Release);
                            }
                        }

                        let mut open_context_menu = false;
                        if let Some((_, ref tray_id)) = core_pair {
                            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                                match process_tray_icon_event(&event, tray_id, &snapshot, &win_ctrl)
                                {
                                    TrayIconEventOutcome::Ignored => {}
                                    TrayIconEventOutcome::Handled => {
                                        need_sync = true;
                                    }
                                    TrayIconEventOutcome::OpenContextMenu => {
                                        open_context_menu = true;
                                    }
                                }
                            }
                        }

                        if should_quit || !alive_thread.load(Ordering::Acquire) {
                            break;
                        }

                        if open_context_menu {
                            if let Some((ref mut core, _)) = core_pair {
                                let fresh_snap = snapshot.read().clone();
                                core.cached_menu_data = TrayMenuData::from_snapshot(
                                    &fresh_snap,
                                    win_ctrl.is_visible(),
                                );
                                let (entries, actions) =
                                    build_native_menu_plan(&core.cached_menu_data);
                                if let Some(action) =
                                    show_native_win32_popup_menu(bridge_hwnd, &entries).and_then(
                                        |id| actions.get((id as usize).saturating_sub(1)).cloned(),
                                    )
                                {
                                    dispatch_tray_action(action, &snapshot, &cmd_tx, &win_ctrl);
                                    need_sync = true;
                                }
                            }
                            if !alive_thread.load(Ordering::Acquire) {
                                break;
                            }
                        }

                        if need_sync || sync_thread.swap(false, Ordering::AcqRel) {
                            let explicit = pending_thread.write().take();
                            if let Some((ref mut core, _)) = core_pair {
                                if let Some(ref s) = explicit {
                                    core.sync(s);
                                } else {
                                    let latest = snapshot.read().clone();
                                    core.sync(&latest);
                                }
                            }
                        }
                    }

                    if retry_timer_active {
                        let _ = KillTimer(bridge_hwnd, TRAY_RETRY_TIMER_ID);
                    }
                    drop(core_pair);
                    set_bridge_userdata(bridge_hwnd, 0);
                    let _ = DestroyWindow(bridge_hwnd);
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

/// Native OS system tray controller managing dynamic 4-color state icons and context menus.
///
/// On Windows, uses an on-demand native Win32 `HMENU` (`CreatePopupMenu` + `TPM_RETURNCMD` +
/// `DestroyMenu`) to guarantee zero idle menu RAM and permanently eliminate 16-bit ID overflow.
#[cfg(windows)]
pub struct SystemTrayController {
    wake_hwnd: isize,
    sync_queued: Arc<AtomicBool>,
    pending_snap: Arc<RwLock<Option<UiSnapshot>>>,
    alive: Arc<AtomicBool>,
    tray_available: Arc<AtomicBool>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
pub struct SystemTrayController {
    sync_queued: Arc<AtomicBool>,
    pending_snap: Arc<RwLock<Option<UiSnapshot>>>,
    alive: Arc<AtomicBool>,
    tray_available: Arc<AtomicBool>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "macos")]
pub struct SystemTrayController {
    alive: Arc<AtomicBool>,
    tray_available: Arc<AtomicBool>,
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub struct SystemTrayController {
    core: TrayCoreState,
    alive: Arc<AtomicBool>,
    tray_available: Arc<AtomicBool>,
}

impl Drop for SystemTrayController {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        #[cfg(target_os = "macos")]
        {
            macos_tray_runner::teardown();
        }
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
        let tray_available = Arc::new(AtomicBool::new(true));
        let sync_queued = Arc::new(AtomicBool::new(false));
        let pending_snap = Arc::new(RwLock::new(None));
        let (wake_hwnd, join_handle) = win32_tray_runner::spawn_win32_tray_thread(
            snapshot,
            cmd_tx,
            win_ctrl,
            Arc::clone(&alive),
            Arc::clone(&tray_available),
            Arc::clone(&sync_queued),
            Arc::clone(&pending_snap),
        )?;
        Ok(SystemTrayController {
            wake_hwnd,
            sync_queued,
            pending_snap,
            alive,
            tray_available,
            join_handle: Some(join_handle),
        })
    }

    #[cfg(target_os = "linux")]
    {
        let alive = Arc::new(AtomicBool::new(true));
        let tray_available = Arc::new(AtomicBool::new(true));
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
            tray_available,
            join_handle: Some(join_handle),
        })
    }

    #[cfg(target_os = "macos")]
    {
        let alive = Arc::new(AtomicBool::new(true));
        let tray_available = Arc::new(AtomicBool::new(true));
        macos_tray_runner::install(snapshot, cmd_tx, win_ctrl)?;
        Ok(SystemTrayController {
            alive,
            tray_available,
        })
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let actions = Arc::new(RwLock::new(HashMap::new()));
        let menu_dirty = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let tray_available = Arc::new(AtomicBool::new(true));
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

        Ok(SystemTrayController {
            core,
            alive,
            tray_available,
        })
    }
}

impl SystemTrayController {
    /// Returns a live availability handle shared with the tray backend (on Windows, flips to
    /// `false` if deferred boot retries exhaust without an Explorer taskbar, and back to `true`
    /// once `TaskbarCreated` attaches the icon).
    pub fn availability_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.tray_available)
    }

    /// Differentially synchronizes tray icon color, visibility, and throughput tooltip summary
    /// without redundant per-frame OS calls (and on non-Windows, updates `muda` dynamic menus).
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

        #[cfg(target_os = "macos")]
        {
            macos_tray_runner::sync_snapshot(snap);
        }

        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            self.core.sync(snap);
        }
    }

    /// Lightweight wake hook for background telemetry notifications on Windows, Linux, and macOS
    /// (updates icon/tooltip directly without cloning snapshots on the caller thread).
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub fn notify_background_sync(&self) {
        #[cfg(target_os = "macos")]
        {
            macos_tray_runner::sync_active_from_snapshot();
        }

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
    use std::sync::Mutex;

    struct MockWinCtrl {
        visible: AtomicBool,
        show_calls: std::sync::atomic::AtomicUsize,
        hide_calls: std::sync::atomic::AtomicUsize,
        repaint_calls: std::sync::atomic::AtomicUsize,
        close_calls: std::sync::atomic::AtomicUsize,
        clipboard: Mutex<Option<String>>,
    }

    impl MockWinCtrl {
        fn new(initial_visible: bool) -> Self {
            Self {
                visible: AtomicBool::new(initial_visible),
                show_calls: std::sync::atomic::AtomicUsize::new(0),
                hide_calls: std::sync::atomic::AtomicUsize::new(0),
                repaint_calls: std::sync::atomic::AtomicUsize::new(0),
                close_calls: std::sync::atomic::AtomicUsize::new(0),
                clipboard: Mutex::new(None),
            }
        }
    }

    impl WindowController for MockWinCtrl {
        fn show_and_focus(&self) {
            self.visible.store(true, Ordering::Release);
            self.show_calls.fetch_add(1, Ordering::AcqRel);
        }

        fn hide_to_tray(&self, _trim_working_set: bool) {
            self.visible.store(false, Ordering::Release);
            self.hide_calls.fetch_add(1, Ordering::AcqRel);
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

        fn request_repaint(&self) {
            self.repaint_calls.fetch_add(1, Ordering::AcqRel);
        }

        fn request_close(&self) {
            self.close_calls.fetch_add(1, Ordering::AcqRel);
        }

        fn copy_to_clipboard(&self, text: &str) -> bool {
            if let Ok(mut guard) = self.clipboard.lock() {
                *guard = Some(text.to_string());
                true
            } else {
                false
            }
        }
    }

    fn collect_command_ids(entries: &[MenuEntry], out: &mut Vec<(u16, String, Option<bool>)>) {
        for entry in entries {
            match entry {
                MenuEntry::Item {
                    command_id: Some(id),
                    label,
                    check_state,
                    ..
                } => out.push((*id, label.clone(), *check_state)),
                MenuEntry::Submenu { children, .. } => collect_command_ids(children, out),
                _ => {}
            }
        }
    }

    #[test]
    fn tray_menu_plan_maps_show_hide_floating_and_all_actions_with_valid_1based_ids() {
        let mut snap = UiSnapshot {
            display_version: "2.0.5.4".to_string(),
            ..UiSnapshot::default()
        };
        snap.app_config.proxy_in_tray = true;
        snap.app_config.show_current_proxy_in_tray = true;
        snap.app_config.silent_start = true;
        snap.app_config.use_window_frame = true;
        snap.app_config.spin_floating_icon = false;
        snap.app_config.disable_animations = true;
        snap.app_config.auto_check_update = false;
        snap.app_config.github_proxy = "https://gh-proxy.test".to_string();
        snap.app_config.show_floating_window = false;
        snap.app_config.show_desktop_widget = false;
        snap.app_config.desktop_widget_size = cp_types::DesktopWidgetSize::Large;
        snap.app_config.desktop_widget_pin_desktop = false;
        snap.app_config.desktop_widget_locked = true;
        snap.mihomo_config.mixed_port = 7897;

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
            tested_count: 0,
            total_test_count: 0,
        });

        let data_hidden = TrayMenuData::from_snapshot(&snap, false);
        let data_visible = TrayMenuData::from_snapshot(&snap, true);
        assert_ne!(
            data_hidden, data_visible,
            "window visibility change must invalidate tray menu data"
        );

        let (entries, actions) = build_native_menu_plan(&data_visible);
        // Version header must be first and non-actionable
        assert!(matches!(
            &entries[0],
            MenuEntry::Item {
                command_id: None,
                label,
                enabled: false,
                ..
            } if label == "Clash Macaron v2.0.5.4"
        ));
        assert!(format_tray_tooltip(&snap).starts_with("Clash Macaron v2.0.5.4 "));

        let mut cmd_entries = Vec::new();
        collect_command_ids(&entries, &mut cmd_entries);
        assert_eq!(cmd_entries.len(), actions.len());
        assert!(actions.len() <= MAX_NATIVE_MENU_COMMANDS);

        for (idx, (id, _, _)) in cmd_entries.iter().enumerate() {
            assert_eq!(
                *id as usize,
                idx + 1,
                "command IDs must be contiguous 1..=N"
            );
        }

        // Verify Show/Hide Main Window & Show/Hide Floating Window are present with valid 1-based IDs
        let main_id = cmd_entries
            .iter()
            .find_map(|(id, _, _)| {
                (actions[(*id - 1) as usize] == TrayAction::ToggleOrShowWindow).then_some(*id)
            })
            .expect("ToggleOrShowWindow must exist");
        let float_id = cmd_entries
            .iter()
            .find_map(|(id, _, _)| {
                (actions[(*id - 1) as usize] == TrayAction::ToggleFloatingCapsule).then_some(*id)
            })
            .expect("ToggleFloatingCapsule must exist");
        let widget_id = cmd_entries
            .iter()
            .find_map(|(id, _, _)| {
                (actions[(*id - 1) as usize] == TrayAction::ToggleDesktopWidget).then_some(*id)
            })
            .expect("ToggleDesktopWidget must exist");
        assert!(main_id >= 1 && float_id >= 1 && widget_id >= 1);

        // Verify core actions (modes, toggles, env copy, open dir, lifecycle) exist
        assert!(actions.contains(&TrayAction::SetMode(OutboundMode::Rule)));
        assert!(actions.contains(&TrayAction::SetMode(OutboundMode::Global)));
        assert!(actions.contains(&TrayAction::SetMode(OutboundMode::Direct)));
        assert!(actions.contains(&TrayAction::ToggleSysProxy));
        assert!(actions.contains(&TrayAction::ToggleTun));
        for shell in ShellEnvKind::ALL {
            assert!(actions.contains(&TrayAction::CopyProxyEnv(shell)));
        }
        for dir in [
            OpenDirTarget::Data,
            OpenDirTarget::Work,
            OpenDirTarget::Core,
            OpenDirTarget::Logs,
        ] {
            assert!(actions.contains(&TrayAction::OpenDir(dir)));
        }
        assert!(actions.contains(&TrayAction::ReloadCore));
        assert!(actions.contains(&TrayAction::LightweightMode));
        assert!(actions.contains(&TrayAction::RestartApp));
        assert!(actions.contains(&TrayAction::QuitApp));

        // Dispatch round-trip: Show/Hide main window, Floating toggle preserving ALL fields, Copy Env
        let snapshot = Arc::new(RwLock::new(snap.clone()));
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock_ctrl = Arc::new(MockWinCtrl::new(true));
        let win_ctrl: Arc<dyn WindowController> = mock_ctrl.clone();

        // Hide main window
        dispatch_tray_action(
            actions[(main_id - 1) as usize].clone(),
            &snapshot,
            &cmd_tx,
            &win_ctrl,
        );
        assert!(!win_ctrl.is_visible());
        assert_eq!(mock_ctrl.hide_calls.load(Ordering::Acquire), 1);

        // Show main window -> must call show_and_focus + emit RefreshAll
        dispatch_tray_action(
            actions[(main_id - 1) as usize].clone(),
            &snapshot,
            &cmd_tx,
            &win_ctrl,
        );
        assert!(win_ctrl.is_visible());
        assert_eq!(mock_ctrl.show_calls.load(Ordering::Acquire), 1);
        assert!(matches!(cmd_rx.try_recv(), Ok(CoreCommand::RefreshAll)));

        // Toggle floating window -> must emit UpdateAppPreferences preserving all new AppConfig fields
        dispatch_tray_action(
            actions[(float_id - 1) as usize].clone(),
            &snapshot,
            &cmd_tx,
            &win_ctrl,
        );
        assert!(snapshot.read().app_config.show_floating_window);
        match cmd_rx.try_recv().expect("UpdateAppPreferences emitted") {
            CoreCommand::UpdateAppPreferences {
                silent_start,
                use_window_frame,
                show_floating_window,
                spin_floating_icon,
                disable_animations,
                auto_check_update,
                github_proxy,
                ..
            } => {
                assert!(silent_start);
                assert!(use_window_frame);
                assert!(show_floating_window);
                assert!(!spin_floating_icon);
                assert!(disable_animations);
                assert!(!auto_check_update);
                assert_eq!(github_proxy, "https://gh-proxy.test");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // Toggle desktop widget -> must emit UpdateAppPreferences preserving all 22 fields and request repaint
        let repaints_before = mock_ctrl.repaint_calls.load(Ordering::Acquire);
        dispatch_tray_action(
            actions[(widget_id - 1) as usize].clone(),
            &snapshot,
            &cmd_tx,
            &win_ctrl,
        );
        assert!(snapshot.read().app_config.show_desktop_widget);
        assert!(
            mock_ctrl.repaint_calls.load(Ordering::Acquire) > repaints_before,
            "toggling desktop widget from tray must wake event loop via request_repaint"
        );
        match cmd_rx.try_recv().expect("UpdateAppPreferences emitted") {
            CoreCommand::UpdateAppPreferences {
                show_desktop_widget,
                desktop_widget_size,
                desktop_widget_pin_desktop,
                desktop_widget_locked,
                ..
            } => {
                assert!(show_desktop_widget);
                assert_eq!(desktop_widget_size, cp_types::DesktopWidgetSize::Large);
                assert!(!desktop_widget_pin_desktop);
                assert!(desktop_widget_locked);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // Copy proxy env -> formats snippet with mixed_port and copies via WindowController
        dispatch_tray_action(
            TrayAction::CopyProxyEnv(ShellEnvKind::PowerShell),
            &snapshot,
            &cmd_tx,
            &win_ctrl,
        );
        let copied = mock_ctrl
            .clipboard
            .lock()
            .expect("clipboard lock")
            .clone()
            .expect("clipboard content");
        assert!(copied.contains("7897"));
        assert!(copied.contains("$env:HTTP_PROXY"));
    }

    #[test]
    fn tray_menu_plan_handles_500_plus_proxies_across_20_groups_in_default_and_flat_styles() {
        let mut snap = UiSnapshot::default();
        snap.app_config.proxy_in_tray = true;
        snap.app_config.show_current_proxy_in_tray = true;

        let groups = Arc::make_mut(&mut snap.groups);
        for g_idx in 0..20 {
            let mut nodes = Vec::with_capacity(28);
            for n_idx in 0..28 {
                nodes.push(ProxyNodeView {
                    name: format!("Node-{g_idx:02}-{n_idx:02}"),
                    proxy_type: "VLESS".to_string(),
                    alive: true,
                    delay_ms: Some(25 + (n_idx as u32) * 3),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                });
            }
            groups.push(ProxyGroupView {
                name: format!("Group-{g_idx:02}"),
                group_type: "Selector".to_string(),
                now: format!("Node-{g_idx:02}-00"),
                all: nodes,
                hidden: false,
                testing: false,
                tested_count: 0,
                total_test_count: 0,
            });
        }

        for style in ["default", "flat", "submenu"] {
            snap.app_config.tray_proxy_group_style = style.to_string();
            let data = TrayMenuData::from_snapshot(&snap, false);
            let (entries, actions) = build_native_menu_plan(&data);

            let mut cmd_entries = Vec::new();
            collect_command_ids(&entries, &mut cmd_entries);

            // 20 groups * 28 nodes = 560 proxy select items + static controls
            assert!(
                actions.len() >= 560,
                "style={style} expected >= 560 actions, got {}",
                actions.len()
            );
            assert!(
                actions.len() <= MAX_NATIVE_MENU_COMMANDS,
                "style={style} exceeded MAX_NATIVE_MENU_COMMANDS"
            );
            assert_eq!(cmd_entries.len(), actions.len());
            assert_eq!(cmd_entries.first().map(|e| e.0), Some(1));
            assert_eq!(
                cmd_entries.last().map(|e| e.0 as usize),
                Some(actions.len())
            );

            // Spot-check delay ms formatting next to node name
            assert!(
                cmd_entries
                    .iter()
                    .any(|(_, lbl, checked)| lbl.contains("Node-00-00")
                        && lbl.contains("(25ms)")
                        && *checked == Some(true)),
                "style={style} missing formatted active node with delay ms"
            );

            // Core footer items must still be present with valid 1-based IDs
            assert!(actions.contains(&TrayAction::ToggleOrShowWindow));
            assert!(actions.contains(&TrayAction::ToggleFloatingCapsule));
            assert!(actions.contains(&TrayAction::ToggleDesktopWidget));
            assert!(actions.contains(&TrayAction::QuitApp));
        }
    }

    #[test]
    fn tray_menu_plan_100k_rebuilds_always_start_at_1_and_never_overflow_u16() {
        let mut snap = UiSnapshot::default();
        snap.app_config.proxy_in_tray = true;
        Arc::make_mut(&mut snap.groups).push(ProxyGroupView {
            name: "Main".to_string(),
            group_type: "Selector".to_string(),
            now: "Tokyo-01".to_string(),
            all: (0..8)
                .map(|i| ProxyNodeView {
                    name: format!("Tokyo-{i:02}"),
                    proxy_type: "Trojan".to_string(),
                    alive: true,
                    delay_ms: Some(30 + i),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                })
                .collect(),
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });

        let data = TrayMenuData::from_snapshot(&snap, true);
        let mut max_seen_id: u16 = 0;

        // 100,000 rebuilds would allocate >3,000,000 menu items in `muda`, overflowing Win32
        // 16-bit WM_COMMAND ~45x over. Our on-demand local 1..=N planner never overflows.
        for iter in 0..100_000_usize {
            let (entries, actions) = build_native_menu_plan(&data);
            assert!(
                !actions.is_empty() && actions.len() <= MAX_NATIVE_MENU_COMMANDS,
                "rebuild {iter} exceeded safe u16 command cap"
            );

            // First actionable entry is right after version header & separator (index 2)
            let first_id = match &entries[2] {
                MenuEntry::Item {
                    command_id: Some(id),
                    ..
                } => *id,
                other => panic!("rebuild {iter}: unexpected first actionable item {other:?}"),
            };
            assert_eq!(
                first_id, 1,
                "rebuild {iter} must always start command IDs at 1"
            );

            let last_id = u16::try_from(actions.len()).expect("fits in u16");
            assert!(last_id < u16::MAX);
            max_seen_id = max_seen_id.max(last_id);
        }

        assert!(max_seen_id > 10 && (max_seen_id as usize) <= MAX_NATIVE_MENU_COMMANDS);
    }

    #[test]
    fn macos_tray_icon_resize_produces_crisp_36x36_rgba_for_all_four_states() {
        let states = [
            TrayVisualState::IdleDefault,
            TrayVisualState::SysProxyBlue,
            TrayVisualState::TunGreen,
            TrayVisualState::DualTurboRed,
        ];

        for state in states {
            let (rgba, w, h) = decode_tray_state_rgba_with_template(state, Some(36), true)
                .unwrap_or_else(|| panic!("expected 36x36 RGBA buffer for {state:?}"));
            assert_eq!(w, 36, "{state:?} width must be 36px (18pt @2x Retina)");
            assert_eq!(h, 36, "{state:?} height must be 36px (18pt @2x Retina)");
            assert_eq!(
                rgba.len(),
                36 * 36 * 4,
                "{state:?} RGBA byte length must equal 36 * 36 * 4"
            );

            let visible_pixels = rgba.iter().skip(3).step_by(4).filter(|&&a| a > 0).count();
            assert!(
                visible_pixels > 0,
                "{state:?} resized 36x36 tray icon must have non-empty alpha channel"
            );
            if state == TrayVisualState::IdleDefault {
                assert!(
                    visible_pixels < 36 * 36,
                    "macOS template icon must preserve transparent cutouts for NSImage.isTemplate"
                );
            }
        }

        let (tpl_rgba, _, _) =
            decode_tray_state_rgba_with_template(TrayVisualState::IdleDefault, Some(36), true)
                .expect("decode macOS template icon");
        let (std_rgba, _, _) =
            decode_tray_state_rgba_with_template(TrayVisualState::IdleDefault, Some(36), false)
                .expect("decode standard default tray icon");
        assert_ne!(
            tpl_rgba, std_rgba,
            "macOS template mode must load iconTemplate.png instead of opaque-white icon.png"
        );
        assert!(
            decode_tray_state_rgba_with_template(TrayVisualState::IdleDefault, Some(0), true)
                .is_none(),
            "zero resize target must be rejected"
        );

        let (orig_rgba, orig_w, orig_h) = decode_tray_state_rgba(TrayVisualState::IdleDefault)
            .expect("decode original default tray icon");
        assert!(orig_w > 36 && orig_h > 36);
        assert_eq!(orig_rgba.len(), (orig_w * orig_h * 4) as usize);
    }

    #[test]
    fn tun_pending_auth_surfaces_unchecked_status_and_single_authorize_item() {
        let mut snap = UiSnapshot {
            display_version: "2.0.5.18".to_string(),
            ..UiSnapshot::default()
        };
        snap.app_config.language = AppLanguage::ZhCn;
        snap.app_config.sys_proxy.enable = true;
        snap.mihomo_config.tun.enable = true;
        snap.metrics.is_elevated = false;
        snap.metrics.attached_external = false;
        // On macOS/Windows `tun_pending_auth()` is derived automatically from snapshot state.
        let derived = TrayMenuData::from_snapshot(&snap, true);
        if cfg!(any(target_os = "macos", windows)) {
            assert!(!derived.tun);
            assert!(derived.tun_pending_auth);
            assert!(format_tray_tooltip(&snap).contains("TUN:待授权"));
            let mut en_snap = snap.clone();
            en_snap.app_config.language = AppLanguage::EnUs;
            assert!(format_tray_tooltip(&en_snap).contains("TUN:AUTH"));
        } else {
            assert!(derived.tun);
            assert!(!derived.tun_pending_auth);
        }

        // Verify EN tooltip formatting and menu structure across both languages + core_op_busy.
        for (lang, expect_tun, expect_auth) in [
            (
                AppLanguage::ZhCn,
                "TUN 虚拟网卡（未启动，待授权）",
                if cfg!(target_os = "macos") {
                    "立即授权内核启动 TUN"
                } else {
                    "以管理员身份重启以启动 TUN"
                },
            ),
            (
                AppLanguage::EnUs,
                "TUN Virtual NIC (Pending Auth)",
                if cfg!(target_os = "macos") {
                    "Authorize Core to Start TUN"
                } else {
                    "Restart as Admin to Start TUN"
                },
            ),
        ] {
            for busy in [false, true] {
                let data = TrayMenuData {
                    display_version: "2.0.5.18".to_string(),
                    lang,
                    window_visible: true,
                    mode: OutboundMode::Rule,
                    sys_proxy: true,
                    // Intentionally pass `tun: true` alongside `tun_pending_auth: true` to confirm check_state is forced false.
                    tun: true,
                    tun_pending_auth: true,
                    floating: false,
                    desktop_widget: false,
                    is_elevated: false,
                    core_op_busy: busy,
                    proxy_in_tray: false,
                    show_current_proxy_in_tray: false,
                    proxy_group_style: TrayProxyGroupStyle::Default,
                    current_profile: None,
                    profiles: Vec::new(),
                    groups: Vec::new(),
                };
                let (entries, actions) = build_native_menu_plan(&data);
                let mut tun_idx = None;
                let mut auth_indices = Vec::new();
                for (idx, entry) in entries.iter().enumerate() {
                    if let MenuEntry::Item {
                        label,
                        check_state,
                        enabled,
                        command_id,
                    } = entry
                    {
                        if label == expect_tun {
                            tun_idx = Some(idx);
                            assert_eq!(check_state, &Some(false));
                            assert_eq!(*enabled, !busy);
                        }
                        if let Some(id) = command_id {
                            if actions.get((id - 1) as usize) == Some(&TrayAction::RestartAsAdmin) {
                                assert_eq!(label, expect_auth);
                                assert_eq!(*enabled, !busy);
                                auth_indices.push(idx);
                            }
                        }
                    }
                }
                let tun_pos = tun_idx.expect("pending-auth TUN entry must exist");
                assert_eq!(
                    auth_indices,
                    vec![tun_pos + 1],
                    "authorize entry must appear exactly once immediately below TUN"
                );
            }
        }
    }

    #[test]
    fn tray_source_has_zero_emoji_and_zero_rtl() {
        let src = include_str!("tray.rs");
        let needle_rtl = ["right", "to", "left"].join("_");
        assert!(
            !src.contains(&needle_rtl),
            "tray.rs must not contain reverse horizontal layout"
        );
        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(
                !forbidden,
                "forbidden symbol U+{cp:04X} ('{ch}') in tray.rs"
            );
        }
    }
}
