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
    /// `< 120ms` — Mint green
    Fast,
    /// `120..300ms` — Peach amber
    Medium,
    /// `>= 300ms` — Sakura coral
    Slow,
    /// Untested or offline/timeout — Muted / Sakura coral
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

/// 3-token Macaron semantic pastel triad (`ink` foreground on `wash` fill with `border` hairline).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacaronTriad {
    pub ink: Color32,
    pub border: Color32,
    pub wash: Color32,
}

/// Vanilla Oat Patisserie (Light) & Midnight Cocoa Macaron (Dark) semantic design token palette.
///
/// Built around the 60-30-10 eye-comfort principle (zero pure `#FFFFFF` glare, anti-halation
/// frosting cream in Dark mode, unified soft Taro primary accent, and WCAG-verified triads).
/// Preserves all legacy neutral surface/accent field names alongside canonical Macaron tokens
/// for zero-breakage compatibility across all views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub is_dark: bool,
    // Surface tokens
    pub bg_canvas: Color32,
    pub bg_base: Color32,
    pub bg_sidebar: Color32,
    pub bg_topbar: Color32,
    pub bg_panel: Color32,
    pub bg_card: Color32,
    pub bg_control: Color32,
    pub bg_card_hover: Color32,
    pub bg_card_selected: Color32,
    pub bg_active: Color32,
    pub bg_input: Color32,
    pub bg_table_stripe: Color32,
    // Border tokens
    pub border_subtle: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub accent_border: Color32,
    // Typography tokens
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    // Primary CTA & brand accent tokens
    pub accent_primary: Color32,
    pub accent_primary_hover: Color32,
    pub accent_primary_soft: Color32,
    pub accent_primary_fg: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft_bg: Color32,
    // Opaque WCAG-verified disabled button tokens (alpha = 255)
    pub btn_disabled_bg: Color32,
    pub btn_disabled_border: Color32,
    pub btn_disabled_fg: Color32,
    // Semantic accent tokens
    pub accent_success: Color32,
    pub accent_warning: Color32,
    pub accent_danger: Color32,
    pub accent_info: Color32,
    pub accent_purple: Color32,
    pub chart_down: Color32,
    pub accent_cyan: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    // 5 Macaron pastel semantic triads
    pub sky: MacaronTriad,
    pub mint: MacaronTriad,
    pub sakura: MacaronTriad,
    pub peach: MacaronTriad,
    pub lavender: MacaronTriad,
}

