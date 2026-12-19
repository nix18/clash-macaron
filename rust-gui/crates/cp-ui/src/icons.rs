use crate::theme::{tint_fill, ThemePalette, CONTROL_HEIGHT, FONT_CAPTION, FONT_MICRO};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, Layout, Painter, Pos2, Rect, Response, RichText,
    Sense, Shape, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, WidgetText,
};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Zero-font-dependency anti-aliased geometric vector icons rendered on a normalized 24x24 grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VectorIcon {
    // Primary Navigation (8 Pages)
    Globe,
    Package,
    Layers,
    Activity,
    GitBranch,
    Compass,
    Radar,
    BarChart,
    Sliders,
    // Chrome, Theme & Command Palette
    Search,
    Command,
    Sun,
    Moon,
    Contrast,
    Grid,
    Terminal,
    ExternalLink,
    // Actions & Controls
    Zap,
    Refresh,
    Play,
    Pause,
    Plus,
    Close,
    Trash,
    Edit,
    Folder,
    Shield,
    Eye,
    EyeOff,
    Copy,
    Clock,
    // Status & Toasts
    Check,
    AlertTriangle,
    Info,
    DotFilled,
    // Window Chrome & Updates
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
    Download,
    CheckCircle,
    Sparkle,
    // Routing, Topology & Chevrons
    Topology,
    Server,
    Funnel,
    Desktop,
    HashTag,
    Shuffle,
    Send,
    Inbox,
    Target,
    Locate,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    ChevronRight,
    ChevronDown,
    ChevronUp,
}

impl VectorIcon {
    pub const ALL: &'static [VectorIcon] = &[
        Self::Globe,
        Self::Package,
        Self::Layers,
        Self::Activity,
        Self::GitBranch,
        Self::Compass,
        Self::Radar,
        Self::BarChart,
        Self::Sliders,
        Self::Search,
        Self::Command,
        Self::Sun,
        Self::Moon,
        Self::Contrast,
        Self::Grid,
        Self::Terminal,
        Self::ExternalLink,
        Self::Zap,
        Self::Refresh,
        Self::Play,
        Self::Pause,
        Self::Plus,
        Self::Close,
        Self::Trash,
        Self::Edit,
        Self::Folder,
        Self::Shield,
        Self::Eye,
        Self::EyeOff,
        Self::Copy,
        Self::Clock,
        Self::Check,
        Self::AlertTriangle,
        Self::Info,
        Self::DotFilled,
        Self::WindowMinimize,
        Self::WindowMaximize,
        Self::WindowRestore,
        Self::Download,
        Self::CheckCircle,
        Self::Sparkle,
        Self::Topology,
        Self::Server,
        Self::Funnel,
        Self::Desktop,
        Self::HashTag,
        Self::Shuffle,
        Self::Send,
        Self::Inbox,
        Self::Target,
        Self::Locate,
        Self::ArrowRight,
        Self::ArrowUp,
        Self::ArrowDown,
        Self::ChevronRight,
        Self::ChevronDown,
        Self::ChevronUp,
    ];
}

