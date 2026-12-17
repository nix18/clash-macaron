use crate::i18n::{I18n, TextKey};
use crate::icons::{icon_danger_button, icon_secondary_button, VectorIcon};
use crate::macaron_art::paint_cloud_network_spot;
use crate::primitives::{
    macaron_pill_badge, metric_cards_grid, segmented_control, split_row, vector_search_capsule,
    wavy_divider, MetricCardSpec,
};
use crate::theme::{
    tint_fill, MacaronTriad, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_MICRO,
};
use crate::views::{measure_macaron_pill_width, toggle_switch};
use cp_types::{
    format_bytes, format_speed, CoreCommand, LogEntry, LogLevel, TrafficSample, UiSnapshot,
};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText,
    Sense, Shape, Stroke, TextStyle, TextWrapMode, Ui, WidgetText,
};
use egui_extras::{Column, TableBuilder};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Default)]
pub struct TrafficLogsViewState {
    pub level_filter: Option<LogLevel>,
    pub keyword: String,
    pub pause_scroll: bool,
}

impl TrafficLogsViewState {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        // 1. Top 3 equal-height (68.0px) telemetry cards
        let dl_speed_val = format_speed(snap.traffic_current.down);
        let dl_sub = format!(
            "{}: {}",
            i18n.tr(TextKey::SessionDownload),
            format_bytes(snap.connections.download_total)
        );
        let ul_speed_val = format_speed(snap.traffic_current.up);
        let ul_sub = format!(
            "{}: {}",
            i18n.tr(TextKey::SessionUpload),
            format_bytes(snap.connections.upload_total)
        );
        let mem_val = format_bytes(snap.metrics.core_inuse_bytes);

        let specs = [
            MetricCardSpec {
                title: if i18n.is_zh() {
                    "实时下载"
                } else {
                    "Download Rate"
                },
                value: &dl_speed_val,
                subtitle: Some(&dl_sub),
                hover_tooltip: None,
                dot_color: palette.mint.ink,
            },
            MetricCardSpec {
                title: if i18n.is_zh() {
                    "实时上传"
                } else {
                    "Upload Rate"
                },
                value: &ul_speed_val,
                subtitle: Some(&ul_sub),
                hover_tooltip: None,
                dot_color: palette.sky.ink,
            },
            MetricCardSpec {
                title: i18n.tr(TextKey::CoreMemory),
                value: &mem_val,
                subtitle: Some(snap.app_config.core.executable_stem()),
                hover_tooltip: None,
                dot_color: palette.lavender.ink,
            },
        ];
        metric_cards_grid(ui, "cp_traffic_telemetry_cards", &specs, 170.0, palette);

        ui.add_space(10.0);

        // 2. 60-second anti-aliased dual-curve area waveform card (no dark inset box)
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            let dl_badge = if i18n.is_zh() {
                format!("下行 {}", format_speed(snap.traffic_current.down))
            } else {
                format!("DL {}", format_speed(snap.traffic_current.down))
            };
            let ul_badge = if i18n.is_zh() {
                format!("上行 {}", format_speed(snap.traffic_current.up))
            } else {
                format!("UL {}", format_speed(snap.traffic_current.up))
            };
            let badges_w = measure_macaron_pill_width(ui, &dl_badge)
                + 8.0
                + measure_macaron_pill_width(ui, &ul_badge);

            split_row(
                ui,
                "cp_traffic_chart_header",
                22.0,
                badges_w,
                320.0,
                |ui, _| {
                    ui.label(
                        RichText::new(i18n.tr(TextKey::RealtimeTrafficChart))
                            .size(FONT_BODY)
                            .strong()
                            .color(palette.text_primary),
                    );
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    macaron_pill_badge(ui, &dl_badge, palette.mint);
                    macaron_pill_badge(ui, &ul_badge, palette.sky);
                },
            );

