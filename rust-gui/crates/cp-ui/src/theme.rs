use cp_types::{OutboundMode, ThemeMode, ToastLevel};
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    Shadow, Stroke, Style, TextStyle, Theme, Visuals,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Strict 5-step typographic scale across the entire UI (modeled on Rerun `re_ui` & Zed `gpui`).
pub const FONT_MICRO: f32 = 11.0;
pub const FONT_CAPTION: f32 = 12.0;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_TITLE: f32 = 15.0;
pub const FONT_DISPLAY: f32 = 18.0;

/// Unified height for all single-line controls (buttons, inputs, search boxes, combo boxes, segmented controls).
pub const CONTROL_HEIGHT: f32 = 30.0;

/// Latency classification tiers for proxy delay indicators.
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

/// Restrained 4-tier neutral surface & semantic design tokens (Obsidian Dark / Porcelain Light v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub bg_base: Color32,
    pub bg_sidebar: Color32,
    pub bg_panel: Color32,
    pub bg_card: Color32,
    pub bg_control: Color32,
    pub bg_card_hover: Color32,
    pub bg_input: Color32,
    pub bg_active: Color32,
    pub border_subtle: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub accent_border: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub chart_down: Color32,
    pub accent_cyan: Color32,
    pub accent_soft_bg: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
}

impl ThemePalette {
    /// Obsidian v2 dark neutral-carbon theme.
    pub const fn obsidian_dark() -> Self {
        let bg_active = Color32::from_rgb(0x17, 0x20, 0x33);
        let chart_down = Color32::from_rgb(0x38, 0xBD, 0xF8);
        Self {
            is_dark: true,
            bg_base: Color32::from_rgb(0x0B, 0x0D, 0x11),
            bg_sidebar: Color32::from_rgb(0x11, 0x14, 0x1B),
            bg_panel: Color32::from_rgb(0x0F, 0x12, 0x18),
            bg_card: Color32::from_rgb(0x15, 0x19, 0x22),
            bg_control: Color32::from_rgb(0x1A, 0x1F, 0x2B),
            bg_card_hover: Color32::from_rgb(0x1D, 0x22, 0x2E),
            bg_input: Color32::from_rgb(0x0E, 0x11, 0x17),
            bg_active,
            border_subtle: Color32::from_rgb(0x1C, 0x21, 0x2D),
            border: Color32::from_rgb(0x23, 0x29, 0x38),
            border_strong: Color32::from_rgb(0x31, 0x3A, 0x4E),
            accent_border: Color32::from_rgb(0x28, 0x43, 0x7A),
            text_primary: Color32::from_rgb(0xF3, 0xF5, 0xF8),
            text_secondary: Color32::from_rgb(0x94, 0x9F, 0xB1),
            text_muted: Color32::from_rgb(0x5F, 0x6B, 0x7C),
            accent: Color32::from_rgb(0x3B, 0x82, 0xF6),
            accent_hover: Color32::from_rgb(0x25, 0x63, 0xEB),
            chart_down,
            accent_cyan: chart_down,
            accent_soft_bg: bg_active,
            success: Color32::from_rgb(0x1F, 0xC1, 0x6B),
            warning: Color32::from_rgb(0xF5, 0x9E, 0x0B),
            danger: Color32::from_rgb(0xF0, 0x44, 0x38),
        }
    }

