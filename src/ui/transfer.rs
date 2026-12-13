//! Panel anclado de progreso para copias y movimientos.

use std::sync::atomic::Ordering;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, Key, Layout, Margin, RichText, Sense, Stroke, Vec2};

use crate::app::HexplorerApp;
use crate::fs_ops::TransferMode;
use crate::ui::theme::text_edit_bg;
use crate::util::{count_elements, format_size};

const PANEL_WIDTH: f32 = 500.0;
const STATUS_BAR_OFFSET: f32 = 42.0;

impl HexplorerApp {
    pub(crate) fn show_transfer_panel(&mut self) {
        let ctx = self.ctx.clone();
        let Some(operation) = &mut self.active_operation else {
            return;
        };
        let Some(info) = &operation.transfer else {
            return;
        };
        if operation.panel_minimized {
            return;
        }

        let visible = operation.started_at.elapsed() >= Duration::from_millis(400)
            || operation.bytes_total > 50 * 1024 * 1024
            || operation.total > 1;
        if !visible {
            return;
        }

        let op_id = operation.id;
        let mode = info.mode;
        let verb = if mode == TransferMode::Copy {
            "Copiando"
        } else {
            "Moviendo"
        };
        let short_header = format!("{verb} {}", count_elements(info.source_count));
        let full_header = format!(
            "{verb} {} de {} a {}",
            count_elements(info.source_count),
            info.origin.display(),
            info.destination.display()
        );
        let details = self.config.transfer_details;
        let dark_mode = self.dark_mode;
        let mut minimize_clicked = false;
        let mut details_clicked = false;
        let mut pause_clicked = false;
        let mut cancel_clicked = false;

        let area = egui::Area::new(egui::Id::unique(("hexplorer_transfer_panel", op_id)))
            .order(egui::Order::Foreground)
            .interactable(true)
            .anchor(
                egui::Align2::RIGHT_BOTTOM,
                egui::vec2(-12.0, -STATUS_BAR_OFFSET),
            )
            .show(&ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(PANEL_WIDTH);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&short_header).strong());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("_").size(13.0))
                                            .frame(false)
                                            .small(),
                                    )
                                    .on_hover_text("Minimizar a la barra inferior")
                                    .clicked()
                                {
                                    minimize_clicked = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(if details {
                                                "Menos detalles"
                                            } else {
                                                "Más detalles"
                                            })
                                            .size(10.5),
                                        )
                                        .frame(false)
                                        .small(),
                                    )
                                    .clicked()
                                {
                                    details_clicked = true;
                                }
                            });
                        });

                        if details {
                            ui.add(
                                egui::Label::new(RichText::new(&full_header).weak().size(10.5))
                                    .truncate(),
                            )
                            .on_hover_text(full_header);
                        }

                        let current = operation
                            .current_file
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| operation.current_file.display().to_string());
                        if current.is_empty() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Calculando tamaños…").weak());
                            });
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(current).monospace().size(11.0).weak(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(operation.current_file.display().to_string());
                        }

                        let fraction = if operation.bytes_total > 0 {
                            operation.bytes_done as f32 / operation.bytes_total as f32
                        } else if operation.total > 0 {
                            operation.done as f32 / operation.total as f32
                        } else {
                            0.0
                        }
                        .clamp(0.0, 1.0);
                        let percent = fraction * 100.0;

                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .desired_width(ui.available_width())
                                .text(if operation.bytes_total > 0 {
                                    format!(
                                        "{} / {} · {:.1} %",
                                        format_size(
                                            operation.bytes_done.min(operation.bytes_total)
                                        ),
                                        format_size(operation.bytes_total),
                                        percent
                                    )
                                } else {
                                    format!(
                                        "{} / {} · {:.1} %",
                                        operation.done.min(operation.total),
                                        operation.total,
                                        percent
                                    )
                                }),
                        );

                        if details {
                            let speed = if operation.pause.load(Ordering::Relaxed) {
                                0.0
                            } else {
                                operation.bytes_per_sec
                            };
                            let remaining =
                                if speed > 1.0 && operation.bytes_total > operation.bytes_done {
                                    (operation.bytes_total - operation.bytes_done) as f64 / speed
                                } else {
                                    0.0
                                };
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "Velocidad: {}",
                                        format_speed(speed as f32)
                                    ))
                                    .strong()
                                    .size(11.0),
                                );
                                ui.separator();
                                ui.label(
                                    RichText::new(format!(
                                        "Tiempo restante: {}",
                                        format_eta(remaining)
                                    ))
                                    .weak()
                                    .size(11.0),
                                );
                                if operation.pause.load(Ordering::Relaxed) {
                                    ui.separator();
                                    ui.label(
                                        RichText::new("Pausado")
                                            .color(ui.visuals().hyperlink_color)
                                            .strong()
                                            .size(11.0),
                                    );
                                }
                            });

                            paint_speed_graph(
                                ui,
                                &operation.speed_samples,
                                operation.bytes_per_sec,
                                dark_mode,
                            );
                        }

                        let paused = operation.pause.load(Ordering::Relaxed);
                        let cancelling = operation.cancel.load(Ordering::Relaxed);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !cancelling,
                                    egui::Button::new(if paused { "Reanudar" } else { "Pausar" }),
                                )
                                .clicked()
                            {
                                pause_clicked = true;
                            }
                            if ui
                                .add_enabled(!cancelling, egui::Button::new("Cancelar"))
                                .on_hover_text(
                                    "Cancelar la operación (Esc si el panel tiene el foco)",
                                )
                                .clicked()
                            {
                                cancel_clicked = true;
                            }
                            if cancelling {
                                ui.spinner();
                                ui.label(RichText::new("Cancelando…").weak());
                            }
                        });
                    });
            });

        if minimize_clicked {
            operation.panel_minimized = true;
        }
        if details_clicked {
            self.config.transfer_details = !details;
            self.config.save_async();
        }
        if pause_clicked {
            let paused = operation.pause.load(Ordering::Relaxed);
            operation.pause.store(!paused, Ordering::Relaxed);
            self.taskbar.set_paused(!paused);
        }
        if cancel_clicked {
            operation.cancel.store(true, Ordering::Relaxed);
        }

        let area_rect = area.response.rect;
        let panel_has_focus = area.response.contains_pointer()
            || ctx
                .memory(|memory| memory.focused())
                .and_then(|id| ctx.read_response(id))
                .is_some_and(|response| area_rect.contains(response.rect.center()));
        if panel_has_focus && ctx.input(|input| input.key_pressed(Key::Escape)) {
            operation.cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn paint_speed_graph(
    ui: &mut egui::Ui,
    samples: &std::collections::VecDeque<f32>,
    current_speed: f64,
    dark_mode: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 88.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let painter = ui.painter().with_clip_rect(rect);
    let background = text_edit_bg(dark_mode);
    let border = ui.visuals().widgets.inactive.bg_stroke.color;
    painter.rect_filled(rect, egui::CornerRadius::same(5), background);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(5),
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    let graph = rect.shrink2(Vec2::new(8.0, 10.0));
    for fraction in [0.25_f32, 0.5, 0.75] {
        let y = graph.bottom() - graph.height() * fraction;
        painter.line_segment(
            [egui::pos2(graph.left(), y), egui::pos2(graph.right(), y)],
            Stroke::new(1.0, border.gamma_multiply(0.45)),
        );
    }

    let max_speed = samples
        .iter()
        .copied()
        .fold(1.0_f32, f32::max)
        .max(current_speed as f32);
    let count = samples.len();
    if count >= 2 {
        let step = graph.width() / (60.0_f32 - 1.0);
        let offset = graph.right() - step * (count as f32 - 1.0);
        let points: Vec<egui::Pos2> = samples
            .iter()
            .enumerate()
            .map(|(index, speed)| {
                let x = offset + step * index as f32;
                let y = graph.bottom() - (speed / max_speed).clamp(0.0, 1.0) * graph.height();
                egui::pos2(x, y)
            })
            .collect();

        let accent = ui.visuals().hyperlink_color;
        let fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 45);
        for pair in points.windows(2) {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pair[0],
                    pair[1],
                    egui::pos2(pair[1].x, graph.bottom()),
                    egui::pos2(pair[0].x, graph.bottom()),
                ],
                fill,
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::line(points, Stroke::new(1.6, accent)));
    } else {
        painter.text(
            graph.center(),
            egui::Align2::CENTER_CENTER,
            "Recopilando muestras…",
            egui::FontId::proportional(10.5),
            ui.visuals().weak_text_color(),
        );
    }

    painter.text(
        graph.right_top() + Vec2::new(0.0, 1.0),
        egui::Align2::RIGHT_TOP,
        format_speed(current_speed as f32),
        egui::FontId::proportional(11.0),
        ui.visuals().strong_text_color(),
    );

    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            egui::CornerRadius::same(6),
            Stroke::new(1.6, ui.visuals().hyperlink_color),
            egui::StrokeKind::Outside,
        );
    }

    response
}

fn format_speed(bytes_per_sec: f32) -> String {
    if bytes_per_sec >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bytes_per_sec / (1024.0 * 1024.0))
    } else if bytes_per_sec >= 1024.0 {
        format!("{:.0} KB/s", bytes_per_sec / 1024.0)
    } else {
        format!("{:.0} B/s", bytes_per_sec.max(0.0))
    }
}

fn format_eta(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "calculando…".to_owned();
    }

    let total = seconds.ceil() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else if minutes > 0 {
        format!("{minutes} min {secs} s")
    } else {
        format!("{secs} s")
    }
}
