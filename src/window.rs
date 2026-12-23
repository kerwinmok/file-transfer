use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ComboBox, Context, FontData, FontDefinitions,
    FontFamily, Frame, Image, Label, Layout, Modal, Panel, ProgressBar, RichText, ScrollArea,
    TextureHandle, TextureOptions, Ui, UserAttentionType, ViewportBuilder, ViewportCommand, vec2,
};

use crate::app::App;
use crate::gallery::Gallery;
use crate::network::{self, Address};
use crate::phone::Phone;
use crate::qr;
use crate::security;
use crate::settings::Settings;
use crate::storage::Store;
use crate::transfers::{Status, Transfer};
use crate::tunnel::{State, Tunnel};

const REFRESH_ADDRESSES: Duration = Duration::from_secs(3);
const QR_SIZE: f32 = 264.0;
const ROW_HEIGHT: f32 = 58.0;

/// Everything the window needs once files can be received.
pub struct Started {
    pub app: Arc<App>,
    pub port: u16,
    pub tunnel: Tunnel,
    pub settings: Settings,
    /// Something that went wrong but didn't stop the app.
    pub notice: Option<String>,
}

pub fn cannot_use(folder: &Path, error: &io::Error) -> String {
    format!("{} can't be used: {error}", folder.display())
}

/// Opens the window and returns once it's closed.
pub fn run(started: Result<Started, String>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([940.0, 680.0])
            .with_min_inner_size([760.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native(
        "File Transfer",
        options,
        Box::new(|cc| {
            load_fonts(&cc.egui_ctx);
            cc.egui_ctx.all_styles_mut(|style| {
                style.spacing.item_spacing = vec2(8.0, 8.0);
                style.spacing.button_padding = vec2(12.0, 6.0);
            });
            Ok(match started {
                Ok(started) => Box::new(Window::new(started, &cc.egui_ctx)),
                Err(problem) => Box::new(Problem(problem)),
            })
        }),
    )
}

/// Uses the system font, with others behind it for names in other scripts.
fn load_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let family = fonts.families.entry(FontFamily::Proportional).or_default();
    let mut position = 0;
    for file in [
        "segoeui.ttf",
        "msyh.ttc",
        "malgun.ttf",
        "YuGothM.ttc",
        "Nirmala.ttc",
    ] {
        if let Ok(data) = fs::read(format!("C:\\Windows\\Fonts\\{file}")) {
            fonts
                .font_data
                .insert(file.into(), Arc::new(FontData::from_owned(data)));
            family.insert(position, file.into());
            position += 1;
        }
    }
    ctx.set_fonts(fonts);
}

/// Shown instead of the app when it couldn't start.
struct Problem(String);

impl eframe::App for Problem {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        CentralPanel::default().show(ui, |ui| {
            ui.heading("File Transfer couldn't start");
            ui.label(&self.0);
        });
    }
}

/// How files get here.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Wifi,
    Cable,
}

struct Window {
    way: Way,
    phone: Phone,
    gallery: Gallery,
    app: Arc<App>,
    port: u16,
    tunnel: Tunnel,
    addresses: Vec<Address>,
    checked_addresses: Instant,
    /// The address picked by hand, if any.
    picked: Option<Address>,
    /// The drawn code and the link it's for.
    code: Option<(String, TextureHandle)>,
    confirm_close: bool,
    /// How many files were waiting last time, to notice new ones.
    waiting: usize,
    settings: Settings,
    notice: Option<String>,
    /// Gets the answer from the folder dialog while it's open.
    picking: Option<Receiver<Option<PathBuf>>>,
}

impl Window {
    fn new(started: Started, ctx: &Context) -> Self {
        let ctx = ctx.clone();
        let phone = Phone::start(started.app.clone(), move || ctx.request_repaint());
        Self {
            way: Way::Wifi,
            gallery: Gallery::new(phone.clone()),
            phone,
            app: started.app,
            port: started.port,
            tunnel: started.tunnel,
            addresses: network::local_addresses(),
            checked_addresses: Instant::now(),
            picked: None,
            code: None,
            confirm_close: false,
            waiting: 0,
            settings: started.settings,
            notice: started.notice,
            picking: None,
        }
    }

    /// Keeps up with switching networks while the app is open.
    fn refresh_addresses(&mut self) {
        if self.checked_addresses.elapsed() > REFRESH_ADDRESSES {
            self.addresses = network::local_addresses();
            self.checked_addresses = Instant::now();
        }
    }

    fn address(&self) -> Option<Address> {
        self.picked
            .iter()
            .find(|picked| self.addresses.contains(picked))
            .or(self.addresses.first())
            .cloned()
    }