/// Paints a [`VectorIcon`] inside `rect` with crisp scaled anti-aliased geometry.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: VectorIcon, color: Color32) {
    let side = rect.width().min(rect.height()).max(6.0);
    let sq = Rect::from_center_size(rect.center(), vec2(side, side));
    let scale = side / 24.0;
    let sw = (1.65 * scale).clamp(1.15, 2.1);
    let stroke = Stroke::new(sw, color);

    let pt = |x: f32, y: f32| -> Pos2 { pos2(sq.left() + x * scale, sq.top() + y * scale) };
    let arc_pts = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32, steps: usize| -> Vec<Pos2> {
        (0..=steps)
            .map(|i| {
                let t = i as f32 / (steps as f32);
                let a = a0 + (a1 - a0) * t;
                pt(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    };

    match icon {
        VectorIcon::Globe => {
            painter.circle_stroke(pt(12.0, 12.0), 9.0 * scale, stroke);
            painter.line_segment([pt(3.2, 12.0), pt(20.8, 12.0)], stroke);
            let meridian: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = (i as f32 / 24.0) * TAU;
                    pt(12.0 + 4.4 * a.cos(), 12.0 + 9.0 * a.sin())
                })
                .collect();
            painter.add(Shape::line(meridian, stroke));
        }
        VectorIcon::Package => {
            let hex = vec![
                pt(12.0, 2.8),
                pt(20.2, 7.5),
                pt(20.2, 16.5),
                pt(12.0, 21.2),
                pt(3.8, 16.5),
                pt(3.8, 7.5),
            ];
            painter.add(Shape::closed_line(hex, stroke));
            painter.add(Shape::line(
                vec![pt(3.8, 7.5), pt(12.0, 12.2), pt(20.2, 7.5)],
                stroke,
            ));
            painter.line_segment([pt(12.0, 12.2), pt(12.0, 21.2)], stroke);
            painter.line_segment([pt(7.9, 5.15), pt(16.1, 9.85)], stroke);
        }
        VectorIcon::Layers => {
            painter.add(Shape::closed_line(
                vec![pt(12.0, 3.0), pt(21.0, 8.0), pt(12.0, 13.0), pt(3.0, 8.0)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(3.0, 12.5), pt(12.0, 17.5), pt(21.0, 12.5)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(3.0, 16.8), pt(12.0, 21.5), pt(21.0, 16.8)],
                stroke,
            ));
        }
        VectorIcon::Activity => {
            painter.add(Shape::line(
                vec![
                    pt(2.5, 12.0),
                    pt(6.8, 12.0),
                    pt(9.8, 4.5),
                    pt(14.2, 19.5),
                    pt(17.2, 12.0),
                    pt(21.5, 12.0),
                ],
                stroke,
            ));
        }
        VectorIcon::GitBranch => {
            painter.circle_stroke(pt(6.5, 6.0), 2.3 * scale, stroke);
            painter.circle_stroke(pt(17.5, 6.0), 2.3 * scale, stroke);
            painter.circle_stroke(pt(6.5, 18.5), 2.3 * scale, stroke);
            painter.line_segment([pt(6.5, 8.3), pt(6.5, 16.2)], stroke);
            painter.add(Shape::line(
                vec![pt(17.5, 8.3), pt(17.5, 12.2), pt(14.5, 14.0), pt(6.5, 14.0)],
                stroke,
            ));
        }
        VectorIcon::Compass => {
            painter.circle_stroke(pt(12.0, 12.0), 9.0 * scale, stroke);
            painter.add(Shape::closed_line(
                vec![pt(16.2, 7.8), pt(14.0, 14.0), pt(7.8, 16.2), pt(10.0, 10.0)],
                stroke,
            ));
        }
        VectorIcon::Radar => {
            painter.add(Shape::line(
                arc_pts(12.0, 12.0, 9.0, 0.25, TAU - 0.55, 22),
                stroke,
            ));
            painter.add(Shape::line(
                arc_pts(12.0, 12.0, 5.2, 0.45, TAU - 0.85, 16),
                stroke,
            ));
            painter.line_segment([pt(12.0, 12.0), pt(18.5, 5.5)], stroke);
            painter.circle_filled(pt(12.0, 12.0), 1.8 * scale, color);
        }
        VectorIcon::BarChart => {
            painter.line_segment([pt(4.0, 20.0), pt(20.0, 20.0)], stroke);
            let bar_stroke = Stroke::new(sw * 1.3, color);
            painter.line_segment([pt(7.2, 20.0), pt(7.2, 13.0)], bar_stroke);
            painter.line_segment([pt(12.0, 20.0), pt(12.0, 6.2)], bar_stroke);
            painter.line_segment([pt(16.8, 20.0), pt(16.8, 10.2)], bar_stroke);
        }
        VectorIcon::Sliders => {
            painter.line_segment([pt(3.5, 6.5), pt(12.5, 6.5)], stroke);
            painter.line_segment([pt(16.9, 6.5), pt(20.5, 6.5)], stroke);
            painter.circle_stroke(pt(14.7, 6.5), 2.0 * scale, stroke);

            painter.line_segment([pt(3.5, 12.0), pt(7.1, 12.0)], stroke);
            painter.line_segment([pt(11.5, 12.0), pt(20.5, 12.0)], stroke);
            painter.circle_stroke(pt(9.3, 12.0), 2.0 * scale, stroke);

            painter.line_segment([pt(3.5, 17.5), pt(13.5, 17.5)], stroke);
            painter.line_segment([pt(17.9, 17.5), pt(20.5, 17.5)], stroke);
            painter.circle_stroke(pt(15.7, 17.5), 2.0 * scale, stroke);
        }
        VectorIcon::Search => {
            painter.circle_stroke(pt(10.6, 10.6), 6.3 * scale, stroke);
            painter.line_segment([pt(15.2, 15.2), pt(20.4, 20.4)], stroke);
        }
        VectorIcon::Command => {
            painter.rect_stroke(
                Rect::from_min_max(pt(9.0, 9.0), pt(15.0, 15.0)),
                CornerRadius::ZERO,
                stroke,
                StrokeKind::Middle,
            );
            for (cx, cy, a0, a1) in [
                (6.7, 6.7, PI * 0.5, TAU),
                (17.3, 6.7, PI, TAU + PI * 0.5),
                (17.3, 17.3, -FRAC_PI_2, PI),
                (6.7, 17.3, 0.0, PI * 1.5),
            ] {
                painter.add(Shape::line(arc_pts(cx, cy, 2.3, a0, a1, 10), stroke));
            }
            painter.line_segment([pt(9.0, 6.7), pt(9.0, 17.3)], stroke);
            painter.line_segment([pt(15.0, 6.7), pt(15.0, 17.3)], stroke);
            painter.line_segment([pt(6.7, 9.0), pt(17.3, 9.0)], stroke);
            painter.line_segment([pt(6.7, 15.0), pt(17.3, 15.0)], stroke);
        }
        VectorIcon::Sun => {
            painter.circle_stroke(pt(12.0, 12.0), 4.2 * scale, stroke);
            for i in 0..8 {
                let a = (i as f32) * (TAU / 8.0);
                painter.line_segment(
                    [
                        pt(12.0 + 6.8 * a.cos(), 12.0 + 6.8 * a.sin()),
                        pt(12.0 + 9.4 * a.cos(), 12.0 + 9.4 * a.sin()),
                    ],
                    stroke,
                );
            }
        }
        VectorIcon::Moon => {
            let mut poly = arc_pts(12.5, 12.0, 7.8, 0.45, PI * 1.55, 16);
            let mut inner = arc_pts(15.8, 9.2, 6.4, PI * 1.38, 0.62, 14);
            poly.append(&mut inner);
            painter.add(Shape::closed_line(poly, stroke));
        }
        VectorIcon::Contrast => {
            painter.circle_stroke(pt(12.0, 12.0), 8.5 * scale, stroke);
            let mut left_half = arc_pts(12.0, 12.0, 8.1, FRAC_PI_2, PI * 1.5, 14);
            left_half.push(pt(12.0, 3.9));
            painter.add(Shape::convex_polygon(left_half, color, Stroke::NONE));
        }
        VectorIcon::Grid => {
            let cr = CornerRadius::same((1.6 * scale).round().max(1.0) as u8);
            for (x0, y0) in [(3.5, 3.5), (13.5, 3.5), (3.5, 13.5), (13.5, 13.5)] {
                painter.rect_stroke(
                    Rect::from_min_max(pt(x0, y0), pt(x0 + 7.0, y0 + 7.0)),
                    cr,
                    stroke,
                    StrokeKind::Inside,
                );
            }
        }
        VectorIcon::Terminal => {
            painter.rect_stroke(
                Rect::from_min_max(pt(3.0, 4.5), pt(21.0, 19.5)),
                CornerRadius::same((2.0 * scale).round().max(1.0) as u8),
                stroke,
                StrokeKind::Inside,
            );
            painter.add(Shape::line(
                vec![pt(7.0, 9.5), pt(10.5, 12.0), pt(7.0, 14.5)],
                stroke,
            ));
            painter.line_segment([pt(12.2, 14.8), pt(16.8, 14.8)], stroke);
        }
        VectorIcon::ExternalLink => {
            painter.add(Shape::line(
                vec![pt(13.5, 4.5), pt(19.5, 4.5), pt(19.5, 10.5)],
                stroke,
            ));
            painter.line_segment([pt(10.5, 13.5), pt(19.5, 4.5)], stroke);
            painter.add(Shape::line(
                vec![
                    pt(18.0, 14.0),
                    pt(18.0, 19.5),
                    pt(4.5, 19.5),
                    pt(4.5, 6.0),
                    pt(10.0, 6.0),
                ],
                stroke,
            ));
        }
        VectorIcon::Zap => {
            let bolt = vec![
                pt(13.2, 2.6),
                pt(5.0, 13.4),
                pt(11.6, 13.4),
                pt(10.8, 21.4),
                pt(19.0, 10.6),
                pt(12.4, 10.6),
            ];
            painter.add(Shape::closed_line(bolt, stroke));
        }
        VectorIcon::Refresh => {
            painter.add(Shape::line(
                arc_pts(12.0, 12.0, 8.0, -2.55, -0.35, 14),
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(16.2, 4.8), pt(20.0, 8.8), pt(15.2, 9.2)],
                stroke,
            ));
            painter.add(Shape::line(
                arc_pts(12.0, 12.0, 8.0, 0.59, 2.79, 14),
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(7.8, 19.2), pt(4.0, 15.2), pt(8.8, 14.8)],
                stroke,
            ));
        }
        VectorIcon::Play => {
            painter.add(Shape::convex_polygon(
                vec![pt(7.0, 4.8), pt(19.0, 12.0), pt(7.0, 19.2)],
                tint_fill(color, 0.16),
                stroke,
            ));
        }
        VectorIcon::Pause => {
            let cr = CornerRadius::same(1);
            for x0 in [6.8, 13.8] {
                painter.rect(
                    Rect::from_min_max(pt(x0, 5.0), pt(x0 + 3.4, 19.0)),
                    cr,
                    tint_fill(color, 0.16),
                    stroke,
                    StrokeKind::Inside,
                );
            }
        }
        VectorIcon::Plus => {
            painter.line_segment([pt(12.0, 5.0), pt(12.0, 19.0)], stroke);
            painter.line_segment([pt(5.0, 12.0), pt(19.0, 12.0)], stroke);
        }
        VectorIcon::Close => {
            painter.line_segment([pt(6.2, 6.2), pt(17.8, 17.8)], stroke);
            painter.line_segment([pt(17.8, 6.2), pt(6.2, 17.8)], stroke);
        }
        VectorIcon::Trash => {
            painter.line_segment([pt(4.2, 6.5), pt(19.8, 6.5)], stroke);
            painter.add(Shape::line(
                vec![pt(9.0, 6.5), pt(9.0, 4.0), pt(15.0, 4.0), pt(15.0, 6.5)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(6.4, 6.5), pt(7.3, 19.8), pt(16.7, 19.8), pt(17.6, 6.5)],
                stroke,
            ));
        }
        VectorIcon::Edit => {
            painter.add(Shape::closed_line(
                vec![
                    pt(16.5, 3.8),
                    pt(20.2, 7.5),
                    pt(8.2, 19.5),
                    pt(4.0, 20.0),
                    pt(4.5, 15.8),
                ],
                stroke,
            ));
            painter.line_segment([pt(13.8, 6.5), pt(17.5, 10.2)], stroke);
        }
        VectorIcon::Folder => {
            painter.add(Shape::closed_line(
                vec![
                    pt(3.0, 6.0),
                    pt(9.2, 6.0),
                    pt(11.4, 8.4),
                    pt(21.0, 8.4),
                    pt(21.0, 19.0),
                    pt(3.0, 19.0),
                ],
                stroke,
            ));
        }
        VectorIcon::Shield => {
            painter.add(Shape::closed_line(
                vec![
                    pt(12.0, 2.8),
                    pt(19.5, 5.8),
                    pt(19.5, 11.8),
                    pt(16.8, 17.2),
                    pt(12.0, 21.2),
                    pt(7.2, 17.2),
                    pt(4.5, 11.8),
                    pt(4.5, 5.8),
                ],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(9.0, 12.0), pt(11.2, 14.2), pt(15.4, 9.8)],
                stroke,
            ));
        }
        VectorIcon::Eye | VectorIcon::EyeOff => {
            let mut lid: Vec<Pos2> = (0..=14)
                .map(|i| {
                    let t = i as f32 / 14.0;
                    pt(2.5 + 19.0 * t, 12.0 - 6.0 * (t * PI).sin())
                })
                .collect();
            let lower: Vec<Pos2> = (0..=14)
                .map(|i| {
                    let t = 1.0 - (i as f32 / 14.0);
                    pt(2.5 + 19.0 * t, 12.0 + 6.0 * (t * PI).sin())
                })
                .collect();
            lid.extend(lower);
            painter.add(Shape::closed_line(lid, stroke));
            painter.circle_stroke(pt(12.0, 12.0), 2.6 * scale, stroke);
            if icon == VectorIcon::EyeOff {
                painter.line_segment([pt(4.2, 4.2), pt(19.8, 19.8)], stroke);
            }
        }
        VectorIcon::Copy => {
            let cr = CornerRadius::same((1.8 * scale).round().max(1.0) as u8);
            painter.rect_stroke(
                Rect::from_min_max(pt(8.5, 8.5), pt(20.0, 20.0)),
                cr,
                stroke,
                StrokeKind::Inside,
            );
            painter.add(Shape::line(
                vec![
                    pt(15.5, 8.5),
                    pt(15.5, 4.2),
                    pt(4.2, 4.2),
                    pt(4.2, 15.5),
                    pt(8.5, 15.5),
                ],
                stroke,
            ));
        }
        VectorIcon::Clock => {
            painter.circle_stroke(pt(12.0, 12.0), 8.8 * scale, stroke);
            painter.add(Shape::line(
                vec![pt(12.0, 7.0), pt(12.0, 12.2), pt(15.8, 14.2)],
                stroke,
            ));
        }
        VectorIcon::Check => {
            painter.add(Shape::line(
                vec![pt(4.8, 12.5), pt(9.6, 17.4), pt(19.4, 6.8)],
                Stroke::new(sw * 1.15, color),
            ));
        }
        VectorIcon::AlertTriangle => {
            painter.add(Shape::closed_line(
                vec![pt(12.0, 3.6), pt(20.8, 19.4), pt(3.2, 19.4)],
                stroke,
            ));
            painter.line_segment([pt(12.0, 9.2), pt(12.0, 14.2)], stroke);
            painter.circle_filled(pt(12.0, 17.0), 1.1 * scale, color);
        }
        VectorIcon::Info => {
            painter.circle_stroke(pt(12.0, 12.0), 9.0 * scale, stroke);
            painter.line_segment([pt(12.0, 11.0), pt(12.0, 16.8)], stroke);
            painter.circle_filled(pt(12.0, 7.5), 1.1 * scale, color);
        }
        VectorIcon::DotFilled => {
            painter.circle_filled(pt(12.0, 12.0), 4.6 * scale, color);
        }
        VectorIcon::WindowMinimize => {
            painter.line_segment([pt(5.5, 12.0), pt(18.5, 12.0)], stroke);
        }
        VectorIcon::WindowMaximize => {
            let cr = CornerRadius::same((2.0 * scale).round().max(1.0) as u8);
            painter.rect_stroke(
                Rect::from_min_max(pt(5.5, 5.5), pt(18.5, 18.5)),
                cr,
                stroke,
                StrokeKind::Inside,
            );
        }
        VectorIcon::WindowRestore => {
            let cr = CornerRadius::same((1.6 * scale).round().max(1.0) as u8);
            painter.rect_stroke(
                Rect::from_min_max(pt(4.8, 8.2), pt(15.6, 19.0)),
                cr,
                stroke,
                StrokeKind::Inside,
            );
            painter.add(Shape::line(
                vec![
                    pt(8.4, 8.2),
                    pt(8.4, 5.0),
                    pt(19.2, 5.0),
                    pt(19.2, 15.8),
                    pt(15.6, 15.8),
                ],
                stroke,
            ));
        }
        VectorIcon::Download => {
            painter.line_segment([pt(12.0, 4.0), pt(12.0, 15.0)], stroke);
            painter.add(Shape::line(
                vec![pt(7.2, 10.6), pt(12.0, 15.4), pt(16.8, 10.6)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(4.5, 16.5), pt(4.5, 19.5), pt(19.5, 19.5), pt(19.5, 16.5)],
                stroke,
            ));
        }
        VectorIcon::CheckCircle => {
            painter.circle_stroke(pt(12.0, 12.0), 9.0 * scale, stroke);
            painter.add(Shape::line(
                vec![pt(8.0, 12.4), pt(10.8, 15.2), pt(16.2, 9.2)],
                Stroke::new(sw * 1.1, color),
            ));
        }
        VectorIcon::Sparkle => {
            // 4-point editorial sparkle star + small corner accent glint
            let star = vec![
                pt(11.0, 4.0),
                pt(12.9, 10.1),
                pt(19.0, 12.0),
                pt(12.9, 13.9),
                pt(11.0, 20.0),
                pt(9.1, 13.9),
                pt(3.0, 12.0),
                pt(9.1, 10.1),
            ];
            painter.add(Shape::closed_line(star, stroke));
            let glint_stroke = Stroke::new((sw * 0.85).max(1.0), color);
            painter.line_segment([pt(18.5, 3.6), pt(18.5, 7.2)], glint_stroke);
            painter.line_segment([pt(16.7, 5.4), pt(20.3, 5.4)], glint_stroke);
        }
        VectorIcon::Topology => {
            painter.circle_stroke(pt(5.5, 12.0), 2.4 * scale, stroke);
            painter.circle_stroke(pt(18.5, 6.0), 2.4 * scale, stroke);
            painter.circle_stroke(pt(18.5, 18.0), 2.4 * scale, stroke);
            painter.line_segment([pt(7.7, 10.9), pt(16.3, 7.1)], stroke);
            painter.line_segment([pt(7.7, 13.1), pt(16.3, 16.9)], stroke);
        }
        VectorIcon::Server => {
            let cr = CornerRadius::same((1.8 * scale).round().max(1.0) as u8);
            painter.rect_stroke(
                Rect::from_min_max(pt(3.5, 4.0), pt(20.5, 10.8)),
                cr,
                stroke,
                StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_min_max(pt(3.5, 13.2), pt(20.5, 20.0)),
                cr,
                stroke,
                StrokeKind::Inside,
            );
            painter.circle_filled(pt(17.0, 7.4), 1.2 * scale, color);
            painter.circle_filled(pt(17.0, 16.6), 1.2 * scale, color);
        }
        VectorIcon::Funnel => {
            painter.add(Shape::closed_line(
                vec![
                    pt(3.2, 4.2),
                    pt(20.8, 4.2),
                    pt(14.2, 12.4),
                    pt(14.2, 19.6),
                    pt(9.8, 19.6),
                    pt(9.8, 12.4),
                ],
                stroke,
            ));
        }
        VectorIcon::Desktop => {
            let cr = CornerRadius::same((1.8 * scale).round().max(1.0) as u8);
            painter.rect_stroke(
                Rect::from_min_max(pt(3.2, 4.2), pt(20.8, 16.0)),
                cr,
                stroke,
                StrokeKind::Inside,
            );
            painter.line_segment([pt(12.0, 16.0), pt(12.0, 19.8)], stroke);
            painter.line_segment([pt(7.5, 19.8), pt(16.5, 19.8)], stroke);
        }
        VectorIcon::HashTag => {
            painter.line_segment([pt(9.6, 4.0), pt(8.0, 20.0)], stroke);
            painter.line_segment([pt(16.0, 4.0), pt(14.4, 20.0)], stroke);
            painter.line_segment([pt(4.5, 9.2), pt(20.0, 9.2)], stroke);
            painter.line_segment([pt(4.0, 14.8), pt(19.5, 14.8)], stroke);
        }
        VectorIcon::Shuffle => {
            painter.add(Shape::line(
                vec![pt(3.5, 7.0), pt(8.5, 7.0), pt(15.5, 17.0), pt(20.5, 17.0)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(3.5, 17.0), pt(8.5, 17.0), pt(15.5, 7.0), pt(20.5, 7.0)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(17.5, 4.5), pt(20.5, 7.0), pt(17.5, 9.5)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![pt(17.5, 14.5), pt(20.5, 17.0), pt(17.5, 19.5)],
                stroke,
            ));
        }
        VectorIcon::Send => {
            painter.add(Shape::closed_line(
                vec![pt(21.0, 3.0), pt(10.5, 13.5), pt(14.5, 21.0)],
                stroke,
            ));
            painter.add(Shape::closed_line(
                vec![pt(21.0, 3.0), pt(3.0, 9.5), pt(10.5, 13.5)],
                stroke,
            ));
        }
        VectorIcon::Inbox => {
            painter.add(Shape::closed_line(
                vec![pt(4.0, 5.0), pt(20.0, 5.0), pt(21.0, 19.0), pt(3.0, 19.0)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![
                    pt(3.5, 13.5),
                    pt(8.5, 13.5),
                    pt(10.0, 16.0),
                    pt(14.0, 16.0),
                    pt(15.5, 13.5),
                    pt(20.5, 13.5),
                ],
                stroke,
            ));
        }
        VectorIcon::Target => {
            painter.circle_stroke(pt(12.0, 12.0), 8.8 * scale, stroke);
            painter.circle_stroke(pt(12.0, 12.0), 5.0 * scale, stroke);
            painter.circle_filled(pt(12.0, 12.0), 1.9 * scale, color);
        }
        VectorIcon::Locate => {
            painter.circle_stroke(pt(12.0, 12.0), 6.2 * scale, stroke);
            painter.line_segment([pt(12.0, 2.6), pt(12.0, 5.8)], stroke);
            painter.line_segment([pt(12.0, 18.2), pt(12.0, 21.4)], stroke);
            painter.line_segment([pt(2.6, 12.0), pt(5.8, 12.0)], stroke);
            painter.line_segment([pt(18.2, 12.0), pt(21.4, 12.0)], stroke);
            painter.circle_filled(pt(12.0, 12.0), 2.1 * scale, color);
        }
        VectorIcon::ArrowRight => {
            painter.line_segment([pt(4.5, 12.0), pt(19.5, 12.0)], stroke);
            painter.add(Shape::line(
                vec![pt(13.5, 6.2), pt(19.5, 12.0), pt(13.5, 17.8)],
                stroke,
            ));
        }
        VectorIcon::ArrowUp => {
            painter.line_segment([pt(12.0, 19.5), pt(12.0, 4.5)], stroke);
            painter.add(Shape::line(
                vec![pt(6.2, 10.5), pt(12.0, 4.5), pt(17.8, 10.5)],
                stroke,
            ));
        }
        VectorIcon::ArrowDown => {
            painter.line_segment([pt(12.0, 4.5), pt(12.0, 19.5)], stroke);
            painter.add(Shape::line(
                vec![pt(6.2, 13.5), pt(12.0, 19.5), pt(17.8, 13.5)],
                stroke,
            ));
        }
        VectorIcon::ChevronRight => {
            painter.add(Shape::line(
                vec![pt(9.0, 5.8), pt(15.2, 12.0), pt(9.0, 18.2)],
                Stroke::new(sw * 1.1, color),
            ));
        }
        VectorIcon::ChevronDown => {
            painter.add(Shape::line(
                vec![pt(5.8, 9.0), pt(12.0, 15.2), pt(18.2, 9.0)],
                Stroke::new(sw * 1.1, color),
            ));
        }
        VectorIcon::ChevronUp => {
            painter.add(Shape::line(
                vec![pt(5.8, 15.0), pt(12.0, 8.8), pt(18.2, 15.0)],
                Stroke::new(sw * 1.1, color),
            ));
        }
    }
}

