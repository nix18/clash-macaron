use cp_types::{OutboundMode, ThemeMode, ToastLevel};
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    Shadow, Stroke, Style, TextStyle, Theme, Visuals,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Latency classification tiers for proxy delay badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyTier {
    /// `< 120ms` — Emerald green
    Fast,
    /// `120..300ms` — Amber
    Medium,
    /// `>= 300ms` — Coral red
    Slow,
    /// Untested or offline/timeout — Muted / Coral red
    Unavailable,
}

pub fn classify_delay(alive: bool, delay_ms: Option<u32>) -> LatencyTier {
    if !alive {
        return LatencyTier::Unavailable;
    }
    match delay_ms {
        None | Some(0) => LatencyTier::Unavailable,
        Some(ms) if ms < 120 => LatencyTier::Fast,
        Some(ms) if ms < 300 => LatencyTier::Medium,
        Some(_) => LatencyTier::Slow,
    }
}

/// High-craft dual-theme color system:
/// - **Obsidian** (Dark): Graphite slate-blue layered surfaces (`#0F1117` / `#161922` / `#1E2330`)
/// - **Porcelain** (Light): Crisp daylight surfaces (`#F3F5F9` / `#F8FAFC` / `#FFFFFF`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub bg_base: Color32,
    pub bg_sidebar: Color32,
    pub bg_panel: Color32,
    pub bg_card: Color32,
    pub bg_card_hover: Color32,
    pub bg_input: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_cyan: Color32,
    pub accent_soft_bg: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
}

impl ThemePalette {
    /// Obsidian dark graphite-blue theme.
    pub const fn obsidian_dark() -> Self {
        Self {
            is_dark: true,
            bg_base: Color32::from_rgb(0x0F, 0x11, 0x17),
            bg_sidebar: Color32::from_rgb(0x13, 0x16, 0x1F),
            bg_panel: Color32::from_rgb(0x16, 0x19, 0x22),
            bg_card: Color32::from_rgb(0x1E, 0x23, 0x30),
            bg_card_hover: Color32::from_rgb(0x26, 0x2D, 0x3D),
            bg_input: Color32::from_rgb(0x12, 0x15, 0x1E),
            border: Color32::from_rgb(0x2A, 0x31, 0x43),
            border_subtle: Color32::from_rgb(0x20, 0x26, 0x34),
            text_primary: Color32::from_rgb(0xF1, 0xF5, 0xF9),
            text_secondary: Color32::from_rgb(0x94, 0xA3, 0xB8),
            text_muted: Color32::from_rgb(0x64, 0x74, 0x8B),
            accent: Color32::from_rgb(0x3B, 0x82, 0xF6),
            accent_cyan: Color32::from_rgb(0x06, 0xB6, 0xD4),
            accent_soft_bg: Color32::from_rgba_premultiplied(0x10, 0x24, 0x46, 0x58),
            success: Color32::from_rgb(0x10, 0xB9, 0x81),
            warning: Color32::from_rgb(0xF5, 0x9E, 0x0B),
            danger: Color32::from_rgb(0xEF, 0x44, 0x44),
        }
    }

    /// Porcelain pure bright daylight theme.
    pub const fn porcelain_light() -> Self {
        Self {
            is_dark: false,
            bg_base: Color32::from_rgb(0xF3, 0xF6, 0xFB),
            bg_sidebar: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            bg_panel: Color32::from_rgb(0xF8, 0xFA, 0xFC),
            bg_card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            bg_card_hover: Color32::from_rgb(0xEE, 0xF3, 0xFB),
            bg_input: Color32::from_rgb(0xEE, 0xF2, 0xF7),
            border: Color32::from_rgb(0xDC, 0xE3, 0xEE),
            border_subtle: Color32::from_rgb(0xE9, 0xEE, 0xF5),
            text_primary: Color32::from_rgb(0x0F, 0x17, 0x2A),
            text_secondary: Color32::from_rgb(0x47, 0x55, 0x69),
            text_muted: Color32::from_rgb(0x8A, 0x99, 0xAD),
            accent: Color32::from_rgb(0x25, 0x63, 0xEB),
            accent_cyan: Color32::from_rgb(0x08, 0x91, 0xB2),
            accent_soft_bg: Color32::from_rgba_premultiplied(0x22, 0x35, 0x58, 0x24),
            success: Color32::from_rgb(0x05, 0x96, 0x69),
            warning: Color32::from_rgb(0xD9, 0x77, 0x06),
            danger: Color32::from_rgb(0xDC, 0x26, 0x26),
        }
    }

    pub const fn for_dark_flag(is_dark: bool) -> Self {
        if is_dark {
            Self::obsidian_dark()
        } else {
            Self::porcelain_light()
        }
    }