    fn code(&mut self, ctx: &Context, link: &str) -> TextureHandle {
        if let Some((drawn, texture)) = &self.code
            && drawn == link
        {
            return texture.clone();
        }
        let texture = ctx.load_texture("code", qr::render(link), TextureOptions::NEAREST);
        self.code = Some((link.into(), texture.clone()));
        texture
    }

    fn connect_panel(&mut self, ui: &mut Ui) {
        ui.heading("Scan with your phone");
        let tunnel = self.tunnel.state();
        match &tunnel {
            State::On(link) => {
                self.code_card(ui, link);
                self.connection_status(
                    ui,
                    "Works from any network. Only the first phone to scan this code can use it.",
                );
                self.copy_button(ui, link);
            }
            State::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Getting a temporary link from Cloudflare…");
                });
            }
            _ => self.local_connection(ui),
        }

        ui.separator();
        let mut on = matches!(tunnel, State::On(_) | State::Starting);
        if ui.checkbox(&mut on, "Send from anywhere").changed() {
            if on {
                self.tunnel.start();
            } else {
                self.tunnel.stop();
            }
        }
        match tunnel {
            State::Off => {
                ui.label("Lets a phone on another network send files here, through Cloudflare.");
            }
            State::Starting | State::On(_) => {
                ui.label("Turns off after 10 minutes without uploads, or when you close the app.");
            }
            State::Stopped(reason) => {
                ui.label(reason);
            }
            State::NotInstalled => {
                ui.label("This needs Cloudflare's free cloudflared program.");
                if ui.button("Install it").clicked() {
                    self.notice = install_cloudflared().err().map(|e| {
                        format!("The installer didn't start: {e}. You can get cloudflared from cloudflare.com.")
                    });
                }
            }
        }
    }

    fn local_connection(&mut self, ui: &mut Ui) {
        let Some(address) = self.address() else {
            ui.label("This PC isn't connected to a network. Connect it to your router and the code will show up here.");
            return;
        };
        let link = format!("http://{}:{}/#k={}", address.ip, self.port, self.app.key);
        self.code_card(ui, &link);
        self.connection_status(ui, "Your phone needs to be on the same network as this PC.");
        ui.horizontal(|ui| {
            if self.addresses.len() > 1 {
                ComboBox::from_id_salt("address")
                    .width(190.0)
                    .truncate()
                    .selected_text(describe(&address))
                    .show_ui(ui, |ui| {
                        for option in &self.addresses {
                            let chosen = *option == address;
                            if ui.selectable_label(chosen, describe(option)).clicked() {
                                self.picked = Some(option.clone());
                            }
                        }
                    })
                    .response
                    .on_hover_text("Try another one if your phone can't open the page");
            }
            self.copy_button(ui, &link);
        });
    }

    fn code_card(&mut self, ui: &mut Ui, link: &str) {
        let texture = self.code(ui.ctx(), link);
        // whole pixels per module keep every square the same size
        let modules = texture.resolution()[0] as f32;
        let scale = ui.pixels_per_point();
        let side = (QR_SIZE * scale / modules).round() * modules / scale;
        Frame::new()
            .fill(Color32::WHITE)
            .corner_radius(10)
            .inner_margin(4)
            .show(ui, |ui| {
                ui.add(
                    Image::new(&texture)
                        .fit_to_exact_size(vec2(side, side))
                        .alt_text("QR code with the upload link"),
                );
            });
    }

    fn connection_status(&self, ui: &mut Ui, otherwise: &str) {
        if self.app.transfers.phone_connected() {
            ui.label(RichText::new("Phone connected").color(good(ui)).strong());
        } else {
            ui.label(otherwise);
        }
    }

    fn copy_button(&self, ui: &mut Ui, link: &str) {
        if ui.button("Copy link").clicked() {
            ui.ctx().copy_text(link.into());
        }
    }

    /// Opens the folder dialog on its own thread so files keep arriving and
    /// the window keeps drawing behind it.
    fn pick_folder(&mut self, ctx: &Context, frame: &eframe::Frame) {
        let dialog = rfd::FileDialog::new()
            .set_title("Save files in")
            .set_directory(self.app.store().folder())
            .set_parent(frame);
        let (answer, picking) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = answer.send(dialog.pick_folder());
            ctx.request_repaint();
        });
        self.picking = Some(picking);
    }

    fn check_picked_folder(&mut self) {
        let Some(picking) = &self.picking else { return };
        match picking.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Some(folder)) => self.change_folder(folder),
            Ok(None) | Err(TryRecvError::Disconnected) => {}
        }
        self.picking = None;
    }

    fn change_folder(&mut self, folder: PathBuf) {
        let old = self.app.store();
        if folder == old.folder() {
            return;
        }
        let store = match Store::open(folder.clone()) {
            Ok(store) => store,
            Err(e) => {
                self.notice = Some(cannot_use(&folder, &e));
                return;
            }
        };
        self.app.set_store(store);
        self.notice = self
            .settings
            .change_folder(folder, &old)
            .err()
            .map(|e| format!("This folder will be forgotten when the app closes: {e}"));
    }

    fn open_folder_button(&self, ui: &mut Ui) {
        if ui.button("Open folder").clicked() {
            // explorer opens on its own, there's nothing to wait for
            let _ = Command::new("explorer")
                .arg(self.app.store().folder())
                .spawn();
        }
    }

    /// Where files are saved and a button to change it, from the right.
    fn save_folder(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let button = Button::new("Change folder");
        if ui.add_enabled(self.picking.is_none(), button).clicked() {
            self.pick_folder(ui.ctx(), frame);
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let folder = self.app.store().folder().display().to_string();
            ui.add(Label::new(format!("Saving to {folder}")).truncate());
        });
    }

    fn show_notice(&self, ui: &mut Ui) {
        if let Some(notice) = &self.notice {
            ui.colored_label(ui.visuals().error_fg_color, notice);
        }
    }

    /// Photos on a phone that's plugged in.
    fn cable_page(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let margin = Frame::central_panel(ui.style()).inner_margin(12);
        Panel::bottom("save").frame(margin).show(ui, |ui| {
            self.gallery.save_bar(ui, &self.app);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.open_folder_button(ui);
                    self.save_folder(ui, frame);
                });
            });
            self.show_notice(ui);
        });
        CentralPanel::default()
            .frame(margin)
            .show(ui, |ui| self.gallery.show(ui));
    }

    fn files_panel(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        // files waiting for an answer come first, then the newest
        let all = self.app.transfers.all();
        let (mut transfers, others): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|t| t.status() == Status::Waiting);
        let waiting = transfers.len();
        transfers.extend(others.into_iter().rev());
        ui.horizontal(|ui| {
            ui.heading("Files");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.open_folder_button(ui);
                let any_finished = transfers.iter().any(|t| !t.status().is_open());
                if ui
                    .add_enabled(any_finished, Button::new("Clear finished"))
                    .clicked()
                {
                    self.app.transfers.clear_finished();
                }
            });
        });
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.save_folder(ui, frame);
            });
        });
        self.show_notice(ui);
        ui.separator();
        if transfers.is_empty() {
            ui.label("Files you send from your phone show up here.");
            return;
        }
        if waiting > 0 {
            self.approval_bar(ui, &transfers[..waiting]);
        }
        ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            ROW_HEIGHT,
            transfers.len(),
            |ui, visible| {
                for transfer in transfers.iter().skip(visible.start).take(visible.len()) {
                    let size = vec2(ui.available_width(), ROW_HEIGHT);
                    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                        ui.set_min_size(size);
                        file_row(ui, &self.app, transfer);
                    });
                }
            },
        );
    }

    /// Answers for every waiting file at once. Programs need their own answer.
    fn approval_bar(&self, ui: &mut Ui, waiting: &[Arc<Transfer>]) {
        let (programs, files): (Vec<_>, Vec<_>) = waiting
            .iter()
            .partition(|t| security::is_program(&t.offer.name));
        let count = match waiting.len() {
            1 => "1 file is waiting for your OK".to_string(),
            n => format!("{n} files are waiting for your OK"),
        };
        ui.label(RichText::new(count).strong());
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!files.is_empty(), |ui| {
                if ui.button("Accept all").clicked() {
                    files.iter().for_each(|t| self.app.accept(t));
                }
                let always = ui.button("Always accept from this phone").on_hover_text(
                    "Until you close the app. You'll still be asked about programs.",
                );
                if always.clicked() {
                    for transfer in &files {
                        self.app.trust(&transfer.offer.device);
                        self.app.accept(transfer);
                    }
                }
            });
            if ui.button("Decline all").clicked() {
                waiting.iter().for_each(|t| self.app.decline(t));
            }
        });
        if !programs.is_empty() {
            ui.label("Programs aren't included in Accept all. Answer those one by one.");
        }
        ui.separator();
    }

    /// Asks before closing would cut off a transfer.
    fn handle_closing(&mut self, ctx: &Context) {
        let closing = ctx.input(|input| input.viewport().close_requested());
        if closing && !self.confirm_close && self.app.is_busy() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm_close = true;
        }
        if !self.confirm_close {
            return;
        }
        let modal = Modal::new(egui::Id::unique("close")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading("Files are still arriving");
            ui.label("If you close now, choose the same file next time. Over wifi it picks up where it stopped.");
            ui.horizontal(|ui| {
                let keep = ui.button("Keep receiving").clicked();
                if ui.button("Close anyway").clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                keep
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.confirm_close = false;
        }
    }
}