/// Allocates an inline square icon widget of exact `(size, size)` pixels.
pub fn ui_icon(ui: &mut Ui, icon: VectorIcon, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_icon(ui.painter(), rect, icon, color);
    }
    resp
}

/// Renders a vector icon + strong title label aligned on the exact horizontal centerline.
pub fn icon_title(
    ui: &mut Ui,
    icon: VectorIcon,
    icon_color: Color32,
    text: &str,
    font_size: f32,
    text_color: Color32,
) {
    ui.allocate_ui_with_layout(
        vec2(0.0, (font_size + 6.0).max(22.0)),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.5;
            ui_icon(ui, icon, (font_size + 1.0).clamp(13.0, 16.5), icon_color);
            ui.label(
                RichText::new(text)
                    .size(font_size)
                    .strong()
                    .color(text_color),
            );
        },
    );
}

enum BadgeLeading {
    None,
    Icon(VectorIcon, Color32),
    Dot(Color32),
}

#[allow(clippy::too_many_arguments)]
fn paint_pill_badge_inner(
    ui: &mut Ui,
    leading: BadgeLeading,
    text: &str,
    fg: Color32,
    fill: Color32,
    stroke: Stroke,
    corner_radius: u8,
    monospace: bool,
) {
    const PAD_X: f32 = 6.0;
    const PILL_H: f32 = 20.0;

    let leading_w = match leading {
        BadgeLeading::None => 0.0,
        BadgeLeading::Icon(_, _) => {
            if text.is_empty() {
                11.0
            } else {
                11.0 + 3.5
            }
        }
        BadgeLeading::Dot(_) => {
            if text.is_empty() {
                6.0
            } else {
                6.0 + 4.5
            }
        }
    };

    let make_rt = || {
        let rt = RichText::new(text).size(FONT_MICRO);
        if monospace {
            rt.monospace().color(fg)
        } else {
            rt.color(fg)
        }
    };
    let text_style = if monospace {
        TextStyle::Monospace
    } else {
        TextStyle::Small
    };

    let full_galley = WidgetText::from(make_rt()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        text_style.clone(),
    );

    let avail = if ui.layout().main_wrap {
        ui.max_rect().width()
    } else {
        ui.available_width()
    };
    let mut truncated = false;
    let galley = if avail.is_finite()
        && avail > 0.0
        && PAD_X * 2.0 + leading_w + full_galley.size().x > avail
    {
        truncated = true;
        let max_text_w = (avail - PAD_X * 2.0 - leading_w).max(20.0);
        WidgetText::from(make_rt()).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_text_w,
            text_style,
        )
    } else {
        full_galley
    };

    let mut pill_w = (PAD_X * 2.0 + leading_w + galley.size().x).ceil();
    if avail.is_finite() && avail > 0.0 {
        pill_w = pill_w.min(avail.max(24.0));
    }

    let (rect, resp) = ui.allocate_exact_size(vec2(pill_w, PILL_H), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(corner_radius),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        match leading {
            BadgeLeading::None => {}
            BadgeLeading::Icon(ic, ic_col) => {
                let icon_rect = Rect::from_center_size(
                    pos2(rect.left() + PAD_X + 5.5, rect.center().y),
                    vec2(11.0, 11.0),
                );
                paint_icon(ui.painter(), icon_rect, ic, ic_col);
            }
            BadgeLeading::Dot(dot_col) => {
                ui.painter().circle_filled(
                    pos2(rect.left() + PAD_X + 3.0, rect.center().y),
                    2.75,
                    dot_col,
                );
            }
        }
        if !text.is_empty() {
            let text_pos = pos2(
                rect.left() + PAD_X + leading_w,
                rect.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, fg);
        }
    }
    if truncated {
        resp.on_hover_text(text);
    }
}

