// no console window next to the app
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod network;
mod power;
mod qr;
mod server;
mod settings;
mod storage;
mod transfers;
mod window;

use std::sync::Arc;
use std::thread;

use server::App;
use storage::Store;

fn main() -> eframe::Result {
    window::run(start())
}

/// Starts receiving in the background and returns the port it's on.
fn start() -> Result<(Arc<App>, u16), String> {
    let folder = dirs::download_dir()
        .or_else(dirs::home_dir)
        .ok_or("No Downloads folder was found to save files in.")?
        .join("File Transfer");
    let store = Store::open(folder.clone())
        .map_err(|e| format!("The folder {} can't be used: {e}", folder.display()))?;
    let app = Arc::new(App::new(store));

    let listener = server::listen().map_err(|e| format!("Phones can't connect to this PC: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Phones can't connect to this PC: {e}"))?
        .port();
    let runtime = tokio::runtime::Runtime::new()
        .map_err(|e| format!("Receiving files couldn't start: {e}"))?;

    power::stay_awake_during_transfers(app.clone());
    let serving = app.clone();
    thread::spawn(move || runtime.block_on(server::serve(serving, listener)));
    #[cfg(debug_assertions)]
    println!("http://localhost:{port}/#k={}", app.key);
    Ok((app, port))
}
