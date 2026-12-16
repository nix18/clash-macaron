use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{pill_badge, stat_metric_tile, tinted_button, toggle_switch};
use cp_types::{
    format_bytes, format_speed, CoreCommand, LogEntry, LogLevel, TrafficSample, UiSnapshot,
};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, FontId, Layout, Margin, Pos2, RichText, Sense, Shape,
    Stroke, TextEdit, Ui,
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
        // Top live summary cards
        ui.horizontal_wrapped(|ui| {
            stat_metric_tile(
                ui,
                "Download ↓",
                &format_speed(snap.traffic_current.down),
                Some(&format!(
                    "{}: {}",
                    i18n.tr(TextKey::SessionDownload),
                    format_bytes(snap.connections.download_total)
                )),
                palette.accent_cyan,
                palette,
                165.0,
            );
            stat_metric_tile(
                ui,
                "Upload ↑",
                &format_speed(snap.traffic_current.up),
                Some(&format!(
                    "{}: {}",
                    i18n.tr(TextKey::SessionUpload),
                    format_bytes(snap.connections.upload_total)
                )),
                palette.success,
                palette,
                165.0,
            );
            stat_metric_tile(
                ui,
                i18n.tr(TextKey::CoreMemory),
                &format_bytes(snap.metrics.core_inuse_bytes),
                Some(snap.app_config.core.executable_stem()),
                palette.accent,
                palette,
                150.0,
            );
        });

        ui.add_space(8.0);

        // 60-second anti-aliased dual-curve area waveform card
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(i18n.tr(TextKey::RealtimeTrafficChart))
                        .size(13.5)
                        .strong()
                        .color(palette.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    pill_badge(
                        ui,
                        &format!("↑ {}", format_speed(snap.traffic_current.up)),
                        palette.success,
                        tint_fill(palette.success, 0.16),
                    );
                    pill_badge(
                        ui,
                        &format!("↓ {}", format_speed(snap.traffic_current.down)),
                        palette.accent_cyan,
                        tint_fill(palette.accent_cyan, 0.16),
                    );
                });
            });

            ui.add_space(6.0);
            paint_dual_waveform_chart(ui, snap, palette);
        });

        ui.add_space(8.0);

        // Kernel log toolbar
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

        palette.toolbar_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                // Level filter pills
                let levels: &[(Option<LogLevel>, &str, Color32)] = &[
                    (None, i18n.tr(TextKey::LevelAll), palette.accent),
                    (Some(LogLevel::Debug), "DEBUG", palette.text_secondary),
                    (Some(LogLevel::Info), "INFO", palette.accent_cyan),
                    (Some(LogLevel::Warning), "WARN", palette.warning),
                    (Some(LogLevel::Error), "ERROR", palette.danger),
                ];

                for &(lvl, label, col) in levels {
                    let selected = self.level_filter == lvl;
                    let btn = egui::Button::new(RichText::new(label).size(11.5).strong().color(
                        if selected {
                            col
                        } else {
                            palette.text_secondary
                        },
                    ))
                    .fill(if selected {
                        tint_fill(col, 0.20)
                    } else {
                        palette.bg_card
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if selected { col } else { palette.border },
                    ))
                    .corner_radius(CornerRadius::same(7));
                    if ui.add(btn).clicked() {
                        self.level_filter = lvl;
                    }
                }

                egui::Frame::new()
                    .fill(palette.bg_input)
                    .stroke(Stroke::new(1.0_f32, palette.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("🔍").size(12.0).color(palette.text_muted));
                            ui.add(
                                TextEdit::singleline(&mut self.keyword)
                                    .hint_text(i18n.tr(TextKey::LogFilterHint))
                                    .desired_width(160.0)
                                    .frame(false),
                            );
                        });
                    });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tinted_button(ui, i18n.tr(TextKey::ClearLogs), palette.danger, palette)
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::ClearLogs);
                    }

                    if ui.button(i18n.tr(TextKey::CopyLogs)).clicked() {
                        let joined = filtered_logs
                            .iter()
                            .map(|l| format!("[{}] [{}] {}", l.time, l.level.as_str(), l.payload))
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.ctx().copy_text(joined);
                    }

                    toggle_switch(ui, &mut self.pause_scroll, palette);
                    ui.label(
                        RichText::new(i18n.tr(TextKey::PauseScroll))
                            .size(12.0)
                            .color(palette.text_secondary),
                    );
                });
            });
        });

        ui.add_space(6.0);

        // Virtual scrolling kernel log stream
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let avail_h = ui.available_height().max(140.0);
            ui.set_min_height(avail_h);

            TableBuilder::new(ui)
                .id_salt("cp_kernel_logs_virtual_table")
                .striped(true)
                .stick_to_bottom(!self.pause_scroll)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(84.0))
                .column(Column::exact(64.0))
                .column(Column::remainder().clip(true))
                .body(|body| {
                    body.rows(24.0, filtered_logs.len(), |mut row| {
                        let entry = filtered_logs[row.index()];
                        row.col(|ui| {
                            ui.label(
                                RichText::new(&entry.time)
                                    .size(11.0)
                                    .monospace()
                                    .color(palette.text_muted),
                            );
                        });
                        row.col(|ui| {
                            let col = match entry.level {
                                LogLevel::Debug => palette.text_muted,
                                LogLevel::Info => palette.accent_cyan,
                                LogLevel::Warning => palette.warning,
                                LogLevel::Error => palette.danger,
                            };
                            pill_badge(
                                ui,
                                &entry.level.as_str().to_uppercase(),
                                col,
                                tint_fill(col, 0.16),
                            );
                        });
                        row.col(|ui| {
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(&entry.payload)
                                            .size(11.5)
                                            .monospace()
                                            .color(palette.text_primary),
                                    )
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
}

fn paint_dual_waveform_chart(ui: &mut Ui, snap: &UiSnapshot, palette: &ThemePalette) {
    const MAX_SLOTS: usize = 60;
    let desired = vec2(ui.available_width().max(240.0), 148.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());

    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(8),
        palette.bg_input,
        Stroke::new(1.0_f32, palette.border_subtle),
        egui::StrokeKind::Inside,
    );

    let plot = rect.shrink2(vec2(10.0, 12.0));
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

    // Horizontal reference grid lines & Y-axis adaptive peak labels
    for frac in [0.0f32, 0.5, 1.0] {
        let y = plot.bottom() - frac * plot.height();
        painter.line_segment(
            [pos2(plot.left(), y), pos2(plot.right(), y)],
            Stroke::new(1.0_f32, tint_fill(palette.border, 0.65)),
        );
        if frac > 0.0 {
            let val = (peak_f * frac).round() as u64;
            painter.text(
                pos2(plot.left() + 4.0, y + 2.0),
                egui::Align2::LEFT_TOP,
                format_speed(val),
                FontId::monospace(10.0),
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

    draw_filled_curve(
        &painter,
        &down_pts,
        plot.bottom(),
        palette.accent_cyan,
        if palette.is_dark { 0.22 } else { 0.16 },
    );
    draw_filled_curve(
        &painter,
        &up_pts,
        plot.bottom(),
        palette.success,
        if palette.is_dark { 0.18 } else { 0.13 },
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
                    Stroke::new(1.0_f32, palette.accent),
                );
                painter.circle_filled(down_pts[i], 3.5, palette.accent_cyan);
                painter.circle_filled(up_pts[i], 3.5, palette.success);

                let secs_ago = samples.len().saturating_sub(1 + i);
                let s = samples[i];
                resp.on_hover_text(format!(
                    "T-{secs_ago}s\n↓ {}\n↑ {}",
                    format_speed(s.down),
                    format_speed(s.up)
                ));
            }
        }
    }
}

fn draw_filled_curve(
    painter: &egui::Painter,
    pts: &[Pos2],
    baseline_y: f32,
    stroke_color: Color32,
    fill_alpha: f32,
) {
    if pts.is_empty() {
        return;
    }
    if pts.len() >= 2 {
        let area_fill = tint_fill(stroke_color, fill_alpha);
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
