use crate::i18n::{I18n, TextKey};
use crate::icons::{
    compact_danger_button, compact_ghost_button, custom_icon_button, icon_danger_button,
    icon_primary_button, icon_secondary_button, icon_title, ui_icon, VectorIcon,
};
use crate::macaron_art::paint_cloud_network_spot;
use crate::primitives::{
    macaron_pill_badge, metric_cards_grid, segmented_control, split_row, vector_search_capsule,
    wavy_divider, MetricCardSpec,
};
use crate::theme::{
    tint_fill, MacaronTriad, ThemePalette, CONTROL_HEIGHT, FONT_BODY, FONT_CAPTION, FONT_MICRO,
    FONT_TITLE,
};
use cp_types::{
    format_bytes, format_speed, ConnectionItem, CoreCommand, FindProcessMode, UiSnapshot,
};
use egui::{
    pos2, vec2, Align, Color32, ComboBox, Context, CornerRadius, Frame, Id, Layout, Margin, Order,
    PopupCloseBehavior, Rect, RichText, ScrollArea, Sense, Stroke, TextStyle, TextWrapMode, Ui,
    WidgetText,
};
use egui_extras::{Column, TableBuilder};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionSortBy {
    #[default]
    DefaultTime,
    DownloadSpeed,
    UploadSpeed,
    DownloadTotal,
    UploadTotal,
}

impl ConnectionSortBy {
    fn label(self, i18n: I18n) -> &'static str {
        match (i18n.is_zh(), self) {
            (true, Self::DefaultTime) => "默认时间",
            (false, Self::DefaultTime) => "Default Time",
            (true, Self::DownloadSpeed) => "下载速率",
            (false, Self::DownloadSpeed) => "Down Speed",
            (true, Self::UploadSpeed) => "上传速率",
            (false, Self::UploadSpeed) => "Up Speed",
            (true, Self::DownloadTotal) => "累计下载",
            (false, Self::DownloadTotal) => "Total Down",
            (true, Self::UploadTotal) => "累计上传",
            (false, Self::UploadTotal) => "Total Up",
        }
    }
}

#[derive(Debug, Default)]
pub struct ConnectionsViewState {
    pub filter_query: String,
    pub show_closed: bool,
    pub sort_by: ConnectionSortBy,
    pub paused: bool,
    pub frozen_active: Vec<ConnectionItem>,
    pub frozen_closed: Vec<ConnectionItem>,
    pub detail_modal_conn: Option<(ConnectionItem, bool)>,
}

