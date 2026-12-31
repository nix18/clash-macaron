use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

/// Standard RFC1918 / link-local / ULA private CIDR ranges excluded from TUN routing so
/// intranet services and corporate VPN routes remain directly reachable when TUN is enabled.
pub const DEFAULT_PRIVATE_ROUTE_EXCLUDES: &[&str] = &[
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "fc00::/7",
    "fe80::/10",
];

/// Resolves the target HiDPI scale factor from the primary display's physical resolution and live
/// OS DPI scale (`dpi / 96.0` on Windows, `backingScaleFactor` on macOS):
/// - When the OS already reports HiDPI scaling (`> 1.05`, e.g. 125%–400%), honors the exact live
///   OS scale clamped to `1.0..=4.0` (zero double-scaling).
/// - When the OS reports 100% (`<= 1.05`) on a high-resolution primary monitor, automatically
///   enables HiDPI scaling based on both physical axes (correctly distinguishing ultrawide 2K
///   `3440×1440` and ultrawide 1080p `2560×1080` from true 4K):
///   - 4K / UHD / 5K (`long >= 3200 && short >= 1800`): `2.0`
///   - 2K / QHD / 2.5K / 2K UW (`long >= 2560 && short >= 1400`): `1.25`
///   - 1080p / 1200p or below: `1.0`
pub fn resolve_auto_hidpi_scale(
    primary_phys_w: u32,
    primary_phys_h: u32,
    os_dpi_scale: f32,
) -> f32 {
    let os = if os_dpi_scale.is_finite() {
        os_dpi_scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    if os > 1.05 {
        return os;
    }
    let long_edge = primary_phys_w.max(primary_phys_h);
    let short_edge = primary_phys_w.min(primary_phys_h);
    if long_edge >= 3_200 && short_edge >= 1_800 {
        2.0
    } else if long_edge >= 2_560 && short_edge >= 1_400 {
        1.25
    } else {
        1.0
    }
}

/// Computes the extra logical UI multiplier for `egui` secondary viewports (Desktop Widget /
/// non-Windows Floating Pill) when the primary monitor is an unscaled 4K/2.5K display (`os_scale
/// <= 1.05`). Always returns `1.0` when OS HiDPI scaling (`> 1.05`) is already active.
pub fn resolve_unscaled_hidpi_multiplier(
    primary_phys_w: u32,
    primary_phys_h: u32,
    os_dpi_scale: f32,
) -> f32 {
    let os = if os_dpi_scale.is_finite() {
        os_dpi_scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let target = resolve_auto_hidpi_scale(primary_phys_w, primary_phys_h, os);
    (target / os).clamp(1.0, 2.5)
}

/// Validates and normalizes a TUN `route-exclude-address` entry (`IP/prefix`, or bare IPv4/IPv6
/// normalized to `/32` or `/128`). Returns `None` for invalid syntax or out-of-range prefixes.
pub fn normalize_route_exclude_cidr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((ip_part, prefix_part)) = trimmed.split_once('/') {
        let ip: std::net::IpAddr = ip_part.trim().parse().ok()?;
        let prefix: u8 = prefix_part.trim().parse().ok()?;
        let max_prefix = match ip {
            std::net::IpAddr::V4(_) => 32,
            std::net::IpAddr::V6(_) => 128,
        };
        if prefix > max_prefix {
            return None;
        }
        Some(format!("{ip}/{prefix}"))
    } else {
        let ip: std::net::IpAddr = trimmed.parse().ok()?;
        let prefix = match ip {
            std::net::IpAddr::V4(_) => 32,
            std::net::IpAddr::V6(_) => 128,
        };
        Some(format!("{ip}/{prefix}"))
    }
}

/// Parses multi-line `nameserver-policy` entries (`domain = resolver1, resolver2` or YAML-style
/// `domain: resolver1, resolver2`), ignoring blank lines and `#` comments.
pub fn parse_nameserver_policy_text(raw: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut out = BTreeMap::new();
    for (idx, raw_line) in raw.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let split_pair = match (line.find('='), line.find(": ")) {
            (Some(eq_idx), Some(col_idx)) => {
                if eq_idx < col_idx {
                    Some((&line[..eq_idx], &line[eq_idx + 1..]))
                } else {
                    Some((&line[..col_idx], &line[col_idx + 2..]))
                }
            }
            (Some(eq_idx), None) => Some((&line[..eq_idx], &line[eq_idx + 1..])),
            (None, Some(col_idx)) => Some((&line[..col_idx], &line[col_idx + 2..])),
            (None, None) => None,
        };
        let Some((lhs, rhs)) = split_pair else {
            return Err(format!(
                "第 {} 行格式无效（请使用 域名 = DNS，例如 +.corp.local = system）: {}",
                idx + 1,
                line
            ));
        };
        let domain = lhs
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim()
            .to_string();
        if domain.is_empty() || domain.chars().any(char::is_whitespace) {
            return Err(format!("第 {} 行域名模式无效: {}", idx + 1, lhs.trim()));
        }
        let resolvers: Vec<String> = rhs
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split([',', ';'])
            .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if resolvers.is_empty() {
            return Err(format!("第 {} 行缺少 DNS 服务器地址: {}", idx + 1, domain));
        }
        out.insert(domain, resolvers);
    }
    Ok(out)
}

/// Formats a `nameserver-policy` map back to clean editable `domain = resolver1, resolver2` lines.
pub fn format_nameserver_policy_text(policy: &BTreeMap<String, Vec<String>>) -> String {
    policy
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && !v.is_empty())
        .map(|(k, v)| format!("{} = {}", k.trim(), v.join(", ")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Four-part version representation tracking upstream Clash Party (`X.Y.Z`) plus Rust edition patch (`.N`).
/// Example: upstream `2.0.5` + fork patch `1` => display `2.0.5.1`, Cargo SemVer `2.0.5+1`, Windows PE `(2, 0, 5, 1)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FourPartVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub fork_patch: u16,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VersionParseError {
    #[error("invalid four-part version '{0}', expected X.Y.Z.N or X.Y.Z+N")]
    InvalidFormat(String),
}

impl FourPartVersion {
    pub const fn new(major: u16, minor: u16, patch: u16, fork_patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
            fork_patch,
        }
    }

    /// Upstream 3-part base version (e.g. `"2.0.5"`), also used for compatible subscription `User-Agent`.
    pub fn upstream_base(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }

    /// Cargo SemVer 2.0 compatible representation (`"2.0.5+1"`).
    pub fn cargo_semver(&self) -> String {
        format!(
            "{}.{}.{}+{}",
            self.major, self.minor, self.patch, self.fork_patch
        )
    }

    /// Git release tag (`"v2.0.5.1"`).
    pub fn git_tag(&self) -> String {
        format!("v{self}")
    }

    /// Packed 64-bit Windows PE `FILEVERSION` / `PRODUCTVERSION` integer.
    pub const fn windows_pe_u64(&self) -> u64 {
        ((self.major as u64) << 48)
            | ((self.minor as u64) << 32)
            | ((self.patch as u64) << 16)
            | (self.fork_patch as u64)
    }

    /// Reconcile against an upstream 3-part version:
    /// - If upstream base changed (`2.0.5` -> `2.0.6`), resets to `.1` (`2.0.6.1`).
    /// - If upstream base is unchanged and `bump_same_base` is true, increments to `.(N+1)`.
    pub fn reconcile_with_upstream(
        &self,
        upstream_three_part: &str,
        bump_same_base: bool,
    ) -> Result<Self, VersionParseError> {
        let clean = upstream_three_part
            .trim()
            .trim_start_matches('v')
            .split('-')
            .next()
            .unwrap_or_default();
        let parts: Vec<&str> = clean.split('.').collect();
        if parts.len() != 3 {
            return Err(VersionParseError::InvalidFormat(
                upstream_three_part.to_string(),
            ));
        }
        let major = parts[0]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(upstream_three_part.to_string()))?;
        let minor = parts[1]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(upstream_three_part.to_string()))?;
        let patch = parts[2]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(upstream_three_part.to_string()))?;

        if (major, minor, patch) != (self.major, self.minor, self.patch) {
            Ok(Self::new(major, minor, patch, 1))
        } else if bump_same_base {
            Ok(Self::new(
                major,
                minor,
                patch,
                self.fork_patch.saturating_add(1),
            ))
        } else {
            Ok(self.clone())
        }
    }
}

impl fmt::Display for FourPartVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{}.{}",
            self.major, self.minor, self.patch, self.fork_patch
        )
    }
}

impl FromStr for FourPartVersion {
    type Err = VersionParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim().trim_start_matches('v');
        // Strip dev suffix such as `-d1216.abcdef0` if present
        let base_str = trimmed.split('-').next().unwrap_or(trimmed);
        let normalized = base_str.replace('+', ".");
        let parts: Vec<&str> = normalized.split('.').collect();
        if parts.len() != 4 {
            return Err(VersionParseError::InvalidFormat(raw.to_string()));
        }
        let major = parts[0]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        let minor = parts[1]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        let patch = parts[2]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        let fork_patch = parts[3]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        if fork_patch == 0 {
            return Err(VersionParseError::InvalidFormat(raw.to_string()));
        }
        Ok(Self::new(major, minor, patch, fork_patch))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutboundMode {
    #[default]
    Rule,
    Global,
    Direct,
}

impl OutboundMode {
    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Global => "global",
            Self::Direct => "direct",
        }
    }
}

impl Serialize for OutboundMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_api_str())
    }
}

impl<'de> Deserialize<'de> for OutboundMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "global" => Ok(Self::Global),
            "direct" => Ok(Self::Direct),
            _ => Ok(Self::Rule),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreVariant {
    #[default]
    ClashRs,
    Mihomo,
    MihomoAlpha,
    MihomoSmart,
    MihomoSpecific,
}

impl CoreVariant {
    pub const fn executable_stem(self) -> &'static str {
        match self {
            Self::Mihomo => "mihomo",
            Self::ClashRs => "clash-rs",
            Self::MihomoAlpha => "mihomo-alpha",
            Self::MihomoSmart => "mihomo-smart",
            Self::MihomoSpecific => "mihomo-specific",
        }
    }

    pub const fn is_clash_rs(self) -> bool {
        matches!(self, Self::ClashRs)
    }

    pub const fn supports_find_process_mode(self) -> bool {
        !self.is_clash_rs()
    }

    pub const fn supports_sniffer(self) -> bool {
        !self.is_clash_rs()
    }

    pub const fn supports_rule_disable(self) -> bool {
        !self.is_clash_rs()
    }

    pub const fn supports_unfix_proxy(self) -> bool {
        !self.is_clash_rs()
    }

    pub const fn supports_tun_stack_selection(self) -> bool {
        !self.is_clash_rs()
    }

    pub const fn supports_tcp_concurrent(self) -> bool {
        !self.is_clash_rs()
    }

    pub const fn supports_smart_features(self) -> bool {
        matches!(self, Self::MihomoSmart)
    }

    /// Maps `MihomoSpecific` onto its parent `Mihomo` channel for Settings UI tab grouping
    /// and channel-scoped update notices.
    pub const fn ui_channel(self) -> Self {
        match self {
            Self::MihomoSpecific => Self::Mihomo,
            other => other,
        }
    }
}

impl Serialize for CoreVariant {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.executable_stem())
    }
}

impl<'de> Deserialize<'de> for CoreVariant {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim() {
            "clash-rs" => Ok(Self::ClashRs),
            "mihomo" => Ok(Self::Mihomo),
            "mihomo-alpha" => Ok(Self::MihomoAlpha),
            "mihomo-smart" => Ok(Self::MihomoSmart),
            "mihomo-specific" => Ok(Self::MihomoSpecific),
            _ => Ok(Self::default()),
        }
    }
}

/// Release repository source for Clash RS core downloads and version checks.
/// Defaults to the `nix18/clash-rs` fork (with custom DoH path and zero-port fixes);
/// users can switch back to official `oxi-proxy/clash-rs` releases anytime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClashRsRepoSource {
    #[default]
    Fork,
    Official,
}

impl ClashRsRepoSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fork => "fork",
            Self::Official => "official",
        }
    }

    pub const fn repo_slug(self) -> &'static str {
        match self {
            Self::Fork => "nix18/clash-rs",
            Self::Official => "oxi-proxy/clash-rs",
        }
    }
}

impl Serialize for ClashRsRepoSource {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ClashRsRepoSource {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "official" | "oxi-proxy/clash-rs" | "upstream" => Ok(Self::Official),
            _ => Ok(Self::Fork),
        }
    }
}

/// QUIC congestion control preset injected via `experimental.quic-congestion-controller`
/// when running Clash RS (`nix18/clash-rs >= v0.14.1.9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClashRsQuicCcPreset {
    /// Standard IETF BBRv3 (`bbr3`); leaves `experimental.quic-congestion-controller` unset
    /// for 100% compatibility with official `oxi-proxy/clash-rs`.
    #[default]
    Standard,
    /// RTT-gated adaptive BBRv3 (`bbr3-adaptive`, AutoRTT12 + adaptive reordering threshold).
    Adaptive,
    /// Low-jitter interactive BBRv3 (`bbr3-low-latency`).
    LowLatency,
    /// High-hop / ECMP multi-path reordering BBRv3 (`bbr3-high-hop`).
    HighHop,
}

impl ClashRsQuicCcPreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "bbr3",
            Self::Adaptive => "bbr3-adaptive",
            Self::LowLatency => "bbr3-low-latency",
            Self::HighHop => "bbr3-high-hop",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Standard => "标准均衡",
            Self::Adaptive => "弱网自适应",
            Self::LowLatency => "低延迟交互",
            Self::HighHop => "高跃点抗乱序",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Standard => "Balanced",
            Self::Adaptive => "Adaptive",
            Self::LowLatency => "Low Latency",
            Self::HighHop => "High-Hop",
        }
    }
}

