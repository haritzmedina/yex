//! Panel anclado de progreso para la cola de transferencias.

use std::sync::atomic::Ordering;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, Key, Layout, Margin, RichText, Sense, Stroke, Vec2};

use crate::app::YexApp;
use crate::fs_ops::TransferMode;
use crate::ui::icons::{PanelIcon, panel_action_button, panel_icon_button};
use crate::ui::theme::{border_color, surface_raised, text_edit_bg};
use crate::util::{count_elements, format_size};

const PANEL_WIDTH: f32 = 520.0;
const STATUS_BAR_HEIGHT: f32 = 26.0;
const PANEL_EDGE_MARGIN: f32 = 16.0;
const STATUS_BAR_OFFSET: f32 = STATUS_BAR_HEIGHT + PANEL_EDGE_MARGIN;

impl YexApp {
    pub(crate) fn show_transfer_panel(&mut self) {
        if self.transfer_panel_minimized
            || (self.transfer_active.is_empty() && self.transfer_queue.is_empty())
        {
            return;
        }

        let visible = !self.transfer_queue.is_empty()
            || self.transfer_active.iter().any(|operation| {
                operation.started_at.elapsed() >= Duration::from_millis(400)
                    || operation.bytes_total > 50 * 1024 * 1024
                    || operation.total > 1
            });
        if !visible {
            return;
        }

        let ctx = self.ctx.clone();
        let dark_mode = self.dark_mode;
        let details = self.config.transfer_details;
        let active_count = self.transfer_active.len();
        let queued_count = self.transfer_queue.len();
        let mut minimize_clicked = false;
        let mut details_clicked = false;
        let mut pause_toggles: Vec<u64> = Vec::new();
        let mut cancel_actions: Vec<u64> = Vec::new();
        let mut start_actions: Vec<u64> = Vec::new();
        let mut remove_actions: Vec<u64> = Vec::new();

        let area = egui::Area::new(egui::Id::unique("yex_transfer_panel"))
            .order(egui::Order::Foreground)
            .interactable(true)
            .anchor(
                egui::Align2::RIGHT_BOTTOM,
                egui::vec2(-PANEL_EDGE_MARGIN, -STATUS_BAR_OFFSET),
            )
            .show(&ctx, |ui| {
                transfer_frame(dark_mode).show(ui, |ui| {
                    ui.set_width(PANEL_WIDTH);
                    let title = if active_count == 0 {
                        format!("Transferencias · {queued_count} en cola")
                    } else if active_count == 1 {
                        self.transfer_active[0].title.clone()
                    } else {
                        format!("Transfiriendo {active_count} elementos")
                    };

                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title).size(13.5).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if panel_icon_button(
                                ui,
                                if details {
                                    PanelIcon::ChevronUp
                                } else {
                                    PanelIcon::ChevronDown
                                },
                                "Mostrar/ocultar detalles y gráfica",
                                dark_mode,
                            )
                            .clicked()
                            {
                                details_clicked = true;
                            }
                            if panel_icon_button(
                                ui,
                                PanelIcon::Minimize,
                                "Minimizar a la barra inferior",
                                dark_mode,
                            )
                            .clicked()
                            {
                                minimize_clicked = true;
                            }
                        });
                    });

                    for operation in &self.transfer_active {
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);
                        operation_card(
                            ui,
                            operation,
                            active_count > 1,
                            details,
                            dark_mode,
                            &mut pause_toggles,
                            &mut cancel_actions,
                        );
                    }

                    if !self.transfer_queue.is_empty() {
                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("EN COLA · {}", self.transfer_queue.len()))
                                .size(11.5)
                                .weak(),
                        );
                        for queued in &self.transfer_queue {
                            ui.horizontal(|ui| {
                                let verb = if queued.mode == TransferMode::Copy {
                                    "Copiar"
                                } else {
                                    "Mover"
                                };
                                let name = queued
                                    .sources
                                    .first()
                                    .and_then(|path| path.file_name())
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| count_elements(queued.sources.len()));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{verb} {name}")).size(12.0).weak(),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if panel_icon_button(
                                        ui,
                                        PanelIcon::Close,
                                        "Quitar de la cola",
                                        dark_mode,
                                    )
                                    .clicked()
                                    {
                                        remove_actions.push(queued.id);
                                    }
                                    if panel_icon_button(
                                        ui,
                                        PanelIcon::Play,
                                        "Iniciar ahora en paralelo",
                                        dark_mode,
                                    )
                                    .clicked()
                                    {
                                        start_actions.push(queued.id);
                                    }
                                });
                            });
                        }
                    }
                });
            });

        if minimize_clicked {
            self.transfer_panel_minimized = true;
        }
        if details_clicked {
            self.config.transfer_details = !details;
            self.config.save_async();
        }
        for id in pause_toggles {
            if let Some(operation) = self
                .transfer_active
                .iter_mut()
                .find(|operation| operation.id == id)
            {
                let paused = operation.pause.load(Ordering::Relaxed);
                operation.pause.store(!paused, Ordering::Relaxed);
            }
        }
        for id in cancel_actions {
            if let Some(operation) = self
                .transfer_active
                .iter()
                .find(|operation| operation.id == id)
            {
                operation.cancel.store(true, Ordering::Relaxed);
            }
        }
        for id in start_actions {
            self.start_queued_now(id);
        }
        for id in remove_actions {
            self.remove_queued(id);
        }

        let area_rect = area.response.rect;
        let panel_has_focus = area.response.contains_pointer()
            || ctx
                .memory(|memory| memory.focused())
                .and_then(|id| ctx.read_response(id))
                .is_some_and(|response| area_rect.contains(response.rect.center()));
        if panel_has_focus && ctx.input(|input| input.key_pressed(Key::Escape)) {
            for operation in &self.transfer_active {
                operation.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

fn transfer_frame(dark_mode: bool) -> egui::Frame {
    let fill = surface_raised(dark_mode);
    let border = border_color(dark_mode);
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(Margin::same(14))
        .shadow(egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if dark_mode { 110 } else { 42 }),
        })
}