impl ConnectionsViewState {
    pub fn clear_caches(&mut self) {
        if !self.paused {
            self.frozen_active.clear();
            self.frozen_active.shrink_to_fit();
            self.frozen_closed.clear();
            self.frozen_closed.shrink_to_fit();
        }
        self.detail_modal_conn = None;
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        if !self.paused {
            self.frozen_active.clear();
            self.frozen_closed.clear();
        }

        let active_total = if self.paused {
            self.frozen_active.len()
        } else {
            snap.connections.connections.len()
        };
        let closed_total = if self.paused {
            self.frozen_closed.len()
        } else {
            snap.closed_connections.len()
        };

        let preview_filtered_cnt = {
            let q = self.filter_query.trim().to_lowercase();
            if !self.show_closed {
                let src: &[ConnectionItem] = if self.paused {
                    &self.frozen_active
                } else {
                    &snap.connections.connections
                };
                src.iter()
                    .filter(|c| connection_matches_filter(c, &q))
                    .count()
            } else if self.paused {
                self.frozen_closed
                    .iter()
                    .filter(|c| connection_matches_filter(c, &q))
                    .count()
            } else {
                snap.closed_connections
                    .iter()
                    .filter(|c| connection_matches_filter(c, &q))
                    .count()
            }
        };

        let primary_proxy_target = snap
            .groups
            .iter()
            .find(|g| !g.hidden && !g.name.eq_ignore_ascii_case("GLOBAL"))
            .map(|g| g.name.as_str())
            .unwrap_or("PROXY");

        // 1. Top 3 equal-height (68.0px) metric cards
        let dl_total_str = format_bytes(snap.connections.download_total);
        let dl_rate_str = format_speed(snap.traffic_current.down);
        let ul_total_str = format_bytes(snap.connections.upload_total);
        let ul_rate_str = format_speed(snap.traffic_current.up);
        let count_title = if self.show_closed {
            if i18n.is_zh() {
                "已关闭连接"
            } else {
                "Closed"
            }
        } else {
            i18n.tr(TextKey::ActiveConnections)
        };
        let denom = if self.show_closed {
            closed_total
        } else {
            active_total
        };
        let count_val_str = if self.filter_query.trim().is_empty() {
            format!("{denom}")
        } else {
            format!("{preview_filtered_cnt} / {denom}")
        };
        let live_sub = if self.paused {
            if i18n.is_zh() {
                "已暂停"
            } else {
                "Paused"
            }
        } else if i18n.is_zh() {
            "实时"
        } else {
            "Live"
        };

        let specs = [
            MetricCardSpec {
                title: i18n.tr(TextKey::SessionDownload),
                value: &dl_total_str,
                subtitle: Some(&dl_rate_str),
                hover_tooltip: None,
                dot_color: palette.mint.ink,
            },
            MetricCardSpec {
                title: i18n.tr(TextKey::SessionUpload),
                value: &ul_total_str,
                subtitle: Some(&ul_rate_str),
                hover_tooltip: None,
                dot_color: palette.sky.ink,
            },
            MetricCardSpec {
                title: count_title,
                value: &count_val_str,
                subtitle: Some(live_sub),
                hover_tooltip: None,
                dot_color: if self.paused {
                    palette.peach.ink
                } else {
                    palette.lavender.ink
                },
            },
        ];
        metric_cards_grid(ui, "cp_connections_metrics", &specs, 170.0, palette);

        ui.add_space(10.0);

        // 2. Flat 30.0px zero-overlap pure left_to_right toolbar (single-row wide / two-row narrow)
        self.render_toolbar(ui, snap, active_total, closed_total, palette, i18n, cmd_tx);

        ui.add_space(8.0);

        // 3. Filter & sort connections
        let query_lower = self.filter_query.trim().to_lowercase();
        let mut filtered: Vec<&ConnectionItem> = if !self.show_closed {
            let src: &[ConnectionItem] = if self.paused {
                &self.frozen_active
            } else {
                &snap.connections.connections
            };
            src.iter()
                .filter(|c| connection_matches_filter(c, &query_lower))
                .collect()
        } else if self.paused {
            self.frozen_closed
                .iter()
                .filter(|c| connection_matches_filter(c, &query_lower))
                .collect()
        } else {
            snap.closed_connections
                .iter()
                .filter(|c| connection_matches_filter(c, &query_lower))
                .collect()
        };

        match self.sort_by {
            ConnectionSortBy::DefaultTime => {}
            ConnectionSortBy::DownloadSpeed => {
                filtered.sort_by_key(|c| std::cmp::Reverse(c.download_speed));
            }
            ConnectionSortBy::UploadSpeed => {
                filtered.sort_by_key(|c| std::cmp::Reverse(c.upload_speed));
            }
            ConnectionSortBy::DownloadTotal => {
                filtered.sort_by_key(|c| std::cmp::Reverse(c.download));
            }
            ConnectionSortBy::UploadTotal => {
                filtered.sort_by_key(|c| std::cmp::Reverse(c.upload));
            }
        }

        let is_active_view = !self.show_closed;
        let mut clicked_detail: Option<(ConnectionItem, bool)> = None;

        // 4. High signal-to-noise virtual table (calm neutral surface + Macaron accents)
        Frame::new()
            .fill(palette.bg_card)
            .stroke(Stroke::new(1.0_f32, palette.border_subtle))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let avail_h = ui.available_height().max(180.0);
                ui.set_min_height(avail_h);

                if filtered.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((avail_h - 140.0) * 0.38).max(20.0));
                        let (spot_rect, _) =
                            ui.allocate_exact_size(vec2(200.0, 100.0), Sense::hover());
                        paint_cloud_network_spot(ui.painter(), spot_rect, palette);
                        ui.add_space(10.0);
                        let empty_msg = if !query_lower.is_empty() {
                            if i18n.is_zh() {
                                "未找到匹配的连接记录"
                            } else {
                                "No matching connections"
                            }
                        } else if self.show_closed {
                            if i18n.is_zh() {
                                "暂无已关闭的连接记录"
                            } else {
                                "No closed connections recorded"
                            }
                        } else if i18n.is_zh() {
                            "当前暂无活跃连接"
                        } else {
                            "No active connections"
                        };
                        ui.label(
                            RichText::new(empty_msg)
                                .size(FONT_BODY)
                                .color(palette.text_secondary),
                        );
                    });
                    return;
                }

                ui.spacing_mut().item_spacing.x = 6.0;

                let table_left = ui.cursor().min.x;
                let table_right = table_left + ui.available_width();
                let action_col_w = if is_active_view { 108.0 } else { 80.0 };

                TableBuilder::new(ui)
                    .id_salt("cp_connections_table_v3")
                    .striped(true)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::remainder().at_least(108.0).clip(true))
                    .column(
                        Column::initial(78.0)
                            .at_least(54.0)
                            .clip(true)
                            .resizable(true),
                    )
                    .column(
                        Column::initial(92.0)
                            .at_least(64.0)
                            .clip(true)
                            .resizable(true),
                    )
                    .column(Column::remainder().at_least(80.0).clip(true))
                    .column(Column::exact(108.0).clip(true))
                    .column(Column::exact(action_col_w))
                    .header(28.0, |mut header| {
                        let cols = [
                            TextKey::ColTarget,
                            TextKey::ColProcess,
                            TextKey::ColRule,
                            TextKey::ColChain,
                            TextKey::ColTraffic,
                            TextKey::ColActions,
                        ];
                        for (c_idx, key) in cols.into_iter().enumerate() {
                            header.col(|ui| {
                                if c_idx == 0 {
                                    let clip = Rect::from_min_max(
                                        pos2(table_left, ui.clip_rect().top()),
                                        pos2(table_right, ui.clip_rect().bottom() + 2.0),
                                    );
                                    let y = ui.max_rect().bottom();
                                    ui.painter().with_clip_rect(clip).line_segment(
                                        [pos2(table_left, y), pos2(table_right, y)],
                                        Stroke::new(1.0_f32, palette.border),
                                    );
                                }
                                ui.label(
                                    RichText::new(i18n.tr(key))
                                        .size(FONT_MICRO)
                                        .strong()
                                        .color(palette.text_muted),
                                );
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(36.0, filtered.len(), |mut row| {
                            let conn = filtered[row.index()];
                            let target_str = conn.metadata.display_target();

                            // Col 0: Target Host + Macaron TCP (Sky) / UDP (Lavender) pill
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

                                ui.spacing_mut().item_spacing.x = 6.0;
                                let net = if conn.metadata.network.is_empty() {
                                    "TCP"
                                } else {
                                    conn.metadata.network.as_str()
                                };
                                let net_upper = net.to_ascii_uppercase();
                                macaron_pill_badge(
                                    ui,
                                    &net_upper,
                                    protocol_triad(&net_upper, palette),
                                );
                                let resp = ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(&target_str)
                                                .size(FONT_CAPTION)
                                                .monospace()
                                                .color(palette.text_primary),
                                        )
                                        .truncate()
                                        .sense(Sense::click()),
                                    )
                                    .on_hover_text(format!(
                                        "{target_str}\n{} -> {}",
                                        conn.metadata.source_ip, conn.metadata.destination_ip
                                    ));
                                if resp.clicked() {
                                    clicked_detail = Some(((*conn).clone(), is_active_view));
                                }
                            });

                            // Col 1: Process
                            row.col(|ui| {
                                let proc_name = conn.metadata.display_process();
                                let hover_path = if !conn.metadata.process_path.trim().is_empty() {
                                    conn.metadata.process_path.as_str()
                                } else {
                                    proc_name
                                };
                                let resp = ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(proc_name).size(FONT_CAPTION).color(
                                                if proc_name == "-" {
                                                    palette.text_muted
                                                } else {
                                                    palette.text_primary
                                                },
                                            ),
                                        )
                                        .truncate()
                                        .sense(Sense::click()),
                                    )
                                    .on_hover_text(hover_path);
                                if resp.clicked() {
                                    clicked_detail = Some(((*conn).clone(), is_active_view));
                                }
                            });

                            // Col 2: Matched Rule
                            row.col(|ui| {
                                let rule_txt = if conn.rule_payload.is_empty() {
                                    conn.rule.clone()
                                } else {
                                    format!("{}({})", conn.rule, conn.rule_payload)
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&rule_txt)
                                            .size(FONT_MICRO)
                                            .monospace()
                                            .color(palette.text_secondary),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(rule_txt);
                            });

                            // Col 3: Proxy Chain (Macaron exit pill + calm upstream chain context)
                            row.col(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                let chain_txt = format_chain(&conn.chains);
                                let exit_name =
                                    conn.chains.first().map(String::as_str).unwrap_or("DIRECT");
                                macaron_pill_badge(
                                    ui,
                                    exit_name,
                                    chain_hop_triad(exit_name, true, palette),
                                );
                                if conn.chains.len() > 1 {
                                    let via_txt = conn.chains[1..]
                                        .iter()
                                        .rev()
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(" > ");
                                    let resp = ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new(via_txt)
                                                    .size(FONT_MICRO)
                                                    .color(palette.text_muted),
                                            )
                                            .truncate()
                                            .sense(Sense::click()),
                                        )
                                        .on_hover_text(&chain_txt);
                                    if resp.clicked() {
                                        clicked_detail = Some(((*conn).clone(), is_active_view));
                                    }
                                }
                            });

                            // Col 4: Two-line Live Speed (Mint highlight when active) & Cumulative Traffic
                            row.col(|ui| {
                                ui.allocate_ui_with_layout(
                                    vec2(ui.available_width(), 30.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        if is_active_view {
                                            let active_spd =
                                                conn.download_speed > 0 || conn.upload_speed > 0;
                                            let mut spd_rt = RichText::new(format!(
                                                "{} / {}",
                                                format_speed(conn.download_speed),
                                                format_speed(conn.upload_speed)
                                            ))
                                            .size(FONT_MICRO)
                                            .monospace();
                                            if active_spd {
                                                spd_rt = spd_rt.strong().color(palette.mint.ink);
                                            } else {
                                                spd_rt = spd_rt.color(palette.text_muted);
                                            }
                                            ui.add(egui::Label::new(spd_rt).truncate());
                                        } else {
                                            ui.label(
                                                RichText::new(if i18n.is_zh() {
                                                    "已关闭"
                                                } else {
                                                    "Closed"
                                                })
                                                .size(FONT_MICRO)
                                                .color(palette.text_muted),
                                            );
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "{} / {}",
                                                    format_bytes(conn.download),
                                                    format_bytes(conn.upload)
                                                ))
                                                .size(FONT_MICRO)
                                                .monospace()
                                                .color(palette.text_secondary),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                            });

                            // Col 5: Compact Actions
                            row.col(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;

                                let detail_lbl = if i18n.is_zh() { "详情" } else { "Info" };
                                if compact_ghost_button(ui, None, detail_lbl, palette).clicked() {
                                    clicked_detail = Some(((*conn).clone(), is_active_view));
                                }

                                let rule_lbl = i18n.tr(TextKey::QuickRuleMenu);
                                let rule_resp = compact_ghost_button(ui, None, rule_lbl, palette);
                                let popup_id =
                                    ui.make_persistent_id(("cp_conn_rule_popup", &conn.id));
                                if rule_resp.clicked() {
                                    ui.memory_mut(|mem| mem.toggle_popup(popup_id));
                                }
                                egui::popup::popup_below_widget(
                                    ui,
                                    popup_id,
                                    &rule_resp,
                                    PopupCloseBehavior::CloseOnClick,
                                    |ui| {
                                        ui.set_min_width(184.0);
                                        let (rule_type, payload) = derive_quick_rule_subject(conn);
                                        ui.label(
                                            RichText::new(format!("{rule_type},{payload}"))
                                                .size(FONT_MICRO)
                                                .monospace()
                                                .color(palette.text_muted),
                                        );
                                        ui.separator();
                                        if ui.button(i18n.tr(TextKey::QuickRuleDirect)).clicked() {
                                            let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                                                rule_type: rule_type.clone(),
                                                payload: payload.clone(),
                                                target: "DIRECT".to_string(),
                                            });
                                        }
                                        if ui.button(i18n.tr(TextKey::QuickRuleProxy)).clicked() {
                                            let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                                                rule_type: rule_type.clone(),
                                                payload: payload.clone(),
                                                target: primary_proxy_target.to_string(),
                                            });
                                        }
                                        if ui.button(i18n.tr(TextKey::QuickRuleReject)).clicked() {
                                            let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                                                rule_type,
                                                payload,
                                                target: "REJECT".to_string(),
                                            });
                                        }
                                    },
                                );

                                if is_active_view
                                    && compact_danger_button(
                                        ui,
                                        Some(VectorIcon::Close),
                                        "",
                                        false,
                                        palette,
                                    )
                                    .on_hover_text(if i18n.is_zh() {
                                        "断开连接"
                                    } else {
                                        "Close connection"
                                    })
                                    .clicked()
                                {
                                    let _ =
                                        cmd_tx.send(CoreCommand::CloseConnection(conn.id.clone()));
                                }
                            });
                        });
                    });
            });

        if let Some(pair) = clicked_detail {
            self.detail_modal_conn = Some(pair);
        }

        self.render_connection_detail_modal(ctx, primary_proxy_target, palette, i18n, cmd_tx);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_toolbar(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        active_total: usize,
        closed_total: usize,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let active_lbl = if i18n.is_zh() {
            format!("活跃 ({active_total})")
        } else {
            format!("Active ({active_total})")
        };
        let closed_lbl = if i18n.is_zh() {
            format!("已关闭 ({closed_total})")
        } else {
            format!("Closed ({closed_total})")
        };
        let tab_opts = [(false, active_lbl.as_str()), (true, closed_lbl.as_str())];

        let needs_proc_btn = snap.app_config.core.supports_find_process_mode()
            && snap.mihomo_config.find_process_mode != FindProcessMode::Always;
        let proc_lbl = if i18n.is_zh() {
            "开启进程识别"
        } else {
            "Process Lookup"
        };
        let pause_lbl = if self.paused {
            i18n.tr(TextKey::ResumeRefresh)
        } else {
            i18n.tr(TextKey::PauseRefresh)
        };
        let close_all_lbl = i18n.tr(TextKey::CloseAllConnections);

        let seg_w = measure_segmented_width(ui, self.show_closed, &tab_opts);
        let proc_w = if needs_proc_btn {
            8.0 + measure_icon_btn_width(ui, true, proc_lbl, false)
        } else {
            0.0
        };
        let left_w = seg_w + proc_w;

        let combo_w = 118.0;
        let pause_w = measure_icon_btn_width(ui, true, pause_lbl, false);
        let close_w = if !self.show_closed {
            8.0 + measure_icon_btn_width(ui, true, close_all_lbl, false)
        } else {
            0.0
        };
        // Exact width required by [ComboBox] + 8px + [Pause/Resume] + optional (8px + [Close All])
        let right_controls_w = combo_w + 8.0 + pause_w + close_w + 2.0;
        let single_row_min_w = left_w + 8.0 + 170.0 + 8.0 + right_controls_w;
        let total_avail_w = ui.available_width();

        if total_avail_w >= single_row_min_w {
            ui.allocate_ui_with_layout(
                vec2(total_avail_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(next_closed) =
                        segmented_control(ui, self.show_closed, &tab_opts, palette)
                    {
                        self.show_closed = next_closed;
                    }
                    if needs_proc_btn {
                        render_enable_process_button(ui, proc_lbl, palette, i18n, cmd_tx);
                    }

                    let search_w = (ui.available_width() - right_controls_w - 8.0).max(170.0);
                    vector_search_capsule(
                        ui,
                        &mut self.filter_query,
                        i18n.tr(TextKey::ConnFilterHint),
                        search_w,
                        palette,
                    );

                    self.render_right_toolbar_controls(
                        ui,
                        snap,
                        pause_lbl,
                        close_all_lbl,
                        palette,
                        i18n,
                        cmd_tx,
                    );
                },
            );
        } else {
            // Narrow window: Two clean pure left_to_right rows (0% chance of overlap)
            ui.allocate_ui_with_layout(
                vec2(total_avail_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(next_closed) =
                        segmented_control(ui, self.show_closed, &tab_opts, palette)
                    {
                        self.show_closed = next_closed;
                    }
                    if needs_proc_btn && ui.available_width() > 280.0 {
                        render_enable_process_button(ui, proc_lbl, palette, i18n, cmd_tx);
                    }
                    let search_w = ui.available_width().max(116.0);
                    vector_search_capsule(
                        ui,
                        &mut self.filter_query,
                        i18n.tr(TextKey::ConnFilterHint),
                        search_w,
                        palette,
                    );
                },
            );

            ui.add_space(6.0);

            ui.allocate_ui_with_layout(
                vec2(total_avail_w, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if needs_proc_btn && total_avail_w - seg_w - 8.0 <= 280.0 {
                        render_enable_process_button(ui, proc_lbl, palette, i18n, cmd_tx);
                    }
                    self.render_right_toolbar_controls(
                        ui,
                        snap,
                        pause_lbl,
                        close_all_lbl,
                        palette,
                        i18n,
                        cmd_tx,
                    );
                },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_right_toolbar_controls(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        pause_lbl: &str,
        close_all_lbl: &str,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        ComboBox::from_id_salt("cp_connections_sort_combo")
            .width(118.0)
            .truncate()
            .selected_text(self.sort_by.label(i18n))
            .show_ui(ui, |ui| {
                for opt in [
                    ConnectionSortBy::DefaultTime,
                    ConnectionSortBy::DownloadSpeed,
                    ConnectionSortBy::UploadSpeed,
                    ConnectionSortBy::DownloadTotal,
                    ConnectionSortBy::UploadTotal,
                ] {
                    ui.selectable_value(&mut self.sort_by, opt, opt.label(i18n));
                }
            });

        let pause_icon = if self.paused {
            VectorIcon::Play
        } else {
            VectorIcon::Pause
        };
        if icon_secondary_button(ui, Some(pause_icon), pause_lbl, palette).clicked() {
            self.paused = !self.paused;
            if self.paused {
                self.frozen_active = snap.connections.connections.clone();
                self.frozen_closed = snap.closed_connections.iter().cloned().collect();
            }
        }

        if !self.show_closed
            && icon_danger_button(ui, Some(VectorIcon::Trash), close_all_lbl, false, palette)
                .clicked()
        {
            let _ = cmd_tx.send(CoreCommand::CloseAllConnections);
            if self.paused {
                self.frozen_active.clear();
            }
        }
    }

    fn render_connection_detail_modal(
        &mut self,
        ctx: &Context,
        primary_proxy_target: &str,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        let Some((conn, is_active)) = self.detail_modal_conn.clone() else {
            return;
        };

        let screen = ctx.screen_rect();
        let mut should_close = false;
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            should_close = true;
        }

        egui::Area::new(Id::new("cp_conn_detail_backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(140));
                if resp.clicked() {
                    should_close = true;
                }
            });

        let modal_w = (screen.width() - 80.0).clamp(440.0, 680.0);
        let modal_h = (screen.height() - 90.0).clamp(360.0, 560.0);
        let pos = pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        egui::Area::new(Id::new("cp_conn_detail_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_w - 36.0);

                    // Modal Header (pure left_to_right split_row)
                    split_row(
                        ui,
                        "cp_conn_modal_header",
                        28.0,
                        28.0,
                        260.0,
                        |ui, _| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            icon_title(
                                ui,
                                VectorIcon::Info,
                                palette.text_secondary,
                                if i18n.is_zh() {
                                    "连接元数据详情"
                                } else {
                                    "Connection Details"
                                },
                                FONT_TITLE,
                                palette.text_primary,
                            );
                            let (st_txt, st_triad) = if is_active {
                                (if i18n.is_zh() { "活跃" } else { "ACTIVE" }, palette.mint)
                            } else {
                                (
                                    if i18n.is_zh() { "已关闭" } else { "CLOSED" },
                                    palette.peach,
                                )
                            };
                            macaron_pill_badge(ui, st_txt, st_triad);
                        },
                        |ui| {
                            if compact_ghost_button(ui, Some(VectorIcon::Close), "", palette)
                                .clicked()
                            {
                                should_close = true;
                            }
                        },
                    );

                    ui.add_space(10.0);

                    ScrollArea::vertical()
                        .id_salt("cp_conn_detail_scroll")
                        .drag_to_scroll(false)
                        .max_height(modal_h - 155.0)
                        .show(ui, |ui| {
                            let md = &conn.metadata;
                            let proto_in = format!(
                                "{} / {} ({})",
                                if md.network.is_empty() {
                                    "tcp"
                                } else {
                                    &md.network
                                },
                                if md.conn_type.is_empty() {
                                    "-"
                                } else {
                                    &md.conn_type
                                },
                                if md.inbound_name.is_empty() {
                                    "default"
                                } else {
                                    &md.inbound_name
                                }
                            );
                            let src_addr = if md.source_port.is_empty() {
                                md.source_ip.clone()
                            } else {
                                format!("{}:{}", md.source_ip, md.source_port)
                            };
                            let geo_asn = {
                                let mut segs = Vec::new();
                                if !md.destination_ip.is_empty() {
                                    segs.push(md.destination_ip.clone());
                                }
                                if !md.destination_geo_ip.is_empty() {
                                    segs.push(format!("[{}]", md.destination_geo_ip.join(", ")));
                                }
                                if !md.destination_ip_asn.is_empty() {
                                    segs.push(md.destination_ip_asn.clone());
                                }
                                if segs.is_empty() {
                                    "-".to_string()
                                } else {
                                    segs.join("  ")
                                }
                            };
                            let proc_full = {
                                let base = md.display_process();
                                if md.process_path.trim().is_empty() {
                                    base.to_string()
                                } else {
                                    format!("{base}  ({})", md.process_path)
                                }
                            };
                            let rule_full = if conn.rule_payload.is_empty() {
                                conn.rule.clone()
                            } else {
                                format!("{} ({})", conn.rule, conn.rule_payload)
                            };

                            let rows: &[(&str, &str, String)] = &[
                                ("连接 ID", "Connection ID", conn.id.clone()),
                                ("建立时间", "Start Time", conn.start.clone()),
                                ("协议与入站", "Protocol / Inbound", proto_in),
                                ("源地址", "Source Address", src_addr),
                                ("目标主机", "Target Host", md.display_target()),
                                (
                                    "TLS/HTTP 嗅探域名",
                                    "Sniffed Host",
                                    if md.sniff_host.is_empty() {
                                        "-".to_string()
                                    } else {
                                        md.sniff_host.clone()
                                    },
                                ),
                                ("目标 IP / GeoIP / ASN", "Dest IP / Geo / ASN", geo_asn),
                                ("发起进程与路径", "Process & Path", proc_full),
                                ("命中分流规则", "Matched Rule", rule_full),
                                (
                                    "流量与实时吞吐",
                                    "Traffic & Speed",
                                    if i18n.is_zh() {
                                        format!(
                                            "下行 {} / 上行 {}   ({} / {})",
                                            format_bytes(conn.download),
                                            format_bytes(conn.upload),
                                            format_speed(conn.download_speed),
                                            format_speed(conn.upload_speed)
                                        )
                                    } else {
                                        format!(
                                            "DL {} / UL {}   ({} / {})",
                                            format_bytes(conn.download),
                                            format_bytes(conn.upload),
                                            format_speed(conn.download_speed),
                                            format_speed(conn.upload_speed)
                                        )
                                    },
                                ),
                            ];

                            for (row_idx, (zh_k, en_k, val)) in rows.iter().enumerate() {
                                let row_fill = if row_idx % 2 == 1 {
                                    palette.bg_table_stripe
                                } else {
                                    palette.bg_panel
                                };
                                Frame::new()
                                    .fill(row_fill)
                                    .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new(if i18n.is_zh() {
                                                    *zh_k
                                                } else {
                                                    *en_k
                                                })
                                                .size(FONT_MICRO)
                                                .strong()
                                                .color(palette.text_muted),
                                            );
                                            ui.label(
                                                RichText::new(val)
                                                    .size(FONT_CAPTION)
                                                    .monospace()
                                                    .color(palette.text_primary),
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                            }

                            // Outbound Chain visual badges with VectorIcon::ChevronRight
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(if i18n.is_zh() {
                                    "出站代理节点链路"
                                } else {
                                    "Outbound Proxy Chain"
                                })
                                .size(FONT_CAPTION)
                                .strong()
                                .color(palette.text_secondary),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                if conn.chains.is_empty() {
                                    macaron_pill_badge(ui, "DIRECT", palette.mint);
                                } else {
                                    for (idx, hop) in conn.chains.iter().rev().enumerate() {
                                        if idx > 0 {
                                            ui_icon(
                                                ui,
                                                VectorIcon::ChevronRight,
                                                12.0,
                                                palette.text_muted,
                                            );
                                        }
                                        let is_last = idx + 1 == conn.chains.len();
                                        macaron_pill_badge(
                                            ui,
                                            hop,
                                            chain_hop_triad(hop, is_last, palette),
                                        );
                                    }
                                }
                            });
                        });

                    ui.add_space(8.0);
                    wavy_divider(ui, palette);
                    ui.add_space(8.0);

                    // Pure left_to_right 2-row modal footer (VectorIcon::Copy / DotFilled / Close)
                    let host_copy = if !conn.metadata.host.is_empty() {
                        conn.metadata.host.clone()
                    } else {
                        conn.metadata.display_target()
                    };
                    let proc_disp = conn.metadata.display_process().to_string();

                    // Footer Row 1: Copy actions + optional Disconnect
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), CONTROL_HEIGHT),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if icon_secondary_button(
                                ui,
                                Some(VectorIcon::Copy),
                                if i18n.is_zh() {
                                    "复制主机"
                                } else {
                                    "Copy Host"
                                },
                                palette,
                            )
                            .clicked()
                            {
                                ctx.copy_text(host_copy);
                            }

                            if !conn.metadata.destination_ip.is_empty()
                                && icon_secondary_button(
                                    ui,
                                    Some(VectorIcon::Copy),
                                    if i18n.is_zh() { "复制 IP" } else { "Copy IP" },
                                    palette,
                                )
                                .clicked()
                            {
                                ctx.copy_text(conn.metadata.destination_ip.clone());
                            }

                            if proc_disp != "-"
                                && icon_secondary_button(
                                    ui,
                                    Some(VectorIcon::Copy),
                                    if i18n.is_zh() {
                                        "复制进程"
                                    } else {
                                        "Copy Process"
                                    },
                                    palette,
                                )
                                .clicked()
                            {
                                ctx.copy_text(proc_disp);
                            }

                            if is_active
                                && icon_danger_button(
                                    ui,
                                    Some(VectorIcon::Close),
                                    if i18n.is_zh() {
                                        "断开连接"
                                    } else {
                                        "Disconnect"
                                    },
                                    false,
                                    palette,
                                )
                                .clicked()
                            {
                                let _ = cmd_tx.send(CoreCommand::CloseConnection(conn.id.clone()));
                                should_close = true;
                            }
                        },
                    );

                    ui.add_space(8.0);

                    // Footer Row 2: Quick Rule buttons (VectorIcon::DotFilled) + Primary Close
                    let close_lbl = if i18n.is_zh() { "关闭" } else { "Close" };
                    let close_btn_w = measure_icon_btn_width(ui, false, close_lbl, true) + 2.0;
                    let (rule_type, payload) = derive_quick_rule_subject(&conn);
                    let mut close_from_rule = false;
                    let mut close_from_btn = false;

                    split_row(
                        ui,
                        "cp_conn_modal_footer_row2",
                        CONTROL_HEIGHT,
                        close_btn_w,
                        380.0,
                        |ui, _| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            for (lbl_zh, lbl_en, target, dot_col) in [
                                ("直连规则", "Direct Rule", "DIRECT", palette.success),
                                (
                                    "代理规则",
                                    "Proxy Rule",
                                    primary_proxy_target,
                                    palette.accent,
                                ),
                                ("拦截规则", "Reject Rule", "REJECT", palette.danger),
                            ] {
                                let lbl = if i18n.is_zh() { lbl_zh } else { lbl_en };
                                if dot_action_button(ui, lbl, dot_col, palette).clicked() {
                                    let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                                        rule_type: rule_type.clone(),
                                        payload: payload.clone(),
                                        target: target.to_string(),
                                    });
                                    close_from_rule = true;
                                }
                            }
                        },
                        |ui| {
                            if icon_primary_button(ui, None, close_lbl, palette).clicked() {
                                close_from_btn = true;
                            }
                        },
                    );
                    if close_from_rule || close_from_btn {
                        should_close = true;
                    }
                });
            });

        if should_close {
            self.detail_modal_conn = None;
        }
    }
}