            ui.add_space(4.0);
            wavy_divider(ui, palette);
            ui.add_space(4.0);
            paint_dual_waveform_chart(ui, snap, palette);
        });

        ui.add_space(10.0);

        // 3. Filter logs & render flat 30.0px pure left_to_right log filter bar
        let kw_lower = self.keyword.trim().to_lowercase();
        let filtered_logs: Vec<&LogEntry> = snap
            .logs
            .iter()
            .filter(|entry| {
                if let Some(min_lvl) = self.level_filter {
                    if entry.level < min_lvl {
                        return false;
                    }
                }
                kw_lower.is_empty()
                    || entry.payload.to_lowercase().contains(&kw_lower)
                    || entry.level.as_str().contains(&kw_lower)
            })
            .collect();

        self.render_log_toolbar(ui, &filtered_logs, palette, i18n, cmd_tx);

        ui.add_space(8.0);

        // 4. Virtual scrolling kernel log stream (row height 28.0px, striped Macaron surface + level pills)
        Frame::new()
            .fill(palette.bg_card)
            .stroke(Stroke::new(1.0_f32, palette.border_subtle))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let avail_h = ui.available_height().max(140.0);
                ui.set_min_height(avail_h);

                if filtered_logs.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((avail_h - 120.0) * 0.35).max(12.0));
                        let (spot_rect, _) =
                            ui.allocate_exact_size(vec2(170.0, 85.0), Sense::hover());
                        paint_cloud_network_spot(ui.painter(), spot_rect, palette);
                        ui.add_space(8.0);
                        let empty_msg = if kw_lower.is_empty() && self.level_filter.is_none() {
                            if i18n.is_zh() {
                                "暂无内核日志输出"
                            } else {
                                "No kernel logs yet"
                            }
                        } else if i18n.is_zh() {
                            "没有匹配当前筛选条件的日志"
                        } else {
                            "No logs match the current filter"
                        };
                        ui.label(
                            RichText::new(empty_msg)
                                .size(FONT_BODY)
                                .color(palette.text_secondary),
                        );
                    });
                    return;
                }

                ui.spacing_mut().item_spacing.x = 8.0;

                let table_left = ui.cursor().min.x;
                let table_right = table_left + ui.available_width();

                TableBuilder::new(ui)
                    .id_salt("cp_kernel_logs_virtual_table_v3")
                    .striped(true)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .stick_to_bottom(!self.pause_scroll)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(84.0))
                    .column(Column::exact(76.0))
                    .column(Column::remainder().clip(true))
                    .body(|body| {
                        body.rows(28.0, filtered_logs.len(), |mut row| {
                            let entry = filtered_logs[row.index()];

                            // Col 0: Timestamp
                            row.col(|ui| {
                                let line_clip = Rect::from_min_max(
                                    pos2(table_left, ui.clip_rect().top()),
                                    pos2(table_right, ui.clip_rect().bottom()),
                                );
                                let y = ui.max_rect().bottom();
                                ui.painter().with_clip_rect(line_clip).line_segment(
                                    [pos2(table_left, y), pos2(table_right, y)],
                                    Stroke::new(1.0_f32, palette.border_subtle),
                                );

                                ui.label(
                                    RichText::new(&entry.time)
                                        .size(FONT_MICRO)
                                        .monospace()
                                        .color(palette.text_muted),
                                );
                            });

                            // Col 1: Macaron log level pill badge
                            row.col(|ui| {
                                let (lvl_txt, triad) = log_level_badge_style(entry.level, palette);
                                macaron_pill_badge(ui, lvl_txt, triad);
                            });

                            // Col 2: Monospace payload (click to copy)
                            row.col(|ui| {
                                let resp = ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(&entry.payload)
                                                .size(FONT_CAPTION)
                                                .monospace()
                                                .color(palette.text_primary),
                                        )
                                        .truncate()
                                        .sense(Sense::click()),
                                    )
                                    .on_hover_text(&entry.payload);
                                if resp.clicked() {
                                    ui.ctx().copy_text(entry.payload.clone());
                                }
                            });
                        });
                    });
            });
    }

    fn render_log_toolbar(
        &mut self,
        ui: &mut Ui,
        filtered_logs: &[&LogEntry],
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let level_opts: &[(Option<LogLevel>, &str)] = &[
            (None, i18n.tr(TextKey::LevelAll)),
            (Some(LogLevel::Debug), "DEBUG"),
            (Some(LogLevel::Info), "INFO"),
            (Some(LogLevel::Warning), "WARN"),
            (Some(LogLevel::Error), "ERROR"),
        ];

        let pause_lbl = i18n.tr(TextKey::PauseScroll);
        let copy_lbl = i18n.tr(TextKey::CopyLogs);
        let clear_lbl = i18n.tr(TextKey::ClearLogs);

        let seg_w = measure_segmented_width(ui, self.level_filter, level_opts);
        let pause_lbl_w = measure_label_width(ui, pause_lbl, FONT_CAPTION);
        let toggle_group_w = pause_lbl_w + 6.0 + 36.0;
        let copy_btn_w = measure_icon_btn_width(ui, true, copy_lbl);
        let clear_btn_w = measure_icon_btn_width(ui, true, clear_lbl);
        let right_controls_w = toggle_group_w + 8.0 + copy_btn_w + 8.0 + clear_btn_w + 2.0;

        let total_w = ui.available_width();
        let single_row_min_w = seg_w + 8.0 + 145.0 + 8.0 + right_controls_w;

        if total_w >= single_row_min_w {
            ui.allocate_ui_with_layout(
                vec2(total_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(next_lvl) =
                        segmented_control(ui, self.level_filter, level_opts, palette)
                    {
                        self.level_filter = next_lvl;
                    }

                    let search_w = (ui.available_width() - right_controls_w - 8.0).max(140.0);
                    vector_search_capsule(
                        ui,
                        &mut self.keyword,
                        i18n.tr(TextKey::LogFilterHint),
                        search_w,
                        palette,
                    );

                    self.render_log_action_controls(
                        ui,
                        filtered_logs,
                        pause_lbl,
                        copy_lbl,
                        clear_lbl,
                        palette,
                        cmd_tx,
                    );
                },
            );
        } else {
            ui.allocate_ui_with_layout(
                vec2(total_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(next_lvl) =
                        segmented_control(ui, self.level_filter, level_opts, palette)
                    {
                        self.level_filter = next_lvl;
                    }
                    let search_w = ui.available_width().max(116.0);
                    vector_search_capsule(
                        ui,
                        &mut self.keyword,
                        i18n.tr(TextKey::LogFilterHint),
                        search_w,
                        palette,
                    );
                },
            );

            ui.add_space(6.0);

            ui.allocate_ui_with_layout(
                vec2(total_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.render_log_action_controls(
                        ui,
                        filtered_logs,
                        pause_lbl,
                        copy_lbl,
                        clear_lbl,
                        palette,
                        cmd_tx,
                    );
                },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_log_action_controls(
        &mut self,
        ui: &mut Ui,
        filtered_logs: &[&LogEntry],
        pause_lbl: &str,
        copy_lbl: &str,
        clear_lbl: &str,
        palette: &ThemePalette,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        ui.allocate_ui_with_layout(
            vec2(0.0, CONTROL_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(pause_lbl)
                        .size(FONT_CAPTION)
                        .color(palette.text_secondary),
                );
                toggle_switch(ui, &mut self.pause_scroll, palette);
            },
        );

        if icon_secondary_button(ui, Some(VectorIcon::Copy), copy_lbl, palette).clicked() {
            let joined = filtered_logs
                .iter()
                .map(|l| format!("[{}] [{}] {}", l.time, l.level.as_str(), l.payload))
                .collect::<Vec<_>>()
                .join("\n");
            ui.ctx().copy_text(joined);
        }

        if icon_danger_button(ui, Some(VectorIcon::Trash), clear_lbl, false, palette).clicked() {
            let _ = cmd_tx.send(CoreCommand::ClearLogs);
        }
    }
}

fn paint_dual_waveform_chart(ui: &mut Ui, snap: &UiSnapshot, palette: &ThemePalette) {
    const MAX_SLOTS: usize = 60;
    let desired = vec2(ui.available_width().max(220.0), 138.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());

    let painter = ui.painter_at(rect);
    let plot = rect.shrink2(vec2(2.0, 8.0));
    if plot.width() <= 10.0 || plot.height() <= 10.0 {
        return;
    }

    let len = snap.traffic_history.len();
    let skip = len.saturating_sub(MAX_SLOTS);
    let mut samples: Vec<TrafficSample> = snap.traffic_history.iter().skip(skip).copied().collect();
    if samples.is_empty() {
        samples.push(snap.traffic_current);
    }

    let raw_peak = samples
        .iter()
        .map(|s| s.down.max(s.up))
        .max()
        .unwrap_or(0)
        .max(16 * 1024);
    let peak_f = (raw_peak as f32) * 1.12;

    // 3 quiet 1px border_subtle horizontal reference lines (no heavy inset dark box)
    for frac in [0.0_f32, 0.5, 1.0] {
        let y = plot.bottom() - frac * plot.height();
        painter.line_segment(
            [pos2(plot.left(), y), pos2(plot.right(), y)],
            Stroke::new(1.0_f32, palette.border_subtle),
        );
        if frac > 0.0 {
            let val = (peak_f * frac).round() as u64;
            painter.text(
                pos2(plot.left() + 2.0, y + 3.0),
                egui::Align2::LEFT_TOP,
                format_speed(val),
                FontId::monospace(FONT_MICRO),
                palette.text_muted,
            );
        }
    }

    let step_x = plot.width() / ((MAX_SLOTS - 1) as f32);
    let start_slot = MAX_SLOTS.saturating_sub(samples.len());

    let build_points = |extract: fn(&TrafficSample) -> u64| -> Vec<Pos2> {
        samples
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let slot = start_slot + i;
                let x = plot.left() + (slot as f32) * step_x;
                let ratio = (extract(s) as f32 / peak_f).clamp(0.0, 1.0);
                let y = plot.bottom() - ratio * plot.height();
                pos2(x, y)
            })
            .collect()
    };

    let down_pts = build_points(|s| s.down);
    let up_pts = build_points(|s| s.up);

    let smooth_down = smooth_curve_points(&down_pts, plot.top(), plot.bottom());
    let smooth_up = smooth_curve_points(&up_pts, plot.top(), plot.bottom());

    // Smooth Mint (download) & Sky (upload) throughput waveform fill & stroke
    draw_filled_curve(
        &painter,
        &smooth_down,
        plot.bottom(),
        palette.mint.ink,
        palette.mint.border,
        if palette.is_dark { 0.24 } else { 0.28 },
    );
    draw_filled_curve(
        &painter,
        &smooth_up,
        plot.bottom(),
        palette.sky.ink,
        palette.sky.border,
        if palette.is_dark { 0.20 } else { 0.24 },
    );

    // Interactive hover crosshair & tooltip
    if let Some(pointer) = resp.hover_pos() {
        if plot.contains(pointer) && !samples.is_empty() {
            let rel_slot = ((pointer.x - plot.left()) / step_x).round() as isize;
            let idx_in_samples = rel_slot - (start_slot as isize);
            if idx_in_samples >= 0 && (idx_in_samples as usize) < samples.len() {
                let i = idx_in_samples as usize;
                let x = down_pts[i].x;
                painter.line_segment(
                    [pos2(x, plot.top()), pos2(x, plot.bottom())],
                    Stroke::new(1.0_f32, palette.border_strong),
                );
                painter.circle_filled(down_pts[i], 3.4, palette.mint.ink);
                painter.circle_filled(up_pts[i], 3.4, palette.sky.ink);

                let secs_ago = samples.len().saturating_sub(1 + i);
                let s = samples[i];
                resp.on_hover_text(format!(
                    "T-{secs_ago}s\nDL: {}\nUL: {}",
                    format_speed(s.down),
                    format_speed(s.up)
                ));
            }
        }
    }
}

