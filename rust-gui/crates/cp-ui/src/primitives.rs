use crate::icons::{paint_icon, VectorIcon};
use crate::theme::{
    tint_fill, MacaronTriad, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_DISPLAY,
    FONT_MICRO,
};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, FontId, Frame, Id, Label, Layout, Margin, Rect,
    Response, RichText, Sense, Shape, Stroke, StrokeKind, TextEdit, TextStyle, TextWrapMode, Ui,
    UiBuilder, WidgetText,
};
use std::f32::consts::TAU;
use std::hash::Hash;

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

    let text_resp = child_ui.add(
        TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(inner_rect.width().max(32.0))
            .frame(false),
    );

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

    let text_resp = child_ui.add(
        TextEdit::singleline(query)
            .hint_text(hint)
            .desired_width(edit_w)
            .frame(false),
    );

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
        }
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
    Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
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
                        if ui.is_rect_visible(seg_rect) {
                            if active {
                                ui.painter().rect(
                                    seg_rect,
                                    CornerRadius::same(8),
                                    palette.bg_control,
                                    Stroke::new(1.0_f32, palette.border),
                                    StrokeKind::Inside,
                                );
                            } else if resp.hovered() {
                                ui.painter().rect_filled(
                                    seg_rect,
                                    CornerRadius::same(8),
                                    palette.bg_card_hover,
                                );
                            }
                            let fg = if active || resp.hovered() {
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
                            ui.painter().galley(text_pos, galley, fg);
                        }
                        if resp.clicked() && !active {
                            selected_next = Some(val);
                        }
                    }
                },
            );
        });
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
}