impl Serialize for ClashRsQuicCcPreset {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ClashRsQuicCcPreset {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "bbr3-adaptive" | "bbr-adaptive" | "adaptive" => Ok(Self::Adaptive),
            "bbr3-low-latency" | "bbr-low-latency" | "low-latency" | "lowlat" => {
                Ok(Self::LowLatency)
            }
            "bbr3-high-hop" | "bbr-high-hop" | "high-hop" | "highhop" => Ok(Self::HighHop),
            _ => Ok(Self::Standard),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl Serialize for ThemeMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        };
        serializer.serialize_str(s)
    }
}

impl<'de> Deserialize<'de> for ThemeMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            _ => Ok(Self::System),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppLanguage {
    #[default]
    ZhCn,
    EnUs,
}

impl Serialize for AppLanguage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        };
        serializer.serialize_str(s)
    }
}

impl<'de> Deserialize<'de> for AppLanguage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        let lower = raw.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Ok(Self::ZhCn)
        } else {
            Ok(Self::EnUs)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SmartCoreStrategy {
    #[default]
    StickySessions,
    RoundRobin,
}

impl SmartCoreStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StickySessions => "sticky-sessions",
            Self::RoundRobin => "round-robin",
        }
    }
}

impl Serialize for SmartCoreStrategy {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SmartCoreStrategy {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "round-robin" => Ok(Self::RoundRobin),
            _ => Ok(Self::StickySessions),
        }
    }
}

/// Mihomo `find-process-mode` setting (`always` | `strict` | `off`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FindProcessMode {
    #[default]
    Always,
    Strict,
    Off,
}

impl FindProcessMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Strict => "strict",
            Self::Off => "off",
        }
    }
}

impl Serialize for FindProcessMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FindProcessMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "strict" => Ok(Self::Strict),
            "off" | "false" | "disable" | "disabled" => Ok(Self::Off),
            _ => Ok(Self::Always),
        }
    }
}

/// Upstream exit IP GeoIP inspection provider (`networkIPProvider` in `config.yaml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IpProviderKind {
    #[default]
    IpSb,
    IpWhoIs,
    IpApiIs,
    InternetData,
    Ip2Location,
}

impl IpProviderKind {
    pub const ALL: [Self; 5] = [
        Self::IpSb,
        Self::IpWhoIs,
        Self::IpApiIs,
        Self::InternetData,
        Self::Ip2Location,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IpSb => "ip.sb",
            Self::IpWhoIs => "ipwho.is",
            Self::IpApiIs => "ipapi.is",
            Self::InternetData => "internetdata",
            Self::Ip2Location => "ip2location",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::IpSb => "IP.SB",
            Self::IpWhoIs => "ipwho.is",
            Self::IpApiIs => "ipapi.is",
            Self::InternetData => "InternetData",
            Self::Ip2Location => "IP2Location.io",
        }
    }

    pub const fn endpoint_url(self) -> &'static str {
        match self {
            Self::IpSb => "https://api.ip.sb/geoip",
            Self::IpWhoIs => "https://ipwho.is/",
            Self::IpApiIs => "https://api.ipapi.is/",
            Self::InternetData => "https://api.internetdata.io/myip",
            Self::Ip2Location => "https://api.ip2location.io/",
        }
    }
}

impl Serialize for IpProviderKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for IpProviderKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "ipwho.is" | "ipwhois" => Ok(Self::IpWhoIs),
            "ipapi.is" | "ipapi" => Ok(Self::IpApiIs),
            "internetdata" | "internetdata.io" => Ok(Self::InternetData),
            "ip2location" | "ip2location.io" => Ok(Self::Ip2Location),
            _ => Ok(Self::IpSb),
        }
    }
}

/// Custom website latency test entry persisted in `config.yaml` (`networkLatencyTargets`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkLatencyTarget {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub url: String,
}

pub fn default_builtin_latency_targets() -> Vec<NetworkLatencyTarget> {
    vec![
        NetworkLatencyTarget {
            name: "Google".to_string(),
            url: "https://www.google.com/generate_204".to_string(),
        },
        NetworkLatencyTarget {
            name: "Cloudflare".to_string(),
            url: "https://www.cloudflare.com/cdn-cgi/trace".to_string(),
        },
        NetworkLatencyTarget {
            name: "GitHub".to_string(),
            url: "https://github.com/".to_string(),
        },
    ]
}

/// Target directories openable from Tray menu, Settings, and Command Palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OpenDirTarget {
    Data,
    Work,
    Core,
    Logs,
}

/// Supported terminal shells for proxy environment variable snippet export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShellEnvKind {
    PowerShell,
    Cmd,
    Bash,
    Fish,
    Nushell,
}

impl ShellEnvKind {
    pub const ALL: [Self; 5] = [
        Self::PowerShell,
        Self::Cmd,
        Self::Bash,
        Self::Fish,
        Self::Nushell,
    ];

    pub fn from_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "powershell" | "pwsh" | "ps1" => Some(Self::PowerShell),
            "cmd" | "bat" => Some(Self::Cmd),
            "bash" | "zsh" | "sh" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            "nushell" | "nu" => Some(Self::Nushell),
            _ => None,
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::PowerShell => "powershell",
            Self::Cmd => "cmd",
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Nushell => "nushell",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::PowerShell => "PowerShell",
            Self::Cmd => "CMD",
            Self::Bash => "Bash / Zsh",
            Self::Fish => "Fish",
            Self::Nushell => "Nushell",
        }
    }

    /// Formats the exact upstream Clash Party proxy environment variable command (`src/main/resolve/tray.ts`).
    pub fn format_env_snippet(self, host: &str, mixed_port: u16) -> String {
        let clean_host = if host.trim().is_empty() {
            "127.0.0.1"
        } else {
            host.trim()
        };
        let proxy_url = format!("http://{clean_host}:{mixed_port}");
        match self {
            Self::Bash => format!(
                "export https_proxy={proxy_url} http_proxy={proxy_url} all_proxy={proxy_url}"
            ),
            Self::Cmd => format!("set http_proxy={proxy_url}\r\nset https_proxy={proxy_url}"),
            Self::PowerShell => {
                format!("$env:HTTP_PROXY=\"{proxy_url}\"; $env:HTTPS_PROXY=\"{proxy_url}\"")
            }
            Self::Fish => format!(
                "set -x http_proxy {proxy_url}; set -x https_proxy {proxy_url}; set -x all_proxy {proxy_url}"
            ),
            Self::Nushell => format!(
                "$env.HTTP_PROXY = \"{proxy_url}\"; $env.HTTPS_PROXY = \"{proxy_url}\"; $env.ALL_PROXY = \"{proxy_url}\""
            ),
        }
    }
}

/// Thread-safe native OS window wake/hide/clipboard bridge shared across Tray, Floating Capsule,
/// Single-Instance IPC handoff, and `eframe` App shell (bypasses Win32 hidden-window `WM_PAINT` deadlock).
pub trait WindowController: Send + Sync {
    /// Restores `WS_VISIBLE` / unminimizes and brings the main window to the foreground, then requests repaint.
    fn show_and_focus(&self);
    /// Hides the main window to system tray and optionally trims idle working set pages.
    fn hide_to_tray(&self, trim_working_set: bool);
    /// Toggles main window visibility (`show_and_focus` if hidden/minimized, else `hide_to_tray`).
    fn toggle_visibility(&self, trim_working_set: bool);
    /// Returns `true` if the main window is currently visible on screen (not hidden to tray).
    fn is_visible(&self) -> bool;
    /// Wakes the UI event loop for a repaint when visible.
    fn request_repaint(&self);
    /// Posts an OS window close signal so process shutdown completes even if the window was hidden in the tray.
    fn request_close(&self);
    /// Copies UTF-8 text directly to the OS system clipboard from any thread.
    fn copy_to_clipboard(&self, text: &str) -> bool;
    /// Configures the native OS desktop-widget window layer (e.g. macOS desktop wallpaper layer
    /// vs floating panel, and Windows DPI-scaled rounded window region clipping). Default no-op
    /// on platforms without custom native window-level hooks.
    fn sync_desktop_widget_layer(&self, _pin_to_desktop: bool) {}
    /// Variant of [`Self::sync_desktop_widget_layer`] passing the active logical HiDPI scale
    /// multiplier (`>= 1.0`) and whether work-area clamping is safe (`false` while actively dragging).
    fn sync_desktop_widget_layer_scaled(
        &self,
        pin_to_desktop: bool,
        _ui_scale: f32,
        _allow_work_area_clamp: bool,
    ) {
        self.sync_desktop_widget_layer(pin_to_desktop);
    }
    /// Queries live primary display physical resolution `(width, height)` and OS DPI scale
    /// (`dpi / 96.0` on Windows, backing scale on macOS) so secondary viewports auto-adapt to 4K
    /// HiDPI and display resolution switches.
    fn query_primary_display_metrics(&self) -> Option<(u32, u32, f32)> {
        None
    }
    /// Sets the active unscaled-4K logical multiplier (`>= 1.0`) for the desktop widget viewport
    /// (seeded on initial open and kept in sync per-frame by `raw_input_hook`).
    fn set_desktop_widget_ui_scale(&self, _ui_scale: f32) {}
    /// Returns the active unscaled-4K logical multiplier (`>= 1.0`) synchronized by the root
    /// event loop's `raw_input_hook` for the secondary desktop-widget viewport.
    fn active_desktop_widget_ui_scale(&self) -> f32 {
        1.0
    }
    /// Captures the physical cursor and desktop-widget window origin when starting a smooth
    /// native drag on platforms whose default `StartDrag` stutters (Windows). Returns
    /// `Some((cursor_x, cursor_y, win_x, win_y))` when supported.
    fn desktop_widget_drag_begin(&self) -> Option<(i32, i32, i32, i32)> {
        None
    }
    /// Repositions the desktop-widget window to track the live physical cursor during an active
    /// smooth native drag. Returns `true` if handled natively.
    fn desktop_widget_drag_update(
        &self,
        _anchor_cursor_x: i32,
        _anchor_cursor_y: i32,
        _anchor_win_x: i32,
        _anchor_win_y: i32,
    ) -> bool {
        false
    }
    /// Configures the native OS floating pill viewport (e.g. macOS clear background & rounded
    /// CoreAnimation layer clipping so zero black corners appear outside the capsule).
    fn sync_floating_pill_window(&self) {}
    /// Updates native OS main-window titlebar chrome when `use_window_frame` toggles without
    /// stripping macOS native rounded corners (`NSWindowStyleMaskTitled`).
    fn sync_window_frame_chrome(&self, _use_window_frame: bool) {}
    /// Requests the OS allocator / VM layer to reclaim idle working-set pages immediately
    /// (e.g. `malloc_zone_pressure_relief` on macOS, `K32EmptyWorkingSet` on Windows, `malloc_trim` on Linux).
    fn trim_memory(&self) {}
    /// Tracks whether the secondary desktop-widget viewport is currently registered on the UI
    /// thread so Windows hidden-root wake checks stay lock-free without cross-thread Win32 queries.
    fn set_desktop_widget_open(&self, _open: bool) {}
    /// Tracks whether the detached update window deferred viewport is open so hiding the main
    /// window keeps fonts/resources ready and routes updater repaints directly to it.
    fn set_update_window_open(&self, _open: bool) {}
    /// On Windows, posts hidden-root `WM_PAINT` settle pulses when a detached deferred viewport
    /// closes while the main window is hidden (`SW_HIDE`) or minimized (`IsIconic`) so `eframe`
    /// drains `ROOT.outstanding`, destroys the child viewport, and returns to `ControlFlow::Wait`.
    fn flush_hidden_root_after_secondary_close(&self) {}
    /// Schedules post-hibernation font/texture flush pulses (for hidden Windows root windows)
    /// and delayed OS working-set trims when entering deep hibernation (e.g. after closing the
    /// last secondary desktop widget while the main window is already hidden in the system tray).
    fn schedule_hibernation_trim(&self, _release_window_on_close: bool) {}
    /// Tracks whether the hidden macOS main window has been temporarily shrunk for hibernation
    /// so external Dock/Tray wakes defer `makeKeyAndOrderFront:` until the saved size is restored.
    fn set_hibernated_shrink(&self, _shrunk: bool) {}
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_non_null_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<Option<T>>>::deserialize(deserializer)?
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect())
}

fn deserialize_null_true<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

fn deserialize_flexible_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let val = serde_yaml_ng::Value::deserialize(deserializer)?;
    match val {
        serde_yaml_ng::Value::String(s) => Ok(s),
        serde_yaml_ng::Value::Number(n) => Ok(n.to_string()),
        serde_yaml_ng::Value::Null => Ok(String::new()),
        other => Err(serde::de::Error::custom(format!(
            "invalid id value: {other:?}"
        ))),
    }
}

fn deserialize_opt_flexible_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) => Ok(Some(s)),
        Some(serde_yaml_ng::Value::Number(n)) => Ok(Some(n.to_string())),
        Some(_) => Ok(None),
    }
}