    /// Returns `(foreground_text_color, badge_background_fill)` for a proxy node's latency.
    pub fn delay_badge_colors(&self, alive: bool, delay_ms: Option<u32>) -> (Color32, Color32) {
        let fg = match classify_delay(alive, delay_ms) {
            LatencyTier::Fast => self.success,
            LatencyTier::Medium => self.warning,
            LatencyTier::Slow => self.danger,
            LatencyTier::Unavailable => {
                if alive {
                    self.text_muted
                } else {
                    self.danger
                }
            }
        };
        let bg = tint_fill(fg, if self.is_dark { 0.16 } else { 0.12 });
        (fg, bg)
    }

    pub fn outbound_mode_color(&self, mode: OutboundMode) -> Color32 {
        match mode {
            OutboundMode::Rule => self.accent,
            OutboundMode::Global => self.accent_cyan,
            OutboundMode::Direct => self.success,
        }
    }

    pub fn toast_color(&self, level: ToastLevel) -> Color32 {
        match level {
            ToastLevel::Info => self.accent,
            ToastLevel::Success => self.success,
            ToastLevel::Warning => self.warning,
            ToastLevel::Error => self.danger,
        }
    }

    /// Standard 10px rounded surface card frame.
    pub fn card_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
    }

    /// Compact 10px rounded panel frame for toolbars and stat strips.
    pub fn toolbar_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_panel)
            .stroke(Stroke::new(1.0_f32, self.border_subtle))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 10))
    }

    /// Elevated floating modal frame (Command Palette, YAML Editor, Toast).
    pub fn modal_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(16))
            .shadow(Shadow {
                offset: [0, 10],
                blur: 24,
                spread: 2,
                color: Color32::from_black_alpha(if self.is_dark { 130 } else { 42 }),
            })
    }
}

/// Premultiplied-alpha tint helper for soft badge backgrounds.
pub fn tint_fill(base: Color32, alpha_factor: f32) -> Color32 {
    let f = alpha_factor.clamp(0.0, 1.0);
    let [r, g, b, _] = base.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (255.0 * f).round() as u8)
}

/// Resolves whether dark mode should be active for a given `ThemeMode` and OS `Theme`.
pub fn resolve_is_dark(mode: ThemeMode, os_theme: Option<Theme>) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => !matches!(os_theme, Some(Theme::Light)),
    }
}

/// Builds the custom `egui::Style` for the active `ThemePalette` (10px cards, 8px buttons).
pub fn build_egui_style(palette: &ThemePalette) -> Style {
    let mut style = Style {
        text_styles: [
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(13.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(18.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(12.5, FontFamily::Monospace),
            ),
        ]
        .into(),
        ..Default::default()
    };

    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = Margin::same(12);
    style.spacing.menu_margin = Margin::same(8);
    style.spacing.interact_size = egui::vec2(40.0, 28.0);
    style.spacing.combo_height = 240.0;

    let mut visuals = if palette.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.panel_fill = palette.bg_base;
    visuals.window_fill = palette.bg_card;
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.extreme_bg_color = palette.bg_input;
    visuals.faint_bg_color = palette.bg_panel;
    visuals.code_bg_color = palette.bg_input;
    visuals.hyperlink_color = palette.accent;
    visuals.warn_fg_color = palette.warning;
    visuals.error_fg_color = palette.danger;

    visuals.selection.bg_fill =
        tint_fill(palette.accent, if palette.is_dark { 0.35 } else { 0.22 });
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.accent);

    let btn_radius = CornerRadius::same(8);
    visuals.widgets.noninteractive.bg_fill = palette.bg_panel;
    visuals.widgets.noninteractive.weak_bg_fill = palette.bg_panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(10);

    visuals.widgets.inactive.bg_fill = palette.bg_card;
    visuals.widgets.inactive.weak_bg_fill = palette.bg_card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.inactive.corner_radius = btn_radius;

    visuals.widgets.hovered.bg_fill = palette.bg_card_hover;
    visuals.widgets.hovered.weak_bg_fill = palette.bg_card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, palette.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.2_f32, palette.text_primary);
    visuals.widgets.hovered.corner_radius = btn_radius;
    visuals.widgets.hovered.expansion = 0.5;

    visuals.widgets.active.bg_fill = tint_fill(palette.accent, 0.25);
    visuals.widgets.active.weak_bg_fill = tint_fill(palette.accent, 0.25);
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, palette.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, palette.text_primary);
    visuals.widgets.active.corner_radius = btn_radius;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = palette.bg_card_hover;
    visuals.widgets.open.weak_bg_fill = palette.bg_card_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, palette.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.open.corner_radius = btn_radius;

    style.visuals = visuals;
    style
}

/// Applies the resolved theme style to the `egui::Context` and returns the active `ThemePalette`.
pub fn apply_theme(ctx: &Context, mode: ThemeMode) -> ThemePalette {
    let is_dark = resolve_is_dark(mode, ctx.system_theme());
    let palette = ThemePalette::for_dark_flag(is_dark);
    ctx.set_style(build_egui_style(&palette));
    palette
}

/// Ordered candidate paths for zero-bundle-size system CJK font auto-discovery.
pub fn system_cjk_font_candidates() -> &'static [&'static str] {
    &[
        // Windows
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/msyhbd.ttc",
        "C:/Windows/Fonts/Deng.ttf",
        "C:/Windows/Fonts/simhei.ttf",
        // macOS
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
        // Linux (Noto Sans CJK / WenQuanYi)
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
    ]
}

