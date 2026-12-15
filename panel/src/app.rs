//! Tampilan jendela kontrol. Pekerjaan lambat dijalankan di thread lain.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Color32, RichText, vec2};

use crate::control::Control;
use crate::dashboard;
use crate::face::{FaceSetup, Next};
use crate::library::Library;
use crate::password;
use crate::settings::Endpoint;
use crate::status::Status;
use crate::theme::{self, Palette};
use crate::usage::Sample;

/// Ukuran jendela saat dibuka.
pub const SIZE: [f32; 2] = [920.0, 680.0];

#[derive(Debug, Clone)]
pub struct Snapshot {
    status: Status,
    endpoint: Endpoint,
    log: String,
    usage: Vec<Sample>,
    now: u64,
}

impl Snapshot {
    fn take(control: &dyn Control) -> Snapshot {
        Snapshot {
            status: control.status(),
            endpoint: control.endpoint(),
            log: control.log_tail(),
            usage: control.usage(),
            now: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Start,
    Stop,
    Restart,
    /// Mencatat pernyataan lisensi model wajah, lalu memulai ulang layanan bila sedang berjalan.
    EnableFace,
}

/// Seberapa sering keadaan wajah ditanyakan ke layanan (sebuah proses terpisah, jadi tidak tiap detik).
const FACE_REFRESH: Duration = Duration::from_secs(10);

impl Action {
    fn purpose(self) -> &'static str {
        match self {
            Action::Start => "untuk menyalakan layanan",
            Action::Stop => "untuk menghentikan layanan",
            Action::Restart => "untuk menyalakan ulang layanan",
            Action::EnableFace => "untuk mengaktifkan verifikasi wajah",
        }
    }
}

enum Reply {
    Refused,
    Accepted,
    Done(Result<(), String>, Box<Snapshot>),
}

struct Prompt {
    action: Action,
    password: String,
    wrong: bool,
    focus: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Knowledge,
    Face,
    Log,
    Access,
}

pub struct Panel {
    control: Arc<dyn Control>,
    password_hash: Arc<str>,
    seen: Snapshot,
    tab: Tab,
    usage: dashboard::View,
    kb: Library,
    show_key: bool,
    error: Option<String>,
    prompt: Option<Prompt>,
    action: Option<Receiver<Reply>>,
    updates: Option<Receiver<Snapshot>>,
    /// Keadaan wajah terakhir; kosong sampai layanan menjawab (atau bila tidak bisa ditanya).
    face: Option<FaceSetup>,
    face_poll: Option<Receiver<Result<FaceSetup, String>>>,
    face_due: Instant,
    face_job: Option<Receiver<Result<(), String>>>,
    face_agreed: bool,
    face_hint_hidden: bool,
}

impl Panel {
    pub fn new(control: Arc<dyn Control>, password_hash: impl Into<String>) -> Panel {
        let seen = Snapshot::take(control.as_ref());
        Panel {
            control,
            password_hash: password_hash.into().into(),
            seen,
            tab: Tab::Overview,
            usage: dashboard::View::default(),
            kb: Library::default(),
            show_key: false,
            error: None,
            prompt: None,
            action: None,
            updates: None,
            face: None,
            face_poll: None,
            face_due: Instant::now(),
            face_job: None,
            face_agreed: false,
            face_hint_hidden: false,
        }
    }

    /// Memantau status tiap detik tanpa menahan jendela.
    pub fn watch(&mut self, ctx: egui::Context) {
        let (send, receive) = channel();
        let control = self.control.clone();
        std::thread::spawn(move || {
            while send.send(Snapshot::take(control.as_ref())).is_ok() {
                ctx.request_repaint();
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        self.updates = Some(receive);
    }

    /// Satu-satunya jalan menuju Start, Stop, dan Restart: password diperiksa dulu.
    fn run(&mut self, ctx: egui::Context, action: Action, password: String) {
        let (send, receive) = channel();
        let control = self.control.clone();
        let hash = self.password_hash.clone();
        std::thread::spawn(move || {
            if !password::verify(&password, &hash) {
                let _ = send.send(Reply::Refused);
                ctx.request_repaint();
                return;
            }
            let _ = send.send(Reply::Accepted);
            ctx.request_repaint();
            let result = match action {
                Action::Start => control.start(),
                Action::Stop => control.stop(),
                Action::Restart => control.restart(),
                Action::EnableFace => control.face_accept().and_then(|()| match control.status() {
                    Status::Starting | Status::Ready | Status::Problem(_) => control.restart(),
                    Status::Stopped | Status::NotInstalled => Ok(()),
                }),
            };
            let seen = Box::new(Snapshot::take(control.as_ref()));
            let _ = send.send(Reply::Done(result, seen));
            ctx.request_repaint();
        });
        self.error = None;
        self.action = Some(receive);
    }

    fn receive(&mut self) {
        if let Some(newest) = self.updates.as_ref().and_then(|u| u.try_iter().last()) {
            self.seen = newest;
        }
        while let Some(reply) = self.action.as_ref().and_then(|a| a.try_recv().ok()) {
            match reply {
                Reply::Refused => {
                    if let Some(prompt) = &mut self.prompt {
                        prompt.wrong = true;
                        prompt.focus = true;
                    }
                    self.action = None;
                }
                Reply::Accepted => self.prompt = None,
                Reply::Done(result, seen) => {
                    self.error = result.err();
                    self.seen = *seen;
                    self.action = None;
                    self.face_due = Instant::now();
                }
            }
        }
        if let Some(answer) = self.face_poll.as_ref().and_then(|p| p.try_recv().ok()) {
            self.face_poll = None;
            // Gagal bertanya (program layanan belum ada, misalnya) bukan alasan menampilkan galat:
            // tab dan banner wajah saja yang tidak muncul.
            self.face = answer.ok();
        }
        if let Some(result) = self.face_job.as_ref().and_then(|j| j.try_recv().ok()) {
            self.face_job = None;
            if let Err(message) = result {
                self.error = Some(message);
            }
            self.face_due = Instant::now();
        }
    }

    /// Bertanya ke layanan bila sudah waktunya, di thread lain.
    fn poll_face(&mut self, ctx: &egui::Context) {
        if self.face_poll.is_some() || Instant::now() < self.face_due {
            return;
        }
        self.face_due = Instant::now() + FACE_REFRESH;
        let (send, receive) = channel();
        let control = self.control.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send(control.face_setup());
            ctx.request_repaint();
        });
        self.face_poll = Some(receive);
    }

    /// Mengunduh model wajah; tidak meminta password karena hanya menambah berkas yang diperiksa SHA-256.
    fn download_face(&mut self, ctx: &egui::Context) {
        if self.face_job.is_some() {
            return;
        }
        let (send, receive) = channel();
        let control = self.control.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send(control.face_download());
            ctx.request_repaint();
        });
        self.error = None;
        self.face_job = Some(receive);
    }