fn deserialize_flexible_id_vec<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    let Some(serde_yaml_ng::Value::Sequence(seq)) = val else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(seq.len());
    for item in seq {
        match item {
            serde_yaml_ng::Value::String(s) if !s.trim().is_empty() => out.push(s),
            serde_yaml_ng::Value::Number(n) => {
                let s = n.to_string();
                if !s.contains("inf") && !s.contains("nan") {
                    out.push(s);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn value_to_u64_lossy(val: &serde_yaml_ng::Value) -> Option<u64> {
    match val {
        serde_yaml_ng::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u)
            } else if let Some(i) = n.as_i64() {
                Some(i.max(0) as u64)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f >= 0.0 {
                    Some(f as u64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        serde_yaml_ng::Value::String(s) => s.trim().parse::<f64>().ok().and_then(|f| {
            if f.is_finite() && f >= 0.0 {
                Some(f as u64)
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn deserialize_tolerant_u64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u64, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val.as_ref().and_then(value_to_u64_lossy).unwrap_or(0))
}

fn deserialize_tolerant_opt_u64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val.as_ref().and_then(value_to_u64_lossy).filter(|&v| v > 0))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SysProxyConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(
        default = "default_sysproxy_mode",
        deserialize_with = "deserialize_sysproxy_mode"
    )]
    pub mode: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bypass: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pac_script: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

pub const DEFAULT_PAC_SCRIPT: &str = "\nfunction FindProxyForURL(url, host) {\n  return \"PROXY 127.0.0.1:%mixed-port%; SOCKS5 127.0.0.1:%mixed-port%; DIRECT;\";\n}\n";

impl SysProxyConfig {
    /// Returns the configured non-empty `sysProxy.host`, defaulting to `"127.0.0.1"` when absent or blank
    /// (matching upstream Electron `src/main/sys/sysproxy.ts`).
    pub fn resolved_host(&self) -> &str {
        self.host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("127.0.0.1")
    }

    /// Returns `true` when `sysProxy.mode` is set to `"auto"` (PAC automatic proxy configuration).
    pub fn is_auto_mode(&self) -> bool {
        self.mode.trim().eq_ignore_ascii_case("auto")
    }

    /// Returns the raw configured PAC template (or `DEFAULT_PAC_SCRIPT` when unset/blank).
    pub fn effective_pac_template(&self) -> &str {
        self.pac_script
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.extra
                    .get("pacScript")
                    .and_then(serde_yaml_ng::Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or(DEFAULT_PAC_SCRIPT)
    }

    /// Renders the configured `pacScript` (or upstream default PAC template), substituting `%mixed-port%`.
    pub fn render_pac_script(&self, proxy_port: u16) -> String {
        self.effective_pac_template()
            .replace("%mixed-port%", &proxy_port.to_string())
    }
}

fn default_sysproxy_mode() -> String {
    "manual".to_string()
}

fn deserialize_sysproxy_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_sysproxy_mode))
}

impl Default for SysProxyConfig {
    fn default() -> Self {
        Self {
            enable: false,
            host: None,
            mode: default_sysproxy_mode(),
            bypass: vec![
                "localhost".to_string(),
                "127.*".to_string(),
                "10.*".to_string(),
                "172.16.*".to_string(),
                "192.168.*".to_string(),
            ],
            pac_script: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Canonical OS window title for the Clash Macaron Desktop Widget viewport (shared between
/// `cp-ui` viewport creation and `cp-app` native macOS `NSWindow` desktop-layer anchoring).
pub const DESKTOP_WIDGET_WINDOW_TITLE: &str = "Clash Macaron Desktop Widget";

/// Canonical OS window title for the non-Windows floating traffic capsule viewport (shared between
/// `cp-ui` viewport creation and `cp-app` native macOS rounded transparent layer configuration).
pub const FLOATING_PILL_WINDOW_TITLE: &str = "Clash Macaron Traffic Pill";

/// Decodes RFC 3986 percent-encoding (`%XX` -> byte) while preserving literal `+` characters
/// (important for base64 tokens inside subscription URLs).
pub fn percent_decode_rfc3986(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses a Clash / Mihomo / Clash Macaron subscription import deep-link such as:
/// - `clash://install-config?url=https%3A%2F%2Fexample.com%2Fsub&name=MySub`
/// - `mihomo:///install-config?url=https%3A%2F%2Fexample.com%2Fsub`
/// - `clash-macaron://install-config?url=https://example.com/sub?token=abc&flag=clash&name=MySub`
///
/// Returns `Some((optional_name, decoded_http_or_https_url))` only for valid `install-config`
/// deep-links targeting `http://` or `https://` URLs. Rejects `install-plugin`, unknown actions,
/// and non-HTTP(S) schemes.
pub fn parse_subscription_deep_link(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    let scheme_end = trimmed.find("://")?;
    let scheme = &trimmed[..scheme_end];
    if !scheme.eq_ignore_ascii_case("clash")
        && !scheme.eq_ignore_ascii_case("mihomo")
        && !scheme.eq_ignore_ascii_case("clash-macaron")
    {
        return None;
    }

    let after_scheme = &trimmed[scheme_end + 3..];
    let without_frag = after_scheme.split('#').next().unwrap_or(after_scheme);
    let (authority_and_path, raw_query) = without_frag.split_once('?')?;

    let mut segments = authority_and_path.split('/').filter(|seg| !seg.is_empty());
    let action = segments.next()?;
    if !action.eq_ignore_ascii_case("install-config") || segments.next().is_some() {
        return None;
    }

    let mut sub_url: Option<String> = None;
    let mut sub_name: Option<String> = None;
    let mut capturing_unencoded_url = false;

    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((raw_k, raw_v)) = pair.split_once('=') {
            let key = percent_decode_rfc3986(raw_k.trim());
            if key.eq_ignore_ascii_case("url") {
                let decoded = percent_decode_rfc3986(raw_v.trim());
                let clean = decoded.trim();
                if !clean.is_empty() {
                    // If the caller passed a raw unencoded http(s) URL containing `?a=1&b=2`,
                    // subsequent non-`name` `&k=v` pairs belong to the inner URL's query string.
                    capturing_unencoded_url =
                        raw_v.trim().starts_with("http://") || raw_v.trim().starts_with("https://");
                    sub_url = Some(clean.to_string());
                } else {
                    capturing_unencoded_url = false;
                }
                continue;
            }
            if key.eq_ignore_ascii_case("name") {
                capturing_unencoded_url = false;
                let decoded = percent_decode_rfc3986(raw_v.trim());
                let clean = decoded.trim();
                if !clean.is_empty() {
                    sub_name = Some(clean.to_string());
                }
                continue;
            }
        }
        if capturing_unencoded_url {
            if let Some(ref mut current_url) = sub_url {
                current_url.push('&');
                current_url.push_str(pair);
            }
        }
    }

    let url = sub_url?;
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return None;
    }
    Some((sub_name, url))
}

/// Shadowrocket-inspired macOS Desktop Widget geometry presets (`170x170`, `364x170`, `364x364`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopWidgetSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl DesktopWidgetSize {
    /// Logical `(width, height)` matching Apple Sonoma/Sequoia desktop widget metrics.
    pub const fn dimensions(self) -> (f32, f32) {
        match self {
            Self::Small => (170.0, 170.0),
            Self::Medium => (364.0, 170.0),
            Self::Large => (364.0, 364.0),
        }
    }

    pub const fn cycle_next(self) -> Self {
        match self {
            Self::Small => Self::Medium,
            Self::Medium => Self::Large,
            Self::Large => Self::Small,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }
}

/// Lossless model of `%APPDATA%/mihomo-party/config.yaml` (`IAppConfig`).
/// Unknown upstream fields are preserved via `extra` so switching between Electron and Rust never loses data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default)]
    pub core: CoreVariant,
    #[serde(default)]
    pub clash_rs_source: ClashRsRepoSource,
    #[serde(default)]
    pub clash_rs_quic_cc: ClashRsQuicCcPreset,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enable_smart_core: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub enable_smart_override: bool,
    #[serde(
        rename = "smartCoreUseLightGBM",
        alias = "smartCoreUseLightGbm",
        default = "default_true",
        deserialize_with = "deserialize_null_true"
    )]
    pub smart_core_use_light_gbm: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub smart_core_collect_data: bool,
    #[serde(default)]
    pub smart_core_strategy: SmartCoreStrategy,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub silent_start: bool,
    #[serde(default)]
    pub app_theme: ThemeMode,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub use_window_frame: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub show_floating_window: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub disable_tray: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_close_connection: bool,
    #[serde(
        default = "default_delay_test_url",
        deserialize_with = "deserialize_delay_test_url"
    )]
    pub delay_test_url: String,
    #[serde(
        default = "default_delay_test_timeout",
        deserialize_with = "deserialize_delay_test_timeout"
    )]
    pub delay_test_timeout: u32,
    #[serde(
        default = "default_delay_test_concurrency",
        deserialize_with = "deserialize_delay_test_concurrency"
    )]
    pub delay_test_concurrency: usize,
    #[serde(
        default = "default_subscription_timeout",
        deserialize_with = "deserialize_subscription_timeout"
    )]
    pub subscription_timeout: u64,
    #[serde(default)]
    pub language: AppLanguage,
    #[serde(
        default = "default_sider_width",
        deserialize_with = "deserialize_sider_width"
    )]
    pub sider_width: f32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hide_unavailable_proxies: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub sys_proxy: SysProxyConfig,
    /// Rust Native Edition specific option: release GPU window when hidden to tray for ~8MB idle RAM.
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub release_window_on_close: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub network_latency_targets: Vec<NetworkLatencyTarget>,
    #[serde(rename = "networkIPProvider", default)]
    pub network_ip_provider: IpProviderKind,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub proxy_in_tray: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub show_current_proxy_in_tray: bool,
    #[serde(
        default = "default_tray_group_style",
        deserialize_with = "deserialize_tray_group_style"
    )]
    pub tray_proxy_group_style: String,
    #[serde(
        default = "default_trigger_window_behavior",
        deserialize_with = "deserialize_trigger_window_behavior"
    )]
    pub trigger_main_window_behavior: String,
    #[serde(
        default = "default_env_types",
        deserialize_with = "deserialize_env_types"
    )]
    pub env_type: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub control_dns: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub use_nameserver_policy: bool,
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub dns_fake_ip_bypass: Vec<String>,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub control_sniff: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_close_connection_only_group: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub disable_app_log: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_check_update: bool,
    #[serde(default, deserialize_with = "deserialize_update_check_interval")]
    pub update_check_interval: UpdateCheckInterval,
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub ignored_update_version: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub github_proxy: String,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub spin_floating_icon: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specific_core_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clash_rs_pinned_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_launched_app_version: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub disable_animations: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub show_desktop_widget: bool,
    #[serde(default, deserialize_with = "deserialize_desktop_widget_size")]
    pub desktop_widget_size: DesktopWidgetSize,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub desktop_widget_pin_desktop: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub desktop_widget_locked: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

const fn default_true() -> bool {
    true
}
fn default_delay_test_url() -> String {
    "https://www.gstatic.com/generate_204".to_string()
}
const fn default_delay_test_timeout() -> u32 {
    5000
}
const fn default_delay_test_concurrency() -> usize {
    32
}
const fn default_subscription_timeout() -> u64 {
    30_000
}
const fn default_sider_width() -> f32 {
    220.0
}
fn default_tray_group_style() -> String {
    "default".to_string()
}
fn default_trigger_window_behavior() -> String {
    "show".to_string()
}
fn default_env_types() -> Vec<String> {
    if cfg!(windows) {
        vec![
            "powershell".to_string(),
            "cmd".to_string(),
            "bash".to_string(),
        ]
    } else {
        vec!["bash".to_string(), "fish".to_string()]
    }
}

fn deserialize_tray_group_style<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_tray_group_style))
}
fn deserialize_trigger_window_behavior<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_trigger_window_behavior))
}
fn deserialize_env_types<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?
        .filter(|v| !v.is_empty())
        .unwrap_or_else(default_env_types))
}

fn deserialize_delay_test_url<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_delay_test_url))
}
fn deserialize_delay_test_timeout<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| v > 0)
        .map(|v| v.min(u32::MAX as u64) as u32)
        .unwrap_or_else(default_delay_test_timeout))
}
fn deserialize_delay_test_concurrency<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| v > 0)
        .map(|v| v.min(256) as usize)
        .unwrap_or_else(default_delay_test_concurrency))
}
fn deserialize_subscription_timeout<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u64, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| v > 0)
        .unwrap_or_else(default_subscription_timeout))
}
fn deserialize_sider_width<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<f32, D::Error> {
    let val = Option::<f32>::deserialize(deserializer).unwrap_or(None);
    Ok(val
        .filter(|v| v.is_finite() && *v >= 120.0)
        .unwrap_or_else(default_sider_width))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateCheckInterval {
    #[default]
    Hourly,
    SixHours,
    Daily,
    Weekly,
    Never,
}

impl UpdateCheckInterval {
    pub const ALL: &'static [Self] = &[
        Self::Hourly,
        Self::SixHours,
        Self::Daily,
        Self::Weekly,
        Self::Never,
    ];

    pub const fn as_duration(self) -> Option<std::time::Duration> {
        match self {
            Self::Hourly => Some(std::time::Duration::from_secs(3600)),
            Self::SixHours => Some(std::time::Duration::from_secs(6 * 3600)),
            Self::Daily => Some(std::time::Duration::from_secs(24 * 3600)),
            Self::Weekly => Some(std::time::Duration::from_secs(7 * 24 * 3600)),
            Self::Never => None,
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Hourly => "每小时",
            Self::SixHours => "每 6 小时",
            Self::Daily => "每天",
            Self::Weekly => "每周",
            Self::Never => "永不检查",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Hourly => "Every hour",
            Self::SixHours => "Every 6h",
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
            Self::Never => "Never",
        }
    }
}