impl ThemePalette {
    /// Midnight Cocoa Macaron eye-friendly dark theme (60-30-10 desaturated cocoa-slate + glowing Taro).
    pub const fn twilight_cocoa_dark() -> Self {
        let bg_canvas = Color32::from_rgb(0x1F, 0x1C, 0x22);
        let bg_card_selected = Color32::from_rgb(0x23, 0x33, 0x2E);
        let accent_primary = Color32::from_rgb(0xB8, 0xAC, 0xE6);
        let accent_primary_hover = Color32::from_rgb(0xC7, 0xBC, 0xF0);
        let accent_primary_soft = Color32::from_rgb(0x34, 0x2E, 0x45);
        let accent_primary_fg = Color32::from_rgb(0x22, 0x1D, 0x29);

        let sky = MacaronTriad {
            ink: Color32::from_rgb(0xA6, 0xCC, 0xEA),
            border: Color32::from_rgb(0x49, 0x67, 0x82),
            wash: Color32::from_rgb(0x24, 0x30, 0x3B),
        };
        let mint = MacaronTriad {
            ink: Color32::from_rgb(0x98, 0xD4, 0xBA),
            border: Color32::from_rgb(0x43, 0x70, 0x5D),
            wash: Color32::from_rgb(0x22, 0x32, 0x2C),
        };
        let sakura = MacaronTriad {
            ink: Color32::from_rgb(0xE6, 0xA9, 0xB2),
            border: Color32::from_rgb(0x82, 0x4C, 0x56),
            wash: Color32::from_rgb(0x38, 0x25, 0x2A),
        };
        let peach = MacaronTriad {
            ink: Color32::from_rgb(0xE6, 0xBC, 0x98),
            border: Color32::from_rgb(0x82, 0x5F, 0x43),
            wash: Color32::from_rgb(0x36, 0x2A, 0x22),
        };
        let lavender = MacaronTriad {
            ink: Color32::from_rgb(0xC5, 0xB7, 0xEC),
            border: Color32::from_rgb(0x68, 0x5B, 0x8E),
            wash: Color32::from_rgb(0x2E, 0x28, 0x3D),
        };

        Self {
            is_dark: true,
            bg_canvas,
            bg_base: bg_canvas,
            bg_sidebar: Color32::from_rgb(0x25, 0x21, 0x29),
            bg_topbar: Color32::from_rgb(0x23, 0x1F, 0x27),
            bg_panel: Color32::from_rgb(0x24, 0x20, 0x29),
            bg_card: Color32::from_rgb(0x2B, 0x27, 0x31),
            bg_control: Color32::from_rgb(0x24, 0x20, 0x29),
            bg_card_hover: Color32::from_rgb(0x33, 0x2E, 0x3A),
            bg_card_selected,
            bg_active: bg_card_selected,
            bg_input: Color32::from_rgb(0x22, 0x1E, 0x27),
            bg_table_stripe: Color32::from_rgb(0x26, 0x22, 0x2C),
            border_subtle: Color32::from_rgb(0x3D, 0x37, 0x45),
            border: Color32::from_rgb(0x51, 0x49, 0x5B),
            border_strong: Color32::from_rgb(0x51, 0x49, 0x5B),
            accent_border: mint.border,
            text_primary: Color32::from_rgb(0xEA, 0xE3, 0xDC),
            text_secondary: Color32::from_rgb(0xBD, 0xB4, 0xAD),
            text_muted: Color32::from_rgb(0x96, 0x8D, 0x88),
            accent_primary,
            accent_primary_hover,
            accent_primary_soft,
            accent_primary_fg,
            accent: accent_primary,
            accent_hover: accent_primary_hover,
            accent_soft_bg: accent_primary_soft,
            btn_disabled_bg: Color32::from_rgb(0x31, 0x2C, 0x38),
            btn_disabled_border: Color32::from_rgb(0x44, 0x3D, 0x4D),
            btn_disabled_fg: Color32::from_rgb(0x92, 0x89, 0x9A),
            accent_success: mint.ink,
            accent_warning: peach.ink,
            accent_danger: sakura.ink,
            accent_info: sky.ink,
            accent_purple: lavender.ink,
            chart_down: sky.ink,
            accent_cyan: sky.ink,
            success: mint.ink,
            warning: peach.ink,
            danger: sakura.ink,
            sky,
            mint,
            sakura,
            peach,
            lavender,
        }
    }

