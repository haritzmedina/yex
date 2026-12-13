//! Ventana flotante de progreso para copias y movimientos.

use std::sync::atomic::Ordering;
use std::time::Duration;

use eframe::egui::{self, Color32, Key, RichText, Sense, Stroke, Vec2};

use crate::app::HexplorerApp;
use crate::fs_ops::TransferMode;
use crate::ui::theme::text_edit_bg;
use crate::util::{count_elements, format_size};

impl HexplorerApp {
    pub(crate) fn show_transfer_window(&mut self) {
        let ctx = self.ctx.clone();
        let Some(operation) = &mut self.active_operation else {
            return;
        };
        let Some(info) = &operation.transfer else {
            return;
        };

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
        let header = format!(
            "{verb} {} de {} a {}",
            count_elements(info.source_count),
            info.origin.display(),
            info.destination.display()
        );
        let dark_mode = self.dark_mode;
        let screen = ctx.content_rect();
        let default_pos = egui::pos2(
            (screen.right() - 530.0).max(screen.left() + 8.0),
            (screen.bottom() - 390.0).max(screen.top() + 8.0),
        );

        let mut pause_clicked = false;
        let mut cancel_clicked = false;
        let window = egui::Window::new(format!("{verb}…"))
            .id(egui::Id::unique(("hexplorer_transfer", op_id)))
            .collapsible(false)
            .resizable(false)
            .default_pos(default_pos)
            .show(&ctx, |ui| {
                ui.set_width(500.0);
                ui.label(RichText::new(header).strong());
                ui.add_space(4.0);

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
                        egui::Label::new(RichText::new(current).monospace().size(11.0).weak())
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

                ui.add_space(4.0);
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(ui.available_width())
                        .text(if operation.bytes_total > 0 {
                            format!(
                                "{} / {} · {:.1} %",
                                format_size(operation.bytes_done.min(operation.bytes_total)),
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

                let speed = if operation.pause.load(Ordering::Relaxed) {
                    0.0
                } else {
                    operation.bytes_per_sec
                };
                let remaining = if speed > 1.0 && operation.bytes_total > operation.bytes_done {
                    (operation.bytes_total - operation.bytes_done) as f64 / speed
                } else {
                    0.0
                };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Velocidad: {}", format_speed(speed as f32)))
                            .strong(),
                    );
                    ui.separator();
                    ui.label(
                        RichText::new(format!("Tiempo restante: {}", format_eta(remaining))).weak(),
                    );
                    if operation.pause.load(Ordering::Relaxed) {
                        ui.separator();
                        ui.label(
                            RichText::new("Pausado")
                                .color(ui.visuals().hyperlink_color)
                                .strong(),
                        );
                    }
                });

                ui.add_space(4.0);
                paint_speed_graph(
                    ui,
                    &operation.speed_samples,
                    operation.bytes_per_sec,
                    dark_mode,
                );

                ui.add_space(8.0);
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
                        .on_hover_text("Cancelar la operación (Esc si la ventana tiene el foco)")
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

        if pause_clicked {
            let paused = operation.pause.load(Ordering::Relaxed);
            operation.pause.store(!paused, Ordering::Relaxed);
        }
        if cancel_clicked {
            operation.cancel.store(true, Ordering::Relaxed);
        }

        let window_has_focus = window.as_ref().is_some_and(|window| {
            let rect = window.response.rect;
            window.response.contains_pointer()
                || ctx
                    .memory(|memory| memory.focused())
                    .and_then(|id| ctx.read_response(id))
                    .is_some_and(|response| rect.contains(response.rect.center()))
        });
        if window_has_focus && ctx.input(|input| input.key_pressed(Key::Escape)) {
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
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 92.0), Sense::click());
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