/// Restrained neutral micro-tag (`REMOTE`, `LOCAL`, `YAML`, `TCP`, `SELECTOR`, `60m`).
pub fn neutral_tag(ui: &mut Ui, icon: Option<VectorIcon>, text: &str, palette: &ThemePalette) {
    let leading = match icon {
        Some(ic) => BadgeLeading::Icon(ic, palette.text_muted),
        None => BadgeLeading::None,
    };
    paint_pill_badge_inner(
        ui,
        leading,
        text,
        palette.text_secondary,
        palette.bg_panel,
        Stroke::new(1.0_f32, palette.border_subtle),
        6,
        true,
    );
}

/// Restrained status badge with a subtle 5.5px semantic dot on a quiet neutral background.
pub fn status_dot_badge(ui: &mut Ui, text: &str, dot_color: Color32, palette: &ThemePalette) {
    paint_pill_badge_inner(
        ui,
        BadgeLeading::Dot(dot_color),
        text,
        palette.text_primary,
        palette.bg_panel,
        Stroke::new(1.0_f32, palette.border_subtle),
        6,
        false,
    );
}

/// Compact rounded pill badge with optional leading [`VectorIcon`].
pub fn icon_pill_badge(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    text: &str,
    fg: Color32,
    bg: Color32,
) {
    let leading = match icon {
        Some(ic) => BadgeLeading::Icon(ic, fg),
        None => BadgeLeading::None,
    };
    paint_pill_badge_inner(
        ui,
        leading,
        text,
        fg,
        bg,
        Stroke::new(1.0_f32, tint_fill(fg, 0.22)),
        8,
        false,
    );
}

