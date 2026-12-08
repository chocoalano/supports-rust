//! Tab Ringkasan: angka pemakaian CPU/RAM, grafiknya, dan tabelnya.

use eframe::egui::{self, Color32, RichText, vec2};
use egui_plot::{GridInput, GridMark, Line, Plot, PlotPoints, Points, VLine};

use crate::chart::{self, Point, Range, Summary};
use crate::theme;
use crate::usage::Sample;

type Segments = [Vec<Point>];

const TILE_HEIGHT: f32 = 78.0;
/// Bagian tiap kartu grafik di luar bidang gambarnya: tepi, judul, dan jarak.
const CHART_CHROME: f32 = 62.0;

struct Series {
    name: &'static str,
    colour: Color32,
    value: fn(&Point) -> f32,
}

pub struct View {
    range: Range,
    table: bool,
}

impl Default for View {
    fn default() -> View {
        View {
            range: Range::FiveMinutes,
            table: false,
        }
    }
}

impl View {
    pub fn show(&mut self, ui: &mut egui::Ui, samples: &[Sample], now: u64) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Rentang").weak());
            for range in Range::ALL {
                ui.selectable_value(&mut self.range, range, range.label());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let table = egui::Button::new("Tabel").selected(self.table);
                if ui
                    .add(table)
                    .on_hover_text("Angka grafik dalam bentuk tabel")
                    .clicked()
                {
                    self.table = !self.table;
                }
            });
        });
        ui.add_space(4.0);
        tiles(ui, samples, now, self.range);
        ui.add_space(4.0);

        let segments = chart::segments(samples, now, self.range);
        if segments.is_empty() {
            empty(ui);
        } else if self.table {
            table(ui, &segments);
        } else {
            charts(ui, &segments, self.range);
        }
    }
}

fn tile(ui: &mut egui::Ui, title: &str, value: Option<String>, below: impl FnOnce(&mut egui::Ui)) {
    theme::card(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(TILE_HEIGHT);
        ui.spacing_mut().interact_size.y = 0.0;
        ui.label(RichText::new(title).small().weak());
        let number = match value {
            Some(value) => RichText::new(value).strong(),
            None => RichText::new("–").weak(),
        };
        ui.label(number.size(26.0));
        below(ui);
    });
}

fn tiles(ui: &mut egui::Ui, samples: &[Sample], now: u64, range: Range) {
    let of = |value: fn(&Sample) -> f32| chart::summary(samples, now, range, value);
    let current = |summary: Option<Summary>, format: fn(f32) -> String| {
        summary.and_then(|s| s.current).map(format)
    };
    let history = |summary: Option<Summary>, format: fn(f32) -> String| {
        move |ui: &mut egui::Ui| {
            let text = summary.map_or("belum ada data".into(), |s| {
                format!(
                    "rata-rata {} · puncak {}",
                    format(s.average),
                    format(s.peak)
                )
            });
            ui.add(egui::Label::new(RichText::new(text).small().weak()).truncate());
        }
    };
    let service_cpu = of(|s| s.service_cpu);
    let service_ram = of(|s| s.service_mb as f32);
    let system_cpu = of(|s| s.system_cpu);
    let system_ram = of(|s| s.system_mb as f32);
    let total = samples.last().map_or(0.0, |s| s.total_mb as f32);

    ui.columns(4, |columns| {
        tile(
            &mut columns[0],
            "CPU layanan",
            current(service_cpu, chart::percent),
            history(service_cpu, chart::percent),
        );
        tile(
            &mut columns[1],
            "RAM layanan",
            current(service_ram, chart::memory),
            history(service_ram, chart::memory),
        );
        tile(
            &mut columns[2],
            "CPU komputer",
            current(system_cpu, chart::percent),
            history(system_cpu, chart::percent),
        );
        let used = system_ram.and_then(|s| s.current);
        tile(
            &mut columns[3],
            "RAM komputer",
            used.map(chart::memory),
            |ui| {
                ui.horizontal(|ui| {
                    let capacity = if total > 0.0 {
                        format!("dari {}", chart::memory(total))
                    } else {
                        "belum ada data".into()
                    };
                    ui.label(RichText::new(capacity).small().weak());
                    if let Some(used) = used.filter(|_| total > 0.0) {
                        let size = vec2(ui.available_width(), 6.0);
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        let p = theme::palette(ui);
                        ui.painter().rect_filled(rect, 3.0, p.hairline);
                        let mut filled = rect;
                        filled.set_width(rect.width() * (used / total).clamp(0.0, 1.0));
                        ui.painter().rect_filled(filled, 3.0, p.system);
                    }
                });
            },
        );
    });
}