impl eframe::App for Window {
    /// Flashes the taskbar when new files need an answer, even while minimized.
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let transfers = self.app.transfers.all();
        let waiting = transfers
            .iter()
            .filter(|t| t.status() == Status::Waiting)
            .count();
        if waiting > self.waiting && !ctx.input(|input| input.focused) {
            let attention = UserAttentionType::Informational;
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(attention));
        }
        self.waiting = waiting;
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.refresh_addresses();
        self.check_picked_folder();
        self.gallery.update(&ctx);
        Panel::top("way").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.way, Way::Wifi, "Over wifi");
                ui.selectable_value(&mut self.way, Way::Cable, "With a cable");
                let waiting = self.waiting;
                if self.way == Way::Cable && waiting > 0 {
                    let text = format!("{waiting} waiting for your OK over wifi");
                    ui.label(RichText::new(text).color(ui.visuals().warn_fg_color));
                }
            });
        });
        self.phone.set_active(self.way == Way::Cable);
        match self.way {
            Way::Cable => self.cable_page(ui, frame),
            Way::Wifi => {
                let margin = Frame::central_panel(ui.style()).inner_margin(20);
                Panel::left("connect")
                    .exact_size(QR_SIZE + 48.0)
                    .resizable(false)
                    .frame(margin)
                    .show(ui, |ui| self.connect_panel(ui));
                CentralPanel::default()
                    .frame(margin)
                    .show(ui, |ui| self.files_panel(ui, frame));
            }
        }
        self.handle_closing(&ctx);

        let moving = self.app.is_busy();
        ctx.request_repaint_after(Duration::from_millis(if moving { 100 } else { 500 }));
    }
}