fn render_enable_process_button(
    ui: &mut Ui,
    label: &str,
    palette: &ThemePalette,
    i18n: I18n,
    cmd_tx: &UnboundedSender<CoreCommand>,
) {
    if icon_secondary_button(ui, Some(VectorIcon::Sliders), label, palette)
        .on_hover_text(if i18n.is_zh() {
            "当前进程识别未设为开启 (always)，点击一键启用全量连接进程识别"
        } else {
            "Set find-process-mode to 'always' to resolve process names for all connections"
        })
        .clicked()
    {
        let _ = cmd_tx.send(CoreCommand::SetFindProcessMode(FindProcessMode::Always));
    }
}

fn dot_action_button(
    ui: &mut Ui,
    label: &str,
    dot_color: Color32,
    palette: &ThemePalette,
) -> egui::Response {
    custom_icon_button(
        ui,
        Some(VectorIcon::DotFilled),
        label,
        FONT_CAPTION,
        false,
        palette.text_primary,
        dot_color,
        palette.bg_control,
        Stroke::new(1.0_f32, palette.border),
        tint_fill(dot_color, if palette.is_dark { 0.14 } else { 0.08 }),
        Stroke::new(1.0_f32, tint_fill(dot_color, 0.45)),
        CONTROL_HEIGHT,
    )
}