    /// Vanilla Oat Patisserie eye-friendly daylight theme (60-30-10 zero pure-white glare + soft Taro).
    pub const fn studio_cream_light() -> Self {
        let bg_canvas = Color32::from_rgb(0xF7, 0xF3, 0xEC);
        let bg_card_selected = Color32::from_rgb(0xEB, 0xF4, 0xEE);
        let accent_primary = Color32::from_rgb(0x76, 0x68, 0xA6);
        let accent_primary_hover = Color32::from_rgb(0x67, 0x58, 0x96);
        let accent_primary_soft = Color32::from_rgb(0xEF, 0xEB, 0xF8);
        let accent_primary_fg = Color32::from_rgb(0xFC, 0xF9, 0xF4);

        // Desaturated warm-tinted Macaron semantic triads calibrated for WCAG AA >= 4.6:1 ink on wash.
        let sky = MacaronTriad {
            ink: Color32::from_rgb(0x3B, 0x65, 0x8E),
            border: Color32::from_rgb(0xC3, 0xD7, 0xE8),
            wash: Color32::from_rgb(0xEE, 0xF4, 0xFA),
        };
        let mint = MacaronTriad {
            ink: Color32::from_rgb(0x2E, 0x6E, 0x56),
            border: Color32::from_rgb(0xBD, 0xD9, 0xCB),
            wash: Color32::from_rgb(0xEC, 0xF5, 0xF0),
        };
        let sakura = MacaronTriad {
            ink: Color32::from_rgb(0xA6, 0x48, 0x56),
            border: Color32::from_rgb(0xE7, 0xC4, 0xC9),
            wash: Color32::from_rgb(0xF9, 0xEE, 0xF0),
        };
        let peach = MacaronTriad {
            ink: Color32::from_rgb(0x94, 0x53, 0x28),
            border: Color32::from_rgb(0xE5, 0xCA, 0xB2),
            wash: Color32::from_rgb(0xF9, 0xF1, 0xE8),
        };
        let lavender = MacaronTriad {
            ink: Color32::from_rgb(0x65, 0x55, 0x99),
            border: Color32::from_rgb(0xD1, 0xC7, 0xE8),
            wash: Color32::from_rgb(0xF2, 0xEF, 0xF9),
        };

        Self {
            is_dark: false,
            bg_canvas,
            bg_base: bg_canvas,
            bg_sidebar: Color32::from_rgb(0xEF, 0xE9, 0xE0),
            bg_topbar: Color32::from_rgb(0xF4, 0xEF, 0xE7),
            bg_panel: Color32::from_rgb(0xF2, 0xEC, 0xE3),
            bg_card: Color32::from_rgb(0xFC, 0xF9, 0xF4),
            bg_control: Color32::from_rgb(0xF2, 0xEC, 0xE3),
            bg_card_hover: Color32::from_rgb(0xF4, 0xEE, 0xE5),
            bg_card_selected,
            bg_active: bg_card_selected,
            bg_input: Color32::from_rgb(0xFB, 0xF8, 0xF3),
            bg_table_stripe: Color32::from_rgb(0xF5, 0xF0, 0xE8),
            border_subtle: Color32::from_rgb(0xE5, 0xDD, 0xD1),
            border: Color32::from_rgb(0xD4, 0xC8, 0xB8),
            border_strong: Color32::from_rgb(0xD4, 0xC8, 0xB8),
            accent_border: mint.border,
            text_primary: Color32::from_rgb(0x45, 0x3D, 0x3B),
            text_secondary: Color32::from_rgb(0x6B, 0x61, 0x5D),
            text_muted: Color32::from_rgb(0x82, 0x77, 0x72),
            accent_primary,
            accent_primary_hover,
            accent_primary_soft,
            accent_primary_fg,
            accent: accent_primary,
            accent_hover: accent_primary_hover,
            accent_soft_bg: accent_primary_soft,
            btn_disabled_bg: Color32::from_rgb(0xEB, 0xE4, 0xDA),
            btn_disabled_border: Color32::from_rgb(0xDC, 0xD2, 0xC5),
            btn_disabled_fg: Color32::from_rgb(0x78, 0x6E, 0x68),
            accent_success: mint.ink,
            accent_warning: peach.ink,
            accent_danger: sakura.ink,
            accent_info: sky.ink,
            accent_purple: lavender.ink,
            chart_down: sky.ink,
            accent_cyan: sky.ink,
            success: mint.ink,
            warning: peach.ink,
            danger: sakura.ink,
            sky,
            mint,
            sakura,
            peach,
            lavender,
        }
    }

    /// Backwards-compatible dark constructor mapped to Twilight Cocoa Macaron.
    pub const fn obsidian_dark() -> Self {
        Self::twilight_cocoa_dark()
    }

    /// Backwards-compatible light constructor mapped to Studio Cream Macaron.
    pub const fn porcelain_light() -> Self {
        Self::studio_cream_light()
    }

    pub const fn for_dark_flag(is_dark: bool) -> Self {
        if is_dark {
            Self::twilight_cocoa_dark()
        } else {
            Self::studio_cream_light()
        }
    }

    /// Returns `(foreground_text_color, badge_background_fill)` for a proxy node's latency.
    pub fn delay_badge_colors(&self, alive: bool, delay_ms: Option<u32>) -> (Color32, Color32) {
        match classify_delay(alive, delay_ms) {
            LatencyTier::Fast => (self.mint.ink, self.mint.wash),
            LatencyTier::Medium => (self.peach.ink, self.peach.wash),
            LatencyTier::Slow => (self.sakura.ink, self.sakura.wash),
            LatencyTier::Unavailable => {
                if alive {
                    (self.text_muted, self.bg_panel)
                } else {
                    (self.sakura.ink, self.sakura.wash)
                }
            }
        }
    }

