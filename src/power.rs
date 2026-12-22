use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::server::App;

/// Stops the pc from going to sleep while files are arriving. The screen can
/// still turn off.
pub fn stay_awake_during_transfers(app: Arc<App>) {
    thread::spawn(move || {
        let mut awake = false;
        loop {
            let moving = app.transfers.any_moving();
            if moving != awake {
                awake = moving;
                keep_awake(awake);
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(windows)]
fn keep_awake(awake: bool) {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    let state = if awake {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: takes plain flags and only affects this thread's request
    unsafe { SetThreadExecutionState(state) };
}

#[cfg(not(windows))]
fn keep_awake(_awake: bool) {}