fn operation_card(
    ui: &mut egui::Ui,
    operation: &crate::app::OperationState,
    show_title: bool,
    details: bool,
    dark_mode: bool,
    pause_toggles: &mut Vec<u64>,
    cancel_actions: &mut Vec<u64>,
) {
    if show_title {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&operation.title).size(13.0).strong());
            if operation.pause.load(Ordering::Relaxed) {
                ui.label(
                    RichText::new("Pausado")
                        .size(11.5)
                        .color(ui.visuals().hyperlink_color),
                );
            }
        });
    } else if operation.pause.load(Ordering::Relaxed) {
        ui.label(
            RichText::new("Pausado")
                .size(11.5)
                .color(ui.visuals().hyperlink_color),
        );
    }

    let current = operation
        .current_file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| operation.current_file.display().to_string());
    if current.is_empty() {
        ui.label(RichText::new("Calculando tamaños…").weak().size(12.5));
    } else {
        ui.add(egui::Label::new(RichText::new(current).size(12.5).weak()).truncate())
            .on_hover_text(operation.current_file.display().to_string());
    }

    ui.add_space(4.0);
    let fraction = if operation.bytes_total > 0 {
        operation.bytes_done as f32 / operation.bytes_total as f32
    } else if operation.total > 0 {
        operation.done as f32 / operation.total as f32
    } else {
        0.0
    }
    .clamp(0.0, 1.0);
    let percent = fraction * 100.0;
    let progress_label = if operation.bytes_total > 0 {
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
    };
    ui.add(
        egui::ProgressBar::new(fraction)
            .desired_width(ui.available_width())
            .desired_height(20.0)
            .text(RichText::new(progress_label).monospace().size(12.0)),
    );

    if details {
        ui.add_space(4.0);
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
                    .strong()
                    .size(12.0),
            );
            ui.separator();
            ui.label(
                RichText::new(format!("Tiempo restante: {}", format_eta(remaining)))
                    .weak()
                    .size(12.0),
            );
        });
        paint_speed_graph(
            ui,
            &operation.speed_samples,
            operation.bytes_per_sec,
            dark_mode,
        );
    }

    ui.add_space(4.0);
    let paused = operation.pause.load(Ordering::Relaxed);
    let cancelling = operation.cancel.load(Ordering::Relaxed);
    ui.horizontal(|ui| {
        let (icon, text, tooltip) = if paused {
            (PanelIcon::Play, "Reanudar", "Reanudar esta transferencia")
        } else {
            (PanelIcon::Pause, "Pausar", "Pausar esta transferencia")
        };
        if panel_action_button(ui, icon, text, tooltip, false, dark_mode).clicked() {
            pause_toggles.push(operation.id);
        }
        if panel_action_button(
            ui,
            PanelIcon::Close,
            "Cancelar",
            "Cancelar esta transferencia",
            true,
            dark_mode,
        )
        .clicked()
        {
            cancel_actions.push(operation.id);
        }
        if cancelling {
            ui.label(RichText::new("Cancelando…").size(12.0).weak());
        }
    });
}

fn paint_speed_graph(
    ui: &mut egui::Ui,
    samples: &std::collections::VecDeque<f32>,
    current_speed: f64,
    dark_mode: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 78.0), Sense::click());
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

    let graph = rect.shrink2(Vec2::new(8.0, 9.0));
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
            egui::FontId::proportional(10.0),
            ui.visuals().weak_text_color(),
        );
    }

    painter.text(
        graph.right_top() + Vec2::new(0.0, 1.0),
        egui::Align2::RIGHT_TOP,
        format_speed(current_speed as f32),
        egui::FontId::proportional(10.5),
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