    fn ask_password(&mut self, action: Action) {
        self.prompt = Some(Prompt {
            action,
            password: String::new(),
            wrong: false,
            focus: true,
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.receive();
        self.poll_face(ui.ctx());
        let p = theme::palette(ui);
        egui::Panel::top("kepala")
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(18, 12)),
            )
            .show(ui, |ui| self.header(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.page).inner_margin(14))
            .show(ui, |ui| {
                self.banners(ui);
                match self.tab {
                    Tab::Overview => self.usage.show(ui, &self.seen.usage, self.seen.now),
                    Tab::Knowledge => {
                        self.kb
                            .show(ui, &self.control, &self.seen.status, self.seen.now)
                    }
                    Tab::Face => self.face_tab(ui),
                    Tab::Log => self.log(ui),
                    Tab::Access => self.access(ui),
                }
            });
        self.dialog(ui.ctx().clone());
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("ESAS Supports").size(20.0).strong());
                    self.status_pill(ui);
                });
                ui.label(
                    RichText::new(format!(
                        "Transkripsi suara & chatbot lokal · versi {} · {}",
                        env!("CARGO_PKG_VERSION"),
                        self.seen.endpoint.address
                    ))
                    .small()
                    .weak(),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.controls(ui);
            });
        });
        ui.add_space(6.0);
        let face_label = match &self.face {
            // Tanda pada tab menunjukkan ada yang perlu dikerjakan di sana.
            Some(face) if face.needs_attention() => "Wajah  •",
            _ => "Wajah",
        };
        let show_face = self.face.is_some();
        ui.horizontal(|ui| {
            for (tab, label) in [
                (Tab::Overview, "Ringkasan"),
                (Tab::Knowledge, "Pengetahuan"),
                (Tab::Face, face_label),
                (Tab::Log, "Log"),
                (Tab::Access, "Akses"),
            ] {
                if tab == Tab::Face && !show_face && self.tab != Tab::Face {
                    continue;
                }
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
    }

    fn status_pill(&self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let (colour, text) = self.status(p);
        egui::Frame::new()
            .fill(colour.gamma_multiply(0.16))
            .corner_radius(11)
            .inner_margin(egui::Margin::symmetric(9, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, colour);
                    ui.label(RichText::new(text).small().strong());
                });
            });
    }

    fn status(&self, p: &Palette) -> (Color32, &'static str) {
        match &self.seen.status {
            Status::NotInstalled => (p.muted, "Belum terpasang"),
            Status::Stopped => (p.muted, "Berhenti"),
            Status::Starting => (p.warning, "Menyala…"),
            Status::Ready => (p.good, "Berjalan"),
            Status::Problem(_) => (p.critical, "Bermasalah"),
        }
    }

    /// Disusun dari kanan ke kiri.
    fn controls(&mut self, ui: &mut egui::Ui) {
        let status = &self.seen.status;
        let busy = self.action.is_some();
        let can_start = !busy && matches!(status, Status::Stopped | Status::Problem(_));
        let can_stop = !busy
            && matches!(
                status,
                Status::Starting | Status::Ready | Status::Problem(_)
            );
        let secondary = |text: &'static str| egui::Button::new(text).min_size(vec2(84.0, 32.0));

        let swagger = egui::Button::new("Buka Swagger").min_size(vec2(120.0, 32.0));
        if ui
            .add_enabled(*status == Status::Ready, swagger)
            .on_hover_text("Dokumentasi API di browser")
            .clicked()
        {
            open_page(ui.ctx(), &self.seen.endpoint.docs_url());
        }
        ui.separator();
        let mut chosen = None;
        for (enabled, action, button) in [
            (can_stop, Action::Restart, secondary("Restart")),
            (can_stop, Action::Stop, secondary("Stop")),
            (can_start, Action::Start, theme::primary(ui, "Start")),
        ] {
            let response = ui
                .add_enabled(enabled, button)
                .on_hover_text("Memerlukan password");
            if response.clicked() {
                chosen = Some(action);
            }
        }
        if busy {
            ui.spinner();
        }
        if let Some(action) = chosen {
            self.ask_password(action);
        }
    }

    fn banners(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let detail = match &self.seen.status {
            Status::NotInstalled => Some((
                p.muted,
                "Pasang ulang aplikasi untuk mendaftarkan layanan.".to_string(),
            )),
            Status::Starting => Some((p.warning, "Model sedang dimuat.".to_string())),
            Status::Problem(message) => Some((p.critical, message.clone())),
            Status::Stopped | Status::Ready => None,
        };
        if let Some((colour, text)) = detail {
            banner(ui, colour, &text, &[]);
        }
        if let Some(error) = &self.error
            && banner(ui, p.critical, error, &["Tutup"]).is_some()
        {
            self.error = None;
        }
        // Jangan biarkan pengguna menebak: bila verifikasi wajah belum bisa dipakai, katakan
        // langkah berikutnya dan antar ke tempatnya.
        if let Some(face) = &self.face
            && face.needs_attention()
            && !self.face_hint_hidden
            && self.tab != Tab::Face
        {
            let text = match face.next() {
                Some(Next::Models) => {
                    "Verifikasi wajah belum bisa dipakai: model wajah belum terpasang."
                }
                _ => {
                    "Verifikasi wajah tinggal satu langkah: pernyataan lisensi model belum dicatat."
                }
            };
            match banner(ui, p.warning, text, &["Siapkan", "Nanti"]) {
                Some(0) => self.tab = Tab::Face,
                Some(_) => self.face_hint_hidden = true,
                None => {}
            }
        }
    }

    fn dialog(&mut self, ctx: egui::Context) {
        let checking = self.action.is_some();
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        let mut submit = false;
        let mut cancel = false;
        let p = theme::palette_of(&ctx);
        let window = egui::Frame::popup(&ctx.global_style())
            .corner_radius(12)
            .inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("password")).frame(window);
        let modal = modal.show(&ctx, |ui| {
            ui.set_width(320.0);
            ui.heading("Masukkan password");
            ui.label(RichText::new(prompt.action.purpose()).weak());
            ui.add_space(6.0);
            let label = ui.label("Password");
            // Bingkai sendiri: kotak isian harus terlihat di atas dialog yang sewarna.
            let frame = egui::Frame::new()
                .fill(p.page)
                .stroke(egui::Stroke::new(1.5, p.accent))
                .corner_radius(7)
                .inner_margin(egui::Margin::symmetric(10, 7));
            let edit = egui::TextEdit::singleline(&mut prompt.password)
                .password(true)
                .frame(frame)
                .desired_width(f32::INFINITY);
            let field = ui.add_enabled(!checking, edit).labelled_by(label.id);
            if prompt.focus && !checking {
                field.request_focus();
                prompt.focus = false;
            }
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if prompt.wrong && !checking {
                ui.colored_label(theme::palette(ui).critical, "Password salah.");
            }
            ui.add_space(8.0);
            let ready = !checking && !prompt.password.is_empty();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let confirm = theme::primary(ui, "Lanjutkan");
                    submit = ui.add_enabled(ready, confirm).clicked() || (entered && ready);
                    let back = egui::Button::new("Batal").min_size(vec2(84.0, 32.0));
                    cancel = ui.add_enabled(!checking, back).clicked();
                    if checking {
                        ui.spinner();
                    }
                });
            });
        });
        if !checking && (cancel || modal.should_close()) {
            self.prompt = None;
        } else if submit {
            let action = prompt.action;
            let password = std::mem::take(&mut prompt.password);
            prompt.wrong = false;
            self.run(ctx, action, password);
        }
    }

    fn face_tab(&mut self, ui: &mut egui::Ui) {
        let p = *theme::palette(ui);
        let Some(face) = self.face.clone() else {
            ui.label(RichText::new("Keadaan verifikasi wajah belum bisa dibaca.").weak());
            return;
        };
        let busy = self.action.is_some();
        let downloading = self.face_job.is_some();
        let address = format!(
            "http://{}{}/face/verify-image",
            self.seen.endpoint.address, self.seen.endpoint.api_prefix
        );
        section(ui, "Verifikasi wajah", |ui| {
            ui.label(
                "Membandingkan 5 foto rujukan dengan satu foto tangkapan, misalnya untuk absensi. \
                 Dua langkah berikut cukup dikerjakan sekali.",
            );
            if !face.enabled {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Fitur ini dimatikan (FSA_FACE_ENABLED=false di esas.env). Hapus baris itu lalu Restart untuk memakainya.",
                    )
                    .weak(),
                );
            }
        });
        if !face.enabled {
            return;
        }
        ui.add_space(8.0);

        step(ui, &p, 1, "Model wajah", face.models_ready, |ui| {
            if face.models_ready {
                ui.label(format!("Terpasang di {}.", face.model_dir));
                return;
            }
            ui.label(format!(
                "Belum terpasang. Unduhannya sekitar {} MB dan diperiksa SHA-256-nya.",
                face.megabytes().max(1)
            ));
            ui.horizontal(|ui| {
                let button = theme::primary(ui, "Unduh model");
                if ui.add_enabled(!downloading, button).clicked() {
                    self.download_face(ui.ctx());
                }
                if downloading {
                    ui.spinner();
                    ui.label(RichText::new("Mengunduh…").weak());
                }
            });
        });

        step(
            ui,
            &p,
            2,
            "Pernyataan lisensi",
            face.license_accepted,
            |ui| {
                if face.license_accepted {
                    ui.label("Sudah dicatat di esas.env.");
                    return;
                }
                ui.label(
                "Model pengenal wajah (YuNet dan SFace) berlisensi terbuka, tetapi syarat penggunaan \
                 data yang dipakai untuk melatihnya belum terverifikasi untuk pemakaian komersial. \
                 Layanan baru mau memakainya setelah Anda menyatakan sudah menimbang risiko ini.",
            );
                ui.label(
                RichText::new(
                    "Pernyataan dicatat sebagai FSA_FACE_MODEL_LICENSE_ACK di esas.env; hapus baris itu untuk mencabutnya.",
                )
                .small()
                .weak(),
            );
                ui.add_space(4.0);
                ui.checkbox(
                    &mut self.face_agreed,
                    "Saya sudah menimbang risiko ini untuk organisasi saya dan menerimanya",
                );
                ui.horizontal(|ui| {
                    let button = theme::primary(ui, "Aktifkan verifikasi wajah");
                    let enabled = self.face_agreed && !busy;
                    if ui.add_enabled(enabled, button).clicked() {
                        self.ask_password(Action::EnableFace);
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                ui.label(
                    RichText::new(
                        "Memerlukan password. Layanan dimulai ulang bila sedang berjalan.",
                    )
                    .small()
                    .weak(),
                );
            },
        );

        step(ui, &p, 3, "Siap dipakai", face.ready, |ui| {
            if !face.ready {
                ui.label(RichText::new("Menunggu langkah di atas.").weak());
                return;
            }
            ui.label("Verifikasi wajah aktif. Aplikasi lain memanggil:");
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("POST {address}")).monospace());
                if ui.button("Salin alamat").clicked() {
                    ui.ctx().copy_text(address.clone());
                }
            });
            ui.label(
                RichText::new("Sertakan API key (tab Akses) di header X-API-Key.")
                    .small()
                    .weak(),
            );
            if self.seen.status != Status::Ready {
                ui.label(
                    RichText::new("Layanan belum berjalan: tekan Start.")
                        .small()
                        .color(p.warning),
                );
            }
        });
    }

    fn access(&mut self, ui: &mut egui::Ui) {
        let address = format!(
            "http://{}{}",
            self.seen.endpoint.address, self.seen.endpoint.api_prefix
        );
        section(ui, "Alamat API", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&address).monospace());
                if ui.button("Salin alamat").clicked() {
                    ui.ctx().copy_text(address.clone());
                }
            });
        });
        section(ui, "API key", |ui| {
            let Some(key) = &self.seen.endpoint.api_key else {
                ui.label(RichText::new("dibuat saat Start pertama").weak());
                return;
            };
            ui.horizontal(|ui| {
                let text = if self.show_key {
                    key.clone()
                } else {
                    "•".repeat(24)
                };
                ui.label(RichText::new(text).monospace());
                if ui.button("Salin").clicked() {
                    ui.ctx().copy_text(key.clone());
                }
                let toggle = if self.show_key {
                    "Sembunyikan"
                } else {
                    "Tampilkan"
                };
                if ui.button(toggle).clicked() {
                    self.show_key = !self.show_key;
                }
            });
            ui.label(
                RichText::new("Kirim sebagai header X-API-Key pada setiap permintaan.")
                    .small()
                    .weak(),
            );
        });
        section(ui, "Keamanan", |ui| {
            ui.label("Start, Stop, dan Restart memerlukan password.");
            ui.label(
                RichText::new("Menutup jendela ini tidak menghentikan layanan.")
                    .small()
                    .weak(),
            );
        });
    }

    fn log(&mut self, ui: &mut egui::Ui) {
        theme::card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Log layanan").strong());
                ui.label(RichText::new("200 baris terakhir").small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Salin log").clicked() {
                        ui.ctx().copy_text(self.seen.log.clone());
                    }
                });
            });
            ui.separator();
            egui::ScrollArea::both()
                .auto_shrink(false)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let text = if self.seen.log.is_empty() {
                        "Belum ada log."
                    } else {
                        self.seen.log.trim_end()
                    };
                    ui.add(
                        egui::Label::new(RichText::new(text).monospace())
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                });
        });
    }
}