/// Semantic visual variants for Studio Cream Macaron buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Ghost,
    Danger,
    DangerConfirm,
}

fn build_button_galley(
    ui: &Ui,
    label: &str,
    font_size: f32,
    strong: bool,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    // Explicitly stamp `.color(color)` AFTER `.strong()` so egui 0.31 does not bake
    // `visuals.strong_text_color()` (`text_primary`) into the Galley sections.
    let rt = if strong {
        RichText::new(label).size(font_size).strong().color(color)
    } else {
        RichText::new(label).size(font_size).color(color)
    };
    WidgetText::from(rt).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    )
}

#[allow(clippy::too_many_arguments)]
fn custom_icon_button_inner(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    font_size: f32,
    strong: bool,
    fg: Color32,
    hover_fg: Color32,
    fill: Color32,
    stroke: Stroke,
    hover_fill: Color32,
    hover_stroke: Stroke,
    height: f32,
    corner_radius: CornerRadius,
    disabled_palette: &ThemePalette,
) -> Response {
    let enabled = ui.is_enabled();
    let initial_fg = if enabled {
        fg
    } else {
        disabled_palette.btn_disabled_fg
    };
    let mut galley = build_button_galley(ui, label, font_size, strong, initial_fg);

    let icon_sz = (font_size + 1.5).clamp(12.0, 14.5);
    let icon_w = if icon.is_some() {
        icon_sz + if label.is_empty() { 0.0 } else { 5.5 }
    } else {
        0.0
    };
    let pad_x = if height <= 25.0 {
        7.5
    } else if label.is_empty() {
        0.0
    } else {
        11.0
    };
    let text_w = if label.is_empty() {
        0.0
    } else {
        galley.size().x
    };
    let desired_w = (pad_x * 2.0 + icon_w + text_w)
        .ceil()
        .max(if label.is_empty() { height } else { 32.0 });

    let (rect, resp) = ui.allocate_exact_size(vec2(desired_w, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = enabled && (resp.hovered() || resp.has_focus());
        let (eff_bg, eff_border, eff_fg) = if !enabled {
            (
                disabled_palette.btn_disabled_bg,
                Stroke::new(1.0_f32, disabled_palette.btn_disabled_border),
                disabled_palette.btn_disabled_fg,
            )
        } else if hovered {
            (hover_fill, hover_stroke, hover_fg)
        } else {
            (fill, stroke, fg)
        };

        if !label.is_empty() && eff_fg != initial_fg {
            galley = build_button_galley(ui, label, font_size, strong, eff_fg);
        }

        // Inside `ui.add_enabled_ui(false, ...)`, egui applies `fade_to_color` to `ui.painter()`,
        // which double-washes disabled buttons into near-invisible white-on-white in Light mode.
        // Use a clean unfaded layer painter clipped to `ui.clip_rect()` so opaque WCAG-verified
        // `btn_disabled_bg/border/fg` tokens paint verbatim.
        let painter = if enabled {
            ui.painter().clone()
        } else {
            let mut p = ui.ctx().layer_painter(ui.layer_id());
            p.set_clip_rect(ui.clip_rect());
            p
        };

        painter.rect(rect, corner_radius, eff_bg, eff_border, StrokeKind::Inside);

        let mut cursor_x = rect.left() + (rect.width() - (icon_w + text_w)) * 0.5;
        if let Some(ic) = icon {
            let ic_rect = Rect::from_min_size(
                pos2(cursor_x, rect.center().y - icon_sz * 0.5),
                vec2(icon_sz, icon_sz),
            );
            paint_icon(&painter, ic_rect, ic, eff_fg);
            cursor_x += icon_w;
        }
        if !label.is_empty() {
            let text_pos = pos2(cursor_x, rect.center().y - galley.size().y * 0.5);
            painter.galley(text_pos, galley, eff_fg);
        }
    }
    resp
}

/// Deterministic fixed-height button primitive with optional leading [`VectorIcon`].
#[allow(clippy::too_many_arguments)]
pub fn custom_icon_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    font_size: f32,
    strong: bool,
    fg: Color32,
    hover_fg: Color32,
    fill: Color32,
    stroke: Stroke,
    hover_fill: Color32,
    hover_stroke: Stroke,
    height: f32,
) -> Response {
    let disabled_palette = ThemePalette::for_dark_flag(ui.visuals().dark_mode);
    let corner_radius = CornerRadius::same(if height <= 25.0 { 8 } else { 10 });
    custom_icon_button_inner(
        ui,
        icon,
        label,
        font_size,
        strong,
        fg,
        hover_fg,
        fill,
        stroke,
        hover_fill,
        hover_stroke,
        height,
        corner_radius,
        &disabled_palette,
    )
}

