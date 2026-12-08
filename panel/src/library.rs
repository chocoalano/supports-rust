//! Tab "Pengetahuan": dokumen yang menjadi bahan jawaban chatbot.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, vec2};

use crate::control::Control;
use crate::knowledge::{Category, Document, Failure};
use crate::status::Status;
use crate::theme;

enum Listing {
    Unknown,
    /// Chatbot belum selesai dimuat.
    Loading(Instant),
    Failed(String),
    Ready(Vec<Document>),
}

struct Reply {
    /// Hasil unggah atau hapus: pesan berhasil atau sebab gagal.
    change: Option<Result<String, Failure>>,
    listing: Result<Vec<Document>, Failure>,
}

enum Change {
    None,
    Upload(Vec<PathBuf>, Category),
    Delete(String),
}

pub type Picker = Box<dyn Fn() -> Option<Vec<PathBuf>>>;

pub struct Library {
    listing: Listing,
    notice: Option<Result<String, String>>,
    job: Option<Receiver<Reply>>,
    deleting: Option<Document>,
    /// Tujuan berkas yang diunggah berikutnya.
    category: Category,
    status: Option<Status>,
    /// Pemilih berkas; diganti tiruan saat diuji.
    pub pick: Picker,
    pub retry_after: Duration,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            listing: Listing::Unknown,
            notice: None,
            job: None,
            deleting: None,
            category: Category::default(),
            status: None,
            pick: Box::new(|| {
                rfd::FileDialog::new()
                    .set_title("Pilih berkas basis pengetahuan")
                    .add_filter("Markdown atau teks", &["md", "txt"])
                    .pick_files()
            }),
            retry_after: Duration::from_secs(3),
        }
    }
}

fn age(seconds: u64) -> String {
    match seconds {
        0..60 => "baru saja".into(),
        60..3_600 => format!("{} mnt lalu", seconds / 60),
        3_600..86_400 => format!("{} jam lalu", seconds / 3_600),
        _ => format!("{} hari lalu", seconds / 86_400),
    }
}

impl Library {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn run(&mut self, ctx: egui::Context, control: Arc<dyn Control>, change: Change) {
        let (send, receive) = channel();
        std::thread::spawn(move || {
            let change = match change {
                Change::None => None,
                Change::Upload(files, category) => Some(
                    control
                        .upload(&files, category)
                        .map(|n| format!("{n} dokumen tersimpan.")),
                ),
                Change::Delete(id) => Some(
                    control
                        .delete_document(&id)
                        .map(|()| "Dokumen dihapus.".into()),
                ),
            };
            let listing = control.documents();
            let _ = send.send(Reply { change, listing });
            ctx.request_repaint();
        });
        self.job = Some(receive);
    }

