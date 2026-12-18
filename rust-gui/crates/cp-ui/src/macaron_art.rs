use crate::theme::{tint_fill, ThemePalette};
use egui::{
    epaint::{Mesh, Vertex, WHITE_UV},
    pos2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind,
};
use std::f32::consts::TAU;

/// Bounded cubic Hermite smoothstep mapping `t` onto `[0.0, 1.0]` with zero slope at both ends.
///
/// Designed for short, bounded UI micro-animations (when `disable_animations` is false) so
/// transitions settle cleanly back to 0 Hz idle without oscillation.
pub fn smooth_step_01(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Paints a smooth 2-ring GPU radial glow mesh (center -> mid falloff -> transparent edge)
/// with zero texture allocations and zero concentric-ring banding.
fn paint_radial_glow(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    base_color: Color32,
    peak_alpha: f32,
) {
    if radius <= 1.0 || peak_alpha <= 0.001 {
        return;
    }

    const STEPS: u32 = 28;
    let center_col = tint_fill(base_color, peak_alpha);
    let mid_col = tint_fill(base_color, peak_alpha * 0.34);
    let edge_col = Color32::TRANSPARENT;

    let mut mesh = Mesh::default();
    mesh.vertices.reserve(1 + (STEPS as usize) * 2);
    mesh.indices.reserve((STEPS as usize) * 9);

    // Index 0: center vertex
    mesh.vertices.push(Vertex {
        pos: center,
        uv: WHITE_UV,
        color: center_col,
    });

    let mid_r = radius * 0.52;
    // Indices 1..=STEPS: mid ring
    for i in 0..STEPS {
        let a = (i as f32 / STEPS as f32) * TAU;
        mesh.vertices.push(Vertex {
            pos: pos2(center.x + mid_r * a.cos(), center.y + mid_r * a.sin()),
            uv: WHITE_UV,
            color: mid_col,
        });
    }
    // Indices (1+STEPS)..=(2*STEPS): outer transparent ring
    for i in 0..STEPS {
        let a = (i as f32 / STEPS as f32) * TAU;
        mesh.vertices.push(Vertex {
            pos: pos2(center.x + radius * a.cos(), center.y + radius * a.sin()),
            uv: WHITE_UV,
            color: edge_col,
        });
    }

    for i in 0..STEPS {
        let next = (i + 1) % STEPS;
        let m0 = 1 + i;
        let m1 = 1 + next;
        let o0 = 1 + STEPS + i;
        let o1 = 1 + STEPS + next;

        // Inner fan triangle
        mesh.indices.extend_from_slice(&[0, m0, m1]);
        // Outer falloff quad (2 triangles)
        mesh.indices.extend_from_slice(&[m0, o0, o1]);
        mesh.indices.extend_from_slice(&[m0, o1, m1]);
    }

    painter.add(Shape::mesh(mesh));
}

/// Paints 4 ultra-subtle radial Macaron pastel ambient corner glows (`sky` top-left, `mint`
/// top-right, `sakura` bottom-left, `lavender` bottom-right) clipped strictly to `rect`.
///
/// Calibrated to a gentle 3%-5% atmospheric warmth so the canvas feels cozy without visual
/// clutter or eye glare. Pure GPU mesh geometry: zero textures, 0 Hz idle CPU.
pub fn paint_ambient_glows(painter: &Painter, rect: Rect, palette: &ThemePalette) {
    if rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }

    let clipped = painter.with_clip_rect(painter.clip_rect().intersect(rect));
    let base_r = (rect.width().min(rect.height()) * 0.54).clamp(110.0, 440.0);

    let (a_sky, a_mint, a_sakura, a_lav) = if palette.is_dark {
        (0.038_f32, 0.036_f32, 0.032_f32, 0.044_f32)
    } else {
        (0.046_f32, 0.042_f32, 0.036_f32, 0.048_f32)
    };

    let (c_sky, c_mint, c_sakura, c_lav) = if palette.is_dark {
        (
            palette.sky.ink,
            palette.mint.ink,
            palette.sakura.ink,
            palette.lavender.ink,
        )
    } else {
        (
            palette.sky.border,
            palette.mint.border,
            palette.sakura.border,
            palette.lavender.border,
        )
    };

    paint_radial_glow(
        &clipped,
        pos2(
            rect.left() + rect.width() * 0.10,
            rect.top() + rect.height() * 0.12,
        ),
        base_r,
        c_sky,
        a_sky,
    );
    paint_radial_glow(
        &clipped,
        pos2(
            rect.right() - rect.width() * 0.10,
            rect.top() + rect.height() * 0.14,
        ),
        base_r * 0.95,
        c_mint,
        a_mint,
    );
    paint_radial_glow(
        &clipped,
        pos2(
            rect.left() + rect.width() * 0.12,
            rect.bottom() - rect.height() * 0.10,
        ),
        base_r * 0.90,
        c_sakura,
        a_sakura,
    );
    paint_radial_glow(
        &clipped,
        pos2(
            rect.right() - rect.width() * 0.12,
            rect.bottom() - rect.height() * 0.12,
        ),
        base_r,
        c_lav,
        a_lav,
    );
}