fn section(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    theme::card(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong());
        content(ui);
    });
}

/// Satu langkah bernomor; bulatnya hijau bila sudah selesai.
fn step(
    ui: &mut egui::Ui,
    p: &Palette,
    number: u8,
    title: &str,
    done: bool,
    content: impl FnOnce(&mut egui::Ui),
) {
    theme::card(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(24.0, 24.0), egui::Sense::hover());
            let colour = if done { p.good } else { p.muted };
            ui.painter().circle_filled(rect.center(), 12.0, colour);
            if done {
                // Font bawaan tidak punya tanda centang; digambar sendiri.
                let c = rect.center();
                let points = vec![
                    c + vec2(-6.0, 0.5),
                    c + vec2(-2.0, 5.0),
                    c + vec2(6.0, -4.5),
                ];
                ui.painter().add(egui::Shape::line(
                    points,
                    egui::Stroke::new(2.2, Color32::BLACK),
                ));
            } else {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    number.to_string(),
                    egui::FontId::proportional(13.0),
                    Color32::BLACK,
                );
            }
            ui.vertical(|ui| {
                ui.label(RichText::new(title).strong());
                content(ui);
            });
        });
    });
    ui.add_space(6.0);
}

/// Nomor tombol yang ditekan pengguna, urut dari kiri.
fn banner(ui: &mut egui::Ui, colour: Color32, text: &str, buttons: &[&str]) -> Option<usize> {
    let mut pressed = None;
    egui::Frame::new()
        .fill(colour.gamma_multiply(0.12))
        .stroke(egui::Stroke::new(1.0, colour))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // Font bawaan tidak punya simbol peringatan; tandanya digambar sendiri.
                let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 8.0, colour);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "!",
                    egui::FontId::proportional(12.0),
                    Color32::BLACK,
                );
                ui.label(text);
                if !buttons.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Disusun dari kanan, jadi dibalik agar urutannya sama dengan yang dibaca.
                        for (index, label) in buttons.iter().enumerate().rev() {
                            if ui.button(*label).clicked() {
                                pressed = Some(index);
                            }
                        }
                    });
                }
            });
        });
    pressed
}