fn deserialize_update_check_interval<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<UpdateCheckInterval, D::Error> {
    let raw = Option::<String>::deserialize(deserializer).unwrap_or(None);
    Ok(match raw.as_deref().map(str::trim) {
        Some(s)
            if s.eq_ignore_ascii_case("6h")
                || s.eq_ignore_ascii_case("six-hours")
                || s.eq_ignore_ascii_case("six_hours") =>
        {
            UpdateCheckInterval::SixHours
        }
        Some(s)
            if s.eq_ignore_ascii_case("1d")
                || s.eq_ignore_ascii_case("24h")
                || s.eq_ignore_ascii_case("daily") =>
        {
            UpdateCheckInterval::Daily
        }
        Some(s)
            if s.eq_ignore_ascii_case("1w")
                || s.eq_ignore_ascii_case("7d")
                || s.eq_ignore_ascii_case("weekly") =>
        {
            UpdateCheckInterval::Weekly
        }
        Some(s)
            if s.eq_ignore_ascii_case("never")
                || s.eq_ignore_ascii_case("off")
                || s.eq_ignore_ascii_case("none") =>
        {
            UpdateCheckInterval::Never
        }
        _ => UpdateCheckInterval::Hourly,
    })
}

fn deserialize_desktop_widget_size<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<DesktopWidgetSize, D::Error> {
    let raw = Option::<String>::deserialize(deserializer).unwrap_or(None);
    Ok(match raw.as_deref().map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("small") => DesktopWidgetSize::Small,
        Some(s) if s.eq_ignore_ascii_case("large") => DesktopWidgetSize::Large,
        _ => DesktopWidgetSize::Medium,
    })
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            core: CoreVariant::ClashRs,
            clash_rs_source: ClashRsRepoSource::Fork,
            clash_rs_quic_cc: ClashRsQuicCcPreset::Standard,
            enable_smart_core: false,
            enable_smart_override: true,
            smart_core_use_light_gbm: true,
            smart_core_collect_data: false,
            smart_core_strategy: SmartCoreStrategy::StickySessions,
            silent_start: false,
            app_theme: ThemeMode::System,
            use_window_frame: false,
            show_floating_window: false,
            disable_tray: false,
            auto_close_connection: true,
            delay_test_url: default_delay_test_url(),
            delay_test_timeout: default_delay_test_timeout(),
            delay_test_concurrency: default_delay_test_concurrency(),
            subscription_timeout: default_subscription_timeout(),
            language: AppLanguage::ZhCn,
            sider_width: default_sider_width(),
            hide_unavailable_proxies: false,
            sys_proxy: SysProxyConfig::default(),
            release_window_on_close: true,
            network_latency_targets: Vec::new(),
            network_ip_provider: IpProviderKind::default(),
            proxy_in_tray: true,
            show_current_proxy_in_tray: false,
            tray_proxy_group_style: default_tray_group_style(),
            trigger_main_window_behavior: default_trigger_window_behavior(),
            env_type: default_env_types(),
            control_dns: false,
            use_nameserver_policy: false,
            dns_fake_ip_bypass: Vec::new(),
            control_sniff: true,
            auto_close_connection_only_group: true,
            disable_app_log: false,
            auto_check_update: true,
            update_check_interval: UpdateCheckInterval::Hourly,
            ignored_update_version: String::new(),
            github_proxy: String::new(),
            spin_floating_icon: true,
            specific_core_version: None,
            clash_rs_pinned_version: None,
            last_launched_app_version: None,
            disable_animations: false,
            show_desktop_widget: false,
            desktop_widget_size: DesktopWidgetSize::Medium,
            desktop_widget_pin_desktop: false,
            desktop_widget_locked: false,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct TunConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(
        default = "default_tun_stack",
        deserialize_with = "deserialize_tun_stack"
    )]
    pub stack: String,
    #[serde(default = "default_tun_mtu", deserialize_with = "deserialize_tun_mtu")]
    pub mtu: u32,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_route: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_detect_interface: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub strict_route: bool,
    #[serde(
        default = "default_dns_hijack",
        deserialize_with = "deserialize_dns_hijack"
    )]
    pub dns_hijack: Vec<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub route_exclude_address: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_tun_stack() -> String {
    "mixed".to_string()
}
const fn default_tun_mtu() -> u32 {
    1500
}
fn default_dns_hijack() -> Vec<String> {
    vec!["any:53".to_string()]
}
fn deserialize_tun_stack<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_tun_stack))
}
fn deserialize_tun_mtu<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| (576..=65535).contains(&v))
        .map(|v| v as u32)
        .unwrap_or_else(default_tun_mtu))
}
fn deserialize_dns_hijack<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_else(default_dns_hijack))
}

impl Default for TunConfig {
    fn default() -> Self {
        Self {
            enable: false,
            device: None,
            stack: default_tun_stack(),
            mtu: default_tun_mtu(),
            auto_route: true,
            auto_detect_interface: true,
            strict_route: false,
            dns_hijack: default_dns_hijack(),
            route_exclude_address: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MihomoDnsConfig {
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub enable: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ipv6: bool,
    #[serde(
        default = "default_dns_enhanced_mode",
        deserialize_with = "deserialize_dns_enhanced_mode"
    )]
    pub enhanced_mode: String,
    #[serde(
        default = "default_fake_ip_range",
        deserialize_with = "deserialize_fake_ip_range"
    )]
    pub fake_ip_range: String,
    #[serde(
        default = "default_fake_ip_filter",
        deserialize_with = "deserialize_fake_ip_filter"
    )]
    pub fake_ip_filter: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub respect_rules: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub use_hosts: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub use_system_hosts: bool,
    #[serde(
        default = "default_bootstrap_ns",
        deserialize_with = "deserialize_bootstrap_ns"
    )]
    pub default_nameserver: Vec<String>,
    #[serde(default = "default_main_ns", deserialize_with = "deserialize_main_ns")]
    pub nameserver: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub direct_nameserver: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub proxy_server_nameserver: Vec<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_nameserver_policy",
        serialize_with = "serialize_nameserver_policy",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub nameserver_policy: BTreeMap<String, Vec<String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn deserialize_nameserver_policy<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Vec<String>>, D::Error> {
    let raw = Option::<BTreeMap<String, serde_yaml_ng::Value>>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    let Some(map) = raw else {
        return Ok(out);
    };
    for (k, v) in map {
        let key = k.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let vals: Vec<String> = match v {
            serde_yaml_ng::Value::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    Vec::new()
                } else {
                    vec![t.to_string()]
                }
            }
            serde_yaml_ng::Value::Sequence(seq) => seq
                .into_iter()
                .filter_map(|item| match item {
                    serde_yaml_ng::Value::String(s) => {
                        let t = s.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        if !vals.is_empty() {
            out.insert(key, vals);
        }
    }
    Ok(out)
}

fn serialize_nameserver_policy<S: serde::Serializer>(
    policy: &BTreeMap<String, Vec<String>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(Some(policy.len()))?;
    for (k, vals) in policy {
        if vals.len() == 1 {
            map.serialize_entry(k, &vals[0])?;
        } else {
            map.serialize_entry(k, vals)?;
        }
    }
    map.end()
}

fn default_dns_enhanced_mode() -> String {
    "fake-ip".to_string()
}
fn default_fake_ip_range() -> String {
    "198.18.0.1/16".to_string()
}
fn default_fake_ip_filter() -> Vec<String> {
    vec![
        "*.lan".to_string(),
        "*.local".to_string(),
        "+.msftconnecttest.com".to_string(),
        "+.msftncsi.com".to_string(),
    ]
}
fn default_bootstrap_ns() -> Vec<String> {
    vec!["223.5.5.5".to_string(), "119.29.29.29".to_string()]
}
fn default_main_ns() -> Vec<String> {
    vec![
        "https://doh.pub/dns-query".to_string(),
        "https://dns.alidns.com/dns-query".to_string(),
    ]
}
fn deserialize_dns_enhanced_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_dns_enhanced_mode))
}
fn deserialize_fake_ip_range<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_fake_ip_range))
}
fn deserialize_fake_ip_filter<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_else(default_fake_ip_filter))
}
fn deserialize_bootstrap_ns<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_else(default_bootstrap_ns))
}
fn deserialize_main_ns<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_else(default_main_ns))
}

impl Default for MihomoDnsConfig {
    fn default() -> Self {
        Self {
            enable: true,
            ipv6: false,
            enhanced_mode: default_dns_enhanced_mode(),
            fake_ip_range: default_fake_ip_range(),
            fake_ip_filter: default_fake_ip_filter(),
            respect_rules: false,
            use_hosts: true,
            use_system_hosts: true,
            default_nameserver: default_bootstrap_ns(),
            nameserver: default_main_ns(),
            direct_nameserver: Vec::new(),
            proxy_server_nameserver: Vec::new(),
            nameserver_policy: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MihomoSnifferConfig {
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub enable: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub parse_pure_ip: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub force_dns_mapping: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub override_destination: bool,
    #[serde(
        default = "default_skip_domain",
        deserialize_with = "deserialize_skip_domain"
    )]
    pub skip_domain: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub force_domain: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_skip_domain() -> Vec<String> {
    vec!["Mijia Cloud".to_string(), "+.push.apple.com".to_string()]
}
fn deserialize_skip_domain<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_else(default_skip_domain))
}

impl Default for MihomoSnifferConfig {
    fn default() -> Self {
        Self {
            enable: true,
            parse_pure_ip: true,
            force_dns_mapping: true,
            override_destination: false,
            skip_domain: default_skip_domain(),
            force_domain: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Lossless model of `%APPDATA%/mihomo-party/mihomo.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ControledMihomoConfig {
    #[serde(
        default = "default_mixed_port",
        deserialize_with = "deserialize_mixed_port"
    )]
    pub mixed_port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub socks_port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub redir_port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub tproxy_port: u16,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allow_lan: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ipv6: bool,
    #[serde(default)]
    pub mode: OutboundMode,
    #[serde(
        default = "default_log_level",
        deserialize_with = "deserialize_log_level"
    )]
    pub log_level: String,
    #[serde(default)]
    pub external_controller: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub unified_delay: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub tcp_concurrent: bool,
    #[serde(default)]
    pub find_process_mode: FindProcessMode,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tun: TunConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<MihomoDnsConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sniffer: Option<MihomoSnifferConfig>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

const fn default_mixed_port() -> u16 {
    7890
}
fn default_log_level() -> String {
    "info".to_string()
}
fn deserialize_port_u16<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .and_then(|v| u16::try_from(v).ok())
        .unwrap_or(0))
}
fn deserialize_mixed_port<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(default_mixed_port()),
        Some(ref v) => Ok(value_to_u64_lossy(v)
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or_else(default_mixed_port)),
    }
}
fn deserialize_log_level<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_log_level))
}

impl Default for ControledMihomoConfig {
    fn default() -> Self {
        Self {
            mixed_port: default_mixed_port(),
            socks_port: 0,
            port: 0,
            redir_port: 0,
            tproxy_port: 0,
            allow_lan: false,
            ipv6: false,
            mode: OutboundMode::Rule,
            log_level: default_log_level(),
            external_controller: None,
            secret: None,
            unified_delay: true,
            tcp_concurrent: true,
            find_process_mode: FindProcessMode::Always,
            tun: TunConfig::default(),
            dns: None,
            sniffer: None,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionUserInfo {
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub upload: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub download: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub total: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_opt_u64")]
    pub expire: Option<u64>,
}

impl SubscriptionUserInfo {
    /// Parses standard Clash `subscription-userinfo` HTTP header:
    /// `upload=1234; download=5678; total=107374182400; expire=1799999999`
    pub fn parse_header(header_val: &str) -> Option<Self> {
        let mut info = Self::default();
        let mut matched_any = false;
        for segment in header_val.split(';') {
            let trimmed = segment.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val_str = v.trim();
                match key.as_str() {
                    "upload" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.upload = n;
                            matched_any = true;
                        }
                    }
                    "download" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.download = n;
                            matched_any = true;
                        }
                    }
                    "total" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.total = n;
                            matched_any = true;
                        }
                    }
                    "expire" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            if n > 0 {
                                info.expire = Some(n);
                            }
                            matched_any = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        matched_any.then_some(info)
    }
}

/// Upstream Clash Party supports either numeric minutes (`60`) or a 5-field Cron expression (`"0 */6 * * *"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProfileInterval {
    Minutes(u64),
    Cron(String),
}

fn deserialize_opt_profile_interval<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ProfileInterval>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else if let Ok(mins) = trimmed.parse::<u64>() {
                Ok(Some(ProfileInterval::Minutes(mins)))
            } else if let Ok(f) = trimmed.parse::<f64>() {
                if f.is_finite() && f > 0.0 {
                    Ok(Some(ProfileInterval::Minutes((f.ceil() as u64).max(1))))
                } else {
                    Ok(Some(ProfileInterval::Minutes(0)))
                }
            } else {
                Ok(Some(ProfileInterval::Cron(s)))
            }
        }
        Some(serde_yaml_ng::Value::Number(ref n)) => {
            if let Some(u) = n.as_u64() {
                Ok(Some(ProfileInterval::Minutes(u)))
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f > 0.0 {
                    Ok(Some(ProfileInterval::Minutes((f.ceil() as u64).max(1))))
                } else {
                    Ok(None)
                }
            } else {
                Ok(None)
            }
        }
        Some(ref v) => Ok(value_to_u64_lossy(v).map(ProfileInterval::Minutes)),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileItem {
    #[serde(deserialize_with = "deserialize_flexible_id")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(
        rename = "type",
        default = "default_profile_type",
        deserialize_with = "deserialize_profile_type"
    )]
    pub profile_type: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_profile_interval"
    )]
    pub interval: Option<ProfileInterval>,
    #[serde(default, deserialize_with = "deserialize_tolerant_opt_u64")]
    pub updated: Option<u64>,
    #[serde(default, skip_serializing)]
    pub extra_info: Option<SubscriptionUserInfo>,
    #[serde(rename = "extra", skip_serializing_if = "Option::is_none", default)]
    pub sub_info: Option<SubscriptionUserInfo>,
    #[serde(
        rename = "override",
        default,
        deserialize_with = "deserialize_flexible_id_vec"
    )]
    pub overrides: Vec<String>,
    #[serde(flatten)]
    pub unknown: BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_profile_type() -> String {
    "remote".to_string()
}