    pub fn outbound_mode_color(&self, mode: OutboundMode) -> Color32 {
        match mode {
            OutboundMode::Rule => self.accent_primary,
            OutboundMode::Global => self.accent_info,
            OutboundMode::Direct => self.accent_success,
        }
    }

    pub fn toast_color(&self, level: ToastLevel) -> Color32 {
        match level {
            ToastLevel::Info => self.accent_info,
            ToastLevel::Success => self.accent_success,
            ToastLevel::Warning => self.accent_warning,
            ToastLevel::Error => self.accent_danger,
        }
    }

    /// Returns the semantic [`MacaronTriad`] associated with a toast severity level.
    pub fn toast_triad(&self, level: ToastLevel) -> MacaronTriad {
        match level {
            ToastLevel::Info => self.sky,
            ToastLevel::Success => self.mint,
            ToastLevel::Warning => self.peach,
            ToastLevel::Error => self.sakura,
        }
    }

    /// Warm Macaron 14px rounded elevated surface card frame with 1px subtle border.
    pub fn card_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border_subtle))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(16))
    }

    /// Clean 12px rounded surface frame for compact control headers.
    pub fn toolbar_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border_subtle))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(12, 10))
    }

    /// Elevated floating modal frame (Command Palette, YAML Editor, Dialogs).
    pub fn modal_frame(&self) -> Frame {
        Frame::new()
            .fill(self.bg_card)
            .stroke(Stroke::new(1.0_f32, self.border))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(18))
            .shadow(Shadow {
                offset: [0, 10],
                blur: 28,
                spread: 0,
                color: if self.is_dark {
                    Color32::from_rgba_unmultiplied(0x0D, 0x0B, 0x10, 145)
                } else {
                    Color32::from_rgba_unmultiplied(0x45, 0x3D, 0x3B, 26)
                },
            })
    }
}

/// Alpha tint helper for soft semantic indicators.
pub fn tint_fill(base: Color32, alpha_factor: f32) -> Color32 {
    let f = alpha_factor.clamp(0.0, 1.0);
    let [r, g, b, _] = base.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (255.0 * f).round() as u8)
}

/// Computes WCAG 2.1 relative luminance (`0.0..=1.0`) for an opaque sRGB `Color32`.
pub fn relative_luminance(color: Color32) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = (v as f32) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

/// Computes WCAG 2.1 contrast ratio (`1.0..=21.0`) between two opaque sRGB colors.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Resolves whether dark mode should be active for a given `ThemeMode` and OS `Theme`.
pub fn resolve_is_dark(mode: ThemeMode, os_theme: Option<Theme>) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => !matches!(os_theme, Some(Theme::Light)),
    }
}