fn empty(ui: &mut egui::Ui) {
    theme::card(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(ui.available_height().min(220.0));
        ui.vertical_centered(|ui| {
            ui.add_space(70.0);
            ui.label(RichText::new("Belum ada data penggunaan pada rentang ini.").strong());
            ui.label(
                RichText::new("CPU dan RAM direkam tiap 2 detik selama layanan berjalan.").weak(),
            );
        });
    });
}

fn legend(ui: &mut egui::Ui, series: &[Series]) {
    for s in series.iter().rev() {
        ui.label(RichText::new(s.name).small());
        let (rect, _) = ui.allocate_exact_size(vec2(14.0, 12.0), egui::Sense::hover());
        ui.painter().rect_filled(
            egui::Rect::from_center_size(rect.center(), vec2(14.0, 3.0)),
            1.5,
            s.colour,
        );
    }
}

/// Jarak garis bantu waktu.
fn time_step(range: Range) -> f64 {
    match range {
        Range::FiveMinutes => 60.0,
        Range::Hour => 600.0,
        Range::Day => 14_400.0,
    }
}

fn time_label(seconds: f64) -> String {
    let age = seconds.abs().round() as u64;
    match age {
        0 => "kini".into(),
        a if a % 3_600 == 0 => format!("-{} j", a / 3_600),
        a => format!("-{} mnt", a / 60),
    }
}

/// Titik terdekat dengan penunjuk; tidak ada bila penunjuk berada di jeda.
fn nearest(segments: &Segments, at: f64, tolerance: f64) -> Option<Point> {
    segments
        .iter()
        .flatten()
        .min_by(|a, b| (a.at - at).abs().total_cmp(&(b.at - at).abs()))
        .filter(|p| (p.at - at).abs() <= tolerance)
        .copied()
}

#[allow(clippy::too_many_arguments)]
fn plot(
    ui: &mut egui::Ui,
    title: &str,
    height: f32,
    top: f64,
    format: fn(f32) -> String,
    series: &[Series],
    segments: &Segments,
    range: Range,
) {
    let p = theme::palette(ui);
    let seconds = range.seconds() as f64;
    theme::card(ui).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong());
            // Satu garis tidak perlu legenda: judulnya sudah menyebutnya.
            if series.len() > 1 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    legend(ui, series);
                });
            }
        });
        let step = time_step(range);
        let response = Plot::new(title)
            .height(height)
            .allow_zoom(false)
            .allow_drag(false)
            .allow_scroll(false)
            .allow_boxed_zoom(false)
            .allow_double_click_reset(false)
            .allow_axis_zoom_drag(false)
            .show_x(false)
            .show_y(false)
            .show_crosshair(false)
            .show_background(false)
            .set_margin_fraction(vec2(0.0, 0.0))
            .y_axis_min_width(52.0)
            .grid_color(p.hairline)
            // Empat bagian: cukup untuk membaca nilai tanpa ramai.
            .y_grid_spacer(move |_: GridInput| {
                (0..=4)
                    .map(|i| GridMark {
                        value: top / 4.0 * f64::from(i),
                        step_size: top / 4.0,
                    })
                    .collect()
            })
            .y_axis_formatter(move |mark, _| format(mark.value as f32).replace(",0 ", " "))
            // Label paling kiri dilewati: bertabrakan dengan label sumbu tegak.
            .x_axis_formatter(move |mark, _| {
                if mark.value <= -seconds {
                    String::new()
                } else {
                    time_label(mark.value)
                }
            })
            .x_grid_spacer(move |_: GridInput| {
                (0..=(seconds / step) as u32)
                    .map(|i| GridMark {
                        value: -f64::from(i) * step,
                        step_size: step,
                    })
                    .collect()
            })
            .show(ui, |plot_ui| {
                plot_ui.set_plot_bounds_x(-seconds..=0.0);
                plot_ui.set_plot_bounds_y(0.0..=top);
                for s in series {
                    for segment in segments {
                        let points: Vec<[f64; 2]> = segment
                            .iter()
                            .map(|point| [point.at, f64::from((s.value)(point))])
                            .collect();
                        if points.len() == 1 {
                            plot_ui.points(
                                Points::new(s.name, PlotPoints::from(points))
                                    .color(s.colour)
                                    .radius(2.0),
                            );
                        } else {
                            plot_ui.line(
                                Line::new(s.name, PlotPoints::from(points))
                                    .color(s.colour)
                                    .width(2.0),
                            );
                        }
                    }
                }
                let hovered = plot_ui
                    .pointer_coordinate()
                    .and_then(|at| nearest(segments, at.x, seconds / 40.0));
                if let Some(point) = hovered {
                    plot_ui.vline(VLine::new("", point.at).color(p.muted).width(1.0));
                }
                hovered
            });
        if let Some(point) = response.inner {
            response.response.on_hover_ui_at_pointer(|ui| {
                ui.label(RichText::new(chart::ago(point.at)).weak());
                for s in series.iter().rev() {
                    ui.label(format!("{}: {}", s.name, format((s.value)(&point))));
                }
            });
        }
    });
}

