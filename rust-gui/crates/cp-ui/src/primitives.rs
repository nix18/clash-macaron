use crate::icons::{paint_icon, VectorIcon};
use crate::theme::{
    tint_fill, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_DISPLAY, FONT_MICRO,
};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, FontId, Id, Label, Layout, Margin, Rect, Response,
    RichText, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, UiBuilder,
};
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
                fill: palette.bg_active,
                stroke: Stroke::new(1.0_f32, palette.accent_border),
                corner_radius: 10,
                active_left_bar: Some(palette.accent),
            }
        } else {
            Self {
                fill: palette.bg_card,
                stroke: Stroke::new(1.0_f32, palette.border),
                corner_radius: 10,
                active_left_bar: None,
            }
        }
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

/// Specification for a clean, fixed-height (`68.0px`) Shadcn / Linear / Rerun-style metric card.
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

/// Clean fixed-height (`68.0px`) responsive metric card strip (0.0px top/bottom delta, zero thick AI stripes).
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
                    CornerRadius::same(10),
                    palette.bg_card,
                    Stroke::new(1.0_f32, palette.border),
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
                    CornerRadius::same(8),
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

/// Pure `Layout::left_to_right` two-zone header/toolbar split that NEVER uses `Layout::right_to_left`.
///
/// Allocates strictly disjoint `left_rect` and `right_rect` when wide enough, and automatically
/// stacks into two clean `left_to_right` rows below `stack_below_width`.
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
        let origin = ui.cursor().min;
        let left_w = (avail_w - right_width - gap).floor().max(80.0);
        let left_rect = Rect::from_min_size(origin, vec2(left_w, row_height));
        let right_rect = Rect::from_min_size(
            pos2(origin.x + left_w + gap, origin.y),
            vec2(right_width, row_height),
        );

        let mut left_ui = ui.new_child(
            UiBuilder::new()
                .id_salt((base_id, "L"))
                .max_rect(left_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        left_ui.set_clip_rect(ui.clip_rect().intersect(left_rect.expand(2.0)));
        add_left(&mut left_ui, left_w);

        let mut right_ui = ui.new_child(
            UiBuilder::new()
                .id_salt((base_id, "R"))
                .max_rect(right_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        add_right(&mut right_ui);

        let used_h = row_height
            .max(left_ui.min_rect().height())
            .max(right_ui.min_rect().height());
        ui.allocate_rect(
            Rect::from_min_size(origin, vec2(avail_w, used_h)),
            Sense::hover(),
        );
    } else {
        ui.allocate_ui_with_layout(
            vec2(avail_w, row_height),
            Layout::left_to_right(Align::Center),
            |ui| add_left(ui, avail_w),
        );
        ui.add_space(4.0);
        ui.allocate_ui_with_layout(
            vec2(avail_w, row_height),
            Layout::left_to_right(Align::Center),
            |ui| add_right(ui),
        );
    }
}

/// Exact `30.0px` single-line text input box with focus ring and `0.0px` vertical baseline error.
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
        palette.accent
    } else if text_resp.hovered() {
        palette.border_strong
    } else {
        palette.border
    };
    ui.painter().set(
        bg_idx,
        Shape::rect_filled(rect, CornerRadius::same(6), palette.bg_input),
    );
    if text_resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(7),
            Stroke::new(1.5_f32, tint_fill(palette.accent, 0.22)),
            StrokeKind::Outside,
        );
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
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
                CornerRadius::same(4),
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
        palette.accent
    } else if text_resp.hovered() {
        palette.border_strong
    } else {
        palette.border
    };
    ui.painter().set(
        bg_idx,
        Shape::rect_filled(rect, CornerRadius::same(6), palette.bg_input),
    );
    if text_resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(7),
            Stroke::new(1.5_f32, tint_fill(palette.accent, 0.22)),
            StrokeKind::Outside,
        );
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    text_resp
}

/// Restrained macOS / Shadcn / Linear neutral segmented selector locked to exact `30.0px` outer height.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: T,
    options: &[(T, &str)],
    palette: &ThemePalette,
) -> Option<T> {
    let mut selected_next = None;
    egui::Frame::new()
        .fill(palette.bg_panel)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.allocate_ui_with_layout(
                vec2(0.0, CONTROL_HEIGHT - 6.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    for &(val, label) in options {
                        let active = current == val;
                        let galley = egui::WidgetText::from(if active {
                            RichText::new(label).size(FONT_CAPTION).strong()
                        } else {
                            RichText::new(label).size(FONT_CAPTION)
                        })
                        .into_galley(
                            ui,
                            Some(egui::TextWrapMode::Extend),
                            f32::INFINITY,
                            egui::TextStyle::Button,
                        );
                        let seg_w = (galley.size().x + 20.0).ceil().max(48.0);
                        let (seg_rect, resp) =
                            ui.allocate_exact_size(vec2(seg_w, 24.0), Sense::click());
                        if ui.is_rect_visible(seg_rect) {
                            if active {
                                ui.painter().rect(
                                    seg_rect,
                                    CornerRadius::same(4),
                                    palette.bg_control,
                                    Stroke::new(1.0_f32, palette.border),
                                    StrokeKind::Inside,
                                );
                            } else if resp.hovered() {
                                ui.painter().rect_filled(
                                    seg_rect,
                                    CornerRadius::same(4),
                                    palette.bg_card_hover,
                                );
                            }
                            let fg = if active || resp.hovered() {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            };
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
