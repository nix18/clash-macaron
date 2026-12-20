use crate::icons::{paint_icon, VectorIcon};
use crate::theme::{
    tint_fill, MacaronTriad, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_DISPLAY,
    FONT_MICRO,
};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Label, Layout, Margin,
    Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, TextEdit, TextStyle, TextWrapMode,
    Ui, UiBuilder, ViewportCommand, WidgetText,
};
use std::f32::consts::TAU;
use std::hash::Hash;
use std::time::Duration;

/// Visual surface styling returned by each cell in [`equal_height_card_grid`].
#[derive(Debug, Clone, Copy)]
pub struct GridCardSurface {
    pub fill: Color32,
    pub stroke: Stroke,
    pub corner_radius: u8,
    pub active_left_bar: Option<Color32>,
}

impl GridCardSurface {
    pub fn standard(palette: &ThemePalette, active: bool) -> Self {
        if active {
            Self {
                fill: palette.bg_card_selected,
                stroke: Stroke::new(1.0_f32, palette.mint.border),
                corner_radius: 14,
                active_left_bar: Some(palette.accent_success),
            }
        } else {
            Self {
                fill: palette.bg_card,
                stroke: Stroke::new(1.0_f32, palette.border_subtle),
                corner_radius: 14,
                active_left_bar: None,
            }
        }
    }
}

/// Returns the Studio Cream Macaron elevated card frame (`14px` rounding, `1px` subtle border).
pub fn card_frame(palette: &ThemePalette) -> Frame {
    palette.card_frame()
}

/// Renders a full-width Studio Cream Macaron section card (`14px` rounding, `1px` `border_subtle`).
pub fn section_card(ui: &mut Ui, palette: &ThemePalette, add_contents: impl FnOnce(&mut Ui)) {
    palette.card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        add_contents(ui);
    });
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

/// Gentle low-amplitude sinusoidal pastel wave divider (`8.0px` height, pure `egui::Shape::line`, 0 Hz idle).
pub fn wavy_divider(ui: &mut Ui, palette: &ThemePalette) {
    let width = ui.available_width().max(16.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let wave_color = if palette.is_dark {
        lerp_color(palette.border_subtle, palette.lavender.border, 0.35)
    } else {
        lerp_color(palette.border_subtle, palette.lavender.border, 0.48)
    };

    let segments = ((rect.width() / 3.0).ceil() as usize).clamp(16, 240);
    let mid_y = rect.center().y;
    let amp = 2.0_f32;
    let wavelength = 32.0_f32;
    let mut pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = (i as f32) / (segments as f32);
        let dx = t * rect.width();
        let x = rect.left() + dx;
        let y = mid_y + amp * ((dx / wavelength) * TAU).sin();
        pts.push(pos2(x, y));
    }

    ui.painter()
        .add(Shape::line(pts, Stroke::new(1.3_f32, wave_color)));
}

/// Compact rounded Macaron semantic pill badge styled with a [`MacaronTriad`] (`wash` + `border` + `ink`).
pub fn macaron_pill_badge(ui: &mut Ui, text: &str, triad: MacaronTriad) {
    const PAD_X: f32 = 8.0;
    const PILL_H: f32 = 20.0;

    let make_rt = || {
        RichText::new(text)
            .size(FONT_MICRO)
            .strong()
            .color(triad.ink)
    };
    let full_galley = WidgetText::from(make_rt()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );

    let avail = if ui.layout().main_wrap {
        ui.max_rect().width()
    } else {
        ui.available_width()
    };
    let mut truncated = false;
    let galley = if avail.is_finite() && avail > 0.0 && PAD_X * 2.0 + full_galley.size().x > avail {
        truncated = true;
        let max_text_w = (avail - PAD_X * 2.0).max(20.0);
        WidgetText::from(make_rt()).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_text_w,
            TextStyle::Small,
        )
    } else {
        full_galley
    };

    let mut pill_w = (PAD_X * 2.0 + galley.size().x).ceil();
    if avail.is_finite() && avail > 0.0 {
        pill_w = pill_w.min(avail.max(24.0));
    }

    let (rect, resp) = ui.allocate_exact_size(vec2(pill_w, PILL_H), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            triad.wash,
            Stroke::new(1.0_f32, triad.border),
            StrokeKind::Inside,
        );
        let text_pos = pos2(rect.left() + PAD_X, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, triad.ink);
    }
    if truncated {
        resp.on_hover_text(text);
    }
}

/// Per-banner visibility, hover-paused auto-dismiss countdown, and manual dismissal tracker.
#[derive(Debug, Clone, Default)]
pub struct InlineNoticeTracker {
    last_message: Option<String>,
    dismissed: bool,
    shown_at: Option<f64>,
    elapsed_unhovered: f64,
    last_frame_time: Option<f64>,
    was_hovered: bool,
}

impl InlineNoticeTracker {
    /// Synchronizes tracker state against `msg` and returns `true` when the banner should render.
    pub fn sync_and_should_show(
        &mut self,
        msg: Option<&str>,
        now: f64,
        auto_dismiss_secs: Option<f64>,
    ) -> bool {
        let Some(text) = msg.map(str::trim).filter(|s| !s.is_empty()) else {
            self.reset();
            return false;
        };

        if self.last_message.as_deref() != Some(text) {
            self.last_message = Some(text.to_string());
            self.dismissed = false;
            self.shown_at = Some(now);
            self.elapsed_unhovered = 0.0;
            self.last_frame_time = Some(now);
            self.was_hovered = false;
        }

        if self.dismissed {
            return false;
        }

        if let Some(limit) = auto_dismiss_secs {
            if self.elapsed_unhovered >= limit {
                self.dismissed = true;
                self.last_frame_time = None;
                return false;
            }
        }

        true
    }

    /// Side-effect-free visibility preview (useful for guarding leading vertical spacing).
    pub fn would_show(&self, msg: Option<&str>, auto_dismiss_secs: Option<f64>) -> bool {
        let Some(text) = msg.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if self.last_message.as_deref() != Some(text) {
            return true;
        }
        if self.dismissed {
            return false;
        }
        if let Some(limit) = auto_dismiss_secs {
            if self.elapsed_unhovered >= limit {
                return false;
            }
        }
        true
    }

    /// Manually dismisses the current notice until a new message arrives or [`Self::reset`] is called.
    pub fn dismiss(&mut self) {
        self.dismissed = true;
        self.last_frame_time = None;
        self.was_hovered = false;
    }

    /// Clears all state so even an identical subsequent message will appear freshly.
    pub fn reset(&mut self) {
        self.last_message = None;
        self.dismissed = false;
        self.shown_at = None;
        self.elapsed_unhovered = 0.0;
        self.last_frame_time = None;
        self.was_hovered = false;
    }

    pub fn is_dismissed(&self) -> bool {
        self.dismissed
    }

    pub fn shown_at(&self) -> Option<f64> {
        self.shown_at
    }

    pub fn elapsed_unhovered(&self) -> f64 {
        self.elapsed_unhovered
    }
}