/// Batas atas sumbu RAM: empat langkah bulat yang memuat puncaknya dengan sedikit ruang.
fn memory_top(segments: &Segments) -> f64 {
    let peak = segments
        .iter()
        .flatten()
        .fold(0.0, |top: f32, p| top.max(p.service_mb));
    let needed = f64::from(peak) * 1.15 / 4.0;
    let step = [
        25.0, 50.0, 100.0, 150.0, 200.0, 300.0, 400.0, 500.0, 750.0, 1_024.0, 1_536.0, 2_048.0,
    ]
    .into_iter()
    .find(|step| *step >= needed)
    .unwrap_or_else(|| (needed / 1_024.0).ceil() * 1_024.0);
    step * 4.0
}

fn charts(ui: &mut egui::Ui, segments: &Segments, range: Range) {
    let p = theme::palette(ui);
    // Dua grafik membagi sisa tinggi; di jendela pendek bisa digulir.
    let free = ui.available_height() - ui.spacing().item_spacing.y;
    let height = (free / 2.0 - CHART_CHROME).max(100.0);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            plot(
                ui,
                "CPU",
                height,
                100.0,
                chart::percent,
                // Yang terakhir digambar paling atas.
                &[
                    Series {
                        name: "Komputer",
                        colour: p.system,
                        value: |point| point.system_cpu,
                    },
                    Series {
                        name: "Layanan",
                        colour: p.service,
                        value: |point| point.service_cpu,
                    },
                ],
                segments,
                range,
            );
            plot(
                ui,
                "RAM layanan",
                height,
                memory_top(segments),
                chart::memory,
                &[Series {
                    name: "Layanan",
                    colour: p.service,
                    value: |point| point.service_mb,
                }],
                segments,
                range,
            );
        });
}

fn table(ui: &mut egui::Ui, segments: &Segments) {
    theme::card(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let width = (ui.available_width() - 4.0 * 24.0) / 5.0;
                egui::Grid::new("tabel-penggunaan")
                    .striped(true)
                    .min_col_width(width)
                    .spacing(vec2(24.0, 6.0))
                    .show(ui, |ui| {
                        for title in [
                            "Waktu",
                            "CPU layanan",
                            "CPU komputer",
                            "RAM layanan",
                            "RAM komputer",
                        ] {
                            ui.label(RichText::new(title).small().strong());
                        }
                        ui.end_row();
                        for point in segments.iter().flatten().rev() {
                            ui.label(chart::ago(point.at));
                            ui.label(chart::percent(point.service_cpu));
                            ui.label(chart::percent(point.system_cpu));
                            ui.label(chart::memory(point.service_mb));
                            ui.label(chart::memory(point.system_mb));
                            ui.end_row();
                        }
                    });
            });
    });
}