/// Builds the custom `egui::Style` for the active Studio Cream / Twilight Cocoa `ThemePalette`
/// (`14px` windows/cards, `10px` controls/inputs, warm hairline strokes, `0px` hover jitter).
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

    visuals.panel_fill = palette.bg_canvas;
    visuals.window_fill = palette.bg_card;
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border_subtle);
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.extreme_bg_color = palette.bg_input;
    visuals.faint_bg_color = palette.bg_table_stripe;
    visuals.code_bg_color = palette.bg_panel;
    visuals.hyperlink_color = palette.accent_info;
    visuals.warn_fg_color = palette.accent_warning;
    visuals.error_fg_color = palette.accent_danger;

    visuals.selection.bg_fill = palette.accent_primary_soft;
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.accent_primary);

    let ctrl_radius = CornerRadius::same(10);
    visuals.widgets.noninteractive.bg_fill = palette.bg_panel;
    visuals.widgets.noninteractive.weak_bg_fill = palette.bg_panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.noninteractive.corner_radius = ctrl_radius;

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
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, palette.accent_primary);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_wcag_palette(label: &str, p: &ThemePalette) {
        assert_ne!(
            p.bg_card,
            Color32::WHITE,
            "{label}: bg_card must never use pure #FFFFFF glare"
        );
        assert_ne!(
            p.bg_input,
            Color32::WHITE,
            "{label}: bg_input must never use pure #FFFFFF glare"
        );
        assert_ne!(
            p.text_primary,
            Color32::WHITE,
            "{label}: text_primary must avoid pure #FFFFFF halation"
        );

        let cr_canvas = contrast_ratio(p.text_primary, p.bg_canvas);
        assert!(
            cr_canvas >= 7.0,
            "{label}: text_primary on bg_canvas contrast {cr_canvas:.2} < 7.0"
        );

        let cr_card = contrast_ratio(p.text_primary, p.bg_card);
        assert!(
            cr_card >= 7.0,
            "{label}: text_primary on bg_card contrast {cr_card:.2} < 7.0"
        );

        let cr_primary_cta = contrast_ratio(p.accent_primary_fg, p.accent_primary);
        assert!(
            cr_primary_cta >= 4.5,
            "{label}: accent_primary_fg on accent_primary contrast {cr_primary_cta:.2} < 4.5"
        );

        let cr_primary_hover = contrast_ratio(p.accent_primary_fg, p.accent_primary_hover);
        assert!(
            cr_primary_hover >= 4.5,
            "{label}: accent_primary_fg on accent_primary_hover contrast {cr_primary_hover:.2} < 4.5"
        );

        assert_eq!(
            p.btn_disabled_bg.a(),
            255,
            "{label}: btn_disabled_bg must be opaque"
        );
        assert_eq!(
            p.btn_disabled_border.a(),
            255,
            "{label}: btn_disabled_border must be opaque"
        );
        assert_eq!(
            p.btn_disabled_fg.a(),
            255,
            "{label}: btn_disabled_fg must be opaque"
        );

        let cr_disabled = contrast_ratio(p.btn_disabled_fg, p.btn_disabled_bg);
        assert!(
            cr_disabled >= 3.2,
            "{label}: btn_disabled_fg on btn_disabled_bg contrast {cr_disabled:.2} < 3.2"
        );

        for (triad_name, triad) in [
            ("sky", p.sky),
            ("mint", p.mint),
            ("sakura", p.sakura),
            ("peach", p.peach),
            ("lavender", p.lavender),
        ] {
            let cr = contrast_ratio(triad.ink, triad.wash);
            assert!(
                cr >= 4.5,
                "{label}: triad {triad_name} ink on wash contrast {cr:.2} < 4.5"
            );
        }
    }

    #[test]
    fn wcag_contrast_ratios_pass_for_studio_cream_and_twilight_cocoa() {
        assert_wcag_palette(
            "Vanilla Oat Patisserie Light",
            &ThemePalette::studio_cream_light(),
        );
        assert_wcag_palette("Midnight Cocoa Dark", &ThemePalette::twilight_cocoa_dark());
        assert_eq!(
            ThemePalette::porcelain_light(),
            ThemePalette::studio_cream_light()
        );
        assert_eq!(
            ThemePalette::obsidian_dark(),
            ThemePalette::twilight_cocoa_dark()
        );
    }

    #[test]
    fn egui_style_applies_macaron_rounding_and_surface_tokens() {
        let light = ThemePalette::studio_cream_light();
        let dark = ThemePalette::twilight_cocoa_dark();

        let ls = build_egui_style(&light);
        let ds = build_egui_style(&dark);

        assert!(!ls.visuals.dark_mode);
        assert!(ds.visuals.dark_mode);
        assert_eq!(ls.visuals.panel_fill, light.bg_canvas);
        assert_eq!(ds.visuals.panel_fill, dark.bg_canvas);
        assert_eq!(
            ls.visuals.widgets.inactive.corner_radius,
            CornerRadius::same(10)
        );
        assert_eq!(
            ds.visuals.widgets.inactive.corner_radius,
            CornerRadius::same(10)
        );
        assert_eq!(ls.visuals.window_corner_radius, CornerRadius::same(14));
        assert_eq!(ds.visuals.window_corner_radius, CornerRadius::same(14));
    }

    #[test]
    fn relative_luminance_and_contrast_extremes_are_exact() {
        assert!((relative_luminance(Color32::BLACK) - 0.0).abs() < 1e-5);
        assert!((relative_luminance(Color32::WHITE) - 1.0).abs() < 1e-5);
        assert!((contrast_ratio(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 1e-3);
        assert!((contrast_ratio(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-5);
    }
}