/// Reusable dismissible Macaron inline notice card with hover-paused auto-dismiss countdown.
///
/// Guarantees:
/// - Strict right-side `22x22` close button reservation so wrapped long messages never overlap `VectorIcon::Close`.
/// - Pure left-to-right geometry (never uses reverse horizontal layout).
/// - 0 Hz idle repaint cost when dismissed, hidden, or paused under pointer hover; 4 Hz (`250ms`) coarse
///   tick only while visible, unhovered, and counting down.
#[allow(clippy::too_many_arguments)]
pub fn dismissible_notice_banner(
    ui: &mut Ui,
    id_salt: impl Hash,
    tracker: &mut InlineNoticeTracker,
    icon: VectorIcon,
    message: Option<&str>,
    triad: MacaronTriad,
    auto_dismiss_secs: Option<f64>,
    disable_animations: bool,
) -> bool {
    let now = ui.input(|i| i.time);
    if !tracker.sync_and_should_show(message, now, auto_dismiss_secs) {
        return false;
    }
    let text = message.unwrap_or_default().trim();

    let base_id = ui.make_persistent_id(&id_salt);
    let mut close_clicked = false;
    let mut close_hovered = false;

    let frame_resp = Frame::new()
        .fill(triad.wash)
        .stroke(Stroke::new(1.0_f32, triad.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let inner_w = ui.available_width().max(80.0);

            const ICON_SIZE: f32 = 14.0;
            const ICON_GAP: f32 = 8.0;
            const CLOSE_SIZE: f32 = 22.0;
            const RIGHT_GAP: f32 = 8.0;
            const MIN_ROW_H: f32 = 22.0;

            let text_w = (inner_w - ICON_SIZE - ICON_GAP - RIGHT_GAP - CLOSE_SIZE).max(40.0);
            let galley = WidgetText::from(RichText::new(text).size(FONT_CAPTION).color(triad.ink))
                .into_galley(ui, Some(TextWrapMode::Wrap), text_w, TextStyle::Body);

            let text_h = galley.size().y;
            let row_h = text_h.ceil().max(MIN_ROW_H);
            let (row_rect, _) = ui.allocate_exact_size(vec2(inner_w, row_h), Sense::hover());

            let close_rect = Rect::from_min_size(
                pos2(
                    row_rect.right() - CLOSE_SIZE,
                    row_rect.center().y - CLOSE_SIZE * 0.5,
                ),
                vec2(CLOSE_SIZE, CLOSE_SIZE),
            );
            let close_resp = ui
                .interact(close_rect, Id::new((base_id, "close")), Sense::click())
                .on_hover_text("关闭 / Dismiss");
            close_hovered = close_resp.hovered();
            if close_hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if close_resp.clicked() {
                close_clicked = true;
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

                let text_y = if text_h < row_h {
                    row_rect.center().y - text_h * 0.5
                } else {
                    row_rect.top()
                };
                ui.painter().galley(
                    pos2(row_rect.left() + ICON_SIZE + ICON_GAP, text_y),
                    galley,
                    triad.ink,
                );

                if close_hovered {
                    ui.painter().rect_filled(
                        close_rect,
                        CornerRadius::same(11),
                        tint_fill(triad.border, 0.35),
                    );
                }
                let close_icon_rect = Rect::from_center_size(close_rect.center(), vec2(11.0, 11.0));
                paint_icon(
                    ui.painter(),
                    close_icon_rect,
                    VectorIcon::Close,
                    if close_hovered {
                        triad.ink
                    } else {
                        tint_fill(triad.ink, 0.78)
                    },
                );
            }
        });

    if close_clicked {
        tracker.dismiss();
        ui.ctx().request_repaint();
        return true;
    }

    let card_rect = frame_resp.response.rect;
    let is_hovered =
        frame_resp.response.hovered() || close_hovered || ui.rect_contains_pointer(card_rect);

    let prev_time = tracker.last_frame_time.unwrap_or(now);
    let dt = (now - prev_time).clamp(0.0, 0.5);
    tracker.last_frame_time = Some(now);

    if is_hovered {
        tracker.was_hovered = true;
    } else {
        if !tracker.was_hovered {
            tracker.elapsed_unhovered += dt;
        }
        tracker.was_hovered = false;
    }

    if let Some(limit) = auto_dismiss_secs {
        if tracker.elapsed_unhovered >= limit {
            tracker.dismiss();
            ui.ctx().request_repaint();
        } else {
            if !disable_animations && limit > 0.0 && ui.is_rect_visible(card_rect) {
                let frac = (1.0 - tracker.elapsed_unhovered / limit).clamp(0.0, 1.0) as f32;
                let inset_x = 12.0_f32;
                let max_bar_w = (card_rect.width() - inset_x * 2.0).max(0.0);
                let bar_w = max_bar_w * frac;
                if bar_w > 0.5 {
                    let bar_rect = Rect::from_min_size(
                        pos2(card_rect.left() + inset_x, card_rect.bottom() - 3.0),
                        vec2(bar_w, 2.0),
                    );
                    ui.painter().rect_filled(
                        bar_rect,
                        CornerRadius::same(1),
                        tint_fill(triad.ink, 0.32),
                    );
                }
            }
            if !is_hovered {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
        }
    }

    true
}

/// Single-frame `Shape::Noop`-deferred Equal-Height & Strictly Top-Aligned Multi-Column Card Grid.
///
/// Guarantees:
/// - `0.0px` top-edge delta across all cards in the same row (eliminates `Align::Center` Staircase Bug).
/// - `0.0px` bottom-edge delta across all cards in the same row (every card stretches to the exact
///   maximum content height of that row on the *same* frame with zero 1-frame lag).
#[allow(clippy::too_many_arguments)]
pub fn equal_height_card_grid<T>(
    ui: &mut Ui,
    id_salt: impl Hash,
    items: &[T],
    min_col_width: f32,
    max_cols: usize,
    col_gap: f32,
    row_gap: f32,
    inner_pad: egui::Vec2,
    mut render_cell: impl FnMut(&mut Ui, usize, &T, f32) -> GridCardSurface,
) {
    if items.is_empty() {
        return;
    }

    let grid_id = ui.make_persistent_id(&id_salt);
    let avail_w = ui.available_width().max(min_col_width);
    let max_cols = max_cols.max(1);
    let cols = ((avail_w + col_gap) / (min_col_width + col_gap))
        .floor()
        .clamp(1.0, max_cols as f32) as usize;
    let col_w = ((avail_w - col_gap * (cols.saturating_sub(1) as f32)) / (cols as f32))
        .floor()
        .max(140.0);
    let inner_w = (col_w - inner_pad.x * 2.0).max(80.0);
    let parent_item_spacing_y = ui.spacing().item_spacing.y;

    let total_rows = items.chunks(cols).len();
    for (row_idx, row_slice) in items.chunks(cols).enumerate() {
        let row_origin = ui.cursor().min;
        let mut deferred_cards: Vec<(
            egui::layers::ShapeIdx,
            egui::layers::ShapeIdx,
            f32,
            GridCardSurface,
        )> = Vec::with_capacity(row_slice.len());
        let mut max_content_h: f32 = 24.0;

        for (col_idx, item) in row_slice.iter().enumerate() {
            let abs_idx = row_idx * cols + col_idx;
            let cell_x = row_origin.x + (col_idx as f32) * (col_w + col_gap);
            let bg_shape_idx = ui.painter().add(Shape::Noop);
            let bar_shape_idx = ui.painter().add(Shape::Noop);

            let content_rect = Rect::from_min_size(
                pos2(cell_x + inner_pad.x, row_origin.y + inner_pad.y),
                vec2(inner_w, 10_000.0),
            );
            let mut cell_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt((grid_id, abs_idx))
                    .max_rect(content_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            cell_ui.set_min_width(inner_w);
            cell_ui.set_max_width(inner_w);

            let surface = render_cell(&mut cell_ui, abs_idx, item, inner_w);
            let used_h = (cell_ui.min_rect().bottom() - content_rect.top()).max(0.0);
            max_content_h = max_content_h.max(used_h);
            deferred_cards.push((bg_shape_idx, bar_shape_idx, cell_x, surface));
        }

        let row_outer_h = (max_content_h + inner_pad.y * 2.0).ceil();

        for (bg_idx, bar_idx, cell_x, surface) in deferred_cards {
            let outer_rect =
                Rect::from_min_size(pos2(cell_x, row_origin.y), vec2(col_w, row_outer_h));
            ui.painter().set(
                bg_idx,
                Shape::Rect(egui::epaint::RectShape::new(
                    outer_rect,
                    CornerRadius::same(surface.corner_radius),
                    surface.fill,
                    surface.stroke,
                    StrokeKind::Inside,
                )),
            );
            if let Some(bar_col) = surface.active_left_bar {
                let bar_rect = Rect::from_min_max(
                    pos2(outer_rect.left() + 1.0, outer_rect.top() + 10.0),
                    pos2(outer_rect.left() + 4.0, outer_rect.bottom() - 10.0),
                );
                ui.painter().set(
                    bar_idx,
                    Shape::rect_filled(bar_rect, CornerRadius::same(2), bar_col),
                );
            }
        }

        let row_full_rect = Rect::from_min_size(row_origin, vec2(avail_w, row_outer_h));
        ui.allocate_rect(row_full_rect, Sense::hover());

        if row_idx + 1 < total_rows {
            ui.add_space((row_gap - parent_item_spacing_y).max(0.0));
        }
    }
}

/// Specification for a clean, fixed-height (`68.0px`) metric card.
pub struct MetricCardSpec<'a> {
    pub title: &'a str,
    pub value: &'a str,
    pub subtitle: Option<&'a str>,
    pub hover_tooltip: Option<&'a str>,
    pub dot_color: Color32,
}

/// Computes balanced responsive column count without ugly `3 + 1` orphan cards.
pub fn balanced_grid_cols(item_count: usize, avail_w: f32, min_col_w: f32, gap: f32) -> usize {
    if item_count <= 1 {
        return 1;
    }
    let max_fit = ((avail_w + gap) / (min_col_w + gap)).floor().max(1.0) as usize;
    if max_fit >= item_count {
        item_count
    } else if item_count == 4 && max_fit >= 2 {
        2
    } else {
        max_fit.min(item_count)
    }
}

/// Clean fixed-height (`68.0px`) responsive Macaron metric card strip (`0.0px` top/bottom delta).
pub fn metric_cards_grid(
    ui: &mut Ui,
    id_salt: impl Hash,
    specs: &[MetricCardSpec<'_>],
    min_col_w: f32,
    palette: &ThemePalette,
) {
    const CARD_H: f32 = 68.0;
    const GAP: f32 = 12.0;
    if specs.is_empty() {
        return;
    }

    let base_id = ui.make_persistent_id(&id_salt);
    let avail_w = ui.available_width().max(min_col_w);
    let cols = balanced_grid_cols(specs.len(), avail_w, min_col_w, GAP);
    let col_w = ((avail_w - GAP * (cols.saturating_sub(1) as f32)) / (cols as f32))
        .floor()
        .max(120.0);
    let parent_spacing_y = ui.spacing().item_spacing.y;

    let total_rows = specs.chunks(cols).len();
    for (r_idx, chunk) in specs.chunks(cols).enumerate() {
        let row_origin = ui.cursor().min;

        for (c_idx, spec) in chunk.iter().enumerate() {
            let x = row_origin.x + (c_idx as f32) * (col_w + GAP);
            let card_rect = Rect::from_min_size(pos2(x, row_origin.y), vec2(col_w, CARD_H));
            let resp = ui.interact(card_rect, Id::new((base_id, r_idx, c_idx)), Sense::hover());

            if ui.is_rect_visible(card_rect) {
                ui.painter().rect(
                    card_rect,
                    CornerRadius::same(14),
                    palette.bg_card,
                    Stroke::new(1.0_f32, palette.border_subtle),
                    StrokeKind::Inside,
                );

                // Row 1: subtle 5.5px dot + title on left, optional secondary rate right-aligned
                let top_y = card_rect.top() + 17.0;
                ui.painter().circle_filled(
                    pos2(card_rect.left() + 16.0, top_y),
                    2.75,
                    spec.dot_color,
                );

                if let Some(sub) = spec.subtitle {
                    ui.painter().text(
                        pos2(card_rect.right() - 14.0, top_y),
                        egui::Align2::RIGHT_CENTER,
                        sub,
                        FontId::monospace(FONT_MICRO),
                        palette.text_muted,
                    );
                }

                ui.painter().text(
                    pos2(card_rect.left() + 25.0, top_y),
                    egui::Align2::LEFT_CENTER,
                    spec.title,
                    FontId::proportional(FONT_CAPTION),
                    palette.text_secondary,
                );

                // Row 2: crisp truncated tabular value
                let val_rect = Rect::from_min_max(
                    pos2(card_rect.left() + 14.0, card_rect.top() + 33.0),
                    pos2(card_rect.right() - 14.0, card_rect.bottom() - 8.0),
                );
                let mut val_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt((base_id, "val", r_idx, c_idx))
                        .max_rect(val_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                val_ui.add(
                    Label::new(
                        RichText::new(spec.value)
                            .size(FONT_DISPLAY)
                            .strong()
                            .monospace()
                            .color(palette.text_primary),
                    )
                    .truncate(),
                );
            }

            if let Some(tip) = spec.hover_tooltip {
                resp.on_hover_text(tip);
            } else {
                resp.on_hover_text(match spec.subtitle {
                    Some(s) => format!("{}: {}\n{}", spec.title, spec.value, s),
                    None => format!("{}: {}", spec.title, spec.value),
                });
            }
        }

        ui.allocate_rect(
            Rect::from_min_size(row_origin, vec2(avail_w, CARD_H)),
            Sense::hover(),
        );
        if r_idx + 1 < total_rows {
            ui.add_space((GAP - parent_spacing_y).max(0.0));
        }
    }
}

/// Fixed-height (`56.0px`) 2-line key/value tile grid (e.g., Exit IP Location / Timezone / ASN, About diagnostics).
pub fn info_tiles_grid(
    ui: &mut Ui,
    id_salt: impl Hash,
    fields: &[(&str, &str)],
    min_col_w: f32,
    palette: &ThemePalette,
) {
    const TILE_H: f32 = 56.0;
    const GAP: f32 = 10.0;
    if fields.is_empty() {
        return;
    }

    let base_id = ui.make_persistent_id(&id_salt);
    let avail_w = ui.available_width().max(min_col_w);
    let cols = balanced_grid_cols(fields.len(), avail_w, min_col_w, GAP);
    let col_w = ((avail_w - GAP * (cols.saturating_sub(1) as f32)) / (cols as f32))
        .floor()
        .max(120.0);
    let parent_spacing_y = ui.spacing().item_spacing.y;

    let total_rows = fields.chunks(cols).len();
    for (r_idx, chunk) in fields.chunks(cols).enumerate() {
        let row_origin = ui.cursor().min;

        for (c_idx, (k, v)) in chunk.iter().enumerate() {
            let x = row_origin.x + (c_idx as f32) * (col_w + GAP);
            let tile_rect = Rect::from_min_size(pos2(x, row_origin.y), vec2(col_w, TILE_H));
            let resp = ui.interact(tile_rect, Id::new((base_id, r_idx, c_idx)), Sense::hover());

            if ui.is_rect_visible(tile_rect) {
                ui.painter().rect(
                    tile_rect,
                    CornerRadius::same(10),
                    palette.bg_panel,
                    Stroke::new(1.0_f32, palette.border_subtle),
                    StrokeKind::Inside,
                );
                let inner = tile_rect.shrink2(vec2(12.0, 8.0));
                let mut cell_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt((base_id, "kv", r_idx, c_idx))
                        .max_rect(inner)
                        .layout(Layout::top_down(Align::Min)),
                );
                cell_ui.spacing_mut().item_spacing.y = 3.0;
                cell_ui.add(
                    Label::new(RichText::new(*k).size(FONT_MICRO).color(palette.text_muted))
                        .truncate(),
                );
                cell_ui.add(
                    Label::new(
                        RichText::new(*v)
                            .size(FONT_BODY)
                            .strong()
                            .color(palette.text_primary),
                    )
                    .truncate(),
                );
            }
            resp.on_hover_text(*v);
        }

        ui.allocate_rect(
            Rect::from_min_size(row_origin, vec2(avail_w, TILE_H)),
            Sense::hover(),
        );
        if r_idx + 1 < total_rows {
            ui.add_space((GAP - parent_spacing_y).max(0.0));
        }
    }
}

/// Pure `Layout::left_to_right` two-zone header/toolbar split (never uses reverse horizontal layout).
///
/// Allocates strictly disjoint horizontal zones when wide enough, allows the left zone to expand
/// vertically without clipping wrapped multi-line CJK subtitles, vertically centers the right
/// controls within the measured row height, and stacks cleanly below `stack_below_width`.
pub fn split_row(
    ui: &mut Ui,
    id_salt: impl Hash,
    row_height: f32,
    right_width: f32,
    stack_below_width: f32,
    add_left: impl FnOnce(&mut Ui, f32),
    add_right: impl FnOnce(&mut Ui),
) {
    let base_id = ui.make_persistent_id(&id_salt);
    let avail_w = ui.available_width();
    let gap = 10.0;

    if avail_w >= stack_below_width && avail_w > right_width + gap + 80.0 {
        let start_min = ui.cursor().min;
        let left_w = (avail_w - right_width - gap).floor().max(80.0);

        // Clip ONLY along the X-axis so multi-line wrapped subtitles can expand freely downward
        // without bottom clipping while still staying strictly disjoint from the right zone.
        let parent_clip = ui.clip_rect();
        let left_clip = Rect::from_min_max(
            pos2(
                (start_min.x - 2.0).max(parent_clip.min.x),
                parent_clip.min.y,
            ),
            pos2(
                (start_min.x + left_w + 2.0).min(parent_clip.max.x),
                parent_clip.max.y,
            ),
        );

        let left_rect = Rect::from_min_size(start_min, vec2(left_w, row_height));
        let mut left_ui = ui.new_child(
            UiBuilder::new()
                .id_salt((base_id, "L"))
                .max_rect(left_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        left_ui.set_clip_rect(left_clip);
        add_left(&mut left_ui, left_w);

        let left_h = left_ui.min_rect().height();
        // Give wrapped multi-line subtitles extra bottom breathing room for CJK descenders.
        let padded_left_h = if left_h > row_height {
            left_h + 4.0
        } else {
            left_h
        };
        let used_h_for_right = row_height.max(padded_left_h);

        let right_rect = Rect::from_min_size(
            pos2(start_min.x + left_w + gap, start_min.y),
            vec2(right_width, used_h_for_right),
        );
        let mut right_ui = ui.new_child(
            UiBuilder::new()
                .id_salt((base_id, "R"))
                .max_rect(right_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        add_right(&mut right_ui);

        let used_h = used_h_for_right.max(right_ui.min_rect().height());
        ui.allocate_rect(
            Rect::from_min_size(start_min, vec2(avail_w, used_h)),
            Sense::hover(),
        );
    } else {
        let left_resp = ui.allocate_ui_with_layout(
            vec2(avail_w, row_height),
            Layout::left_to_right(Align::Center),
            |ui| add_left(ui, avail_w),
        );
        if left_resp.response.rect.height() > row_height {
            ui.add_space(6.0);
        } else {
            ui.add_space(4.0);
        }
        ui.allocate_ui_with_layout(
            vec2(avail_w, row_height),
            Layout::left_to_right(Align::Center),
            |ui| add_right(ui),
        );
    }
}

fn select_all_text_edit(ctx: &egui::Context, id: Id, text: &str) {
    let char_len = text.chars().count();
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(char_len),
        )));
    state.store(ctx, id);
}

fn ensure_text_edit_selection(ctx: &egui::Context, id: Id, text: &str) {
    let has_selection = egui::text_edit::TextEditState::load(ctx, id)
        .and_then(|s| s.cursor.char_range())
        .is_some_and(|r| r.primary.index != r.secondary.index);
    if !has_selection && !text.is_empty() {
        select_all_text_edit(ctx, id, text);
    }
}

fn capture_pre_secondary_selection(ui: &Ui, text_id: Id) -> Option<egui::text::CCursorRange> {
    ui.input(|i| i.pointer.secondary_pressed())
        .then(|| {
            egui::text_edit::TextEditState::load(ui.ctx(), text_id)
                .and_then(|s| s.cursor.char_range())
                .filter(|r| r.primary.index != r.secondary.index)
        })
        .flatten()
}

fn restore_pre_secondary_selection(
    text_resp: &Response,
    saved_range: Option<egui::text::CCursorRange>,
) {
    if text_resp.hovered() {
        if let Some(range) = saved_range {
            let mut state = egui::text_edit::TextEditState::load(&text_resp.ctx, text_resp.id)
                .unwrap_or_default();
            state.cursor.set_char_range(Some(range));
            state.store(&text_resp.ctx, text_resp.id);
        }
    }
}

fn attach_text_edit_context_menu(text_resp: &Response, value: &mut String) -> bool {
    let mut cleared = false;
    text_resp.context_menu(|ui| {
        ui.set_min_width(96.0);
        let has_text = !value.is_empty();

        if ui
            .add_enabled(has_text, egui::Button::new("剪切"))
            .clicked()
        {
            ensure_text_edit_selection(ui.ctx(), text_resp.id, value);
            ui.ctx().memory_mut(|m| m.request_focus(text_resp.id));
            ui.ctx().send_viewport_cmd(ViewportCommand::RequestCut);
            ui.ctx().request_repaint();
            ui.close_menu();
        }
        if ui
            .add_enabled(has_text, egui::Button::new("复制"))
            .clicked()
        {
            ensure_text_edit_selection(ui.ctx(), text_resp.id, value);
            ui.ctx().memory_mut(|m| m.request_focus(text_resp.id));
            ui.ctx().send_viewport_cmd(ViewportCommand::RequestCopy);
            ui.ctx().request_repaint();
            ui.close_menu();
        }
        if ui.button("粘贴").clicked() {
            ui.ctx().memory_mut(|m| m.request_focus(text_resp.id));
            ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            ui.ctx().request_repaint();
            ui.close_menu();
        }
        if ui
            .add_enabled(has_text, egui::Button::new("全选"))
            .clicked()
        {
            select_all_text_edit(ui.ctx(), text_resp.id, value);
            ui.ctx().memory_mut(|m| m.request_focus(text_resp.id));
            ui.ctx().request_repaint();
            ui.close_menu();
        }
        ui.separator();
        if ui
            .add_enabled(has_text, egui::Button::new("清空"))
            .clicked()
        {
            value.clear();
            let mut state =
                egui::text_edit::TextEditState::load(ui.ctx(), text_resp.id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(0),
                )));
            state.store(ui.ctx(), text_resp.id);
            ui.ctx().memory_mut(|m| m.request_focus(text_resp.id));
            cleared = true;
            ui.close_menu();
        }
    });
    cleared
}

/// Exact `30.0px` single-line text input box with Macaron `10px` radius, focus ring and `0.0px` baseline error.
pub fn text_input_box(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    width: f32,
    palette: &ThemePalette,
) -> Response {
    let target_w = width.max(72.0);
    let (rect, _) = ui.allocate_exact_size(vec2(target_w, CONTROL_HEIGHT), Sense::hover());
    let bg_idx = ui.painter().add(Shape::Noop);

    let inner_rect = rect.shrink2(vec2(10.0, 0.0));
    let mut child_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child_ui.spacing_mut().interact_size.y = 20.0;

    let pre_selection = capture_pre_secondary_selection(&child_ui, child_ui.next_auto_id());
    let mut text_resp = child_ui.add(
        TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(inner_rect.width().max(32.0))
            .frame(false),
    );
    restore_pre_secondary_selection(&text_resp, pre_selection);
    if attach_text_edit_context_menu(&text_resp, value) {
        text_resp.mark_changed();
    }

    let border_col = if text_resp.has_focus() {
        palette.accent_primary
    } else if text_resp.hovered() {
        palette.border_strong
    } else {
        palette.border
    };
    ui.painter().set(
        bg_idx,
        Shape::rect_filled(rect, CornerRadius::same(10), palette.bg_input),
    );
    if text_resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(11),
            Stroke::new(1.5_f32, tint_fill(palette.accent_primary, 0.22)),
            StrokeKind::Outside,
        );
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    text_resp
}

