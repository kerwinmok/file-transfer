use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ComboBox, Context, FontData, FontDefinitions,
    FontFamily, Frame, Image, Label, Layout, Modal, Panel, ProgressBar, RichText, ScrollArea,
    TextureHandle, TextureOptions, Ui, ViewportBuilder, ViewportCommand, vec2,
};

use crate::network::{self, Address};
use crate::qr;
use crate::server::App;
use crate::transfers::{Status, Transfer};

const REFRESH_ADDRESSES: Duration = Duration::from_secs(3);
const QR_SIZE: f32 = 264.0;
const ROW_HEIGHT: f32 = 58.0;

/// Opens the window and returns once it's closed.
pub fn run(started: Result<(Arc<App>, u16), String>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([860.0, 540.0])
            .with_min_inner_size([680.0, 500.0]),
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
                Ok((app, port)) => Box::new(Window::new(app, port)),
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

struct Window {
    app: Arc<App>,
    port: u16,
    addresses: Vec<Address>,
    checked_addresses: Instant,
    /// The address picked by hand, if any.
    picked: Option<Address>,
    /// The drawn code and the link it's for.
    code: Option<(String, TextureHandle)>,
    confirm_close: bool,
}

impl Window {
    fn new(app: Arc<App>, port: u16) -> Self {
        Self {
            app,
            port,
            addresses: network::local_addresses(),
            checked_addresses: Instant::now(),
            picked: None,
            code: None,
            confirm_close: false,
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
        let Some(address) = self.address() else {
            ui.label("This PC isn't connected to a network. Connect it to your router and the code will show up here.");
            return;
        };
        let link = format!("http://{}:{}/#k={}", address.ip, self.port, self.app.key);
        let texture = self.code(ui.ctx(), &link);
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

        if self.app.transfers.phone_connected() {
            ui.label(RichText::new("Phone connected").color(good(ui)).strong());
        } else {
            ui.label("Your phone needs to be on the same network as this PC.");
        }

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
            if ui.button("Copy link").clicked() {
                ui.ctx().copy_text(link);
            }
        });
    }

    fn files_panel(&self, ui: &mut Ui) {
        let transfers = self.app.transfers.all();
        ui.horizontal(|ui| {
            ui.heading("Files");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Open folder").clicked() {
                    // explorer opens on its own, there's nothing to wait for
                    let _ = Command::new("explorer")
                        .arg(self.app.store().folder())
                        .spawn();
                }
                let any_finished = transfers.iter().any(|t| t.status() != Status::Receiving);
                if ui
                    .add_enabled(any_finished, Button::new("Clear finished"))
                    .clicked()
                {
                    self.app.transfers.clear_finished();
                }
            });
        });
        if transfers.is_empty() {
            ui.add_space(8.0);
            ui.label(format!(
                "Files you send are saved in {}",
                self.app.store().folder().display()
            ));
            return;
        }
        ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            ROW_HEIGHT,
            transfers.len(),
            |ui, visible| {
                for transfer in transfers
                    .iter()
                    .rev()
                    .skip(visible.start)
                    .take(visible.len())
                {
                    let size = vec2(ui.available_width(), ROW_HEIGHT);
                    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                        ui.set_min_size(size);
                        file_row(ui, transfer);
                    });
                }
            },
        );
    }

    /// Asks before closing would cut off a transfer.
    fn handle_closing(&mut self, ctx: &Context) {
        let closing = ctx.input(|input| input.viewport().close_requested());
        if closing && !self.confirm_close && self.app.transfers.any_moving() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm_close = true;
        }
        if !self.confirm_close {
            return;
        }
        let modal = Modal::new(egui::Id::unique("close")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading("Files are still arriving");
            ui.label("If you close now, choose the same file on your phone next time to pick up where it stopped.");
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
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.refresh_addresses();
        let margin = Frame::central_panel(ui.style()).inner_margin(20);
        Panel::left("connect")
            .exact_size(QR_SIZE + 48.0)
            .resizable(false)
            .frame(margin)
            .show(ui, |ui| self.connect_panel(ui));
        CentralPanel::default()
            .frame(margin)
            .show(ui, |ui| self.files_panel(ui));
        self.handle_closing(&ctx);

        let moving = self.app.transfers.any_moving();
        ctx.request_repaint_after(Duration::from_millis(if moving { 100 } else { 500 }));
    }
}

fn describe(address: &Address) -> String {
    format!("{} ({})", address.ip, address.name)
}

fn file_row(ui: &mut Ui, transfer: &Transfer) {
    let (received, size) = (transfer.received(), transfer.size);
    let (detail, color) = match transfer.status() {
        Status::Done(_) => (format!("{}, saved", format_size(size)), good(ui)),
        Status::Cancelled => ("Cancelled".into(), ui.visuals().weak_text_color()),
        Status::Failed(problem) => (problem, ui.visuals().error_fg_color),
        Status::Receiving => {
            let paused = if transfer.is_moving() {
                ""
            } else {
                "Paused at "
            };
            let text = format!("{paused}{} of {}", format_size(received), format_size(size));
            (text, ui.visuals().text_color())
        }
    };
    // the saved name can differ from the original when it was already taken
    let name = match transfer.status() {
        Status::Done(path) => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        _ => None,
    };
    let name = name.unwrap_or_else(|| transfer.name.clone());
    ui.add(Label::new(RichText::new(name).strong()).truncate());
    if transfer.status() == Status::Receiving {
        ui.horizontal(|ui| {
            let fraction = received as f32 / size.max(1) as f32;
            ui.add(
                ProgressBar::new(fraction)
                    .desired_width(ui.available_width() * 0.45)
                    .desired_height(8.0),
            );
            ui.add(Label::new(RichText::new(detail).color(color)).truncate());
        });
    } else {
        ui.add(Label::new(RichText::new(detail).color(color)).truncate());
    }
}

fn good(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(0x6f, 0xce, 0x98)
    } else {
        Color32::from_rgb(0x1a, 0x7a, 0x45)
    }
}

fn format_size(bytes: u64) -> String {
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