/// Semantic Macaron button styled by [`ButtonStyle`] at an explicit height.
pub fn styled_icon_button(
    ui: &mut Ui,
    style: ButtonStyle,
    icon: Option<VectorIcon>,
    label: &str,
    height: f32,
    palette: &ThemePalette,
) -> Response {
    let font_size = if height <= 25.0 {
        FONT_MICRO
    } else {
        FONT_CAPTION
    };
    let standard_radius = CornerRadius::same(if height <= 25.0 { 8 } else { 10 });
    match style {
        ButtonStyle::Primary => {
            let pill_radius = CornerRadius::same((height * 0.45).round().clamp(11.0, 15.0) as u8);
            custom_icon_button_inner(
                ui,
                icon,
                label,
                font_size,
                true,
                palette.accent_primary_fg,
                palette.accent_primary_fg,
                palette.accent_primary,
                Stroke::new(1.0_f32, palette.accent_primary),
                palette.accent_primary_hover,
                Stroke::new(1.0_f32, palette.accent_primary_hover),
                height,
                pill_radius,
                palette,
            )
        }
        ButtonStyle::Secondary => custom_icon_button_inner(
            ui,
            icon,
            label,
            font_size,
            false,
            palette.text_primary,
            palette.text_primary,
            palette.bg_control,
            Stroke::new(1.0_f32, palette.border),
            palette.bg_card_hover,
            Stroke::new(1.0_f32, palette.border_strong),
            height,
            standard_radius,
            palette,
        ),
        ButtonStyle::Ghost => custom_icon_button_inner(
            ui,
            icon,
            label,
            font_size,
            false,
            palette.text_secondary,
            palette.text_primary,
            Color32::TRANSPARENT,
            Stroke::NONE,
            palette.bg_card_hover,
            Stroke::new(1.0_f32, palette.border_subtle),
            height,
            standard_radius,
            palette,
        ),
        ButtonStyle::Danger => custom_icon_button_inner(
            ui,
            icon,
            label,
            font_size,
            false,
            if height <= 25.0 {
                palette.text_muted
            } else {
                palette.text_secondary
            },
            palette.accent_danger,
            Color32::TRANSPARENT,
            if height <= 25.0 {
                Stroke::NONE
            } else {
                Stroke::new(1.0_f32, palette.border_subtle)
            },
            palette.sakura.wash,
            Stroke::new(1.0_f32, palette.sakura.border),
            height,
            standard_radius,
            palette,
        ),
        ButtonStyle::DangerConfirm => {
            let confirm_fg = if palette.is_dark {
                palette.bg_canvas
            } else {
                palette.accent_primary_fg
            };
            custom_icon_button_inner(
                ui,
                icon,
                label,
                font_size,
                true,
                confirm_fg,
                confirm_fg,
                palette.accent_danger,
                Stroke::new(1.0_f32, palette.accent_danger),
                tint_fill(palette.accent_danger, 0.90),
                Stroke::new(1.0_f32, palette.accent_danger),
                height,
                standard_radius,
                palette,
            )
        }
    }
}