fn measure_icon_btn_width(ui: &Ui, has_icon: bool, label: &str, strong: bool) -> f32 {
    let rt = if strong {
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
    let icon_sz = (FONT_CAPTION + 1.5).clamp(12.0, 14.5);
    let icon_w = if has_icon {
        icon_sz + if label.is_empty() { 0.0 } else { 5.5 }
    } else {
        0.0
    };
    let pad_x = if label.is_empty() { 0.0 } else { 11.0 };
    let text_w = if label.is_empty() {
        0.0
    } else {
        galley.size().x
    };
    (pad_x * 2.0 + icon_w + text_w).ceil().max(32.0)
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

fn protocol_triad(net_upper: &str, palette: &ThemePalette) -> MacaronTriad {
    if net_upper.contains("UDP") {
        palette.lavender
    } else if net_upper.contains("TCP") {
        palette.sky
    } else {
        palette.peach
    }
}

fn chain_hop_triad(hop: &str, is_exit: bool, palette: &ThemePalette) -> MacaronTriad {
    let upper = hop.trim().to_ascii_uppercase();
    if upper == "DIRECT" {
        palette.mint
    } else if upper.contains("REJECT") || upper.contains("DROP") {
        palette.sakura
    } else if is_exit {
        palette.lavender
    } else {
        palette.sky
    }
}

fn format_chain(chains: &[String]) -> String {
    if chains.is_empty() {
        "DIRECT".to_string()
    } else {
        chains.iter().rev().cloned().collect::<Vec<_>>().join(" > ")
    }
}

fn connection_matches_filter(conn: &ConnectionItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    conn.metadata.host.to_lowercase().contains(query_lower)
        || conn
            .metadata
            .sniff_host
            .to_lowercase()
            .contains(query_lower)
        || conn
            .metadata
            .destination_ip
            .to_lowercase()
            .contains(query_lower)
        || conn
            .metadata
            .destination_port
            .to_lowercase()
            .contains(query_lower)
        || conn
            .metadata
            .display_process()
            .to_lowercase()
            .contains(query_lower)
        || conn
            .metadata
            .process_path
            .to_lowercase()
            .contains(query_lower)
        || conn.rule.to_lowercase().contains(query_lower)
        || conn.rule_payload.to_lowercase().contains(query_lower)
        || conn
            .chains
            .iter()
            .any(|ch| ch.to_lowercase().contains(query_lower))
}

fn derive_quick_rule_subject(conn: &ConnectionItem) -> (String, String) {
    let host = conn.metadata.host.trim();
    if !host.is_empty() {
        return ("DOMAIN-SUFFIX".to_string(), host.to_string());
    }
    let sniff = conn.metadata.sniff_host.trim();
    if !sniff.is_empty() {
        return ("DOMAIN-SUFFIX".to_string(), sniff.to_string());
    }
    let ip = conn.metadata.destination_ip.trim();
    if !ip.is_empty() {
        if ip.contains(':') {
            return ("IP-CIDR6".to_string(), format!("{ip}/128"));
        }
        return ("IP-CIDR".to_string(), format!("{ip}/32"));
    }
    ("DOMAIN-KEYWORD".to_string(), "example.com".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{AppLanguage, ConnectionMetadata};
    use std::sync::Arc;

    #[test]
    fn connections_source_contains_zero_emoji_or_dingbat_glyphs_and_no_rtl() {
        let src = include_str!("connections.rs");
        let rtl = ["right", "to", "left"].join("_");
        assert!(!src.contains(&rtl));
        for ch in src.chars() {
            let cp = ch as u32;
            let forbidden = (0x2190..=0x2BFF).contains(&cp)
                || (0x1F000..=0x1FFFF).contains(&cp)
                || (0xFE00..=0xFE0F).contains(&cp);
            assert!(
                !forbidden,
                "forbidden symbol U+{cp:04X} ('{ch}') in connections.rs"
            );
        }
    }

    #[test]
    fn headless_egui_renders_connections_narrow_and_wide_with_modal() {
        let ctx = egui::Context::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut snap = UiSnapshot::default();
        let sample = ConnectionItem {
            id: "conn-1".to_string(),
            metadata: ConnectionMetadata {
                network: "tcp".to_string(),
                conn_type: "HTTPS".to_string(),
                source_ip: "127.0.0.1".to_string(),
                destination_ip: "142.250.190.36".to_string(),
                source_port: "52100".to_string(),
                destination_port: "443".to_string(),
                host: "www.google.com".to_string(),
                process: "chrome.exe".to_string(),
                process_path: "C:/Program Files/Google/Chrome/Application/chrome.exe".to_string(),
                sniff_host: "www.google.com".to_string(),
                inbound_name: "mixed-in".to_string(),
                destination_geo_ip: vec!["US".to_string()],
                destination_ip_asn: "AS15169 Google LLC".to_string(),
                ..Default::default()
            },
            upload: 16_384,
            download: 1_048_576,
            start: "2026-01-01T00:00:00Z".to_string(),
            chains: vec!["HK-01".to_string(), "Proxy".to_string()],
            rule: "DOMAIN-SUFFIX".to_string(),
            rule_payload: "google.com".to_string(),
            upload_speed: 2048,
            download_speed: 65_536,
        };
        Arc::make_mut(&mut snap.connections).connections = vec![sample.clone()];

        let mut view = ConnectionsViewState {
            detail_modal_conn: Some((sample, true)),
            ..Default::default()
        };

        for width in [580.0_f32, 1020.0_f32] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 640.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    view.show(
                        ctx,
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