fn ellipse_points(center: Pos2, rx: f32, ry: f32, steps: usize) -> Vec<Pos2> {
    (0..steps)
        .map(|i| {
            let a = (i as f32 / steps as f32) * TAU;
            pos2(center.x + rx * a.cos(), center.y + ry * a.sin())
        })
        .collect()
}

fn quad_bezier(p0: Pos2, p1: Pos2, p2: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    pos2(
        u * u * p0.x + 2.0 * u * t * p1.x + t * t * p2.x,
        u * u * p0.y + 2.0 * u * t * p1.y + t * t * p2.y,
    )
}

fn paint_cat_face(painter: &Painter, center: Pos2, scale_r: f32, palette: &ThemePalette) {
    let pt = |nx: f32, ny: f32| pos2(center.x + nx * scale_r, center.y + ny * scale_r);

    // Unified Style A brand mark (shared across Desktop & Android):
    // Soft Taro cat-eared top macaron shell + vanilla cream wave + patisserie mint bottom shell
    // + minimal espresso dot eyes + crisp mint-to-taro routing lightning spark.
    let taro_top = if palette.is_dark {
        Color32::from_rgb(0xB5, 0xA7, 0xE3)
    } else {
        Color32::from_rgb(0xA6, 0x97, 0xD6)
    };
    let taro_inner_ear = if palette.is_dark {
        Color32::from_rgb(0x8D, 0x7D, 0xC2)
    } else {
        Color32::from_rgb(0x8A, 0x7B, 0xBE)
    };
    let mint_bottom = if palette.is_dark {
        Color32::from_rgb(0x6F, 0xB8, 0x9D)
    } else {
        Color32::from_rgb(0x74, 0xB9, 0x9F)
    };
    let cream_fill = Color32::from_rgb(0xF7, 0xF0, 0xE0);
    let eye_col = Color32::from_rgb(0x35, 0x2F, 0x42);
    let spark_mint = Color32::from_rgb(0x37, 0xC7, 0x99);
    let spark_taro = Color32::from_rgb(0x64, 0x58, 0xAE);

    // Outer cat ears (soft rounded polygons)
    painter.add(Shape::convex_polygon(
        vec![pt(-0.46, -0.06), pt(-0.39, -0.58), pt(-0.08, -0.32)],
        taro_top,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![pt(0.46, -0.06), pt(0.39, -0.58), pt(0.08, -0.32)],
        taro_top,
        Stroke::NONE,
    ));
    // Inner ear shading
    painter.add(Shape::convex_polygon(
        vec![pt(-0.38, -0.18), pt(-0.34, -0.46), pt(-0.17, -0.31)],
        taro_inner_ear,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![pt(0.38, -0.18), pt(0.34, -0.46), pt(0.17, -0.31)],
        taro_inner_ear,
        Stroke::NONE,
    ));

    // Patisserie Mint bottom macaron shell
    painter.add(Shape::convex_polygon(
        ellipse_points(pt(0.0, 0.30), 0.45 * scale_r, 0.22 * scale_r, 22),
        mint_bottom,
        Stroke::NONE,
    ));

    // Warm Vanilla Cream wave band between shells
    let cream_band =
        Rect::from_center_size(pt(0.0, 0.16), egui::vec2(0.90 * scale_r, 0.16 * scale_r));
    painter.rect_filled(
        cream_band,
        CornerRadius::same((0.08 * scale_r).round().max(2.0) as u8),
        cream_fill,
    );

    // Soft Taro top macaron dome + pied lip
    painter.add(Shape::convex_polygon(
        ellipse_points(pt(0.0, -0.06), 0.48 * scale_r, 0.30 * scale_r, 24),
        taro_top,
        Stroke::NONE,
    ));
    let top_lip = Rect::from_center_size(pt(0.0, 0.06), egui::vec2(0.94 * scale_r, 0.10 * scale_r));
    painter.rect_filled(
        top_lip,
        CornerRadius::same((0.05 * scale_r).round().max(1.0) as u8),
        taro_inner_ear,
    );

    // Minimal clean espresso dot eyes
    let eye_r = (0.068 * scale_r).max(1.1);
    painter.circle_filled(pt(-0.18, -0.06), eye_r, eye_col);
    painter.circle_filled(pt(0.18, -0.06), eye_r, eye_col);

    // Cream halo + Mint-to-Taro routing lightning spark across the cream band
    painter.add(Shape::convex_polygon(
        vec![pt(0.11, -0.04), pt(-0.18, 0.24), pt(0.04, 0.24)],
        cream_fill,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![pt(0.18, 0.14), pt(-0.04, 0.14), pt(-0.11, 0.46)],
        cream_fill,
        Stroke::NONE,
    ));
    // Upper mint triangle of lightning bolt
    painter.add(Shape::convex_polygon(
        vec![pt(0.08, 0.01), pt(-0.13, 0.21), pt(0.02, 0.21)],
        spark_mint,
        Stroke::NONE,
    ));
    // Lower taro triangle of lightning bolt
    painter.add(Shape::convex_polygon(
        vec![pt(0.13, 0.18), pt(-0.02, 0.18), pt(-0.08, 0.41)],
        spark_taro,
        Stroke::NONE,
    ));
}