fn log_level_badge_style(level: LogLevel, palette: &ThemePalette) -> (&'static str, MacaronTriad) {
    match level {
        LogLevel::Debug => ("DEBUG", palette.lavender),
        LogLevel::Info => ("INFO", palette.sky),
        LogLevel::Warning => ("WARN", palette.peach),
        LogLevel::Error => ("ERROR", palette.sakura),
    }
}

fn smooth_curve_points(pts: &[Pos2], min_y: f32, max_y: f32) -> Vec<Pos2> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    const SUBS: usize = 4;
    let mut out = Vec::with_capacity((pts.len() - 1) * SUBS + 1);
    for i in 0..pts.len() - 1 {
        let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = if i + 2 < pts.len() {
            pts[i + 2]
        } else {
            pts[pts.len() - 1]
        };

        for s in 0..SUBS {
            let t = s as f32 / SUBS as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let x = p1.x + (p2.x - p1.x) * t;
            let y = 0.5
                * ((2.0 * p1.y)
                    + (-p0.y + p2.y) * t
                    + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2
                    + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            out.push(pos2(x, y.clamp(min_y, max_y)));
        }
    }
    if let Some(&last) = pts.last() {
        out.push(last);
    }
    out
}

fn draw_filled_curve(
    painter: &egui::Painter,
    pts: &[Pos2],
    baseline_y: f32,
    stroke_color: Color32,
    fill_base: Color32,
    fill_alpha: f32,
) {
    if pts.is_empty() {
        return;
    }
    if pts.len() >= 2 {
        let area_fill = tint_fill(fill_base, fill_alpha);
        for seg in pts.windows(2) {
            let p0 = seg[0];
            let p1 = seg[1];
            painter.add(Shape::convex_polygon(
                vec![p0, p1, pos2(p1.x, baseline_y), pos2(p0.x, baseline_y)],
                area_fill,
                Stroke::NONE,
            ));
        }
        painter.add(Shape::line(
            pts.to_vec(),
            Stroke::new(2.0_f32, stroke_color),
        ));
    }
    if let Some(&last) = pts.last() {
        painter.circle_filled(last, 3.0, stroke_color);
    }
}