#[cfg(not(windows))]
fn open_page(ctx: &egui::Context, url: &str) {
    ctx.open_url(egui::OpenUrl::new_tab(url));
}

/// Lewat Explorer supaya browser tidak ikut berjalan sebagai administrator.
#[cfg(windows)]
fn open_page(_ctx: &egui::Context, url: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(url).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::{Category, Document, Failure};
    use crate::password::light_hash;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    const PASSWORD: &str = "sandi uji";

    #[derive(Default)]
    struct Fake {
        status: Mutex<Option<Status>>,
        called: Mutex<Vec<&'static str>>,
        fails: Option<&'static str>,
        usage: Vec<Sample>,
        documents: Mutex<Vec<Document>>,
        /// Jawaban gagal berikutnya dari basis pengetahuan.
        kb_failures: Mutex<Vec<Failure>>,
        uploaded: Mutex<Vec<PathBuf>>,
        filed: Mutex<Vec<Category>>,
        listed: Mutex<usize>,
        face: Mutex<Option<FaceSetup>>,
    }

    impl Fake {
        fn kb(&self) -> Result<(), Failure> {
            self.kb_failures.lock().unwrap().pop().map_or(Ok(()), Err)
        }
    }

    impl Control for Fake {
        fn face_setup(&self) -> Result<FaceSetup, String> {
            self.face.lock().unwrap().clone().ok_or("tidak ada".into())
        }
        fn face_download(&self) -> Result<(), String> {
            self.called.lock().unwrap().push("face_download");
            if let Some(face) = self.face.lock().unwrap().as_mut() {
                face.models_ready = true;
                face.download_bytes = 0;
                face.ready = face.license_accepted;
            }
            Ok(())
        }
        fn face_accept(&self) -> Result<(), String> {
            self.called.lock().unwrap().push("face_accept");
            if let Some(face) = self.face.lock().unwrap().as_mut() {
                face.license_accepted = true;
                face.ready = face.models_ready;
            }
            Ok(())
        }
        fn documents(&self) -> Result<Vec<Document>, Failure> {
            *self.listed.lock().unwrap() += 1;
            self.kb()?;
            Ok(self.documents.lock().unwrap().clone())
        }
        fn upload(&self, files: &[PathBuf], category: Category) -> Result<usize, Failure> {
            self.kb()?;
            self.filed.lock().unwrap().push(category);
            self.uploaded.lock().unwrap().extend_from_slice(files);
            let mut documents = self.documents.lock().unwrap();
            for file in files {
                let name = file.file_name().unwrap().to_string_lossy();
                documents.push(Document {
                    category,
                    ..document(&name, &name)
                });
            }
            Ok(files.len())
        }
        fn delete_document(&self, id: &str) -> Result<(), Failure> {
            self.kb()?;
            self.documents.lock().unwrap().retain(|d| d.id != id);
            Ok(())
        }
        fn status(&self) -> Status {
            self.status
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(Status::Stopped)
        }
        fn start(&self) -> Result<(), String> {
            self.called.lock().unwrap().push("start");
            if let Some(message) = self.fails {
                return Err(message.into());
            }
            *self.status.lock().unwrap() = Some(Status::Ready);
            Ok(())
        }
        fn stop(&self) -> Result<(), String> {
            self.called.lock().unwrap().push("stop");
            *self.status.lock().unwrap() = Some(Status::Stopped);
            Ok(())
        }
        fn endpoint(&self) -> Endpoint {
            Endpoint {
                address: "127.0.0.1:8002".into(),
                api_prefix: "/api/v1".into(),
                api_key: Some("kunci-sangat-rahasia".into()),
            }
        }
        fn log_tail(&self) -> String {
            "baris log terakhir\n".into()
        }
        fn usage(&self) -> Vec<Sample> {
            self.usage.clone()
        }
    }

    fn document(id: &str, title: &str) -> Document {
        Document {
            id: id.into(),
            title: title.into(),
            source: format!("{id}.md"),
            words: 120,
            chunks: 1,
            created_at: 0,
            category: Category::Cs,
        }
    }

    fn panel(fake: Arc<Fake>) -> Panel {
        Panel::new(fake, light_hash(PASSWORD))
    }

    fn window(fake: Arc<Fake>) -> Harness<'static, Panel> {
        Harness::builder()
            .with_size(SIZE)
            .build_ui_state(|ui, panel: &mut Panel| panel.show(ui), panel(fake))
    }

    fn with(status: Status) -> Arc<Fake> {
        let fake = Fake::default();
        *fake.status.lock().unwrap() = Some(status);
        Arc::new(fake)
    }

    /// Satu menit terakhir tenang, dan satu lonjakan setengah jam lalu.
    fn history() -> Vec<Sample> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let at = |time, service_cpu| Sample {
            time,
            service_cpu,
            service_mb: 640,
            system_cpu: 33.5,
            system_mb: 9_000,
            total_mb: 16_384,
        };
        std::iter::once(at(now - 1_800, 80.0))
            .chain((0..30).rev().map(|i| at(now - i * 2, 12.5)))
            .collect()
    }

    fn enabled(h: &Harness<'_, Panel>, label: &str) -> bool {
        !h.get_by_label(label).accesskit_node().is_disabled()
    }

    fn press(h: &mut Harness<'_, Panel>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(3);
    }

    /// Menunggu pemeriksaan password dan aksi di thread lain selesai.
    fn finish(h: &mut Harness<'_, Panel>) {
        for _ in 0..400 {
            h.step();
            if h.state().action.is_none() {
                h.run_steps(2);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("aksi tidak selesai");
    }

    fn type_password(h: &mut Harness<'_, Panel>, password: &str) {
        h.get_by_role(Role::PasswordInput).type_text(password);
        h.run_steps(2);
    }

    fn confirm(h: &mut Harness<'_, Panel>, password: &str) {
        type_password(h, password);
        h.get_by_label("Lanjutkan").click();
        finish(h);
    }

    fn asking(h: &Harness<'_, Panel>) -> bool {
        h.query_by_label("Masukkan password").is_some()
    }

    fn called(fake: &Fake) -> Vec<&'static str> {
        fake.called.lock().unwrap().clone()
    }

    #[test]
    fn the_buttons_follow_the_status() {
        let h = window(with(Status::Stopped));
        h.get_by_label("Berhenti");
        assert!(enabled(&h, "Start"));
        assert!(!enabled(&h, "Stop") && !enabled(&h, "Restart"));
        assert!(!enabled(&h, "Buka Swagger"));

        let h = window(with(Status::Ready));
        h.get_by_label("Berjalan");
        assert!(!enabled(&h, "Start"));
        assert!(enabled(&h, "Stop") && enabled(&h, "Restart") && enabled(&h, "Buka Swagger"));

        let h = window(with(Status::Problem("Port sudah dipakai".into())));
        h.get_by_label("Port sudah dipakai");
        assert!(enabled(&h, "Start") && enabled(&h, "Stop"));

        let h = window(with(Status::NotInstalled));
        assert!(!enabled(&h, "Start") && !enabled(&h, "Stop"));
    }

    #[test]
    fn start_stop_and_restart_do_nothing_until_the_password_is_given() {
        for (button, status) in [
            ("Start", Status::Stopped),
            ("Stop", Status::Ready),
            ("Restart", Status::Ready),
        ] {
            let fake = with(status);
            let mut h = window(fake.clone());
            assert!(!asking(&h));
            press(&mut h, button);
            assert!(asking(&h), "{button}");
            assert!(called(&fake).is_empty(), "{button}");
        }
    }

    #[test]
    fn the_right_password_runs_the_action_and_is_asked_every_time() {
        let fake = with(Status::Stopped);
        let mut h = window(fake.clone());
        press(&mut h, "Start");
        confirm(&mut h, PASSWORD);
        assert!(!asking(&h));
        h.get_by_label("Berjalan");
        press(&mut h, "Restart");
        confirm(&mut h, PASSWORD);
        press(&mut h, "Stop");
        confirm(&mut h, PASSWORD);
        h.get_by_label("Berhenti");
        assert_eq!(called(&fake), ["start", "stop", "start", "stop"]);
    }

    #[test]
    fn a_wrong_password_runs_nothing_and_says_so() {
        let fake = with(Status::Ready);
        let mut h = window(fake.clone());
        press(&mut h, "Stop");
        confirm(&mut h, "tebakan");
        assert!(called(&fake).is_empty());
        assert!(asking(&h));
        h.get_by_label("Password salah.");
        // Isian dikosongkan, jadi percobaan berikutnya tidak menyambung yang lama.
        confirm(&mut h, PASSWORD);
        assert_eq!(called(&fake), ["stop"]);
    }

    #[test]
    fn enter_confirms_the_password() {
        let fake = with(Status::Ready);
        let mut h = window(fake.clone());
        press(&mut h, "Stop");
        type_password(&mut h, PASSWORD);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        finish(&mut h);
        assert_eq!(called(&fake), ["stop"]);
    }

    #[test]
    fn cancelling_closes_the_dialog_and_forgets_what_was_typed() {
        let fake = with(Status::Ready);
        let mut h = window(fake.clone());
        for cancel_with_escape in [false, true] {
            press(&mut h, "Stop");
            type_password(&mut h, PASSWORD);
            if cancel_with_escape {
                h.key_press(egui::Key::Escape);
                h.run_steps(3);
            } else {
                press(&mut h, "Batal");
            }
            assert!(!asking(&h), "esc={cancel_with_escape}");
        }
        press(&mut h, "Stop");
        h.get_by_label("Lanjutkan").click();
        finish(&mut h);
        assert!(called(&fake).is_empty());
    }

    #[test]
    fn a_failed_action_says_why() {
        let fake = Arc::new(Fake {
            fails: Some("akses ditolak"),
            ..Default::default()
        });
        let mut h = window(fake);
        press(&mut h, "Start");
        confirm(&mut h, PASSWORD);
        h.get_by_label("akses ditolak");
        press(&mut h, "Tutup");
        assert!(h.query_by_label("akses ditolak").is_none());
    }

    fn commands(h: &Harness<'_, Panel>) -> String {
        format!("{:?}", h.output().platform_output.commands)
    }

    #[test]
    fn the_key_stays_hidden_until_asked_and_can_be_copied() {
        let mut h = window(with(Status::Stopped));
        press(&mut h, "Akses");
        assert!(h.query_by_label("kunci-sangat-rahasia").is_none());
        h.get_by_label("Salin").click();
        h.step();
        assert!(
            commands(&h).contains("kunci-sangat-rahasia"),
            "{}",
            commands(&h)
        );
        press(&mut h, "Tampilkan");
        h.get_by_label("kunci-sangat-rahasia");
        h.get_by_label("http://127.0.0.1:8002/api/v1");
    }

    #[cfg(not(windows))]
    #[test]
    fn swagger_opens_the_documentation_page() {
        let mut h = window(with(Status::Ready));
        h.get_by_label("Buka Swagger").click();
        h.step();
        assert!(
            commands(&h).contains("http://127.0.0.1:8002/docs/"),
            "{}",
            commands(&h)
        );
    }

    #[test]
    fn the_log_has_its_own_tab() {
        let mut h = window(with(Status::Ready));
        assert!(h.query_by_label_contains("baris log terakhir").is_none());
        press(&mut h, "Log");
        h.get_by_label_contains("baris log terakhir");
    }

    /// Menunggu permintaan basis pengetahuan di thread lain selesai.
    fn settle(h: &mut Harness<'_, Panel>) {
        for _ in 0..400 {
            h.step();
            if !h.state().kb.busy() {
                h.run_steps(2);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("permintaan tidak selesai");
    }

    fn knowledge(fake: Arc<Fake>) -> Harness<'static, Panel> {
        let mut h = window(fake);
        press(&mut h, "Pengetahuan");
        settle(&mut h);
        h
    }

    fn stocked() -> Arc<Fake> {
        let fake = with(Status::Ready);
        *fake.documents.lock().unwrap() = vec![
            document("kirim", "Pengiriman"),
            document("garansi", "Garansi"),
        ];
        fake
    }

    #[test]
    fn the_knowledge_tab_lists_documents_only_when_opened() {
        let fake = stocked();
        let mut h = window(fake.clone());
        h.run_steps(3);
        assert_eq!(*fake.listed.lock().unwrap(), 0);
        press(&mut h, "Pengetahuan");
        settle(&mut h);
        h.run_steps(5);
        h.get_by_label("Pengiriman");
        h.get_by_label("kirim.md");
        h.get_by_label("2 dokumen");
        // Daftar tidak diminta berulang-ulang: layanan membatasi jumlah permintaan.
        assert_eq!(*fake.listed.lock().unwrap(), 1);
        press(&mut h, "Muat ulang");
        settle(&mut h);
        assert_eq!(*fake.listed.lock().unwrap(), 2);
    }

    #[test]
    fn an_empty_knowledge_base_says_what_the_chatbot_will_do() {
        let h = knowledge(with(Status::Ready));
        h.get_by_label_contains("Belum ada dokumen");
    }

    #[test]
    fn several_chosen_files_are_uploaded_and_listed() {
        let fake = with(Status::Ready);
        let mut h = knowledge(fake.clone());
        h.state_mut().kb.pick = Box::new(|| Some(vec!["/d/a.md".into(), "/d/b.md".into()]));
        press(&mut h, "Unggah berkas…");
        settle(&mut h);
        assert_eq!(fake.uploaded.lock().unwrap().len(), 2);
        h.get_by_label("2 dokumen tersimpan.");
        h.get_by_label("a.md");

        h.state_mut().kb.pick = Box::new(|| None);
        press(&mut h, "Unggah berkas…");
        settle(&mut h);
        assert_eq!(fake.uploaded.lock().unwrap().len(), 2);
    }

    #[test]
    fn files_are_filed_under_the_chosen_purpose_and_the_list_shows_it() {
        let fake = with(Status::Ready);
        let mut h = knowledge(fake.clone());
        h.state_mut().kb.pick = Box::new(|| Some(vec!["/d/a.md".into()]));
        press(&mut h, "Panduan aplikasi");
        press(&mut h, "Unggah berkas…");
        settle(&mut h);
        assert_eq!(*fake.filed.lock().unwrap(), [Category::Panduan]);
        // Satu di pilihan tujuan, satu di kolom "Untuk" pada daftar.
        assert_eq!(h.query_all_by_label("Panduan aplikasi").count(), 2);
    }

    #[derive(Debug)]
    struct Dropped(PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn dropped_files_are_uploaded_on_the_knowledge_tab() {
        let fake = with(Status::Ready);
        let mut h = knowledge(fake.clone());
        h.input_mut()
            .dropped_files
            .push(std::sync::Arc::new(Dropped("/d/ditarik.md".into())));
        h.step();
        settle(&mut h);
        assert_eq!(
            *fake.uploaded.lock().unwrap(),
            [PathBuf::from("/d/ditarik.md")]
        );
    }

    #[test]
    fn deleting_asks_first() {
        let fake = stocked();
        let mut h = knowledge(fake.clone());
        press(&mut h, "Hapus kirim.md");
        h.get_by_label("Hapus dokumen?");
        assert_eq!(fake.documents.lock().unwrap().len(), 2);
        press(&mut h, "Batal");
        assert!(h.query_by_label("Hapus dokumen?").is_none());
        press(&mut h, "Hapus kirim.md");
        press(&mut h, "Hapus dokumen");
        settle(&mut h);
        assert_eq!(fake.documents.lock().unwrap().len(), 1);
        h.get_by_label("1 dokumen");
        assert!(h.query_by_label("Pengiriman").is_none());
    }

    #[test]
    fn a_failed_upload_says_why_and_keeps_the_list() {
        let fake = stocked();
        let mut h = knowledge(fake.clone());
        fake.kb_failures
            .lock()
            .unwrap()
            .push(Failure::Message("foto.png: hanya berkas .md".into()));
        h.state_mut().kb.pick = Box::new(|| Some(vec!["/d/foto.png".into()]));
        press(&mut h, "Unggah berkas…");
        settle(&mut h);
        h.get_by_label("foto.png: hanya berkas .md");
        h.get_by_label("Pengiriman");
    }

    #[test]
    fn a_chatbot_still_loading_is_asked_again_on_its_own() {
        let fake = stocked();
        fake.kb_failures.lock().unwrap().push(Failure::Loading);
        let mut h = knowledge(fake.clone());
        h.get_by_label_contains("sedang dimuat");
        h.state_mut().kb.retry_after = Duration::ZERO;
        h.step();
        settle(&mut h);
        h.get_by_label("Pengiriman");
        assert_eq!(*fake.listed.lock().unwrap(), 2);
    }

    #[test]
    fn long_names_never_push_the_delete_button_out_of_the_smallest_window() {
        let fake = with(Status::Ready);
        let long = "Syarat dan ketentuan pengembalian dana untuk pembelian ".repeat(4);
        *fake.documents.lock().unwrap() = vec![document(&"nama-berkas-".repeat(8), &long)];
        let mut h = knowledge(fake);
        h.set_size(vec2(780.0, 560.0));
        h.run_steps(4);
        let button = h.get_by_label_contains("Hapus nama-berkas").rect();
        assert!(button.max.x <= 780.0 - 14.0, "{button:?}");
    }

    #[test]
    fn a_stopped_service_has_no_knowledge_to_show() {
        let fake = with(Status::Stopped);
        let h = knowledge(fake.clone());
        h.get_by_label_contains("Nyalakan layanan");
        assert!(!enabled(&h, "Unggah berkas…"));
        assert_eq!(*fake.listed.lock().unwrap(), 0);
    }

    fn recorded() -> Arc<Fake> {
        let fake = Fake {
            usage: history(),
            ..Default::default()
        };
        *fake.status.lock().unwrap() = Some(Status::Ready);
        Arc::new(fake)
    }

    #[test]
    fn the_overview_shows_now_average_and_peak_for_the_chosen_range() {
        let mut h = window(recorded());
        h.get_by_label("12,5 %");
        h.get_by_label("640 MB");
        h.get_by_label("33,5 %");
        h.get_by_label("8,8 GB");
        h.get_by_label("dari 16,0 GB");
        h.get_by_label("rata-rata 12,5 % · puncak 12,5 %");
        press(&mut h, "1 jam");
        h.get_by_label_contains("puncak 80,0 %");
    }

    #[test]
    fn the_chart_numbers_are_also_available_as_a_table() {
        let mut h = window(recorded());
        assert!(h.query_by_label("Waktu").is_none());
        press(&mut h, "Tabel");
        h.get_by_label("Waktu");
        assert!(h.query_all_by_label("12,5 %").count() > 5);
    }

    #[test]
    fn without_any_recording_the_overview_says_how_to_get_some() {
        let h = window(with(Status::Stopped));
        h.get_by_label_contains("Belum ada data penggunaan");
    }

    /// Menggambar jendela ke PNG untuk diperiksa mata: `ESAS_SHOTS=<folder>`.
    #[test]
    #[ignore = "butuh GPU; jalankan saat memeriksa tampilan"]
    fn screenshots() {
        let folder = std::path::PathBuf::from(std::env::var("ESAS_SHOTS").unwrap());
        let shot = |name: &str, theme: egui::Theme, fake: Arc<Fake>, steps: &[&str]| {
            let mut h = Harness::builder()
                .with_size(SIZE)
                .with_pixels_per_point(2.0)
                .with_theme(theme)
                .wgpu()
                .build_ui_state(|ui, panel: &mut Panel| panel.show(ui), panel(fake));
            crate::theme::apply(&h.ctx);
            h.run_steps(4);
            for step in steps {
                press(&mut h, step);
            }
            h.render()
                .unwrap()
                .save(folder.join(format!("{name}.png")))
                .unwrap();
        };
        let busy = || Arc::new(demo(Status::Ready));
        use egui::Theme::{Dark, Light};
        shot("ringkasan-terang", Light, busy(), &[]);
        shot("ringkasan-gelap", Dark, busy(), &[]);
        shot("ringkasan-1jam", Light, busy(), &["1 jam"]);
        shot("tabel", Light, busy(), &["Tabel"]);
        shot("password", Light, busy(), &["Stop"]);
        shot("password-gelap", Dark, busy(), &["Restart"]);
        shot("akses", Light, busy(), &["Akses"]);
        let kb = || {
            let fake = demo(Status::Ready);
            *fake.documents.lock().unwrap() = vec![
                document("pengiriman", "Pengiriman dan ongkos kirim"),
                document("retur", "Pengembalian barang dan dana"),
                document("garansi", "Garansi resmi perangkat elektronik"),
            ];
            Arc::new(fake)
        };
        shot("pengetahuan", Light, kb(), &["Pengetahuan"]);
        shot("pengetahuan-gelap", Dark, kb(), &["Pengetahuan"]);
        shot(
            "pengetahuan-hapus",
            Light,
            kb(),
            &["Pengetahuan", "Hapus retur.md"],
        );
        shot(
            "pengetahuan-kosong",
            Light,
            with(Status::Ready),
            &["Pengetahuan"],
        );
        shot("kosong", Light, with(Status::Stopped), &[]);
        shot(
            "masalah-log",
            Dark,
            with(Status::Problem(
                "Port sudah dipakai program lain (kode 3)".into(),
            )),
            &["Log"],
        );
    }

    /// Riwayat bergelombang dengan satu jeda, untuk melihat bentuk grafik.
    fn demo(status: Status) -> Fake {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let usage = (0..1_800)
            .rev()
            .filter(|i| !(60..75).contains(i))
            .map(|i| {
                let busy = if (i / 40) % 3 == 0 { 38.0 } else { 3.0 };
                let wave = ((i as f32) / 5.0).sin().abs() * 6.0;
                Sample {
                    time: now - i * 2,
                    service_cpu: busy + wave,
                    service_mb: 690 + (busy * 6.0) as u32,
                    system_cpu: busy + 21.0 + wave * 2.0,
                    system_mb: 11_300 + (busy * 9.0) as u32,
                    total_mb: 16_384,
                }
            })
            .collect();
        Fake {
            status: Mutex::new(Some(status)),
            usage,
            ..Default::default()
        }
    }

    fn face_state(models: bool, license: bool) -> FaceSetup {
        FaceSetup {
            enabled: true,
            license_accepted: license,
            models_ready: models,
            ready: models && license,
            model_dir: "/p/models/face".into(),
            download_bytes: if models { 0 } else { 38_928_942 },
        }
    }

    fn with_face(status: Status, face: FaceSetup) -> Arc<Fake> {
        let fake = with(status);
        *fake.face.lock().unwrap() = Some(face);
        fake
    }

    /// Menunggu jawaban layanan tentang wajah (di thread lain).
    fn learn_face(h: &mut Harness<'_, Panel>) {
        for _ in 0..400 {
            h.step();
            if h.state().face.is_some() && h.state().face_poll.is_none() {
                h.run_steps(2);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("keadaan wajah tidak diterima");
    }

    fn settle_face_job(h: &mut Harness<'_, Panel>) {
        for _ in 0..400 {
            h.step();
            if h.state().face_job.is_none() {
                h.run_steps(2);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("unduhan tidak selesai");
    }

    #[test]
    fn a_new_install_is_told_what_to_do_next_on_every_tab() {
        let mut h = window(with_face(Status::Ready, face_state(false, false)));
        learn_face(&mut h);
        h.get_by_label("Verifikasi wajah belum bisa dipakai: model wajah belum terpasang.");
        // Tab menandai bahwa ada yang perlu dikerjakan di sana.
        h.get_by_label("Wajah  •");
        press(&mut h, "Siapkan");
        h.get_by_label("Model wajah");
        h.get_by_label("Unduh model");
        // Di tab itu sendiri pengantarnya tidak diulang.
        assert!(h.query_by_label("Siapkan").is_none());
    }

    #[test]
    fn the_hint_can_be_put_off_and_stays_off() {
        let mut h = window(with_face(Status::Ready, face_state(true, false)));
        learn_face(&mut h);
        h.get_by_label(
            "Verifikasi wajah tinggal satu langkah: pernyataan lisensi model belum dicatat.",
        );
        press(&mut h, "Nanti");
        assert!(h.query_by_label("Siapkan").is_none());
        // Tab tetap bisa dibuka kapan saja.
        press(&mut h, "Wajah  •");
        h.get_by_label("Aktifkan verifikasi wajah");
    }

    #[test]
    fn downloading_the_models_needs_no_password_and_moves_to_the_next_step() {
        let fake = with_face(Status::Ready, face_state(false, false));
        let mut h = window(fake.clone());
        learn_face(&mut h);
        press(&mut h, "Wajah  •");
        h.get_by_label("Belum terpasang. Unduhannya sekitar 39 MB dan diperiksa SHA-256-nya.");
        press(&mut h, "Unduh model");
        assert!(!asking(&h));
        settle_face_job(&mut h);
        assert_eq!(called(&fake), ["face_download"]);
        // Sesudah unduhan, keadaan ditanyakan lagi tanpa menunggu sepuluh detik.
        learn_face(&mut h);
        for _ in 0..400 {
            if h.state().face.as_ref().is_some_and(|f| f.models_ready) {
                break;
            }
            h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        h.run_steps(2);
        h.get_by_label_contains("Terpasang di /p/models/face");
    }

    #[test]
    fn the_statement_needs_the_tick_then_the_password_and_then_restarts_a_running_service() {
        let fake = with_face(Status::Ready, face_state(true, false));
        let mut h = window(fake.clone());
        learn_face(&mut h);
        press(&mut h, "Wajah  •");
        h.get_by_label_contains("belum terverifikasi untuk pemakaian komersial");
        // Tanpa centang tidak bisa; dengan centang pun belum ada yang dicatat sebelum password.
        assert!(!enabled(&h, "Aktifkan verifikasi wajah"));
        press(
            &mut h,
            "Saya sudah menimbang risiko ini untuk organisasi saya dan menerimanya",
        );
        assert!(enabled(&h, "Aktifkan verifikasi wajah"));
        press(&mut h, "Aktifkan verifikasi wajah");
        assert!(asking(&h));
        h.get_by_label("untuk mengaktifkan verifikasi wajah");
        confirm(&mut h, "tebakan");
        assert!(
            called(&fake).is_empty(),
            "password salah tidak mencatat apa pun"
        );
        confirm(&mut h, PASSWORD);
        // Dicatat dulu, lalu layanan yang sedang berjalan dimulai ulang agar membacanya.
        assert_eq!(called(&fake), ["face_accept", "stop", "start"]);
        for _ in 0..400 {
            h.step();
            if h.state().face.as_ref().is_some_and(|f| f.ready) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        h.run_steps(2);
        h.get_by_label("Verifikasi wajah aktif. Aplikasi lain memanggil:");
        h.get_by_label_contains("/api/v1/face/verify-image");
        assert!(
            h.query_by_label("Wajah  •").is_none(),
            "tanda hilang bila sudah siap"
        );
    }

    #[test]
    fn a_stopped_service_is_not_started_just_because_the_statement_was_recorded() {
        let fake = with_face(Status::Stopped, face_state(true, false));
        let mut h = window(fake.clone());
        learn_face(&mut h);
        press(&mut h, "Wajah  •");
        press(
            &mut h,
            "Saya sudah menimbang risiko ini untuk organisasi saya dan menerimanya",
        );
        press(&mut h, "Aktifkan verifikasi wajah");
        confirm(&mut h, PASSWORD);
        assert_eq!(called(&fake), ["face_accept"]);
    }

    #[test]
    fn a_switched_off_feature_and_an_unreachable_service_stay_quiet() {
        let mut off = face_state(false, false);
        off.enabled = false;
        let mut h = window(with_face(Status::Ready, off));
        learn_face(&mut h);
        assert!(h.query_by_label("Siapkan").is_none());
        assert!(h.query_by_label("Wajah  •").is_none());
        press(&mut h, "Wajah");
        h.get_by_label_contains("FSA_FACE_ENABLED=false");
        assert!(h.query_by_label("Unduh model").is_none());

        // Layanan tidak bisa ditanya: tidak ada tab, banner, maupun galat yang membingungkan.
        let h = window(with(Status::Ready));
        assert!(h.query_by_label("Wajah").is_none() && h.query_by_label("Siapkan").is_none());
    }
}