/// Primary pill CTA button (use at most ONCE per toolbar/form section). Exact `30.0px` height.
pub fn icon_primary_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    palette: &ThemePalette,
) -> Response {
    styled_icon_button(
        ui,
        ButtonStyle::Primary,
        icon,
        label,
        CONTROL_HEIGHT,
        palette,
    )
}

/// Neutral secondary outline button (clean 1px hairline border, no rainbow tint). Exact `30.0px` height.
pub fn icon_secondary_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    palette: &ThemePalette,
) -> Response {
    styled_icon_button(
        ui,
        ButtonStyle::Secondary,
        icon,
        label,
        CONTROL_HEIGHT,
        palette,
    )
}

/// Borderless ghost button for tertiary & icon-only actions. Exact `30.0px` height.
pub fn icon_ghost_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    palette: &ThemePalette,
) -> Response {
    styled_icon_button(ui, ButtonStyle::Ghost, icon, label, CONTROL_HEIGHT, palette)
}

/// Restrained destructive button: quiet muted text at rest, soft sakura on hover, solid only when `confirming`.
pub fn icon_danger_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    confirming: bool,
    palette: &ThemePalette,
) -> Response {
    styled_icon_button(
        ui,
        if confirming {
            ButtonStyle::DangerConfirm
        } else {
            ButtonStyle::Danger
        },
        icon,
        label,
        CONTROL_HEIGHT,
        palette,
    )
}