fn deserialize_profile_type<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_profile_type))
}

impl ProfileItem {
    pub fn effective_sub_info(&self) -> Option<&SubscriptionUserInfo> {
        self.sub_info.as_ref().or(self.extra_info.as_ref())
    }

    /// Reads upstream Electron `autoUpdate` flag from preserved YAML fields (`false` when absent).
    pub fn auto_update_enabled(&self) -> bool {
        match self.unknown.get("autoUpdate") {
            Some(serde_yaml_ng::Value::Bool(b)) => *b,
            Some(serde_yaml_ng::Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileConfig {
    #[serde(default, deserialize_with = "deserialize_opt_flexible_id")]
    pub current: Option<String>,
    #[serde(default, deserialize_with = "deserialize_non_null_vec")]
    pub items: Vec<ProfileItem>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideItem {
    #[serde(deserialize_with = "deserialize_flexible_id")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(
        rename = "type",
        default = "default_override_type",
        deserialize_with = "deserialize_override_type"
    )]
    pub override_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(
        default = "default_override_ext",
        deserialize_with = "deserialize_override_ext"
    )]
    pub ext: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub global: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_tolerant_opt_u64"
    )]
    pub updated: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_override_type() -> String {
    "local".to_string()
}

fn deserialize_override_type<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_override_type))
}

fn default_override_ext() -> String {
    "yaml".to_string()
}