fn measure_label_width(ui: &Ui, text: &str, font_size: f32) -> f32 {
    WidgetText::from(RichText::new(text).size(font_size))
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Button,
        )
        .size()
        .x
        .ceil()
}

fn measure_icon_btn_width(ui: &Ui, has_icon: bool, label: &str) -> f32 {
    let galley = WidgetText::from(RichText::new(label).size(FONT_CAPTION)).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_sz = (FONT_CAPTION + 1.5).clamp(12.0, 14.5);
    let icon_w = if has_icon { icon_sz + 5.5 } else { 0.0 };
    (22.0 + icon_w + galley.size().x).ceil().max(32.0)
}

fn measure_segmented_width<T: Copy + PartialEq>(ui: &Ui, current: T, options: &[(T, &str)]) -> f32 {
    let mut total = 6.0_f32;
    for (idx, &(val, label)) in options.iter().enumerate() {
        if idx > 0 {
            total += 2.0;
        }
        let rt = if current == val {
            RichText::new(label).size(FONT_CAPTION).strong()
        } else {
            RichText::new(label).size(FONT_CAPTION)
        };
        let galley = WidgetText::from(rt).into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Button,
        );
        total += (galley.size().x + 20.0).ceil().max(48.0);
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::AppLanguage;

    #[test]
    fn traffic_logs_source_contains_zero_emoji_or_dingbat_glyphs_and_no_rtl() {
        let src = include_str!("traffic_logs.rs");
        let rtl = ["right", "to", "left"].join("_");
        assert!(
            !src.contains(&rtl),
            "traffic_logs.rs must not use reverse horizontal layout"
        );
        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(
                !forbidden,
                "forbidden symbol U+{cp:04X} ('{ch}') in traffic_logs.rs"
            );
        }

        let p = ThemePalette::studio_cream_light();
        assert_eq!(
            log_level_badge_style(LogLevel::Debug, &p),
            ("DEBUG", p.lavender)
        );
        assert_eq!(log_level_badge_style(LogLevel::Info, &p), ("INFO", p.sky));
        assert_eq!(
            log_level_badge_style(LogLevel::Warning, &p),
            ("WARN", p.peach)
        );
        assert_eq!(
            log_level_badge_style(LogLevel::Error, &p),
            ("ERROR", p.sakura)
        );
    }

    #[test]
    fn headless_egui_renders_traffic_and_logs_narrow_and_wide() {
        let ctx = egui::Context::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        let logs_mut = std::sync::Arc::make_mut(&mut snap.logs);
        logs_mut.push_back(LogEntry {
            time: "12:00:01".to_string(),
            level: LogLevel::Info,
            payload: "[TCP] 127.0.0.1:52100 --> www.google.com:443 match DomainSuffix(google.com) using Proxy[HK-01]".to_string(),
        });
        logs_mut.push_back(LogEntry {
            time: "12:00:02".to_string(),
            level: LogLevel::Warning,
            payload: "DNS query slow response".to_string(),
        });

        let mut view = TrafficLogsViewState::default();
        for width in [580.0_f32, 1020.0_f32] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 640.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    view.show(
                        ui,
                        &snap,
                        &ThemePalette::obsidian_dark(),
                        I18n::new(AppLanguage::ZhCn),
                        &cmd_tx,
                    );
                });
            });
        }
    }
}