/// Paints the signature Patisserie Macaron Taro cat medallion:
/// circular Milk-Foam / Cocoa-Slate badge, dashed Taro orbital ring rotated by `angle_rad`,
/// stylized Taro cat silhouette with Matcha/Blueberry inner ears, crisp eyes, strawberry blush, and smile.
pub fn paint_mascot_badge(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    angle_rad: f32,
    palette: &ThemePalette,
) {
    if radius <= 2.0 {
        return;
    }

    let (badge_bg, badge_border, orbit_col) = if palette.is_dark {
        (
            palette.bg_card,
            palette.border,
            tint_fill(palette.accent_primary, 0.78),
        )
    } else {
        (palette.bg_card, palette.border, palette.lavender.border)
    };

    // Circular warm medallion backdrop
    painter.circle(
        center,
        radius,
        badge_bg,
        Stroke::new((radius * 0.07).clamp(1.0, 2.0), badge_border),
    );

    // Dashed lavender orbital ring rotated by `angle_rad`
    let orbit_r = radius * 0.825;
    let dash_count = 12usize;
    let step_angle = TAU / (dash_count as f32);
    let dash_span = step_angle * 0.50;
    let orbit_stroke = Stroke::new((radius * 0.06).clamp(1.0, 1.8), orbit_col);
    for i in 0..dash_count {
        let a0 = angle_rad + (i as f32) * step_angle;
        let pts: Vec<Pos2> = (0..=3)
            .map(|k| {
                let a = a0 + dash_span * (k as f32 / 3.0);
                pos2(center.x + orbit_r * a.cos(), center.y + orbit_r * a.sin())
            })
            .collect();
        painter.add(Shape::line(pts, orbit_stroke));
    }

    // Centered Macaron plum cat silhouette
    paint_cat_face(painter, center, radius, palette);
}

fn paint_dotted_bezier(
    painter: &Painter,
    p0: Pos2,
    p1: Pos2,
    p2: Pos2,
    dashes: usize,
    stroke: Stroke,
) {
    let steps = dashes.max(2);
    for i in 0..steps {
        let t0 = (i as f32) / (steps as f32);
        let t1 = ((i as f32) + 0.46) / (steps as f32);
        let a = quad_bezier(p0, p1, p2, t0);
        let b = quad_bezier(p0, p1, p2, t1.min(1.0));
        painter.line_segment([a, b], stroke);
    }
}

fn paint_paper_plane(
    painter: &Painter,
    tip: Pos2,
    angle_rad: f32,
    size: f32,
    fill: Color32,
    stroke_col: Color32,
) {
    let cos_a = angle_rad.cos();
    let sin_a = angle_rad.sin();
    let rot = |lx: f32, ly: f32| -> Pos2 {
        pos2(
            tip.x + (lx * cos_a - ly * sin_a) * size,
            tip.y + (lx * sin_a + ly * cos_a) * size,
        )
    };

    let nose = rot(0.0, 0.0);
    let top_wing = rot(-1.25, -0.58);
    let tail_fold = rot(-0.88, 0.0);
    let bot_wing = rot(-1.25, 0.58);
    let outline = Stroke::new((size * 0.11).clamp(1.0, 1.8), stroke_col);

    // Upper and lower folded wings (convex triangles)
    painter.add(Shape::convex_polygon(
        vec![nose, top_wing, tail_fold],
        fill,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![nose, tail_fold, bot_wing],
        tint_fill(stroke_col, 0.18),
        Stroke::NONE,
    ));

    // Crisp outer silhouette and center crease
    painter.add(Shape::closed_line(
        vec![nose, top_wing, tail_fold, bot_wing],
        outline,
    ));
    painter.line_segment([nose, tail_fold], outline);
}