/// Compact `24.0px` secondary button for dense table cells and card footers.
pub fn compact_secondary_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    palette: &ThemePalette,
) -> Response {
    styled_icon_button(ui, ButtonStyle::Secondary, icon, label, 24.0, palette)
}

/// Compact `24.0px` ghost button for dense table cells and card footers.
pub fn compact_ghost_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    palette: &ThemePalette,
) -> Response {
    styled_icon_button(ui, ButtonStyle::Ghost, icon, label, 24.0, palette)
}

/// Compact `24.0px` restrained destructive button for card footers and table row close buttons.
pub fn compact_danger_button(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    label: &str,
    confirming: bool,
    palette: &ThemePalette,
) -> Response {
    styled_icon_button(
        ui,
        if confirming {
            ButtonStyle::DangerConfirm
        } else {
            ButtonStyle::Danger
        },
        icon,
        label,
        24.0,
        palette,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme;
    use cp_types::ThemeMode;

    fn collect_shapes<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
        match shape {
            Shape::Vec(children) => {
                for ch in children {
                    collect_shapes(ch, out);
                }
            }
            other => out.push(other),
        }
    }

    #[test]
    fn primary_button_stamps_explicit_foreground_color_into_galley() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            let palette = apply_theme(&ctx, mode);

            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = styled_icon_button(
                        ui,
                        ButtonStyle::Primary,
                        Some(VectorIcon::Sparkle),
                        "Save Now",
                        CONTROL_HEIGHT,
                        &palette,
                    );
                });
            });

            let mut flat = Vec::new();
            for clipped in &out.shapes {
                collect_shapes(&clipped.shape, &mut flat);
            }

            let text_shape = flat
                .iter()
                .find_map(|s| match s {
                    Shape::Text(ts) if ts.galley.text() == "Save Now" => Some(ts),
                    _ => None,
                })
                .expect("primary button text shape should be emitted");

            assert!(!text_shape.galley.job.sections.is_empty());
            for sec in &text_shape.galley.job.sections {
                assert_eq!(
                    sec.format.color, palette.accent_primary_fg,
                    "primary button text must use accent_primary_fg, not visuals.strong_text_color() (mode={mode:?})"
                );
                assert_ne!(sec.format.color, palette.text_primary);
            }
            assert_eq!(text_shape.fallback_color, palette.accent_primary_fg);

            let has_primary_fill = flat.iter().any(|s| match s {
                Shape::Rect(rs) => rs.fill == palette.accent_primary,
                _ => false,
            });
            assert!(
                has_primary_fill,
                "primary button rect should paint accent_primary fill (mode={mode:?})"
            );
        }
    }

    #[test]
    fn disabled_buttons_paint_opaque_wcag_tokens_without_fade_washout() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            let palette = apply_theme(&ctx, mode);

            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add_enabled_ui(false, |ui| {
                        let _ = icon_primary_button(
                            ui,
                            Some(VectorIcon::Download),
                            "Disabled Primary",
                            &palette,
                        );
                        let _ = icon_secondary_button(
                            ui,
                            Some(VectorIcon::CheckCircle),
                            "Disabled Secondary",
                            &palette,
                        );
                    });
                });
            });

            let mut flat = Vec::new();
            for clipped in &out.shapes {
                collect_shapes(&clipped.shape, &mut flat);
            }

            for label in ["Disabled Primary", "Disabled Secondary"] {
                let text_shape = flat
                    .iter()
                    .find_map(|s| match s {
                        Shape::Text(ts) if ts.galley.text() == label => Some(ts),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing disabled button text '{label}'"));

                for sec in &text_shape.galley.job.sections {
                    assert_eq!(
                        sec.format.color, palette.btn_disabled_fg,
                        "disabled button '{label}' text must remain opaque btn_disabled_fg (mode={mode:?})"
                    );
                    assert_eq!(sec.format.color.a(), 255);
                }
            }

            let disabled_rects: Vec<_> = flat
                .iter()
                .filter_map(|s| match s {
                    Shape::Rect(rs) if rs.fill == palette.btn_disabled_bg => Some(rs),
                    _ => None,
                })
                .collect();
            assert_eq!(
                disabled_rects.len(),
                2,
                "both disabled buttons should paint opaque btn_disabled_bg (mode={mode:?})"
            );
            for rs in disabled_rects {
                assert_eq!(rs.fill.a(), 255);
                assert_eq!(rs.stroke.color, palette.btn_disabled_border);
                assert_eq!(rs.stroke.color.a(), 255);
            }
        }
    }

    #[test]
    fn all_vector_icons_including_macaron_additions_paint_cleanly() {
        let ctx = egui::Context::default();
        let palette = apply_theme(&ctx, ThemeMode::Light);

        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for &icon in VectorIcon::ALL {
                    ui_icon(ui, icon, 16.0, palette.text_primary);
                }
            });
        });
        assert!(!out.shapes.is_empty());
        assert!(VectorIcon::ALL.contains(&VectorIcon::WindowMinimize));
        assert!(VectorIcon::ALL.contains(&VectorIcon::WindowMaximize));
        assert!(VectorIcon::ALL.contains(&VectorIcon::WindowRestore));
        assert!(VectorIcon::ALL.contains(&VectorIcon::Download));
        assert!(VectorIcon::ALL.contains(&VectorIcon::CheckCircle));
        assert!(VectorIcon::ALL.contains(&VectorIcon::Sparkle));
        assert!(VectorIcon::ALL.contains(&VectorIcon::Locate));
    }
}