    /// Porcelain v2 crisp daylight theme.
    pub const fn porcelain_light() -> Self {
        let bg_active = Color32::from_rgb(0xF0, 0xF5, 0xFF);
        let chart_down = Color32::from_rgb(0x02, 0x84, 0xC7);
        Self {
            is_dark: false,
            bg_base: Color32::from_rgb(0xF6, 0xF8, 0xFA),
            bg_sidebar: Color32::from_rgb(0xF0, 0xF3, 0xF6),
            bg_panel: Color32::from_rgb(0xEE, 0xF1, 0xF5),
            bg_card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            bg_control: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            bg_card_hover: Color32::from_rgb(0xF3, 0xF5, 0xF8),
            bg_input: Color32::from_rgb(0xEE, 0xF1, 0xF5),
            bg_active,
            border_subtle: Color32::from_rgb(0xEA, 0xEC, 0xEF),
            border: Color32::from_rgb(0xE2, 0xE7, 0xEE),
            border_strong: Color32::from_rgb(0xCB, 0xD2, 0xDC),
            accent_border: Color32::from_rgb(0xBF, 0xDB, 0xFE),
            text_primary: Color32::from_rgb(0x11, 0x18, 0x27),
            text_secondary: Color32::from_rgb(0x52, 0x5E, 0x6F),
            text_muted: Color32::from_rgb(0x88, 0x93, 0xA2),
            accent: Color32::from_rgb(0x25, 0x63, 0xEB),
            accent_hover: Color32::from_rgb(0x1D, 0x4E, 0xD8),
            chart_down,
            accent_cyan: chart_down,
            accent_soft_bg: bg_active,
            success: Color32::from_rgb(0x10, 0x98, 0x68),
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
        let bg = tint_fill(fg, if self.is_dark { 0.14 } else { 0.10 });
        (fg, bg)
    }

    pub fn outbound_mode_color(&self, mode: OutboundMode) -> Color32 {
        match mode {
            OutboundMode::Rule => self.accent,
            OutboundMode::Global => self.chart_down,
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

    /// Standard 10px rounded elevated surface card frame with 1px hairline border.
    pub fn card_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(16))
    }

    /// Clean 8px rounded surface frame for compact control headers.
    pub fn toolbar_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 10))
    }

    /// Elevated floating modal frame (Command Palette, YAML Editor, Dialogs).
    pub fn modal_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(18))
            .shadow(Shadow {
                offset: [0, 8],
                blur: 24,
                spread: 0,
                color: Color32::from_black_alpha(if self.is_dark { 140 } else { 28 }),
            })
    }
}

/// Alpha tint helper for soft semantic indicators.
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

/// Builds the custom `egui::Style` for the active `ThemePalette` (10px cards, 6px controls, 0px hover jitter).
pub fn build_egui_style(palette: &ThemePalette) -> Style {
    let mut style = Style {
        text_styles: [
            (
                TextStyle::Small,
                FontId::new(FONT_MICRO, FontFamily::Proportional),
            ),
            (
                TextStyle::Button,
                FontId::new(FONT_CAPTION, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(FONT_CAPTION, FontFamily::Monospace),
            ),
            (
                TextStyle::Body,
                FontId::new(FONT_BODY, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(FONT_TITLE, FontFamily::Proportional),
            ),
        ]
        .into(),
        ..Default::default()
    };

    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(11.0, 5.0);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.interact_size = egui::vec2(40.0, CONTROL_HEIGHT);
    style.spacing.combo_height = 260.0;

    let mut visuals = if palette.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.panel_fill = palette.bg_base;
    visuals.window_fill = palette.bg_card;
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.extreme_bg_color = palette.bg_input;
    visuals.faint_bg_color = palette.bg_panel;
    visuals.code_bg_color = palette.bg_input;
    visuals.hyperlink_color = palette.accent;
    visuals.warn_fg_color = palette.warning;
    visuals.error_fg_color = palette.danger;

    visuals.selection.bg_fill =
        tint_fill(palette.accent, if palette.is_dark { 0.32 } else { 0.18 });
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.accent);

    let ctrl_radius = CornerRadius::same(6);
    visuals.widgets.noninteractive.bg_fill = palette.bg_panel;
    visuals.widgets.noninteractive.weak_bg_fill = palette.bg_panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = palette.bg_control;
    visuals.widgets.inactive.weak_bg_fill = palette.bg_control;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.inactive.corner_radius = ctrl_radius;
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = palette.bg_card_hover;
    visuals.widgets.hovered.weak_bg_fill = palette.bg_card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, palette.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.hovered.corner_radius = ctrl_radius;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = palette.bg_panel;
    visuals.widgets.active.weak_bg_fill = palette.bg_panel;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, palette.border_strong);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.active.corner_radius = ctrl_radius;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = palette.bg_card_hover;
    visuals.widgets.open.weak_bg_fill = palette.bg_card_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, palette.border_strong);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.open.corner_radius = ctrl_radius;
    visuals.widgets.open.expansion = 0.0;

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

/// Probes system CJK fonts and constructs `egui::FontDefinitions` with zero binary bloat
/// and zero private heap duplication (`FontData::from_static` over read-only OS file mapping).
/// All UI icons use geometric `egui::Painter` paths (`crate::icons`), requiring zero OS emoji fonts.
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

    (fonts, loaded_cjk_path)
}

/// Mounts system CJK fonts onto the `egui::Context`.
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