fn paint_four_point_sparkle(painter: &Painter, center: Pos2, r: f32, color: Color32) {
    let w = r * 0.28;
    let pts = vec![
        pos2(center.x, center.y - r),
        pos2(center.x + w, center.y - w),
        pos2(center.x + r, center.y),
        pos2(center.x + w, center.y + w),
        pos2(center.x, center.y + r),
        pos2(center.x - w, center.y + w),
        pos2(center.x - r, center.y),
        pos2(center.x - w, center.y - w),
    ];
    let stroke = Stroke::new((r * 0.16).clamp(0.9, 1.5), color);
    painter.add(Shape::closed_line(pts, stroke));
    painter.circle_filled(center, (r * 0.22).max(0.8), color);
}

/// Paints a cozy Studio Cream Macaron editorial spot illustration inside `rect`:
/// fluffy cream-tinted cloud, miniature plum cat peeking atop the cloud, two folded paper planes
/// gliding on dotted mint & sky bezier arcs, and pastel peach/sakura sparkles.
///
/// Ideal for empty states and the Settings update/about header. Resolution-independent, 0 Hz idle.
pub fn paint_cloud_network_spot(painter: &Painter, rect: Rect, palette: &ThemePalette) {
    if rect.width() <= 8.0 || rect.height() <= 8.0 {
        return;
    }

    let clipped = painter.with_clip_rect(painter.clip_rect().intersect(rect));
    // Uniform aspect-preserving virtual space of 220 x 110 centered in `rect`
    let s = (rect.width() / 220.0).min(rect.height() / 110.0);
    if s <= 0.05 {
        return;
    }
    let c = rect.center();
    let pt = |vx: f32, vy: f32| pos2(c.x + (vx - 110.0) * s, c.y + (vy - 55.0) * s);

    // 1. Soft pastel backdrop aura (gentle low-glare warmth)
    paint_radial_glow(
        &clipped,
        pt(110.0, 62.0),
        74.0 * s,
        if palette.is_dark {
            palette.lavender.ink
        } else {
            palette.lavender.border
        },
        if palette.is_dark { 0.09 } else { 0.15 },
    );
    paint_radial_glow(
        &clipped,
        pt(64.0, 44.0),
        46.0 * s,
        if palette.is_dark {
            palette.mint.ink
        } else {
            palette.mint.border
        },
        if palette.is_dark { 0.07 } else { 0.12 },
    );
    paint_radial_glow(
        &clipped,
        pt(158.0, 40.0),
        46.0 * s,
        if palette.is_dark {
            palette.sky.ink
        } else {
            palette.sky.border
        },
        if palette.is_dark { 0.07 } else { 0.12 },
    );

    // 2. Dotted mint (left) & sky (right) flight bezier arcs
    let mint_arc_stroke = Stroke::new((1.5 * s).clamp(1.0, 2.2), palette.mint.ink);
    let sky_arc_stroke = Stroke::new((1.5 * s).clamp(1.0, 2.2), palette.sky.ink);
    paint_dotted_bezier(
        &clipped,
        pt(78.0, 74.0),
        pt(38.0, 68.0),
        pt(46.0, 32.0),
        8,
        mint_arc_stroke,
    );
    paint_dotted_bezier(
        &clipped,
        pt(142.0, 72.0),
        pt(184.0, 64.0),
        pt(170.0, 27.0),
        8,
        sky_arc_stroke,
    );

    // 3. Miniature plum cat peeking cozily from behind the cloud crest
    paint_cat_face(&clipped, pt(110.0, 46.0), 22.0 * s, palette);

    // 4. Fluffy cream-tinted cloud foreground
    let cloud_fill = if palette.is_dark {
        palette.bg_card_hover
    } else {
        palette.bg_card
    };
    let cloud_border = if palette.is_dark {
        palette.border_strong
    } else {
        palette.border
    };
    let cloud_outline = Stroke::new((1.35 * s).clamp(1.0, 2.0), cloud_border);

    // Outer subtle outline pass behind puffs
    let puffs = [
        (pt(76.0, 74.0), 17.5 * s),
        (pt(97.0, 66.0), 21.5 * s),
        (pt(124.0, 67.0), 20.5 * s),
        (pt(145.0, 75.0), 16.5 * s),
    ];
    let base_pill = Rect::from_min_max(pt(64.0, 70.0), pt(156.0, 91.5));
    let base_cr = CornerRadius::same((10.5 * s).round().clamp(4.0, 28.0) as u8);

    // Draw border silhouette slightly expanded behind fill puffs for a clean outer contour
    for &(pc, pr) in &puffs {
        clipped.circle_filled(pc, pr + cloud_outline.width, cloud_border);
    }
    clipped.rect_filled(base_pill.expand(cloud_outline.width), base_cr, cloud_border);

    // Draw unified cream cloud fill
    for &(pc, pr) in &puffs {
        clipped.circle_filled(pc, pr, cloud_fill);
    }
    clipped.rect_filled(base_pill, base_cr, cloud_fill);

    // Soft Matcha-Sage bottom cushion highlight inside the Milk-Foam cloud
    let inner_wash = Rect::from_min_max(pt(72.0, 81.5), pt(148.0, 88.0));
    clipped.rect(
        inner_wash,
        CornerRadius::same((3.5 * s).round().clamp(2.0, 12.0) as u8),
        tint_fill(palette.mint.wash, if palette.is_dark { 0.65 } else { 0.88 }),
        Stroke::NONE,
        StrokeKind::Inside,
    );

    // 5. Two folded origami paper planes on the mint & sky arcs
    paint_paper_plane(
        &clipped,
        pt(47.0, 29.0),
        -2.25,
        11.0 * s,
        palette.mint.wash,
        palette.mint.ink,
    );
    paint_paper_plane(
        &clipped,
        pt(173.0, 24.0),
        -0.58,
        13.0 * s,
        palette.sky.wash,
        palette.sky.ink,
    );

    // 6. Pastel peach & sakura sparkles + floating studio confetti dots
    paint_four_point_sparkle(
        &clipped,
        pt(76.0, 23.0),
        5.5 * s,
        if palette.is_dark {
            palette.peach.ink
        } else {
            palette.peach.border
        },
    );
    paint_four_point_sparkle(
        &clipped,
        pt(146.0, 32.0),
        4.6 * s,
        if palette.is_dark {
            palette.sakura.ink
        } else {
            palette.sakura.border
        },
    );
    clipped.circle_filled(pt(30.0, 52.0), (2.2 * s).max(1.2), palette.sakura.border);
    clipped.circle_filled(pt(188.0, 50.0), (2.4 * s).max(1.2), palette.peach.border);
    clipped.circle_filled(pt(132.0, 18.0), (1.9 * s).max(1.1), palette.lavender.border);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme;
    use cp_types::ThemeMode;
    use egui::vec2;

    #[test]
    fn smooth_step_01_is_clamped_symmetric_and_monotonic() {
        assert_eq!(smooth_step_01(-0.5), 0.0);
        assert_eq!(smooth_step_01(0.0), 0.0);
        assert!((smooth_step_01(0.5) - 0.5).abs() < 1e-6);
        assert_eq!(smooth_step_01(1.0), 1.0);
        assert_eq!(smooth_step_01(2.5), 1.0);

        let mut prev = 0.0_f32;
        for i in 1..=20 {
            let t = i as f32 / 20.0;
            let v = smooth_step_01(t);
            assert!(v >= prev, "smooth_step_01 must be monotonic at t={t}");
            assert!((v + smooth_step_01(1.0 - t) - 1.0).abs() < 1e-5);
            prev = v;
        }
    }

    #[test]
    fn macaron_art_primitives_paint_cleanly_in_light_dark_and_tiny_rects() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            let palette = apply_theme(&ctx, mode);

            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let full = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 500.0));
                    paint_ambient_glows(ui.painter(), full, &palette);
                    paint_mascot_badge(ui.painter(), pos2(60.0, 60.0), 22.0, 0.75, &palette);
                    paint_cloud_network_spot(
                        ui.painter(),
                        Rect::from_min_size(pos2(120.0, 40.0), vec2(260.0, 130.0)),
                        &palette,
                    );

                    // Degenerate / zero sizes must early-return without panicking
                    paint_ambient_glows(ui.painter(), Rect::NOTHING, &palette);
                    paint_mascot_badge(ui.painter(), pos2(0.0, 0.0), 0.0, 0.0, &palette);
                    paint_cloud_network_spot(
                        ui.painter(),
                        Rect::from_min_size(pos2(0.0, 0.0), vec2(4.0, 4.0)),
                        &palette,
                    );
                });
            });

            assert!(
                !out.shapes.is_empty(),
                "macaron artwork should emit GPU shapes in {mode:?}"
            );
        }
    }
}
