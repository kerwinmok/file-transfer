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
            .show(ui, |ui| ui.heading("Files"));

        let moving = self.app.transfers.any_moving();
        ctx.request_repaint_after(Duration::from_millis(if moving { 100 } else { 500 }));
    }
}

fn describe(address: &Address) -> String {
    format!("{} ({})", address.ip, address.name)
}

fn good(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(0x6f, 0xce, 0x98)
    } else {
        Color32::from_rgb(0x1a, 0x7a, 0x45)
    }
}