fn system_symbol_font_candidates() -> &'static [&'static str] {
    &[
        "C:/Windows/Fonts/seguisym.ttf",
        "/System/Library/Fonts/Apple Symbols.ttf",
    ]
}

static FONT_MMAP_CACHE: OnceLock<Mutex<HashMap<PathBuf, &'static [u8]>>> = OnceLock::new();

#[cfg(windows)]
fn mmap_font_file_os(path: &Path) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY,
    };

    let file = std::fs::File::open(path).ok()?;
    let file_len = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if file_len == 0 {
        return None;
    }

    let raw_handle = file.as_raw_handle() as HANDLE;
    // SAFETY: Maps an immutable OS font file read-only (`PAGE_READONLY` / `FILE_MAP_READ`)
    // into shared OS file-backed virtual pages. Once `MapViewOfFile` succeeds, the mapped view
    // itself holds a kernel reference to the Section object for the `'static` lifetime of the
    // process, so `mapping` handle can be closed immediately without unmapping the pages.
    unsafe {
        let mapping = CreateFileMappingW(raw_handle, null(), PAGE_READONLY, 0, 0, null());
        if mapping.is_null() {
            return None;
        }
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        let _ = CloseHandle(mapping);
        if view.Value.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(
            view.Value as *const u8,
            file_len,
        ))
    }
}

#[cfg(unix)]
fn mmap_font_file_os(path: &Path) -> Option<&'static [u8]> {
    use std::os::unix::io::AsRawFd;

    let file = std::fs::File::open(path).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if len == 0 {
        return None;
    }

    // SAFETY: Maps an immutable OS font file read-only (`PROT_READ` / `MAP_PRIVATE`) for the
    // `'static` lifetime of the process, checking against `MAP_FAILED` and null before slicing.
    unsafe {
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        );
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr as *const u8, len))
    }
}

#[cfg(not(any(windows, unix)))]
fn mmap_font_file_os(_path: &Path) -> Option<&'static [u8]> {
    None
}

/// Maps a system font file read-only into process address space once (`OnceLock`-cached),
/// returning a `'static` slice backed by shared OS file cache pages (zero private heap).
fn mmap_font_file_static(path: &Path) -> Option<&'static [u8]> {
    let cache = FONT_MMAP_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut guard = cache.lock();
    if let Some(&cached) = guard.get(&key) {
        return Some(cached);
    }
    let mapped = mmap_font_file_os(&key)?;
    guard.insert(key, mapped);
    Some(mapped)
}

fn load_system_font_data(path: &Path) -> Option<Arc<FontData>> {
    if let Some(mapped_slice) = mmap_font_file_static(path) {
        if !mapped_slice.is_empty() {
            return Some(Arc::new(FontData::from_static(mapped_slice)));
        }
    }
    std::fs::read(path)
        .ok()
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| Arc::new(FontData::from_owned(bytes)))
}

/// Probes system CJK & symbol fonts and constructs `egui::FontDefinitions` with zero binary bloat
/// and zero private heap duplication (`FontData::from_static` over read-only OS file mapping).
/// Returns `(FontDefinitions, Option<loaded_primary_font_path>)`.
pub fn build_system_font_definitions() -> (FontDefinitions, Option<String>) {
    let mut fonts = FontDefinitions::default();
    let mut loaded_cjk_path = None;

    for candidate in system_cjk_font_candidates() {
        let path = Path::new(candidate);
        if !path.is_file() {
            continue;
        }
        if let Some(font_data) = load_system_font_data(path) {
            let font_key = "system_cjk".to_string();
            fonts.font_data.insert(font_key.clone(), font_data);

            if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
                prop.insert(0, font_key.clone());
            }
            if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
                let insert_idx = usize::from(!mono.is_empty());
                mono.insert(insert_idx, font_key);
            }
            loaded_cjk_path = Some((*candidate).to_string());
            break;
        }
    }

    for symbol_candidate in system_symbol_font_candidates() {
        let path = Path::new(symbol_candidate);
        if !path.is_file() {
            continue;
        }
        if let Some(font_data) = load_system_font_data(path) {
            let symbol_key = "system_emoji".to_string();
            fonts.font_data.insert(symbol_key.clone(), font_data);
            if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
                prop.push(symbol_key.clone());
            }
            if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
                mono.push(symbol_key);
            }
            break;
        }
    }

    (fonts, loaded_cjk_path)
}

/// Mounts system CJK & symbol fonts onto the `egui::Context`.
pub fn install_system_fonts(ctx: &Context) -> Option<String> {
    let (fonts, path) = build_system_font_definitions();
    if let Some(ref p) = path {
        tracing::info!("Mounted system CJK font for egui: {}", p);
    } else {
        tracing::warn!("No system CJK font found in standard OS paths; using built-in fallback");
    }
    ctx.set_fonts(fonts);
    path
}