    fn receive(&mut self) {
        let Some(reply) = self.job.as_ref().and_then(|j| j.try_recv().ok()) else {
            return;
        };
        self.job = None;
        if let Some(change) = reply.change {
            self.notice = match change {
                Ok(text) => Some(Ok(text)),
                Err(Failure::Message(text)) => Some(Err(text)),
                Err(Failure::Loading) => {
                    Some(Err("Chatbot belum selesai dimuat; coba lagi.".into()))
                }
            };
        }
        self.listing = match reply.listing {
            Ok(documents) => Listing::Ready(documents),
            Err(Failure::Loading) => Listing::Loading(Instant::now()),
            Err(Failure::Message(text)) => Listing::Failed(text),
        };
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        control: &Arc<dyn Control>,
        status: &Status,
        now: u64,
    ) {
        self.receive();
        let online = !matches!(status, Status::Stopped | Status::NotInstalled);
        // Perubahan status (misalnya baru menyala) layak dicoba lagi.
        if self.status.as_ref() != Some(status) {
            self.status = Some(status.clone());
            if !online || matches!(self.listing, Listing::Failed(_)) {
                self.listing = Listing::Unknown;
            }
        }
        let mut change = None;
        if online && !self.busy() {
            let due = match self.listing {
                Listing::Unknown => true,
                Listing::Loading(since) => since.elapsed() >= self.retry_after,
                _ => false,
            };
            if due {
                change = Some(Change::None);
            }
            let dropped: Vec<PathBuf> = ui.input(|i| {
                let files = i.raw.dropped_files.iter();
                files.map(|f| f.path().to_path_buf()).collect()
            });
            if !dropped.is_empty() {
                change = Some(Change::Upload(dropped, self.category));
            }
        }
        if matches!(self.listing, Listing::Loading(_)) {
            ui.ctx().request_repaint_after(self.retry_after);
        }

        theme::card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.toolbar(ui, online, &mut change);
            ui.horizontal(|ui| {
                ui.label("Berkas baru untuk:");
                for category in Category::ALL {
                    ui.selectable_value(&mut self.category, category, category.label());
                }
            });
            ui.label(
                RichText::new(
                    "Berkas .md atau .txt, maksimal 1 MB per berkas. Pilih banyak sekaligus \
                     atau tarik ke jendela ini. Nama berkas yang sama pada tujuan yang sama menggantikan \
                     yang lama. Chatbot pelanggan hanya membaca dokumen Chatbot CS.",
                )
                .small()
                .weak(),
            );
            let p = theme::palette(ui);
            match &self.notice {
                Some(Ok(text)) => {
                    ui.colored_label(p.good, text);
                }
                Some(Err(text)) => {
                    ui.colored_label(p.critical, text);
                }
                None => {}
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| self.table(ui, online, now));
        });

        if let Some(document) = &self.deleting {
            let mut confirmed = false;
            let mut cancelled = false;
            let window = egui::Frame::popup(&ui.ctx().global_style())
                .corner_radius(12)
                .inner_margin(20);
            let modal = egui::Modal::new(egui::Id::unique("hapus dokumen")).frame(window);
            let modal = modal.show(ui.ctx(), |ui| {
                ui.set_width(340.0);
                ui.heading("Hapus dokumen?");
                ui.label(RichText::new(&document.title).strong());
                ui.label(RichText::new(&document.source).small().weak());
                ui.label("Isinya tidak akan dipakai untuk menjawab lagi.");
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let confirm = theme::primary(ui, "Hapus dokumen");
                    confirmed = ui.add(confirm).clicked();
                    let back = egui::Button::new("Batal").min_size(vec2(84.0, 32.0));
                    cancelled = ui.add(back).clicked();
                });
            });
            if confirmed {
                change = Some(Change::Delete(document.id.clone()));
                self.deleting = None;
            } else if cancelled || modal.should_close() {
                self.deleting = None;
            }
        }

        if let Some(change) = change {
            if !matches!(change, Change::None) {
                self.notice = None;
            }
            self.run(ui.ctx().clone(), control.clone(), change);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, online: bool, change: &mut Option<Change>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Basis pengetahuan").strong());
            if let Listing::Ready(documents) = &self.listing {
                ui.label(
                    RichText::new(format!("{} dokumen", documents.len()))
                        .small()
                        .weak(),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = online && !self.busy();
                let upload = theme::primary(ui, "Unggah berkas…");
                if ui.add_enabled(ready, upload).clicked()
                    && let Some(files) = (self.pick)()
                    && !files.is_empty()
                {
                    *change = Some(Change::Upload(files, self.category));
                }
                let reload = egui::Button::new("Muat ulang").min_size(vec2(96.0, 32.0));
                if ui.add_enabled(ready, reload).clicked() {
                    self.notice = None;
                    *change = Some(Change::None);
                }
                if self.busy() {
                    ui.spinner();
                }
            });
        });
    }

    fn table(&mut self, ui: &mut egui::Ui, online: bool, now: u64) {
        let weak = |ui: &mut egui::Ui, text: &str| ui.label(RichText::new(text).weak());
        if !online {
            weak(ui, "Nyalakan layanan untuk mengelola basis pengetahuan.");
            return;
        }
        let documents = match &self.listing {
            Listing::Unknown => {
                weak(ui, "Mengambil daftar…");
                return;
            }
            Listing::Loading(_) => {
                weak(ui, "Chatbot sedang dimuat…");
                return;
            }
            Listing::Failed(text) => {
                ui.colored_label(theme::palette(ui).critical, text);
                return;
            }
            Listing::Ready(documents) if documents.is_empty() => {
                weak(
                    ui,
                    "Belum ada dokumen. Chatbot akan menjawab bahwa informasinya belum tersedia.",
                );
                return;
            }
            Listing::Ready(documents) => documents,
        };
        let busy = self.busy();
        let mut chosen = None;
        // Kolom Untuk, Kata, Diunggah, tombol, dan jarak antar kolom memakan sekitar 430.
        let names = (ui.available_width() - 430.0).max(200.0);
        egui::Grid::new("dokumen")
            .num_columns(6)
            .striped(true)
            .spacing(vec2(18.0, 8.0))
            .show(ui, |ui| {
                for heading in ["Judul", "Berkas", "Untuk", "Kata", "Diunggah", ""] {
                    ui.label(RichText::new(heading).small().weak());
                }
                ui.end_row();
                for document in documents {
                    // Judul dan nama berkas yang panjang dipotong agar tombol tetap terlihat.
                    let cut = |ui: &mut egui::Ui, text: &str, width: f32| {
                        ui.scope(|ui| {
                            ui.set_max_width(width);
                            ui.add(egui::Label::new(text).truncate());
                        });
                    };
                    cut(ui, &document.title, names * 0.58);
                    cut(ui, &document.source, names * 0.42);
                    ui.label(document.category.label());
                    ui.label(document.words.to_string());
                    ui.label(age(now.saturating_sub(document.created_at)));
                    let button = ui.add_enabled(!busy, egui::Button::new("Hapus"));
                    // Pembaca layar perlu tahu baris mana yang dihapus.
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            !busy,
                            format!("Hapus {}", document.source),
                        )
                    });
                    if button.clicked() {
                        chosen = Some(document.clone());
                    }
                    ui.end_row();
                }
            });
        if chosen.is_some() {
            self.deleting = chosen;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::age;

    #[test]
    fn ages_are_said_in_the_largest_useful_unit() {
        assert_eq!(age(5), "baru saja");
        assert_eq!(age(200), "3 mnt lalu");
        assert_eq!(age(7_300), "2 jam lalu");
        assert_eq!(age(200_000), "2 hari lalu");
    }
}