fn deserialize_override_ext<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_override_ext))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<OverrideItem>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowSavedState {
    #[serde(default = "default_win_width")]
    pub width: u32,
    #[serde(default = "default_win_height")]
    pub height: u32,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub is_maximized: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

const fn default_win_width() -> u32 {
    1080
}
const fn default_win_height() -> u32 {
    740
}

impl Default for WindowSavedState {
    fn default() -> Self {
        Self {
            width: default_win_width(),
            height: default_win_height(),
            x: None,
            y: None,
            is_maximized: false,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FloatingWindowSavedState {
    #[serde(default = "default_pill_width")]
    pub width: u32,
    #[serde(default = "default_pill_height")]
    pub height: u32,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

const fn default_pill_width() -> u32 {
    148
}
const fn default_pill_height() -> u32 {
    44
}

impl Default for FloatingWindowSavedState {
    fn default() -> Self {
        Self {
            width: default_pill_width(),
            height: default_pill_height(),
            x: None,
            y: None,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopWidgetSavedState {
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

/// Action dispatched by the macOS Desktop Widget, WidgetKit `AppIntent`, or
/// `clash-macaron://widget/...` URL scheme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WidgetAction {
    /// Mirrors Shadowrocket's main power switch: turns off SysProxy+TUN when either is active,
    /// otherwise enables SysProxy.
    TogglePrimaryProxy,
    ToggleSysProxy,
    ToggleTun,
    SetMode {
        mode: OutboundMode,
    },
    SelectProxy {
        group: String,
        proxy: String,
    },
    TestGroupDelay {
        group: String,
    },
    TestNodeDelay {
        group: String,
        node: String,
    },
    OpenMainWindow,
}

impl WidgetAction {
    pub const fn wakes_main_window(&self) -> bool {
        matches!(self, Self::OpenMainWindow)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyNodeView {
    pub name: String,
    pub proxy_type: String,
    pub alive: bool,
    pub delay_ms: Option<u32>,
    pub udp: bool,
    pub smart_weight: Option<f64>,
    #[serde(default)]
    pub provider_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyProviderView {
    pub name: String,
    pub vehicle_type: String,
    pub node_count: usize,
    pub updated_at: String,
    pub sub_info: Option<SubscriptionUserInfo>,
    pub updating: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuleProviderView {
    pub name: String,
    pub behavior: String,
    pub format: String,
    pub vehicle_type: String,
    pub rule_count: usize,
    pub updated_at: String,
    pub updating: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyGroupView {
    pub name: String,
    pub group_type: String,
    pub now: String,
    pub all: Vec<ProxyNodeView>,
    pub hidden: bool,
    pub testing: bool,
    #[serde(default)]
    pub tested_count: usize,
    #[serde(default)]
    pub total_test_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoreUpdateSnapshot {
    pub checking: bool,
    pub upgrading: bool,
    pub latest_stable: Option<String>,
    pub latest_clash_rs: Option<String>,
    pub latest_alpha: Option<String>,
    pub latest_smart: Option<String>,
    pub clash_rs_installed: bool,
    pub installing_clash_rs: bool,
    pub tags_loading: bool,
    pub available_tags: Vec<String>,
    pub installing_tag: Option<String>,
    pub specific_version: Option<String>,
    pub clash_rs_tags_loading: bool,
    pub clash_rs_tags_source: Option<ClashRsRepoSource>,
    pub clash_rs_available_tags: Vec<String>,
    pub clash_rs_installing_tag: Option<String>,
    pub clash_rs_pinned_version: Option<String>,
    pub status_channel: Option<CoreVariant>,
    pub status_message: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AppUpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Verifying,
    Installing,
    ReadyManual,
    Error,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppUpdateSnapshot {
    pub status: AppUpdateStatus,
    pub latest_version: Option<String>,
    pub release_tag: Option<String>,
    pub release_date: Option<String>,
    pub release_url: Option<String>,
    pub release_notes: Option<String>,
    pub asset_name: Option<String>,
    pub asset_size: u64,
    pub downloaded_bytes: u64,
    pub downloaded_path: Option<PathBuf>,
    pub sha256_verified: bool,
    pub status_message: Option<String>,
    pub last_error: Option<String>,
    pub popup_seq: u64,
    pub last_checked_unix_ms: u64,
    pub last_check_was_manual: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TrafficSample {
    pub up: u64,
    pub down: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct MemorySample {
    pub inuse: u64,
    pub oslimit: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionMetadata {
    #[serde(default)]
    pub network: String,
    #[serde(rename = "type", default)]
    pub conn_type: String,
    #[serde(rename = "sourceIP", alias = "sourceIp", default)]
    pub source_ip: String,
    #[serde(rename = "destinationIP", alias = "destinationIp", default)]
    pub destination_ip: String,
    #[serde(default)]
    pub source_port: String,
    #[serde(default)]
    pub destination_port: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub sniff_host: String,
    #[serde(default)]
    pub remote_destination: String,
    #[serde(default)]
    pub process: String,
    #[serde(default)]
    pub process_path: String,
    #[serde(default)]
    pub inbound_name: String,
    #[serde(rename = "destinationGeoIP", default)]
    pub destination_geo_ip: Vec<String>,
    #[serde(rename = "destinationIPASN", default)]
    pub destination_ip_asn: String,
}

impl ConnectionMetadata {
    pub fn display_target(&self) -> String {
        let host_part = if !self.host.is_empty() {
            self.host.as_str()
        } else if !self.sniff_host.is_empty() {
            self.sniff_host.as_str()
        } else if !self.destination_ip.is_empty() {
            self.destination_ip.as_str()
        } else {
            self.remote_destination.as_str()
        };
        if self.destination_port.is_empty() {
            host_part.to_string()
        } else {
            format!("{host_part}:{}", self.destination_port)
        }
    }

    /// Returns `process` if reported by Mihomo, falling back to the executable basename of `process_path`, or `"-"`.
    pub fn display_process(&self) -> &str {
        if !self.process.trim().is_empty() {
            return self.process.trim();
        }
        if !self.process_path.trim().is_empty() {
            if let Some(base) = self
                .process_path
                .trim()
                .rsplit(['/', '\\'])
                .find(|seg| !seg.is_empty())
            {
                return base;
            }
        }
        "-"
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionItem {
    pub id: String,
    #[serde(default)]
    pub metadata: ConnectionMetadata,
    #[serde(default)]
    pub upload: u64,
    #[serde(default)]
    pub download: u64,
    #[serde(default)]
    pub upload_speed: u64,
    #[serde(default)]
    pub download_speed: u64,
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub chains: Vec<String>,
    #[serde(default)]
    pub rule: String,
    #[serde(default)]
    pub rule_payload: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSnapshot {
    #[serde(default)]
    pub download_total: u64,
    #[serde(default)]
    pub upload_total: u64,
    #[serde(default)]
    pub connections: Vec<ConnectionItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleExtraInfo {
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub hit_count: u64,
    #[serde(default)]
    pub hit_at: String,
    #[serde(default)]
    pub miss_count: u64,
    #[serde(default)]
    pub miss_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuleItem {
    #[serde(default)]
    pub index: usize,
    #[serde(rename = "type", default)]
    pub rule_type: String,
    #[serde(default)]
    pub payload: String,
    #[serde(default)]
    pub proxy: String,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub extra: Option<RuleExtraInfo>,
}

/// Per-profile custom rule overlay file (`rules/{profile_id}.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileCustomRules {
    #[serde(default)]
    pub prepend: Vec<String>,
    #[serde(default)]
    pub append: Vec<String>,
    #[serde(default)]
    pub delete: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IpGeoInfo {
    pub provider: IpProviderKind,
    pub ip: String,
    pub country: Option<String>,
    pub country_code: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub timezone: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub asn: Option<u64>,
    pub org: Option<String>,
    pub isp: Option<String>,
    pub is_proxy: Option<bool>,
    pub is_vpn: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MihomoDnsAnswer {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub record_type: u16,
    #[serde(rename = "TTL", default)]
    pub ttl: u32,
    #[serde(default)]
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutePreviewQuery {
    pub host_or_ip: String,
    pub dst_port: u16,
    pub network: String,
    pub process_name: String,
}

impl Default for RoutePreviewQuery {
    fn default() -> Self {
        Self {
            host_or_ip: String::new(),
            dst_port: 443,
            network: "tcp".to_string(),
            process_name: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutePreviewOutcome {
    pub query_target: String,
    pub dst_port: u16,
    pub network: String,
    pub outbound_mode: OutboundMode,
    pub dns_answers: Vec<MihomoDnsAnswer>,
    pub resolved_ips: Vec<String>,
    pub dns_error: Option<String>,
    pub matched_rule_index: Option<usize>,
    pub matched_rule_type: String,
    pub matched_rule_payload: String,
    pub outbound_chain: Vec<String>,
    pub final_exit_node: String,
}

#[derive(Debug, Clone, Default)]
pub struct NetworkProbeSnapshot {
    pub ip_loading: bool,
    pub ip_error: Option<String>,
    pub ip_info: Option<IpGeoInfo>,
    pub latency_testing: bool,
    pub latency_results: BTreeMap<String, Option<u32>>,
    pub route_preview_loading: bool,
    pub route_preview_error: Option<String>,
    pub route_preview: Option<RoutePreviewOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warning,
    Error,
}

impl LogLevel {
    pub fn from_mihomo_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "debug" => Self::Debug,
            "warn" | "warning" => Self::Warning,
            "err" | "error" | "silent" => Self::Error,
            _ => Self::Info,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: String,
    pub level: LogLevel,
    pub payload: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToastMessage {
    pub id: u64,
    pub level: ToastLevel,
    pub text: String,
    pub created_unix_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResourceMetrics {
    /// Current GUI process total WorkingSet / RSS in bytes (includes shared OS/GPU driver DLL pages).
    pub gui_rss_bytes: u64,
    /// Current GUI process dedicated Private Working Set / anonymous resident memory in bytes
    /// (matches Windows Task Manager's primary "Memory" column).
    pub gui_private_bytes: u64,
    /// Mihomo core reported in-use memory in bytes.
    pub core_inuse_bytes: u64,
    /// Cold startup duration from `main()` entry to UI/tray ready in milliseconds.
    pub startup_ms: u64,
    /// Whether this binary is running in portable mode (`<exe_dir>/PORTABLE`).
    pub is_portable: bool,
    /// Whether the current process has administrative / root privileges for TUN.
    pub is_elevated: bool,
    /// Whether the UI is currently attached to an externally managed core process.
    #[serde(default)]
    pub attached_external: bool,
    /// Active IPC endpoint (`\\.\pipe\...`, `/tmp/...sock`, or `http://127.0.0.1:port`).
    pub ipc_endpoint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NavPage {
    #[default]
    Proxies,
    Profiles,
    Overrides,
    Connections,
    Rules,
    Network,
    TrafficLogs,
    Settings,
}

/// Commands dispatched asynchronously from the Native GUI / Tray / Command Palette to `cp-core`.
#[derive(Debug, Clone)]
pub enum CoreCommand {
    RefreshAll,
    RestartCore,
    SetOutboundMode(OutboundMode),
    SelectProxy {
        group: String,
        proxy: String,
    },
    UnfixProxy {
        group: String,
    },
    TestGroupDelay {
        group: String,
    },
    AutoSelectBestInGroup {
        group: String,
    },
    TestSingleProxyDelay {
        group: String,
        proxy: String,
    },
    ToggleSystemProxy(bool),
    ToggleTun(bool),
    ToggleAutoLaunch(bool),
    RequestAdminRestart,
    SwitchCoreVariant(CoreVariant),
    CheckCoreVersions,
    CheckCoreVersionFor(CoreVariant),
    UpgradeActiveCore,
    FetchMihomoTags,
    InstallSpecificCore {
        tag: String,
    },
    SetClashRsSource(ClashRsRepoSource),
    SetClashRsQuicCc(ClashRsQuicCcPreset),
    InstallClashRsCore,
    FetchClashRsTags {
        source: ClashRsRepoSource,
    },
    InstallClashRsTag {
        source: ClashRsRepoSource,
        tag: String,
    },
    CheckAppUpdate {
        manual: bool,
    },
    SetUpdateCheckInterval(UpdateCheckInterval),
    IgnoreUpdateVersion(Option<String>),
    DownloadAndInstallAppUpdate,
    OpenReleasePage,
    OpenDownloadedInstaller,
    FlushSmartCache,
    AddRemoteProfile {
        name: String,
        url: String,
    },
    ImportLocalProfile {
        name: String,
        source_path: PathBuf,
    },
    ActivateProfile {
        id: String,
    },
    UpdateProfile {
        id: String,
    },
    UpdateAllProfiles,
    DeleteProfile {
        id: String,
    },
    UpdateProfileMeta {
        id: String,
        name: String,
        url: Option<String>,
        auto_update: bool,
        interval: Option<ProfileInterval>,
        overrides: Vec<String>,
    },
    LoadProfileRawYaml {
        id: String,
    },
    SaveProfileRawYaml {
        id: String,
        yaml_content: String,
    },
    LoadProfileCustomRules {
        id: String,
    },
    SaveProfileCustomRules {
        id: String,
        rules: ProfileCustomRules,
    },
    LoadRuntimeConfigYaml,
    AddQuickRule {
        rule_type: String,
        payload: String,
        target: String,
    },
    SetRuleDisabled {
        index: usize,
        disabled: bool,
    },
    SetFindProcessMode(FindProcessMode),
    SetTcpConcurrent(bool),
    RunNetworkLatencyProbe,
    AddNetworkLatencyTarget(NetworkLatencyTarget),
    RemoveNetworkLatencyTarget {
        url: String,
    },
    RunExitIpProbe(Option<IpProviderKind>),
    PreviewRoute(RoutePreviewQuery),
    AddLocalOverride {
        name: String,
        content: String,
    },
    AddRemoteOverride {
        name: String,
        url: String,
    },
    UpdateRemoteOverride {
        id: String,
    },
    ToggleGlobalOverride {
        id: String,
        global: bool,
    },
    DeleteOverride {
        id: String,
    },
    LoadOverrideContent {
        id: String,
    },
    SaveOverrideContent {
        id: String,
        content: String,
    },
    UpdateProxyProvider {
        name: String,
    },
    UpdateAllProxyProviders,
    UpdateRuleProvider {
        name: String,
    },
    UpdateAllRuleProviders,
    UpdateGeoData,
    CloseConnection(String),
    CloseAllConnections,
    UpdatePorts {
        mixed_port: u16,
        socks_port: u16,
        http_port: u16,
        allow_lan: bool,
    },
    UpdateSysProxySettings {
        enable: bool,
        mode: String,
        host: Option<String>,
        bypass: Vec<String>,
        pac_script: Option<String>,
    },
    UpdateTunSettings {
        enable: bool,
        stack: String,
        mtu: u32,
        auto_route: bool,
        strict_route: bool,
        auto_detect_interface: bool,
        dns_hijack: Vec<String>,
        route_exclude_address: Vec<String>,
    },
    UpdateDnsSnifferSettings {
        control_dns: bool,
        use_nameserver_policy: bool,
        dns_fake_ip_bypass: Vec<String>,
        dns: Box<MihomoDnsConfig>,
        control_sniff: bool,
        sniffer: MihomoSnifferConfig,
    },
    ResetWindowsFirewall,
    UpdateAppPreferences {
        theme: ThemeMode,
        language: AppLanguage,
        silent_start: bool,
        use_window_frame: bool,
        show_floating_window: bool,
        spin_floating_icon: bool,
        show_desktop_widget: bool,
        desktop_widget_size: DesktopWidgetSize,
        desktop_widget_pin_desktop: bool,
        desktop_widget_locked: bool,
        release_window_on_close: bool,
        hide_unavailable_proxies: bool,
        disable_animations: bool,
        auto_check_update: bool,
        github_proxy: String,
        enable_smart_override: bool,
        smart_use_light_gbm: bool,
        smart_collect_data: bool,
        smart_strategy: SmartCoreStrategy,
        delay_test_url: String,
        delay_test_timeout: u32,
        delay_test_concurrency: usize,
    },
    ExecuteWidgetAction(WidgetAction),
    ClearLogs,
    DismissToast(u64),
    OpenDataDir,
    OpenDirectory(OpenDirTarget),
    QuitWithoutCore,
    RestartApp,
    Shutdown,
}

/// Shared immutable-snapshot state read by `cp-ui` at 60 FPS without blocking on network/disk I/O.
/// Heavy collections are wrapped in [`Arc`] so per-frame snapshot cloning performs zero heap allocations.
#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub display_version: String,
    pub upstream_version: String,
    pub release_repo: String,
    pub core_version: String,
    pub core_running: bool,
    pub active_core_path: Option<PathBuf>,
    pub auto_launch_enabled: bool,
    pub data_dir: PathBuf,
    pub app_config: AppConfig,
    pub mihomo_config: ControledMihomoConfig,
    pub profiles: ProfileConfig,
    pub overrides: OverrideConfig,
    pub groups: Arc<Vec<ProxyGroupView>>,
    pub groups_structure_epoch: u64,
    pub delay_update_seq: u64,
    pub proxy_providers: Arc<Vec<ProxyProviderView>>,
    pub rule_providers: Arc<Vec<RuleProviderView>>,
    pub connections: Arc<ConnectionSnapshot>,
    pub closed_connections: Arc<VecDeque<ConnectionItem>>,
    pub rules: Arc<Vec<RuleItem>>,
    pub traffic_current: TrafficSample,
    pub traffic_history: VecDeque<TrafficSample>,
    pub logs: Arc<VecDeque<LogEntry>>,
    pub metrics: ResourceMetrics,
    pub network_probe: NetworkProbeSnapshot,
    pub core_update: CoreUpdateSnapshot,
    pub app_update: AppUpdateSnapshot,
    pub editing_profile_id: Option<String>,
    pub editing_profile_yaml: Arc<String>,
    pub editing_profile_revision: u64,
    pub editing_profile_loading: bool,
    pub editing_profile_saving: bool,
    pub custom_rules_profile_id: Option<String>,
    pub custom_rules: ProfileCustomRules,
    pub custom_rules_revision: u64,
    pub custom_rules_loading: bool,
    pub editing_override_id: Option<String>,
    pub editing_override_yaml: Arc<String>,
    pub editing_override_revision: u64,
    pub editing_override_loading: bool,
    pub editing_override_saving: bool,
    pub runtime_config_yaml: Arc<String>,
    pub runtime_config_revision: u64,
    pub runtime_config_loading: bool,
    pub toasts: Vec<ToastMessage>,
    pub show_window_requested: bool,
    pub hide_window_requested: bool,
    pub open_command_palette_requested: bool,
    pub quit_requested: bool,
}

impl UiSnapshot {
    /// Returns `true` when TUN is configured as enabled but the active managed core lacks OS
    /// privileges to create a virtual network interface (exact check on macOS/Windows).
    pub const fn tun_pending_auth_for_os(&self, exact_auth_platform: bool) -> bool {
        exact_auth_platform
            && self.mihomo_config.tun.enable
            && !self.metrics.is_elevated
            && !self.metrics.attached_external
    }

    /// Returns `true` when TUN is enabled in config but pending authorization (not running).
    pub const fn tun_pending_auth(&self) -> bool {
        self.tun_pending_auth_for_os(cfg!(any(target_os = "macos", windows)))
    }

    /// Returns `true` when TUN is both configured as enabled and authorized to run.
    pub const fn effective_tun_active(&self) -> bool {
        self.mihomo_config.tun.enable && !self.tun_pending_auth()
    }
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            display_version: "2.0.6.2".to_string(),
            upstream_version: "2.0.6".to_string(),
            release_repo: "nix18/clash-macaron".to_string(),
            core_version: String::new(),
            core_running: false,
            active_core_path: None,
            auto_launch_enabled: false,
            data_dir: PathBuf::new(),
            app_config: AppConfig::default(),
            mihomo_config: ControledMihomoConfig::default(),
            profiles: ProfileConfig::default(),
            overrides: OverrideConfig::default(),
            groups: Arc::new(Vec::new()),
            groups_structure_epoch: 0,
            delay_update_seq: 0,
            proxy_providers: Arc::new(Vec::new()),
            rule_providers: Arc::new(Vec::new()),
            connections: Arc::new(ConnectionSnapshot::default()),
            closed_connections: Arc::new(VecDeque::new()),
            rules: Arc::new(Vec::new()),
            traffic_current: TrafficSample::default(),
            traffic_history: VecDeque::with_capacity(64),
            logs: Arc::new(VecDeque::with_capacity(512)),
            metrics: ResourceMetrics::default(),
            network_probe: NetworkProbeSnapshot::default(),
            core_update: CoreUpdateSnapshot::default(),
            app_update: AppUpdateSnapshot::default(),
            editing_profile_id: None,
            editing_profile_yaml: Arc::new(String::new()),
            editing_profile_revision: 0,
            editing_profile_loading: false,
            editing_profile_saving: false,
            custom_rules_profile_id: None,
            custom_rules: ProfileCustomRules::default(),
            custom_rules_revision: 0,
            custom_rules_loading: false,
            editing_override_id: None,
            editing_override_yaml: Arc::new(String::new()),
            editing_override_revision: 0,
            editing_override_loading: false,
            editing_override_saving: false,
            runtime_config_yaml: Arc::new(String::new()),
            runtime_config_revision: 0,
            runtime_config_loading: false,
            toasts: Vec::new(),
            show_window_requested: false,
            hide_window_requested: false,
            open_command_palette_requested: false,
            quit_requested: false,
        }
    }
}

/// Human-readable byte formatter (`1.25 MB`, `842 KB`, `512 B`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Human-readable throughput formatter (`12.4 MB/s`, `0 B/s`).
pub fn format_speed(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

/// Normalizes a core version string (from `GET /version`, `-v` smoke test, or release tag)
/// for equality and ordering comparisons across Mihomo Stable / Alpha / Smart and Clash RS.
pub fn normalize_core_version(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let mut s = lower.as_str();
    loop {
        if let Some(rest) = s.strip_prefix("mihomo ") {
            s = rest.trim();
        } else if let Some(rest) = s
            .strip_prefix("clash-rs ")
            .or_else(|| s.strip_prefix("clash-rs-"))
            .or_else(|| s.strip_prefix("clash-rs/"))
        {
            s = rest.trim();
        } else if let Some(rest) = s.strip_prefix("meta ") {
            s = rest.trim();
        } else {
            break;
        }
    }
    let token = s.split_whitespace().next().unwrap_or("");
    token
        .strip_prefix("smart-")
        .unwrap_or(token)
        .trim_start_matches('v')
        .to_string()
}

/// Returns `true` when `active` and `remote` normalize to the same non-empty core version token.
pub fn core_versions_match(active: &str, remote: &str) -> bool {
    let a = normalize_core_version(active);
    let r = normalize_core_version(remote);
    !a.is_empty() && a != "unknown" && a == r
}

/// Parses a 3- or 4-part numeric core version tuple `(major, minor, patch, rev, is_stable)`.
pub fn parse_core_version_tuple(raw: &str) -> Option<(u32, u32, u32, u32, bool)> {
    let norm = normalize_core_version(raw);
    if norm.is_empty() {
        return None;
    }
    let before_build = norm.split(['+', ' ']).next().unwrap_or("").trim();
    let is_prerelease = before_build.contains('-');
    let numeric = before_build.split('-').next().unwrap_or("").trim();
    let mut parts = numeric.split('.').map(|p| p.parse::<u32>().ok());
    let (Some(Some(major)), Some(Some(minor)), Some(Some(patch))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let rev = match parts.next() {
        Some(Some(r)) => r,
        Some(None) => return None,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, rev, !is_prerelease))
}

/// Compares two semantic core version tuples when both parse as 3- or 4-part numeric versions.
pub fn compare_core_version_tuple(active: &str, remote: &str) -> Option<std::cmp::Ordering> {
    let a = parse_core_version_tuple(active)?;
    let r = parse_core_version_tuple(remote)?;
    Some(a.cmp(&r))
}

/// Returns `true` when `active` is already up to date with `remote`.
/// When `allow_newer_tuple` is `true` (Mihomo Stable/Alpha/Smart), a strictly higher numeric
/// semver tuple is also considered up to date; when `false` (e.g. Clash RS Fork vs Official
/// source switches), only an exact normalized version match counts.
pub fn is_core_version_up_to_date(active: &str, remote: &str, allow_newer_tuple: bool) -> bool {
    let a = normalize_core_version(active);
    let r = normalize_core_version(remote);
    if a.is_empty() || r.is_empty() || a == "unknown" || r == "unknown" {
        return false;
    }
    if a == r {
        return true;
    }
    if allow_newer_tuple {
        if let Some(ord) = compare_core_version_tuple(&a, &r) {
            return ord == std::cmp::Ordering::Greater;
        }
    }
    false
}

/// Returns `true` when a `fake-ip-filter` / bypass token is a catch-all wildcard (`*`, `'*'`, `"*"`).
pub fn is_wildcard_all_dns_token(raw: &str) -> bool {
    raw.trim().trim_matches(|c| c == '\'' || c == '"').trim() == "*"
}

fn clash_rs_version_at_least(
    version: &str,
    min_fork_rev: u32,
    min_upstream: (u32, u32, u32),
) -> bool {
    let lower = version.trim().to_ascii_lowercase();
    if lower.starts_with("mihomo") || lower.starts_with("meta ") || lower.starts_with("smart-") {
        return false;
    }
    let stripped = lower
        .strip_prefix("clash-rs ")
        .or_else(|| lower.strip_prefix("clash-rs-"))
        .or_else(|| lower.strip_prefix("clash-rs/"))
        .or_else(|| lower.strip_prefix("clash-rs"))
        .map(str::trim)
        .unwrap_or(lower.as_str());
    let Some((major, minor, patch, rev, is_stable)) = parse_core_version_tuple(stripped) else {
        return false;
    };
    let is_fork_patched = rev >= min_fork_rev && (major, minor, patch) >= (0, 13, 0) && is_stable;
    let is_upstream_patched = (major, minor, patch) > min_upstream
        || ((major, minor, patch) == min_upstream && is_stable);
    is_fork_patched || is_upstream_patched
}

/// Returns `true` when the running Clash RS version supports custom DoH URL paths/queries
/// (either a non-prerelease `nix18/clash-rs` 4-part fork build `>= 0.13.0.1` or an upstream
/// release `>= 0.13.1`).
pub fn clash_rs_supports_custom_doh_path(version: &str) -> bool {
    clash_rs_version_at_least(version, 1, (0, 13, 1))
}

/// Returns `true` when the running Clash RS version includes the Windows IPv4-only NIC
/// dual-stack UDP interface-binding fix (either a non-prerelease `nix18/clash-rs` fork
/// build `>= 0.13.0.4` or an upstream release `>= 0.13.1`).
pub fn clash_rs_supports_win_ipv4_only_tun_udp(version: &str) -> bool {
    clash_rs_version_at_least(version, 4, (0, 13, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_part_version_ordering_and_mappings() {
        let v1 = FourPartVersion::from_str("2.0.5.1").expect("parse 2.0.5.1");
        let v2 = FourPartVersion::from_str("v2.0.5.2").expect("parse v2.0.5.2");
        let v_plus = FourPartVersion::from_str("2.0.5+1").expect("parse 2.0.5+1");
        let v_next = FourPartVersion::from_str("2.0.6.1").expect("parse 2.0.6.1");

        assert_eq!(v1, v_plus);
        assert!(v1 < v2);
        assert!(v2 < v_next);
        assert_eq!(v1.upstream_base(), "2.0.5");
        assert_eq!(v1.cargo_semver(), "2.0.5+1");
        assert_eq!(v1.git_tag(), "v2.0.5.1");
        assert_eq!(v1.windows_pe_u64(), (2 << 48) | (5 << 16) | 1);

        assert!(FourPartVersion::from_str("2.0.5").is_err());
        assert!(FourPartVersion::from_str("2.0.5.0").is_err());
    }

    #[test]
    fn four_part_version_reconciles_upstream_upgrades_and_patch_bumps() {
        let current = FourPartVersion::new(2, 0, 5, 2);
        let same_no_bump = current
            .reconcile_with_upstream("2.0.5", false)
            .expect("same base");
        assert_eq!(same_no_bump.to_string(), "2.0.5.2");

        let same_bumped = current
            .reconcile_with_upstream("2.0.5", true)
            .expect("bump patch");
        assert_eq!(same_bumped.to_string(), "2.0.5.3");

        let upgraded = current
            .reconcile_with_upstream("2.0.6", true)
            .expect("upstream upgrade resets to .1");
        assert_eq!(upgraded.to_string(), "2.0.6.1");
    }

    #[test]
    fn lossless_app_config_yaml_preserves_unknown_electron_fields() {
        let raw_yaml = r#"
core: mihomo-smart
enableSmartOverride: true
silentStart: true
mcpEnabled: true
customTrayIcon: "C:/icons/my.ico"
networkInfoCardOrder:
  - ip
  - dns
"#;
        let mut cfg: AppConfig = serde_yaml_ng::from_str(raw_yaml).expect("deserialize config");
        assert_eq!(cfg.core, CoreVariant::MihomoSmart);
        assert!(cfg.enable_smart_override);
        assert!(cfg.silent_start);
        assert!(cfg.extra.contains_key("mcpEnabled"));
        assert!(cfg.extra.contains_key("customTrayIcon"));

        cfg.sider_width = 240.0;
        let dumped = serde_yaml_ng::to_string(&cfg).expect("serialize config");
        let reparsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&dumped).expect("reparse");
        assert_eq!(reparsed["mcpEnabled"], serde_yaml_ng::Value::Bool(true));
        assert_eq!(
            reparsed["customTrayIcon"],
            serde_yaml_ng::Value::String("C:/icons/my.ico".to_string())
        );
    }

    #[test]
    fn parses_subscription_userinfo_header() {
        let header = "upload=1048576; download=2097152; total=10737418240; expire=1893456000";
        let info = SubscriptionUserInfo::parse_header(header).expect("valid header");
        assert_eq!(info.upload, 1_048_576);
        assert_eq!(info.download, 2_097_152);
        assert_eq!(info.total, 10_737_418_240);
        assert_eq!(info.expire, Some(1_893_456_000));
        assert!(SubscriptionUserInfo::parse_header("invalid-header").is_none());
    }

    #[test]
    fn tolerates_upstream_electron_yaml_edge_cases_without_data_loss() {
        let app_yaml = r#"
core: mihomo-specific
smartCoreUseLightGBM: false
language: zh-TW
appTheme: null
sysProxy:
  enable: null
  mode: null
  bypass: null
webdavUrl: "https://dav.example.com/clash"
"#;
        let app_cfg: AppConfig = serde_yaml_ng::from_str(app_yaml).expect("tolerant app config");
        assert_eq!(app_cfg.core, CoreVariant::MihomoSpecific);
        assert!(!app_cfg.smart_core_use_light_gbm);
        assert!(!app_cfg.extra.contains_key("smartCoreUseLightGBM"));
        let dumped_app = serde_yaml_ng::to_string(&app_cfg).expect("serialize app config");
        assert!(
            dumped_app.contains("smartCoreUseLightGBM: false"),
            "must serialize exact upstream smartCoreUseLightGBM casing: {dumped_app}"
        );
        assert_eq!(app_cfg.language, AppLanguage::ZhCn);
        assert_eq!(app_cfg.app_theme, ThemeMode::System);
        assert_eq!(app_cfg.sys_proxy.mode, "manual");
        assert!(app_cfg.sys_proxy.bypass.is_empty());
        assert!(app_cfg.extra.contains_key("webdavUrl"));

        let profile_yaml = r#"
current: 19012345678
items:
  - id: 19012345678
    name: "Cron & NaN Sub"
    type: remote
    url: "https://sub.example.com/api"
    interval: "0 */6 * * *"
    updated: 1734350000000
    override:
      - 19000000001
      - "abc_override"
    extra:
      upload: 1024.5
      download: -5
      total: 999999999
      expire: .nan
"#;
        let prof_cfg: ProfileConfig =
            serde_yaml_ng::from_str(profile_yaml).expect("tolerant profile config");
        assert_eq!(prof_cfg.current.as_deref(), Some("19012345678"));
        assert_eq!(prof_cfg.items.len(), 1);
        let item = &prof_cfg.items[0];
        assert_eq!(item.id, "19012345678");
        assert_eq!(
            item.interval,
            Some(ProfileInterval::Cron("0 */6 * * *".to_string()))
        );
        assert_eq!(item.overrides, vec!["19000000001", "abc_override"]);
        let sub = item.sub_info.as_ref().expect("sub info");
        assert_eq!(sub.upload, 1024);
        assert_eq!(sub.download, 0);
        assert_eq!(sub.expire, None);

        let serialized = serde_yaml_ng::to_string(&prof_cfg).expect("serialize profile");
        assert!(
            !serialized.contains("extraInfo"),
            "must not emit extraInfo key into profile.yaml"
        );
    }

    #[test]
    fn desktop_widget_types_and_backward_compat_defaults() {
        assert_eq!(DesktopWidgetSize::Small.dimensions(), (170.0, 170.0));
        assert_eq!(DesktopWidgetSize::Medium.dimensions(), (364.0, 170.0));
        assert_eq!(DesktopWidgetSize::Large.dimensions(), (364.0, 364.0));
        assert_eq!(
            DesktopWidgetSize::Small.cycle_next(),
            DesktopWidgetSize::Medium
        );
        assert_eq!(
            DesktopWidgetSize::Medium.cycle_next(),
            DesktopWidgetSize::Large
        );
        assert_eq!(
            DesktopWidgetSize::Large.cycle_next(),
            DesktopWidgetSize::Small
        );

        assert!(WidgetAction::OpenMainWindow.wakes_main_window());
        assert!(!WidgetAction::TogglePrimaryProxy.wakes_main_window());
        assert!(!WidgetAction::ToggleSysProxy.wakes_main_window());
        assert!(!WidgetAction::ToggleTun.wakes_main_window());
        assert!(!WidgetAction::SetMode {
            mode: OutboundMode::Global,
        }
        .wakes_main_window());
        assert!(!WidgetAction::TestNodeDelay {
            group: "PROXY".to_string(),
            node: "QA 卡塔尔".to_string(),
        }
        .wakes_main_window());

        // Existing Clash Party config.yaml without desktop widget keys must deserialize cleanly
        // (defaulting to Global Always-On-Top: `desktop_widget_pin_desktop == false`)
        let legacy_yaml = "core: mihomo\nshowFloatingWindow: true\n";
        let cfg: AppConfig = serde_yaml_ng::from_str(legacy_yaml).expect("parse legacy yaml");
        assert!(!cfg.show_desktop_widget);
        assert_eq!(cfg.desktop_widget_size, DesktopWidgetSize::Medium);
        assert!(!cfg.desktop_widget_pin_desktop);
        assert!(!cfg.desktop_widget_locked);

        // Null / unknown values must fall back gracefully
        let edge_yaml = "desktopWidgetSize: null\ndesktopWidgetPinDesktop: null\n";
        let edge: AppConfig = serde_yaml_ng::from_str(edge_yaml).expect("parse edge yaml");
        assert_eq!(edge.desktop_widget_size, DesktopWidgetSize::Medium);
        assert!(!edge.desktop_widget_pin_desktop);

        // Explicit values round-trip cleanly (including opt-in desktop pin mode)
        let full_yaml = "showDesktopWidget: true\ndesktopWidgetSize: large\ndesktopWidgetPinDesktop: true\ndesktopWidgetLocked: true\n";
        let full: AppConfig = serde_yaml_ng::from_str(full_yaml).expect("parse full yaml");
        assert!(full.show_desktop_widget);
        assert_eq!(full.desktop_widget_size, DesktopWidgetSize::Large);
        assert!(full.desktop_widget_pin_desktop);
        assert!(full.desktop_widget_locked);
    }

    #[test]
    fn subscription_deep_link_parser_handles_encoded_unencoded_and_rejects_unsafe() {
        let (name, url) = parse_subscription_deep_link(
            "CLASH://install-config?url=https%3A%2F%2Fsub.example.com%2Fapi%3Fsig%3Dab+cd%2Bef%3D%3D&name=My%20Airport+Pro#frag",
        )
        .expect("encoded clash link");
        assert_eq!(name.as_deref(), Some("My Airport+Pro"));
        assert_eq!(url, "https://sub.example.com/api?sig=ab+cd+ef==");

        let (name2, url2) = parse_subscription_deep_link(
            "clash-macaron://install-config/?url=https://sub.example.com/api?token=abc&flag=clash&name=DirectName",
        )
        .expect("unencoded clash-macaron link");
        assert_eq!(name2.as_deref(), Some("DirectName"));
        assert_eq!(url2, "https://sub.example.com/api?token=abc&flag=clash");

        let (name3, url3) = parse_subscription_deep_link(
            "mihomo:///install-config?url=https%3A%2F%2Fexample.org%2Fsub",
        )
        .expect("triple-slash mihomo link");
        assert_eq!(name3, None);
        assert_eq!(url3, "https://example.org/sub");

        assert!(parse_subscription_deep_link(
            "clash://install-plugin?url=https%3A%2F%2Fexample.com%2Fevil.js"
        )
        .is_none());
        assert!(parse_subscription_deep_link(
            "clash://install-config?url=file%3A%2F%2F%2Fetc%2Fpasswd"
        )
        .is_none());
        assert!(parse_subscription_deep_link(
            "https://install-config?url=https%3A%2F%2Fexample.com"
        )
        .is_none());
    }

    #[test]
    fn auto_hidpi_scale_handles_1080p_2k_ultrawide_4k_5k_and_os_scaling() {
        // 1080p & ultrawide 1080p at 100% -> 1.0x
        assert_eq!(resolve_auto_hidpi_scale(1920, 1080, 1.0), 1.0);
        assert_eq!(resolve_auto_hidpi_scale(2560, 1080, 1.0), 1.0);
        assert_eq!(resolve_unscaled_hidpi_multiplier(1920, 1080, 1.0), 1.0);

        // 2K / 2.5K / 2K Ultrawide at 100% -> 1.25x auto HiDPI
        assert_eq!(resolve_auto_hidpi_scale(2560, 1440, 1.0), 1.25);
        assert_eq!(resolve_auto_hidpi_scale(2560, 1600, 1.0), 1.25);
        assert_eq!(resolve_auto_hidpi_scale(3440, 1440, 1.0), 1.25);
        assert_eq!(resolve_auto_hidpi_scale(1440, 2560, 1.0), 1.25);
        assert_eq!(resolve_unscaled_hidpi_multiplier(2560, 1440, 1.0), 1.25);

        // 4K / 5K (landscape & portrait) at 100% -> 2.0x auto HiDPI
        assert_eq!(resolve_auto_hidpi_scale(3840, 2160, 1.0), 2.0);
        assert_eq!(resolve_auto_hidpi_scale(3840, 2400, 1.0), 2.0);
        assert_eq!(resolve_auto_hidpi_scale(2160, 3840, 1.0), 2.0);
        assert_eq!(resolve_auto_hidpi_scale(5120, 2880, 1.0), 2.0);
        assert_eq!(resolve_unscaled_hidpi_multiplier(3840, 2160, 1.0), 2.0);

        // OS-scaled displays (125% - 400%) honor OS DPI directly with zero double-scaling
        for &os in &[1.25_f32, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0] {
            assert_eq!(resolve_auto_hidpi_scale(3840, 2160, os), os);
            assert_eq!(resolve_unscaled_hidpi_multiplier(3840, 2160, os), 1.0);
        }
        assert_eq!(resolve_auto_hidpi_scale(3840, 2160, 5.0), 4.0);
        assert_eq!(resolve_auto_hidpi_scale(3840, 2160, f32::NAN), 2.0);
        assert_eq!(resolve_auto_hidpi_scale(1920, 1080, f32::NAN), 1.0);
    }

    #[test]
    fn route_exclude_cidr_and_nameserver_policy_roundtrip() {
        assert_eq!(
            normalize_route_exclude_cidr("172.16.0.0/12").as_deref(),
            Some("172.16.0.0/12")
        );
        assert_eq!(
            normalize_route_exclude_cidr("203.0.113.8").as_deref(),
            Some("203.0.113.8/32")
        );
        assert_eq!(
            normalize_route_exclude_cidr("fc00::/7").as_deref(),
            Some("fc00::/7")
        );
        assert_eq!(
            normalize_route_exclude_cidr("::1").as_deref(),
            Some("::1/128")
        );
        assert!(normalize_route_exclude_cidr("").is_none());
        assert!(normalize_route_exclude_cidr("172.16.0.0/33").is_none());
        assert!(normalize_route_exclude_cidr("fc00::/129").is_none());
        assert!(normalize_route_exclude_cidr("not-an-ip/24").is_none());

        let policy = parse_nameserver_policy_text(
            "# intranet dns\n+.intranet.example = system\n'+.corp.local': 172.16.0.1, https://dns.alidns.com/dns-query#h3=true\n",
        )
        .expect("parse valid policy lines including URL query/fragment '='");
        assert_eq!(
            policy.get("+.intranet.example"),
            Some(&vec!["system".to_string()])
        );
        assert_eq!(
            policy.get("+.corp.local"),
            Some(&vec![
                "172.16.0.1".to_string(),
                "https://dns.alidns.com/dns-query#h3=true".to_string()
            ])
        );
        assert!(parse_nameserver_policy_text("invalid-line-without-sep").is_err());
        assert!(parse_nameserver_policy_text("bad domain = system").is_err());
        assert!(parse_nameserver_policy_text("+.corp.local = ").is_err());
        assert!(format_nameserver_policy_text(&policy).contains("+.intranet.example = system"));

        let dns = MihomoDnsConfig {
            nameserver_policy: policy.clone(),
            ..Default::default()
        };
        let yaml = serde_yaml_ng::to_string(&dns).expect("serialize dns with policy");
        assert!(yaml.contains("nameserver-policy:"));
        assert!(
            yaml.contains("'+.intranet.example': system")
                || yaml.contains("+.intranet.example: system")
        );
        let decoded: MihomoDnsConfig =
            serde_yaml_ng::from_str(&yaml).expect("deserialize dns with policy");
        assert_eq!(decoded.nameserver_policy, policy);
    }

    #[test]
    fn update_check_interval_yaml_aliases_and_ignored_version_roundtrip() {
        let def_cfg: AppConfig = serde_yaml_ng::from_str("{}").expect("empty yaml defaults");
        assert!(def_cfg.auto_check_update);
        assert_eq!(def_cfg.update_check_interval, UpdateCheckInterval::Hourly);
        assert!(def_cfg.ignored_update_version.is_empty());

        for (raw, expected) in [
            ("1h", UpdateCheckInterval::Hourly),
            ("hourly", UpdateCheckInterval::Hourly),
            ("6h", UpdateCheckInterval::SixHours),
            ("six-hours", UpdateCheckInterval::SixHours),
            ("1d", UpdateCheckInterval::Daily),
            ("daily", UpdateCheckInterval::Daily),
            ("1w", UpdateCheckInterval::Weekly),
            ("weekly", UpdateCheckInterval::Weekly),
            ("never", UpdateCheckInterval::Never),
            ("unknown", UpdateCheckInterval::Hourly),
        ] {
            let y = format!("updateCheckInterval: {raw}\n");
            let parsed: AppConfig = serde_yaml_ng::from_str(&y).expect("parse interval alias");
            assert_eq!(parsed.update_check_interval, expected, "raw={raw}");
        }

        let cfg = AppConfig {
            update_check_interval: UpdateCheckInterval::SixHours,
            ignored_update_version: "2.0.5.15".to_string(),
            ..Default::default()
        };
        let yaml = serde_yaml_ng::to_string(&cfg).expect("serialize app config");
        assert!(yaml.contains("updateCheckInterval: six-hours"));
        assert!(yaml.contains("ignoredUpdateVersion: 2.0.5.15"));
        let decoded: AppConfig = serde_yaml_ng::from_str(&yaml).expect("roundtrip app config");
        assert_eq!(decoded.update_check_interval, UpdateCheckInterval::SixHours);
        assert_eq!(decoded.ignored_update_version, "2.0.5.15");
    }

    #[test]
    fn core_version_normalization_and_up_to_date_comparison() {
        assert_eq!(
            normalize_core_version("Mihomo Meta v1.19.35 windows amd64"),
            "1.19.35"
        );
        assert_eq!(normalize_core_version("smart-v1.19.10"), "1.19.10");
        assert_eq!(
            normalize_core_version("alpha-smart-1348c4d"),
            "alpha-smart-1348c4d"
        );
        assert_eq!(
            normalize_core_version("clash-rs 0.13.0.3 (git abc123)"),
            "0.13.0.3"
        );

        assert!(core_versions_match("v1.19.35", "1.19.35"));
        assert!(core_versions_match("clash-rs 0.13.0.3", "v0.13.0.3"));
        assert!(!core_versions_match("unknown", "unknown"));
        assert!(!core_versions_match("", ""));

        // Mihomo channel allows strictly newer local semver tuple to be treated as up to date,
        // while distinct prereleases with equal numeric tuple still trigger upgrade
        assert!(is_core_version_up_to_date("v1.19.35", "v1.19.35", true));
        assert!(is_core_version_up_to_date("v1.19.36", "v1.19.35", true));
        assert!(!is_core_version_up_to_date("v1.19.34", "v1.19.35", true));
        assert!(!is_core_version_up_to_date(
            "v1.19.35-rc1",
            "v1.19.35-rc2",
            true
        ));
        assert!(is_core_version_up_to_date("v1.19.35", "v1.19.35-rc2", true));
        assert!(!is_core_version_up_to_date(
            "v1.19.35-rc2",
            "v1.19.35",
            true
        ));
        assert!(is_core_version_up_to_date(
            "alpha-148bb6b",
            "alpha-148bb6b",
            true
        ));
        assert!(!is_core_version_up_to_date(
            "alpha-148bb6b",
            "alpha-999ffff",
            true
        ));

        // Clash RS exact match preserves intentional Fork (0.13.0.3) -> Official (0.13.0) switch
        assert!(is_core_version_up_to_date(
            "clash-rs 0.13.0.3",
            "v0.13.0.3",
            false
        ));
        assert!(!is_core_version_up_to_date(
            "clash-rs 0.13.0.3",
            "v0.13.0",
            false
        ));
        assert!(!is_core_version_up_to_date(
            "clash-rs 0.13.0",
            "v0.13.0.3",
            false
        ));
    }

    #[test]
    fn dns_bypass_serde_wildcard_and_clash_rs_version_capabilities() {
        assert!(CoreVariant::Mihomo.supports_tcp_concurrent());
        assert!(CoreVariant::MihomoSmart.supports_tcp_concurrent());
        assert!(!CoreVariant::ClashRs.supports_tcp_concurrent());

        assert!(is_wildcard_all_dns_token("*"));
        assert!(is_wildcard_all_dns_token(" '*' "));
        assert!(is_wildcard_all_dns_token("\"*\""));
        assert!(!is_wildcard_all_dns_token("*.lan"));
        assert!(!is_wildcard_all_dns_token("+.corp.local"));

        let default_yaml = serde_yaml_ng::to_string(&AppConfig::default()).expect("serialize");
        assert!(
            !default_yaml.contains("dnsFakeIpBypass"),
            "empty dns_fake_ip_bypass must be omitted when serializing"
        );
        let null_cfg: AppConfig =
            serde_yaml_ng::from_str("dnsFakeIpBypass: null\n").expect("deserialize null");
        assert!(null_cfg.dns_fake_ip_bypass.is_empty());

        let populated = AppConfig {
            dns_fake_ip_bypass: vec!["+.corp.local".to_string()],
            ..Default::default()
        };
        let rt_yaml = serde_yaml_ng::to_string(&populated).expect("serialize populated");
        assert!(rt_yaml.contains("dnsFakeIpBypass"));
        let decoded: AppConfig = serde_yaml_ng::from_str(&rt_yaml).expect("roundtrip");
        assert_eq!(decoded.dns_fake_ip_bypass, vec!["+.corp.local".to_string()]);

        // Non-Clash-RS prefixes and versions below 0.13.0 must never match Clash RS capabilities
        assert!(!clash_rs_supports_custom_doh_path("mihomo v1.19.35"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("mihomo v1.19.35"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("smart-v1.19.10"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("meta v1.19.10"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("0.12.9.4"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp(
            "clash-rs 0.13.0.3"
        ));
        assert!(clash_rs_supports_win_ipv4_only_tun_udp("clash-rs-0.13.0.4"));
        assert!(clash_rs_supports_win_ipv4_only_tun_udp("clash-rs/v0.13.1"));

        // CoreVariant::ui_channel groups MihomoSpecific under Mihomo Stable
        assert_eq!(
            CoreVariant::MihomoSpecific.ui_channel(),
            CoreVariant::Mihomo
        );
        assert_eq!(CoreVariant::Mihomo.ui_channel(), CoreVariant::Mihomo);
        assert_eq!(CoreVariant::ClashRs.ui_channel(), CoreVariant::ClashRs);
        assert_eq!(
            CoreVariant::MihomoAlpha.ui_channel(),
            CoreVariant::MihomoAlpha
        );
        assert_eq!(
            CoreVariant::MihomoSmart.ui_channel(),
            CoreVariant::MihomoSmart
        );

        // New AppConfig core pin & last-launched app version fields serialize conditionally
        assert!(!default_yaml.contains("clashRsPinnedVersion"));
        assert!(!default_yaml.contains("lastLaunchedAppVersion"));
        let pinned_cfg = AppConfig {
            clash_rs_pinned_version: Some("v0.13.0.3".to_string()),
            last_launched_app_version: Some("2.0.6.4".to_string()),
            ..Default::default()
        };
        let pinned_yaml = serde_yaml_ng::to_string(&pinned_cfg).expect("serialize pinned");
        assert!(pinned_yaml.contains("clashRsPinnedVersion"));
        assert!(pinned_yaml.contains("lastLaunchedAppVersion"));
        let pinned_rt: AppConfig = serde_yaml_ng::from_str(&pinned_yaml).expect("roundtrip");
        assert_eq!(
            pinned_rt.clash_rs_pinned_version.as_deref(),
            Some("v0.13.0.3")
        );
        assert_eq!(
            pinned_rt.last_launched_app_version.as_deref(),
            Some("2.0.6.4")
        );
    }

    #[test]
    fn profile_config_skips_null_entries_in_items() {
        let yaml =
            "current: p1\nitems:\n  - null\n  - id: p1\n    name: Main\n    type: remote\n  - ~\n";
        let cfg: ProfileConfig = serde_yaml_ng::from_str(yaml).expect("parse profile.yaml");
        assert_eq!(cfg.current.as_deref(), Some("p1"));
        assert_eq!(cfg.items.len(), 1);
        assert_eq!(cfg.items[0].id, "p1");

        let null_items: ProfileConfig =
            serde_yaml_ng::from_str("current: null\nitems: null\n").expect("parse null items");
        assert!(null_items.items.is_empty());
    }

    #[test]
    fn default_core_is_clash_rs_while_preserving_explicit_mihomo() {
        assert_eq!(CoreVariant::default(), CoreVariant::ClashRs);
        assert_eq!(AppConfig::default().core, CoreVariant::ClashRs);

        let missing: AppConfig = serde_yaml_ng::from_str("{}\n").expect("parse empty");
        assert_eq!(missing.core, CoreVariant::ClashRs);

        let explicit_mihomo: AppConfig =
            serde_yaml_ng::from_str("core: mihomo\n").expect("parse mihomo");
        assert_eq!(explicit_mihomo.core, CoreVariant::Mihomo);

        let explicit_clash_rs: AppConfig =
            serde_yaml_ng::from_str("core: clash-rs\n").expect("parse clash-rs");
        assert_eq!(explicit_clash_rs.core, CoreVariant::ClashRs);
    }

    #[test]
    fn clash_rs_quic_cc_preset_serde_edge_cases() {
        let missing: AppConfig = serde_yaml_ng::from_str("{}\n").expect("missing key");
        assert_eq!(missing.clash_rs_quic_cc, ClashRsQuicCcPreset::Standard);

        let null_val: AppConfig =
            serde_yaml_ng::from_str("clashRsQuicCc: null\n").expect("null value");
        assert_eq!(null_val.clash_rs_quic_cc, ClashRsQuicCcPreset::Standard);

        let unknown: AppConfig =
            serde_yaml_ng::from_str("clashRsQuicCc: future-algo\n").expect("unknown value");
        assert_eq!(unknown.clash_rs_quic_cc, ClashRsQuicCcPreset::Standard);

        for preset in [
            ClashRsQuicCcPreset::Standard,
            ClashRsQuicCcPreset::Adaptive,
            ClashRsQuicCcPreset::LowLatency,
            ClashRsQuicCcPreset::HighHop,
        ] {
            let cfg = AppConfig {
                clash_rs_quic_cc: preset,
                ..Default::default()
            };
            let yaml = serde_yaml_ng::to_string(&cfg).expect("serialize preset");
            let parsed: AppConfig = serde_yaml_ng::from_str(&yaml).expect("deserialize preset");
            assert_eq!(parsed.clash_rs_quic_cc, preset);
        }
    }
}