/// Exact `30.0px` vector-icon search input box with [`VectorIcon::Search`] and clear button [`VectorIcon::Close`].
pub fn vector_search_capsule(
    ui: &mut Ui,
    query: &mut String,
    hint: &str,
    width: f32,
    palette: &ThemePalette,
) -> Response {
    let target_w = width.max(116.0);
    let (rect, _) = ui.allocate_exact_size(vec2(target_w, CONTROL_HEIGHT), Sense::hover());
    let bg_idx = ui.painter().add(Shape::Noop);

    let inner_rect = rect.shrink2(vec2(9.0, 0.0));
    let mut child_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child_ui.spacing_mut().interact_size.y = 20.0;
    child_ui.spacing_mut().item_spacing.x = 6.0;

    let (icon_rect, _) = child_ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
    paint_icon(
        child_ui.painter(),
        icon_rect,
        VectorIcon::Search,
        palette.text_muted,
    );

    let has_clear = !query.is_empty();
    let clear_reserve = if has_clear { 24.0 } else { 0.0 };
    let edit_w = (inner_rect.width() - 20.0 - clear_reserve).max(36.0);

    let pre_selection = capture_pre_secondary_selection(&child_ui, child_ui.next_auto_id());
    let mut text_resp = child_ui.add(
        TextEdit::singleline(query)
            .hint_text(hint)
            .desired_width(edit_w)
            .frame(false),
    );
    restore_pre_secondary_selection(&text_resp, pre_selection);

    if has_clear {
        let (clear_rect, clear_resp) =
            child_ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
        if clear_resp.hovered() {
            child_ui.painter().rect_filled(
                clear_rect,
                CornerRadius::same(6),
                palette.bg_card_hover,
            );
        }
        paint_icon(
            child_ui.painter(),
            clear_rect.shrink(3.5),
            VectorIcon::Close,
            if clear_resp.hovered() {
                palette.text_primary
            } else {
                palette.text_muted
            },
        );
        if clear_resp.clicked() {
            query.clear();
            text_resp.mark_changed();
        }
    }

    if attach_text_edit_context_menu(&text_resp, query) {
        text_resp.mark_changed();
    }

    let border_col = if text_resp.has_focus() {
        palette.accent_primary
    } else if text_resp.hovered() {
        palette.border_strong
    } else {
        palette.border
    };
    ui.painter().set(
        bg_idx,
        Shape::rect_filled(rect, CornerRadius::same(10), palette.bg_input),
    );
    if text_resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(11),
            Stroke::new(1.5_f32, tint_fill(palette.accent_primary, 0.22)),
            StrokeKind::Outside,
        );
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    text_resp
}

