use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{
    accent_button, pill_badge, search_input_capsule, stat_metric_tile, tinted_button,
};
use cp_types::{
    format_bytes, format_speed, ConnectionItem, CoreCommand, FindProcessMode, UiSnapshot,
};
use egui::{
    vec2, Align, Color32, ComboBox, Context, CornerRadius, Id, Layout, Margin, Order, RichText,
    ScrollArea, Sense, Stroke, Ui,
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
            (false, Self::DefaultTime) => "Time",
            (true, Self::DownloadSpeed) => "下载速度 ↓",
            (false, Self::DownloadSpeed) => "Down Speed ↓",
            (true, Self::UploadSpeed) => "上传速度 ↑",
            (false, Self::UploadSpeed) => "Up Speed ↑",
            (true, Self::DownloadTotal) => "累计下载 Σ↓",
            (false, Self::DownloadTotal) => "Total Down Σ↓",
            (true, Self::UploadTotal) => "累计上传 Σ↑",
            (false, Self::UploadTotal) => "Total Up Σ↑",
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

        // Top metrics strip
        ui.horizontal_wrapped(|ui| {
            stat_metric_tile(
                ui,
                i18n.tr(TextKey::SessionDownload),
                &format!("↓ {}", format_bytes(snap.connections.download_total)),
                Some(&format_speed(snap.traffic_current.down)),
                palette.accent_cyan,
                palette,
                155.0,
            );
            stat_metric_tile(
                ui,
                i18n.tr(TextKey::SessionUpload),
                &format!("↑ {}", format_bytes(snap.connections.upload_total)),
                Some(&format_speed(snap.traffic_current.up)),
                palette.success,
                palette,
                155.0,
            );
            let count_title = if self.show_closed {
                if i18n.is_zh() {
                    "已关闭连接"
                } else {
                    "Closed Conns"
                }
            } else {
                i18n.tr(TextKey::ActiveConnections)
            };
            let denom = if self.show_closed {
                closed_total
            } else {
                active_total
            };
            stat_metric_tile(
                ui,
                count_title,
                &format!("{preview_filtered_cnt} / {denom}"),
                None,
                palette.accent,
                palette,
                135.0,
            );
        });

        ui.add_space(8.0);

        // Toolbar: Active/Closed switcher + FindProcessMode one-click fix + 28px search capsule + Sort + Pause/CloseAll
        palette.toolbar_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                // Active (N) / Closed (M) toggle pills
                for (is_closed_tab, lbl) in [
                    (
                        false,
                        if i18n.is_zh() {
                            format!("活跃中 ({active_total})")
                        } else {
                            format!("Active ({active_total})")
                        },
                    ),
                    (
                        true,
                        if i18n.is_zh() {
                            format!("已关闭 ({closed_total})")
                        } else {
                            format!("Closed ({closed_total})")
                        },
                    ),
                ] {
                    let selected = self.show_closed == is_closed_tab;
                    let btn = egui::Button::new(
                        RichText::new(lbl).size(12.0).strong().color(if selected {
                            palette.accent
                        } else {
                            palette.text_secondary
                        }),
                    )
                    .fill(if selected {
                        tint_fill(palette.accent, 0.20)
                    } else {
                        palette.bg_card
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if selected {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(CornerRadius::same(8));
                    if ui.add(btn).clicked() {
                        self.show_closed = is_closed_tab;
                    }
                }

                // One-click Process Identification enabler when find_process_mode != Always
                if snap.mihomo_config.find_process_mode != FindProcessMode::Always {
                    let fix_lbl = if i18n.is_zh() {
                        "⚙ 开启全量进程识别"
                    } else {
                        "⚙ Enable Process Lookup"
                    };
                    if tinted_button(ui, fix_lbl, palette.warning, palette)
                        .on_hover_text(if i18n.is_zh() {
                            "当前 find-process-mode 未设为 always，点击一键热开启全量连接进程名识别"
                        } else {
                            "Set find-process-mode to 'always' to identify process names for all connections"
                        })
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::SetFindProcessMode(
                            FindProcessMode::Always,
                        ));
                    }
                }

                let search_w = (ui.available_width() - 340.0).clamp(150.0, 290.0);
                search_input_capsule(
                    ui,
                    &mut self.filter_query,
                    i18n.tr(TextKey::ConnFilterHint),
                    search_w,
                    palette,
                );

                ComboBox::from_id_salt("cp_connections_sort_combo")
                    .width(108.0)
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

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !self.show_closed
                        && tinted_button(
                            ui,
                            i18n.tr(TextKey::CloseAllConnections),
                            palette.danger,
                            palette,
                        )
                        .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::CloseAllConnections);
                        if self.paused {
                            self.frozen_active.clear();
                        }
                    }

                    let pause_label = if self.paused {
                        i18n.tr(TextKey::ResumeRefresh)
                    } else {
                        i18n.tr(TextKey::PauseRefresh)
                    };
                    let pause_tone = if self.paused {
                        palette.warning
                    } else {
                        palette.accent
                    };
                    if tinted_button(ui, pause_label, pause_tone, palette).clicked() {
                        self.paused = !self.paused;
                        if self.paused {
                            self.frozen_active = snap.connections.connections.clone();
                            self.frozen_closed =
                                snap.closed_connections.iter().cloned().collect();
                        }
                    }
                });
            });
        });

        ui.add_space(8.0);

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

        // Pixel-aligned virtual-scrolling table (per-column resize, fixed scrollbar, <730px non-remainder sum)
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let avail_h = ui.available_height().max(180.0);
            ui.set_min_height(avail_h);

            TableBuilder::new(ui)
                .id_salt("cp_connections_table_v2")
                .striped(true)
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(
                    Column::initial(176.0)
                        .at_least(120.0)
                        .clip(true)
                        .resizable(true),
                )
                .column(
                    Column::initial(96.0)
                        .at_least(70.0)
                        .clip(true)
                        .resizable(true),
                )
                .column(
                    Column::initial(126.0)
                        .at_least(85.0)
                        .clip(true)
                        .resizable(true),
                )
                .column(
                    Column::remainder()
                        .at_least(100.0)
                        .clip(true)
                        .resizable(false),
                )
                .column(Column::exact(140.0).clip(true))
                .column(Column::exact(122.0))
                .header(26.0, |mut header| {
                    for key in [
                        TextKey::ColTarget,
                        TextKey::ColProcess,
                        TextKey::ColRule,
                        TextKey::ColChain,
                        TextKey::ColTraffic,
                        TextKey::ColActions,
                    ] {
                        header.col(|ui| {
                            ui.label(
                                RichText::new(i18n.tr(key))
                                    .size(11.5)
                                    .strong()
                                    .color(palette.text_secondary),
                            );
                        });
                    }
                })
                .body(|body| {
                    body.rows(36.0, filtered.len(), |mut row| {
                        let conn = filtered[row.index()];
                        let target_str = conn.metadata.display_target();

                        // Col 0: Target Host (clickable to open detail modal)
                        row.col(|ui| {
                            let net = if conn.metadata.network.is_empty() {
                                "TCP"
                            } else {
                                conn.metadata.network.as_str()
                            };
                            pill_badge(
                                ui,
                                &net.to_uppercase(),
                                palette.accent_cyan,
                                tint_fill(palette.accent_cyan, 0.14),
                            );
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(&target_str)
                                            .size(12.0)
                                            .monospace()
                                            .color(palette.text_primary),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                )
                                .on_hover_text(format!(
                                    "{target_str}\n{} → {}",
                                    conn.metadata.source_ip, conn.metadata.destination_ip
                                ));
                            if resp.clicked() {
                                clicked_detail = Some(((*conn).clone(), is_active_view));
                            }
                        });

                        // Col 1: Process (with basename fallback from process_path)
                        row.col(|ui| {
                            let proc_name = conn.metadata.display_process();
                            let hover_path = if !conn.metadata.process_path.trim().is_empty() {
                                conn.metadata.process_path.as_str()
                            } else {
                                proc_name
                            };
                            let resp = ui
                                .add(
                                    egui::Label::new(RichText::new(proc_name).size(12.0).color(
                                        if proc_name == "-" {
                                            palette.text_muted
                                        } else {
                                            palette.text_primary
                                        },
                                    ))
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
                                        .size(11.5)
                                        .monospace()
                                        .color(palette.text_secondary),
                                )
                                .truncate(),
                            )
                            .on_hover_text(rule_txt);
                        });

                        // Col 3: Proxy Chain (remainder elastic width)
                        row.col(|ui| {
                            let chain_txt = format_chain(&conn.chains);
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(&chain_txt).size(12.0).color(palette.accent),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                )
                                .on_hover_text(&chain_txt);
                            if resp.clicked() {
                                clicked_detail = Some(((*conn).clone(), is_active_view));
                            }
                        });

                        // Col 4: Two-line Live Speed & Cumulative Traffic
                        row.col(|ui| {
                            ui.allocate_ui_with_layout(
                                vec2(ui.available_width(), 32.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    if is_active_view {
                                        let active_spd =
                                            conn.download_speed > 0 || conn.upload_speed > 0;
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "↓{} ↑{}",
                                                    format_speed(conn.download_speed),
                                                    format_speed(conn.upload_speed)
                                                ))
                                                .size(10.8)
                                                .monospace()
                                                .color(if active_spd {
                                                    palette.accent_cyan
                                                } else {
                                                    palette.text_secondary
                                                }),
                                            )
                                            .truncate(),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new(if i18n.is_zh() {
                                                "已关闭连接"
                                            } else {
                                                "Closed"
                                            })
                                            .size(10.5)
                                            .color(palette.text_muted),
                                        );
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "Σ ↓{} / ↑{}",
                                                format_bytes(conn.download),
                                                format_bytes(conn.upload)
                                            ))
                                            .size(10.5)
                                            .monospace()
                                            .color(palette.text_muted),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                        });

                        // Col 5: Compact Actions (22x22 scoped interact_size)
                        row.col(|ui| {
                            ui.scope(|ui| {
                                ui.spacing_mut().interact_size = vec2(22.0, 22.0);
                                ui.spacing_mut().button_padding = vec2(5.0, 2.0);
                                ui.spacing_mut().item_spacing.x = 3.5;

                                let detail_lbl = if i18n.is_zh() { "详情" } else { "Info" };
                                if ui
                                    .button(
                                        RichText::new(detail_lbl)
                                            .size(11.0)
                                            .color(palette.text_primary),
                                    )
                                    .clicked()
                                {
                                    clicked_detail = Some(((*conn).clone(), is_active_view));
                                }

                                let rule_btn_lbl =
                                    if i18n.is_zh() { "⚡规则" } else { "⚡Rule" };
                                let (rule_type, payload) = derive_quick_rule_subject(conn);
                                ui.menu_button(
                                    RichText::new(rule_btn_lbl).size(11.0).color(palette.accent),
                                    |ui| {
                                        ui.label(
                                            RichText::new(format!("{rule_type},{payload}"))
                                                .size(11.0)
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
                                            ui.close_menu();
                                        }
                                        if ui.button(i18n.tr(TextKey::QuickRuleProxy)).clicked() {
                                            let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                                                rule_type: rule_type.clone(),
                                                payload: payload.clone(),
                                                target: primary_proxy_target.to_string(),
                                            });
                                            ui.close_menu();
                                        }
                                        if ui.button(i18n.tr(TextKey::QuickRuleReject)).clicked() {
                                            let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                                                rule_type: rule_type.clone(),
                                                payload: payload.clone(),
                                                target: "REJECT".to_string(),
                                            });
                                            ui.close_menu();
                                        }
                                    },
                                );

                                if is_active_view
                                    && ui
                                        .button(RichText::new("✕").size(11.0).color(palette.danger))
                                        .clicked()
                                {
                                    let _ =
                                        cmd_tx.send(CoreCommand::CloseConnection(conn.id.clone()));
                                }
                            });
                        });
                    });
                });
        });

        if let Some(pair) = clicked_detail {
            self.detail_modal_conn = Some(pair);
        }

        self.render_connection_detail_modal(ctx, primary_proxy_target, palette, i18n, cmd_tx);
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

        let modal_w = (screen.width() - 80.0).clamp(420.0, 680.0);
        let modal_h = (screen.height() - 90.0).clamp(340.0, 540.0);
        let pos = egui::pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        egui::Area::new(Id::new("cp_conn_detail_modal"))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                palette.modal_frame().show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if i18n.is_zh() {
                                "🔎 连接完整元数据详情"
                            } else {
                                "🔎 Connection Metadata Inspector"
                            })
                            .size(15.5)
                            .strong()
                            .color(palette.text_primary),
                        );

                        let (st_txt, st_col) = if is_active {
                            (
                                if i18n.is_zh() { "活跃中" } else { "ACTIVE" },
                                palette.success,
                            )
                        } else {
                            (
                                if i18n.is_zh() { "已关闭" } else { "CLOSED" },
                                palette.text_muted,
                            )
                        };
                        pill_badge(ui, st_txt, st_col, tint_fill(st_col, 0.18));
                    });

                    ui.add_space(8.0);

                    ScrollArea::vertical()
                        .id_salt("cp_conn_detail_scroll")
                        .max_height(modal_h - 125.0)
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
                                    format!(
                                        "Σ ↓ {} / ↑ {}   (⚡ ↓ {} / ↑ {})",
                                        format_bytes(conn.download),
                                        format_bytes(conn.upload),
                                        format_speed(conn.download_speed),
                                        format_speed(conn.upload_speed)
                                    ),
                                ),
                            ];

                            for (zh_k, en_k, val) in rows {
                                egui::Frame::new()
                                    .fill(palette.bg_panel)
                                    .stroke(Stroke::new(1.0_f32, palette.border_subtle))
                                    .corner_radius(CornerRadius::same(7))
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
                                                .size(11.5)
                                                .strong()
                                                .color(palette.text_muted),
                                            );
                                            ui.label(
                                                RichText::new(val)
                                                    .size(12.0)
                                                    .monospace()
                                                    .color(palette.text_primary),
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                            }

                            // Outbound Chain visual pills
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(if i18n.is_zh() {
                                    "出站代理节点链路"
                                } else {
                                    "Outbound Proxy Chain"
                                })
                                .size(12.0)
                                .strong()
                                .color(palette.text_secondary),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                if conn.chains.is_empty() {
                                    pill_badge(
                                        ui,
                                        "DIRECT",
                                        palette.success,
                                        tint_fill(palette.success, 0.18),
                                    );
                                } else {
                                    for (idx, hop) in conn.chains.iter().rev().enumerate() {
                                        if idx > 0 {
                                            ui.label(
                                                RichText::new("➔")
                                                    .size(12.5)
                                                    .color(palette.text_muted),
                                            );
                                        }
                                        let is_last = idx + 1 == conn.chains.len();
                                        let col = if is_last {
                                            palette.success
                                        } else {
                                            palette.accent_cyan
                                        };
                                        pill_badge(ui, hop, col, tint_fill(col, 0.16));
                                    }
                                }
                            });
                        });

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // Quick Copy & Quick Rule footer
                    ui.horizontal_wrapped(|ui| {
                        let host_copy = if !conn.metadata.host.is_empty() {
                            conn.metadata.host.clone()
                        } else {
                            conn.metadata.display_target()
                        };
                        if ui
                            .button(if i18n.is_zh() {
                                "📋 复制主机"
                            } else {
                                "📋 Copy Host"
                            })
                            .clicked()
                        {
                            ctx.copy_text(host_copy);
                        }
                        if !conn.metadata.destination_ip.is_empty()
                            && ui
                                .button(if i18n.is_zh() {
                                    "📋 复制 IP"
                                } else {
                                    "📋 Copy IP"
                                })
                                .clicked()
                        {
                            ctx.copy_text(conn.metadata.destination_ip.clone());
                        }
                        let proc_disp = conn.metadata.display_process().to_string();
                        if proc_disp != "-"
                            && ui
                                .button(if i18n.is_zh() {
                                    "📋 复制进程"
                                } else {
                                    "📋 Copy Process"
                                })
                                .clicked()
                        {
                            ctx.copy_text(proc_disp);
                        }

                        let (rule_type, payload) = derive_quick_rule_subject(&conn);
                        for (lbl_zh, lbl_en, target, col) in [
                            ("🟢 直连规则", "🟢 Direct", "DIRECT", palette.success),
                            (
                                "🔵 代理规则",
                                "🔵 Proxy",
                                primary_proxy_target,
                                palette.accent,
                            ),
                            ("🔴 拦截规则", "🔴 Reject", "REJECT", palette.danger),
                        ] {
                            let lbl = if i18n.is_zh() { lbl_zh } else { lbl_en };
                            if tinted_button(ui, lbl, col, palette).clicked() {
                                let _ = cmd_tx.send(CoreCommand::AddQuickRule {
                                    rule_type: rule_type.clone(),
                                    payload: payload.clone(),
                                    target: target.to_string(),
                                });
                                should_close = true;
                            }
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let close_lbl = if i18n.is_zh() { "关闭" } else { "Close" };
                            if accent_button(ui, close_lbl, palette).clicked() {
                                should_close = true;
                            }
                            if is_active
                                && tinted_button(
                                    ui,
                                    if i18n.is_zh() {
                                        "✕ 断开连接"
                                    } else {
                                        "✕ Disconnect"
                                    },
                                    palette.danger,
                                    palette,
                                )
                                .clicked()
                            {
                                let _ = cmd_tx.send(CoreCommand::CloseConnection(conn.id.clone()));
                                should_close = true;
                            }
                        });
                    });
                });
            });

        if should_close {
            self.detail_modal_conn = None;
        }
    }
}

fn format_chain(chains: &[String]) -> String {
    if chains.is_empty() {
        "DIRECT".to_string()
    } else {
        chains.iter().rev().cloned().collect::<Vec<_>>().join(" → ")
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