/// Opens the installer in its own window, so its terms and questions are
/// answered by whoever is at the pc.
fn install_cloudflared() -> io::Result<()> {
    Command::new("cmd")
        .args(["/c", "start", "Install cloudflared", "winget", "install"])
        .args(["--id", "Cloudflare.cloudflared", "--exact"])
        .spawn()
        .map(|_| ())
}

fn describe(address: &Address) -> String {
    format!("{} ({})", address.ip, address.name)
}

fn file_row(ui: &mut Ui, app: &App, transfer: &Arc<Transfer>) {
    let (received, size) = (transfer.received(), transfer.offer.size);
    let (name, status) = (&transfer.offer.name, transfer.status());
    // the saved name can differ from the original when it was already taken
    let saved_as = match &status {
        Status::Done(path) => path.file_name().map(|name| name.to_string_lossy()),
        _ => None,
    };
    let saved_as = saved_as.map(|name| name.into_owned());
    let title = saved_as.as_deref().unwrap_or(name);
    if status == Status::Waiting {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Decline").clicked() {
                    app.decline(transfer);
                }
                if ui.button("Accept").clicked() {
                    app.accept(transfer);
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(Label::new(RichText::new(title).strong()).truncate());
                    if security::is_program(name) {
                        let warning = "This is a program. Only accept it if you know what it is.";
                        let text = RichText::new(warning).color(ui.visuals().warn_fg_color);
                        ui.add(Label::new(text).truncate());
                    } else {
                        ui.add(Label::new(format_size(size)).truncate());
                    }
                });
            });
        });
        return;
    }

    let weak = ui.visuals().weak_text_color();
    let text = ui.visuals().text_color();
    let (detail, color) = match status {
        Status::Done(_) => (format!("{}, saved", format_size(size)), good(ui)),
        Status::Cancelled => ("Cancelled on the phone".into(), weak),
        Status::Declined => ("Declined".into(), weak),
        Status::Failed(problem) => (problem, ui.visuals().error_fg_color),
        Status::Checking => ("Windows is checking this file…".into(), text),
        Status::Waiting | Status::Receiving => {
            let paused = if transfer.is_moving() {
                ""
            } else {
                "Paused at "
            };
            let progress = format!("{paused}{} of {}", format_size(received), format_size(size));
            (progress, text)
        }
    };
    ui.add(Label::new(RichText::new(title).strong()).truncate());
    ui.horizontal(|ui| {
        if transfer.status() == Status::Receiving {
            let fraction = received as f32 / size.max(1) as f32;
            ui.add(
                ProgressBar::new(fraction)
                    .desired_width(ui.available_width() * 0.45)
                    .desired_height(8.0),
            );
        }
        ui.add(Label::new(RichText::new(detail).color(color)).truncate());
    });
}

pub fn good(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(0x6f, 0xce, 0x98)
    } else {
        Color32::from_rgb(0x1a, 0x7a, 0x45)
    }
}

pub fn format_size(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < units.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let decimals = usize::from(unit > 1 && value < 100.0);
    format!("{value:.decimals$} {}", units[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1_500), "2 KB");
        assert_eq!(format_size(4_250_000), "4.2 MB");
        assert_eq!(format_size(50_000_000_000), "50.0 GB");
    }
}