/// Restrained Macaron segmented selector locked to exact `30.0px` outer height.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: T,
    options: &[(T, &str)],
    palette: &ThemePalette,
) -> Option<T> {
    let mut selected_next = None;
    let enabled = ui.is_enabled();
    let visible = ui.is_visible();
    let bg_slot = (!enabled).then(|| ui.painter().add(egui::Shape::Noop));
    let frame = if enabled {
        Frame::new()
            .fill(palette.bg_panel)
            .stroke(Stroke::new(1.0_f32, palette.border_subtle))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(2))
    } else {
        Frame::new().inner_margin(Margin::same(2))
    };
    let frame_resp = frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.allocate_ui_with_layout(
            vec2(0.0, CONTROL_HEIGHT - 6.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                for &(val, label) in options {
                    let active = current == val;
                    let init_fg = if active {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    };
                    let build_galley = |ui: &Ui, color: Color32| {
                        let rt = if active {
                            RichText::new(label)
                                .size(FONT_CAPTION)
                                .strong()
                                .color(color)
                        } else {
                            RichText::new(label).size(FONT_CAPTION).color(color)
                        };
                        egui::WidgetText::from(rt).into_galley(
                            ui,
                            Some(egui::TextWrapMode::Extend),
                            f32::INFINITY,
                            egui::TextStyle::Button,
                        )
                    };

                    let mut galley = build_galley(ui, init_fg);
                    let seg_w = (galley.size().x + 20.0).ceil().max(48.0);
                    let (seg_rect, resp) =
                        ui.allocate_exact_size(vec2(seg_w, 24.0), Sense::click());
                    if ui.is_rect_visible(seg_rect) && visible {
                        let painter = if enabled {
                            ui.painter().clone()
                        } else {
                            ui.ctx()
                                .layer_painter(ui.layer_id())
                                .with_clip_rect(ui.clip_rect())
                        };
                        if active {
                            let (fill, stroke) = if enabled {
                                (palette.bg_control, palette.border)
                            } else if palette.is_dark {
                                (
                                    Color32::from_rgb(0x3B, 0x34, 0x47),
                                    Color32::from_rgb(0x64, 0x59, 0x76),
                                )
                            } else {
                                (
                                    Color32::from_rgb(0xDC, 0xD3, 0xC6),
                                    Color32::from_rgb(0xA8, 0x9A, 0x8A),
                                )
                            };
                            painter.rect(
                                seg_rect,
                                CornerRadius::same(8),
                                fill,
                                Stroke::new(1.0_f32, stroke),
                                StrokeKind::Inside,
                            );
                        } else if enabled && resp.hovered() {
                            painter.rect_filled(
                                seg_rect,
                                CornerRadius::same(8),
                                palette.bg_card_hover,
                            );
                        }
                        let fg = if !enabled {
                            if palette.is_dark {
                                if active {
                                    Color32::from_rgb(0xCB, 0xC3, 0xBC)
                                } else {
                                    Color32::from_rgb(0xA3, 0x9A, 0x94)
                                }
                            } else if active {
                                Color32::from_rgb(0x4E, 0x46, 0x43)
                            } else {
                                Color32::from_rgb(0x6B, 0x61, 0x5D)
                            }
                        } else if active || resp.hovered() {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        };
                        if fg != init_fg {
                            galley = build_galley(ui, fg);
                        }
                        let text_pos = pos2(
                            seg_rect.center().x - galley.size().x * 0.5,
                            seg_rect.center().y - galley.size().y * 0.5,
                        );
                        painter.galley(text_pos, galley, fg);
                    }
                    if enabled && resp.clicked() && !active {
                        selected_next = Some(val);
                    }
                }
            },
        );
    });
    if let Some(slot) = bg_slot {
        if visible && ui.is_rect_visible(frame_resp.response.rect) {
            let outer_border = if palette.is_dark {
                Color32::from_rgb(0x49, 0x41, 0x56)
            } else {
                Color32::from_rgb(0xCE, 0xC2, 0xB3)
            };
            ui.ctx()
                .layer_painter(ui.layer_id())
                .with_clip_rect(ui.clip_rect())
                .set(
                    slot,
                    egui::Shape::from(egui::epaint::RectShape::new(
                        frame_resp.response.rect,
                        CornerRadius::same(10),
                        palette.bg_panel,
                        Stroke::new(1.0_f32, outer_border),
                        StrokeKind::Inside,
                    )),
                );
        }
    }
    selected_next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{apply_theme, build_system_font_definitions};
    use cp_types::ThemeMode;

    #[test]
    fn split_row_multiline_chinese_subtitle_expands_without_vertical_clip() {
        let ctx = egui::Context::default();
        let (fonts, _) = build_system_font_definitions();
        ctx.set_fonts(fonts);
        let palette = apply_theme(&ctx, ThemeMode::Light);

        let mut allocated_h = 0.0_f32;
        let mut row_start_y = 0.0_f32;
        let mut left_clip_rect = Rect::NOTHING;
        let mut left_content_rect = Rect::NOTHING;
        let mut right_widget_rect = Rect::NOTHING;
        let mut next_row_y = 0.0_f32;

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 600.0))),
            ..Default::default()
        };

        let _ = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    vec2(320.0, 400.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_min_width(320.0);
                        ui.set_max_width(320.0);
                        row_start_y = ui.cursor().min.y;
                        split_row(
                            ui,
                            "test_zh_multiline_row",
                            CONTROL_HEIGHT,
                            64.0,
                            240.0,
                            |ui, left_w| {
                                left_clip_rect = ui.clip_rect();
                                let v_resp = ui.vertical(|ui| {
                                    ui.set_max_width(left_w);
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.label(
                                        RichText::new("自动检查版本更新 (Auto Update)")
                                            .size(FONT_BODY)
                                            .color(palette.text_primary),
                                    );
                                    ui.label(
                                        RichText::new(
                                            "开启后将在应用启动时静默检查 GitHub Releases 最新版本，并提供一键升级与镜像加速下载体验。",
                                        )
                                        .size(FONT_CAPTION)
                                        .color(palette.text_muted),
                                    );
                                });
                                left_content_rect = v_resp.response.rect;
                            },
                            |ui| {
                                let (r, _) =
                                    ui.allocate_exact_size(vec2(36.0, 20.0), Sense::hover());
                                right_widget_rect = r;
                            },
                        );
                        next_row_y = ui.cursor().min.y;
                        allocated_h = next_row_y - row_start_y - ui.spacing().item_spacing.y;
                    },
                );
            });
        });

        assert!(
            allocated_h > 36.0,
            "multi-line Chinese subtitle split_row height ({allocated_h:.1}px) must strictly exceed 36.0px"
        );
        assert!(
            left_content_rect.top() >= row_start_y - 0.5,
            "left_content_rect.top() ({:.1}) must not shift above row_start_y ({:.1})",
            left_content_rect.top(),
            row_start_y
        );
        assert!(
            left_content_rect.bottom() + 2.0 <= row_start_y + allocated_h + 0.5,
            "row height ({:.1}) must provide bottom breathing room below left_content_rect ({:.1}..{:.1})",
            allocated_h,
            left_content_rect.top(),
            left_content_rect.bottom()
        );
        assert!(
            left_clip_rect.max.y >= left_content_rect.max.y,
            "left_ui clip_rect.max.y ({:.1}) must NOT clip below left_content_rect.max.y ({:.1})",
            left_clip_rect.max.y,
            left_content_rect.max.y
        );
        let expected_mid_y = row_start_y + allocated_h * 0.5;
        assert!(
            (right_widget_rect.center().y - expected_mid_y).abs() <= 1.5,
            "right control center_y ({:.1}) should be vertically centered inside row ({:.1})",
            right_widget_rect.center().y,
            expected_mid_y
        );
    }

    #[test]
    fn wavy_divider_and_macaron_pill_badge_render_in_light_and_dark() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            let palette = apply_theme(&ctx, mode);

            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    section_card(ui, &palette, |ui| {
                        ui.horizontal(|ui| {
                            macaron_pill_badge(ui, "Sky", palette.sky);
                            macaron_pill_badge(ui, "Mint", palette.mint);
                            macaron_pill_badge(ui, "Sakura", palette.sakura);
                            macaron_pill_badge(ui, "Peach", palette.peach);
                            macaron_pill_badge(ui, "Lavender", palette.lavender);
                        });
                        wavy_divider(ui, &palette);
                    });
                });
            });

            assert!(
                !out.shapes.is_empty(),
                "macaron primitives should emit shapes in {mode:?}"
            );
        }
    }

    fn collect_flat_shapes<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
        match shape {
            Shape::Vec(children) => {
                for ch in children {
                    collect_flat_shapes(ch, out);
                }
            }
            other => out.push(other),
        }
    }

    #[test]
    fn dismissible_notice_banner_renders_and_dismisses_cleanly_at_zero_hz() {
        let ctx = egui::Context::default();
        let (fonts, _) = build_system_font_definitions();
        ctx.set_fonts(fonts);
        let palette = apply_theme(&ctx, ThemeMode::Light);

        let mut tracker = InlineNoticeTracker::default();
        let msg = "Stable: v1.19.35 / Alpha: alpha-148bb6b / Smart: alpha-smart-1348c4d";
        let mut rendered = false;
        let mut banner_rect = Rect::NOTHING;

        let make_input = |time: f64, events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 320.0))),
            time: Some(time),
            events,
            ..Default::default()
        };

        // Frame 1: renders text + close button, requests 4 Hz coarse countdown check
        let out1 = ctx.run(make_input(1.0, Vec::new()), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let start_y = ui.cursor().min.y;
                let left_x = ui.cursor().min.x;
                rendered = dismissible_notice_banner(
                    ui,
                    "test_dismiss_click",
                    &mut tracker,
                    VectorIcon::CheckCircle,
                    Some(msg),
                    palette.mint,
                    Some(6.0),
                    false,
                );
                let end_y = ui.cursor().min.y - ui.spacing().item_spacing.y;
                banner_rect =
                    Rect::from_min_max(pos2(left_x, start_y), pos2(ui.max_rect().right(), end_y));
            });
        });
        assert!(rendered, "fresh notice should render");
        assert!(!tracker.is_dismissed());
        assert_eq!(tracker.shown_at(), Some(1.0));
        let delay1 = out1.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            delay1 <= Duration::from_millis(250),
            "visible unhovered notice should schedule 4 Hz countdown repaint, got {delay1:?}"
        );

        let mut flat = Vec::new();
        for clipped in &out1.shapes {
            collect_flat_shapes(&clipped.shape, &mut flat);
        }
        let found_text = flat.iter().any(|s| match s {
            Shape::Text(ts) => ts.galley.text().contains("v1.19.35"),
            _ => false,
        });
        assert!(found_text, "notice banner must paint message text");

        // Frame 2: click close button on the right edge (12px inner margin + 11px half of 22px button = 23px from right)
        let close_click_pos = pos2(banner_rect.right() - 23.0, banner_rect.center().y);
        let _ = ctx.run(
            make_input(
                1.2,
                vec![
                    egui::Event::PointerMoved(close_click_pos),
                    egui::Event::PointerButton {
                        pos: close_click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos: close_click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            ),
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rendered = dismissible_notice_banner(
                        ui,
                        "test_dismiss_click",
                        &mut tracker,
                        VectorIcon::CheckCircle,
                        Some(msg),
                        palette.mint,
                        Some(6.0),
                        false,
                    );
                });
            },
        );
        assert!(
            tracker.is_dismissed(),
            "clicking close button must dismiss notice"
        );

        // Frame 3: subsequent frame returns false immediately; Frame 4 confirms 0 Hz steady state
        for t in [1.3, 1.4] {
            let out_idle = ctx.run(make_input(t, Vec::new()), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rendered = dismissible_notice_banner(
                        ui,
                        "test_dismiss_click",
                        &mut tracker,
                        VectorIcon::CheckCircle,
                        Some(msg),
                        palette.mint,
                        Some(6.0),
                        false,
                    );
                });
            });
            assert!(!rendered, "dismissed notice must return false thereafter");
            if t > 1.35 {
                let delay = out_idle.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
                assert_eq!(
                    delay,
                    Duration::MAX,
                    "dismissed notice must settle cleanly to 0 Hz idle, got {delay:?}"
                );
            }
        }

        // Reset + direct tracker.dismiss() check
        tracker.reset();
        let _ = ctx.run(make_input(2.0, Vec::new()), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rendered = dismissible_notice_banner(
                    ui,
                    "test_dismiss_click",
                    &mut tracker,
                    VectorIcon::CheckCircle,
                    Some(msg),
                    palette.mint,
                    None,
                    false,
                );
            });
        });
        assert!(rendered, "reset must allow same message to reappear");

        tracker.dismiss();
        for t in [2.1, 2.2] {
            let out_direct = ctx.run(make_input(t, Vec::new()), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rendered = dismissible_notice_banner(
                        ui,
                        "test_dismiss_click",
                        &mut tracker,
                        VectorIcon::CheckCircle,
                        Some(msg),
                        palette.mint,
                        None,
                        false,
                    );
                });
            });
            assert!(!rendered, "tracker.dismiss() must hide immediately");
            if t > 2.15 {
                assert_eq!(
                    out_direct.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                    Duration::MAX
                );
            }
        }
    }

    #[test]
    fn dismissible_notice_banner_auto_dismisses_pauses_on_hover_and_resets_on_new_message() {
        let ctx = egui::Context::default();
        let (fonts, _) = build_system_font_definitions();
        ctx.set_fonts(fonts);
        let palette = apply_theme(&ctx, ThemeMode::Dark);

        let mut tracker = InlineNoticeTracker::default();
        let long_msg = "Long error message that wraps cleanly across multiple lines without overlapping the close icon button on the right edge";
        let mut rendered = false;
        let mut banner_rect = Rect::NOTHING;

        let make_input = |time: f64, pointer: Option<egui::Pos2>| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 320.0))),
            time: Some(time),
            events: pointer
                .map(|p| vec![egui::Event::PointerMoved(p)])
                .unwrap_or_default(),
            ..Default::default()
        };

        // Initial render at t=10.0
        let out0 = ctx.run(make_input(10.0, None), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let start_y = ui.cursor().min.y;
                let left_x = ui.cursor().min.x;
                rendered = dismissible_notice_banner(
                    ui,
                    "test_auto_dismiss",
                    &mut tracker,
                    VectorIcon::AlertTriangle,
                    Some(long_msg),
                    palette.sakura,
                    Some(2.0),
                    false,
                );
                let end_y = ui.cursor().min.y - ui.spacing().item_spacing.y;
                banner_rect =
                    Rect::from_min_max(pos2(left_x, start_y), pos2(ui.max_rect().right(), end_y));
            });
        });
        assert!(rendered);
        assert_eq!(tracker.elapsed_unhovered(), 0.0);

        // Verify wrapped text never collides with right 22px close zone
        let mut flat0 = Vec::new();
        for clipped in &out0.shapes {
            collect_flat_shapes(&clipped.shape, &mut flat0);
        }
        let close_left = banner_rect.right() - 12.0 - 22.0;
        for s in flat0 {
            if let Shape::Text(ts) = s {
                let text_right = ts.pos.x + ts.galley.size().x;
                assert!(
                    text_right <= close_left - 4.0,
                    "wrapped text right ({text_right:.1}) collided with close button left ({close_left:.1})"
                );
            }
        }

        // Advance unhovered by 1.0s in two 0.5s steps
        for t in [10.5, 11.0] {
            let _ = ctx.run(make_input(t, None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rendered = dismissible_notice_banner(
                        ui,
                        "test_auto_dismiss",
                        &mut tracker,
                        VectorIcon::AlertTriangle,
                        Some(long_msg),
                        palette.sakura,
                        Some(2.0),
                        false,
                    );
                });
            });
            assert!(rendered);
        }
        assert!((tracker.elapsed_unhovered() - 1.0).abs() < 1e-6);

        // Move pointer inside card once, then keep stationary -> countdown MUST pause & settle to 0 Hz
        let inside_pt = banner_rect.center();
        for (idx, t) in [11.5, 12.0, 12.5, 15.0].into_iter().enumerate() {
            let ptr = (idx == 0).then_some(inside_pt);
            let out_hover = ctx.run(make_input(t, ptr), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rendered = dismissible_notice_banner(
                        ui,
                        "test_auto_dismiss",
                        &mut tracker,
                        VectorIcon::AlertTriangle,
                        Some(long_msg),
                        palette.sakura,
                        Some(2.0),
                        false,
                    );
                });
            });
            assert!(rendered, "hovered notice must remain visible at t={t}");
            assert!(
                (tracker.elapsed_unhovered() - 1.0).abs() < 1e-6,
                "elapsed_unhovered must stay paused while hovered, got {}",
                tracker.elapsed_unhovered()
            );
            if idx >= 2 {
                assert_eq!(
                    out_hover.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                    Duration::MAX,
                    "stationary hovered notice must settle to 0 Hz repaint"
                );
            }
        }

        // Leave card at t=20.0 (no jump penalty), then advance 1.0s more -> auto-dismisses at >= 2.0s
        let outside_pt = pos2(banner_rect.left(), banner_rect.bottom() + 40.0);
        for (idx, t) in [20.0, 20.5, 21.0].into_iter().enumerate() {
            let ptr = (idx == 0).then_some(outside_pt);
            let _ = ctx.run(make_input(t, ptr), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rendered = dismissible_notice_banner(
                        ui,
                        "test_auto_dismiss",
                        &mut tracker,
                        VectorIcon::AlertTriangle,
                        Some(long_msg),
                        palette.sakura,
                        Some(2.0),
                        false,
                    );
                });
            });
        }
        assert!(
            tracker.is_dismissed(),
            "notice must auto-dismiss once elapsed_unhovered >= limit"
        );

        // Next frames return false and settle cleanly to 0 Hz
        for t in [21.25, 21.35] {
            let out_after = ctx.run(make_input(t, None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rendered = dismissible_notice_banner(
                        ui,
                        "test_auto_dismiss",
                        &mut tracker,
                        VectorIcon::AlertTriangle,
                        Some(long_msg),
                        palette.sakura,
                        Some(2.0),
                        false,
                    );
                });
            });
            assert!(!rendered);
            if t > 21.30 {
                assert_eq!(
                    out_after.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                    Duration::MAX
                );
            }
        }

        // Fresh message resets tracker cleanly and renders again
        let _ = ctx.run(make_input(22.0, Some(outside_pt)), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rendered = dismissible_notice_banner(
                    ui,
                    "test_auto_dismiss",
                    &mut tracker,
                    VectorIcon::CheckCircle,
                    Some("Fresh notice arrived"),
                    palette.mint,
                    Some(6.0),
                    false,
                );
            });
        });
        assert!(rendered, "fresh message must reset tracker and show again");
        assert!(!tracker.is_dismissed());
        assert_eq!(tracker.shown_at(), Some(22.0));
        assert_eq!(tracker.elapsed_unhovered(), 0.0);
    }

    #[test]
    fn text_input_and_search_capsule_context_menu_supports_clipboard_select_and_clear() {
        let ctx = egui::Context::default();
        let (fonts, _) = build_system_font_definitions();
        ctx.set_fonts(fonts);
        let palette = apply_theme(&ctx, ThemeMode::Light);

        let find_text_center =
            |shapes: &[egui::epaint::ClippedShape], label: &str| -> Option<egui::Pos2> {
                let mut flat = Vec::new();
                for clipped in shapes {
                    collect_flat_shapes(&clipped.shape, &mut flat);
                }
                flat.into_iter().find_map(|s| match s {
                    Shape::Text(ts) if ts.galley.text() == label => Some(pos2(
                        ts.pos.x + ts.galley.size().x * 0.5,
                        ts.pos.y + ts.galley.size().y * 0.5,
                    )),
                    _ => None,
                })
            };

        let mut now = 1.0_f64;
        let mut make_input = |events: Vec<egui::Event>| {
            now += 1.0;
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 320.0))),
                time: Some(now),
                events,
                ..Default::default()
            }
        };

        let mut value = "https://sub.example.com/profile".to_string();
        let mut query = "tokyo".to_string();
        let mut input_rect = Rect::NOTHING;
        let mut search_rect = Rect::NOTHING;
        let mut input_id = Id::NULL;

        // Frame 1: measure rects
        let _ = ctx.run(make_input(Vec::new()), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r1 = text_input_box(ui, &mut value, "https://...", 260.0, &palette);
                input_rect = r1.rect;
                input_id = r1.id;
                let r2 = vector_search_capsule(ui, &mut query, "Search", 220.0, &palette);
                search_rect = r2.rect;
            });
        });

        let mut open_and_click_item =
            |target_rect: Rect, label: &str, value: &mut String, query: &mut String| {
                let pt = target_rect.center();
                let _ = ctx.run(
                    make_input(vec![
                        egui::Event::PointerMoved(pt),
                        egui::Event::PointerButton {
                            pos: pt,
                            button: egui::PointerButton::Secondary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                        egui::Event::PointerButton {
                            pos: pt,
                            button: egui::PointerButton::Secondary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]),
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let _ = text_input_box(ui, value, "https://...", 260.0, &palette);
                            let _ = vector_search_capsule(ui, query, "Search", 220.0, &palette);
                        });
                    },
                );
                let settle = ctx.run(make_input(Vec::new()), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = text_input_box(ui, value, "https://...", 260.0, &palette);
                        let _ = vector_search_capsule(ui, query, "Search", 220.0, &palette);
                    });
                });
                let btn_pos = find_text_center(&settle.shapes, label)
                    .unwrap_or_else(|| panic!("context menu item '{label}' must be visible"));
                ctx.run(
                    make_input(vec![
                        egui::Event::PointerMoved(btn_pos),
                        egui::Event::PointerButton {
                            pos: btn_pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                        egui::Event::PointerButton {
                            pos: btn_pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]),
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let _ = text_input_box(ui, value, "https://...", 260.0, &palette);
                            let _ = vector_search_capsule(ui, query, "Search", 220.0, &palette);
                        });
                    },
                )
            };

        // Paste on text_input_box emits ViewportCommand::RequestPaste
        let out_paste = open_and_click_item(input_rect, "粘贴", &mut value, &mut query);
        assert!(out_paste.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::RequestPaste));

        // Copy on text_input_box emits ViewportCommand::RequestCopy and selects text when unselected
        let out_copy = open_and_click_item(input_rect, "复制", &mut value, &mut query);
        assert!(out_copy.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::RequestCopy));

        // Cut on text_input_box emits ViewportCommand::RequestCut
        let out_cut = open_and_click_item(input_rect, "剪切", &mut value, &mut query);
        assert!(out_cut.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::RequestCut));

        // Select All selects the full character range of text_input_box
        let _ = open_and_click_item(input_rect, "全选", &mut value, &mut query);
        let sel = egui::text_edit::TextEditState::load(&ctx, input_id)
            .and_then(|s| s.cursor.char_range())
            .expect("select all must persist char range");
        assert_eq!(sel.secondary.index, 0);
        assert_eq!(sel.primary.index, value.chars().count());

        // Clear on vector_search_capsule empties the query string
        let _ = open_and_click_item(search_rect, "清空", &mut value, &mut query);
        assert!(query.is_empty(), "Clear context menu item must empty query");
    }
}
