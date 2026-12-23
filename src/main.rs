// no console window next to the app
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod gallery;
mod network;
mod phone;
mod photo;
mod power;
mod qr;
mod saved;
mod security;
mod server;
mod settings;
mod storage;
mod transfers;
mod tunnel;
mod window;

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use app::App;
use server::Door;
use settings::Settings;
use storage::Store;
use tunnel::Tunnel;
use window::Started;

fn main() -> eframe::Result {
    window::run(start())
}

/// Starts receiving in the background.
fn start() -> Result<Started, String> {
    let mut settings = Settings::load();
    settings.clean_up_previous();
    let (store, notice) = open_store(&settings)?;
    let app = Arc::new(App::new(store));

    let listener = server::listen().map_err(|e| format!("Phones can't connect to this PC: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Phones can't connect to this PC: {e}"))?
        .port();
    let runtime = tokio::runtime::Runtime::new()
        .map_err(|e| format!("Receiving files couldn't start: {e}"))?;

    power::stay_awake_during_transfers(app.clone());
    let tunnel = Tunnel::new(app.clone(), runtime.handle().clone());
    let serving = app.clone();
    thread::spawn(move || runtime.block_on(server::serve(serving, listener, Door::LocalNetwork)));
    #[cfg(debug_assertions)]
    println!("http://localhost:{port}/#k={}", app.key);
    Ok(Started {
        app,
        port,
        tunnel,
        settings,
        notice,
    })
}

/// Opens the folder picked last time. If it's gone, for example because it was
/// on a usb drive, the usual one is used and the returned notice says so.
fn open_store(settings: &Settings) -> Result<(Store, Option<String>), String> {
    let mut notice = None;
    if let Some(folder) = settings.folder() {
        match Store::open(folder.into()) {
            Ok(store) => return Ok((store, None)),
            Err(e) => notice = Some(window::cannot_use(folder, &e)),
        }
    }
    let folder = default_folder().ok_or("No Downloads folder was found to save files in.")?;
    let store = Store::open(folder.clone()).map_err(|e| window::cannot_use(&folder, &e))?;
    Ok((store, notice))
}

fn default_folder() -> Option<PathBuf> {
    let parent = dirs::download_dir().or_else(dirs::home_dir)?;
    Some(parent.join("File Transfer"))
}
