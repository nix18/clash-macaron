use crate::i18n::{I18n, TextKey};
use crate::theme::{tint_fill, ThemePalette};
use crate::views::{pill_badge, stat_metric_tile, tinted_button};
use cp_types::{format_bytes, ConnectionItem, CoreCommand, UiSnapshot};
use egui::{Align, CornerRadius, Layout, Margin, RichText, Stroke, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Default)]
pub struct ConnectionsViewState {
    pub filter_query: String,
    pub paused: bool,
    pub frozen_connections: Vec<ConnectionItem>,
}

impl ConnectionsViewState {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        palette: &ThemePalette,
        i18n: I18n,
        cmd_tx: &UnboundedSender<CoreCommand>,
    ) {
        if !self.paused {
            self.frozen_connections.clear();
        }

        let (total_count, preview_filtered_count) = {
            let source: &[ConnectionItem] = if self.paused {
                &self.frozen_connections
            } else {
                &snap.connections.connections
            };
            let q = self.filter_query.trim().to_lowercase();
            let fc = source
                .iter()
                .filter(|c| connection_matches_filter(c, &q))
                .count();
            (source.len(), fc)
        };

        let primary_proxy_target = snap
            .groups
            .iter()
            .find(|g| !g.hidden && !g.name.eq_ignore_ascii_case("GLOBAL"))
            .map(|g| g.name.as_str())
            .unwrap_or("PROXY");

        // Top metrics & action strip
        ui.horizontal_wrapped(|ui| {
            stat_metric_tile(
                ui,
                i18n.tr(TextKey::SessionDownload),
                &format!("↓ {}", format_bytes(snap.connections.download_total)),
                None,
                palette.accent_cyan,
                palette,
                155.0,
            );
            stat_metric_tile(
                ui,
                i18n.tr(TextKey::SessionUpload),
                &format!("↑ {}", format_bytes(snap.connections.upload_total)),
                None,
                palette.success,
                palette,
                155.0,
            );
            stat_metric_tile(
                ui,
                i18n.tr(TextKey::ActiveConnections),
                &format!("{preview_filtered_count} / {total_count}"),
                None,
                palette.accent,
                palette,
                135.0,
            );
        });

        ui.add_space(8.0);

        // Search filter + Pause + Close All bar
        palette.toolbar_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                egui::Frame::new()
                    .fill(palette.bg_input)
                    .stroke(Stroke::new(1.0_f32, palette.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("🔍").size(12.5).color(palette.text_muted));
                            ui.add(
                                TextEdit::singleline(&mut self.filter_query)
                                    .hint_text(i18n.tr(TextKey::ConnFilterHint))
                                    .desired_width((ui.available_width() - 250.0).max(160.0))
                                    .frame(false),
                            );
                            if !self.filter_query.is_empty()
                                && ui
                                    .small_button(
                                        RichText::new("✕").size(11.0).color(palette.text_muted),
                                    )
                                    .clicked()
                            {
                                self.filter_query.clear();
                            }
                        });
                    });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tinted_button(
                        ui,
                        i18n.tr(TextKey::CloseAllConnections),
                        palette.danger,
                        palette,
                    )
                    .clicked()
                    {
                        let _ = cmd_tx.send(CoreCommand::CloseAllConnections);
                        if self.paused {
                            self.frozen_connections.clear();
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
                            self.frozen_connections = snap.connections.connections.clone();
                        }
                    }
                });
            });
        });

        let source_conns: &[ConnectionItem] = if self.paused {
            &self.frozen_connections
        } else {
            &snap.connections.connections
        };
        let query_lower = self.filter_query.trim().to_lowercase();
        let filtered: Vec<&ConnectionItem> = source_conns
            .iter()
            .filter(|c| connection_matches_filter(c, &query_lower))
            .collect();

        ui.add_space(8.0);

        // High-performance virtual-scrolling table
        palette.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let avail_h = ui.available_height().max(180.0);
            ui.set_min_height(avail_h);

            TableBuilder::new(ui)
                .id_salt("cp_connections_virtual_table")
                .striped(true)
                .resizable(true)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::initial(220.0).at_least(130.0).clip(true))
                .column(Column::initial(105.0).at_least(70.0).clip(true))
                .column(Column::initial(155.0).at_least(90.0).clip(true))
                .column(Column::remainder().at_least(120.0).clip(true))
                .column(Column::initial(125.0).at_least(95.0).clip(true))
                .column(Column::exact(106.0))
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
                    body.rows(32.0, filtered.len(), |mut row| {
                        let conn = filtered[row.index()];
                        let target_str = conn.metadata.display_target();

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
                            ui.label(
                                RichText::new(&target_str)
                                    .size(12.0)
                                    .monospace()
                                    .color(palette.text_primary),
                            )
                            .on_hover_text(format!(
                                "{target_str}\n{} → {}",
                                conn.metadata.source_ip, conn.metadata.destination_ip
                            ));
                        });

                        row.col(|ui| {
                            let proc_name = if !conn.metadata.process.is_empty() {
                                conn.metadata.process.as_str()
                            } else {
                                "-"
                            };
                            ui.label(
                                RichText::new(proc_name)
                                    .size(12.0)
                                    .color(palette.text_secondary),
                            );
                        });

                        row.col(|ui| {
                            let rule_txt = if conn.rule_payload.is_empty() {
                                conn.rule.clone()
                            } else {
                                format!("{}({})", conn.rule, conn.rule_payload)
                            };
                            ui.label(
                                RichText::new(&rule_txt)
                                    .size(11.5)
                                    .monospace()
                                    .color(palette.text_secondary),
                            )
                            .on_hover_text(rule_txt);
                        });

                        row.col(|ui| {
                            let chain_txt = if conn.chains.is_empty() {
                                "DIRECT".to_string()
                            } else {
                                conn.chains
                                    .iter()
                                    .rev()
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(" → ")
                            };
                            ui.label(RichText::new(&chain_txt).size(12.0).color(palette.accent))
                                .on_hover_text(chain_txt);
                        });

                        row.col(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "↓{} ↑{}",
                                    format_bytes(conn.download),
                                    format_bytes(conn.upload)
                                ))
                                .size(11.5)
                                .monospace()
                                .color(palette.text_primary),
                            );
                        });

                        row.col(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let (rule_type, payload) = derive_quick_rule_subject(conn);
                            ui.menu_button(
                                RichText::new(i18n.tr(TextKey::QuickRuleMenu))
                                    .size(11.0)
                                    .color(palette.accent),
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

                            if ui
                                .button(RichText::new("✕").size(11.0).color(palette.danger))
                                .clicked()
                            {
                                let _ = cmd_tx.send(CoreCommand::CloseConnection(conn.id.clone()));
                            }
                        });
                    });
                });
        });
    }
}

fn connection_matches_filter(conn: &ConnectionItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    conn.metadata.host.to_lowercase().contains(query_lower)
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
        || conn.metadata.process.to_lowercase().contains(query_lower)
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
    let ip = conn.metadata.destination_ip.trim();
    if !ip.is_empty() {
        if ip.contains(':') {
            return ("IP-CIDR6".to_string(), format!("{ip}/128"));
        }
        return ("IP-CIDR".to_string(), format!("{ip}/32"));
    }
    ("DOMAIN-KEYWORD".to_string(), "example.com".to_string())
}
