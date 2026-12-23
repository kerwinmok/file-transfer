use std::env;
use std::io::{self, BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;

use crate::app::App;
use crate::server::{self, Door};

const START_TIMEOUT: Duration = Duration::from_secs(45);
/// Turns itself off after this long without anything being sent.
const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Off,
    /// The cloudflared program isn't on this pc.
    NotInstalled,
    Starting,
    /// Open to the internet with this link.
    On(String),
    /// Off again, and why.
    Stopped(String),
}

/// A temporary public address for this app, made by cloudflare's free tunnel
/// program. Nothing on the router has to be opened for it.
pub struct Tunnel {
    app: Arc<App>,
    runtime: Handle,
    state: State,
    run: Option<Arc<Run>>,
}

/// One time of being turned on.
struct Run {
    key: String,
    state: Mutex<State>,
    cancelled: AtomicBool,
}

impl Tunnel {
    pub fn new(app: Arc<App>, runtime: Handle) -> Self {
        Self {
            app,
            runtime,
            state: State::Off,
            run: None,
        }
    }

    pub fn state(&self) -> State {
        match &self.run {
            Some(run) => run.state.lock().unwrap().clone(),
            None => self.state.clone(),
        }
    }

    pub fn start(&mut self) {
        self.stop();
        let Some(program) = find_program() else {
            self.state = State::NotInstalled;
            return;
        };
        let run = Arc::new(Run {
            key: self.app.open_remote(),
            state: Mutex::new(State::Starting),
            cancelled: AtomicBool::new(false),
        });
        self.run = Some(run.clone());
        let (app, runtime) = (self.app.clone(), self.runtime.clone());
        thread::spawn(move || {
            let reason = keep_open(&app, &runtime, &run, program).unwrap_or_else(|e| e.to_string());
            app.close_remote(&run.key);
            *run.state.lock().unwrap() = State::Stopped(reason);
        });
    }

    pub fn stop(&mut self) {
        if let Some(run) = self.run.take() {
            self.app.close_remote(&run.key);
            run.cancelled.store(true, Ordering::Relaxed);
        }
        self.state = State::Off;
    }
}

/// Runs the tunnel until it's turned off, and returns why it ended.
fn keep_open(app: &Arc<App>, runtime: &Handle, run: &Run, program: PathBuf) -> io::Result<String> {
    let listener = server::listen_for_tunnel()?;
    let port = listener.local_addr()?.port();
    let mut child = start_program(program, port)?;
    let lines = read_lines(&mut child.0);
    let serving = runtime.spawn(server::serve(app.clone(), listener, Door::Tunnel));
    let reason = watch(app, run, &mut child.0, &lines);
    serving.abort();
    reason
}

fn watch(app: &App, run: &Run, child: &mut Child, lines: &Receiver<String>) -> io::Result<String> {
    let started = Instant::now();
    let (mut address, mut connected) = (None, false);
    loop {
        match lines.recv_timeout(Duration::from_millis(300)) {
            Ok(line) => {
                address = address.or_else(|| find_address(&line));
                connected |= line.contains("Registered tunnel connection");
                if !connected && is_blocked(&line) {
                    return Ok("Cloudflare's tunnel can't get through, most likely because this network blocks it. Try again with the PC on another network, such as a phone hotspot.".into());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // it closes its output when it ends
            Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(100)),
        }
        if run.cancelled.load(Ordering::Relaxed) {
            return Ok("Turned off".into());
        }
        if child.try_wait()?.is_some() {
            return Ok("The connection to Cloudflare ended. Try turning it on again.".into());
        }
        let mut state = run.state.lock().unwrap();
        if *state == State::Starting {
            if let (Some(address), true) = (&address, connected) {
                *state = State::On(format!("{address}/#k={}", run.key));
            } else if started.elapsed() > START_TIMEOUT {
                return Ok("Cloudflare didn't answer. Check your internet connection.".into());
            }
        } else if app.remote_idle() > IDLE_LIMIT {
            return Ok("Turned off after 10 minutes without uploads".into());
        }
    }
}

/// Finds the address in a line such as `|  https://some-words.trycloudflare.com  |`.
fn find_address(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let address = line[start..]
        .split(|c: char| c.is_whitespace() || c == '|' || c == '"')
        .next()?;
    let name = address
        .strip_prefix("https://")?
        .strip_suffix(".trycloudflare.com")?;
    // errors mention api.trycloudflare.com
    let valid = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (valid && !name.is_empty() && name != "api").then(|| address.into())
}

/// Its own check found that neither way of connecting works here.
fn is_blocked(line: &str) -> bool {
    line.contains("Environment has critical failures")
}

fn read_lines(child: &mut Child) -> Receiver<String> {
    let (sender, lines) = mpsc::channel();
    if let Some(output) = child.stderr.take() {
        // keeps reading so the program never gets stuck on a full pipe
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
    }
    lines
}

fn find_program() -> Option<PathBuf> {
    let name = format!("cloudflared{}", env::consts::EXE_SUFFIX);
    let path = env::var_os("PATH").unwrap_or_default();
    let installed = ["ProgramFiles(x86)", "ProgramFiles"]
        .iter()
        .filter_map(env::var_os)
        .map(|folder| PathBuf::from(folder).join("cloudflared"));
    env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .chain(installed)
        .map(|folder| folder.join(&name))
        .find(|program| program.is_file())
}

/// The tunnel program, which is ended together with this.
struct Running(Child, #[cfg(windows)] job::Job);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_program(program: PathBuf, port: u16) -> io::Result<Running> {
    let mut command = Command::new(program);
    command
        .args(["tunnel", "--no-autoupdate", "--url"])
        .arg(format!("http://127.0.0.1:{port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
        let job = job::Job::new()?;
        let running = Running(command.spawn()?, job);
        running.1.add(&running.0)?;
        Ok(running)
    }
    #[cfg(not(windows))]
    Ok(Running(command.spawn()?))
}

/// Makes windows end the tunnel with this app, even if the app crashes, so
/// the pc never stays reachable by accident.
#[cfg(windows)]
mod job {
    use std::io;
    use std::mem::size_of;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use std::ptr::null;

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    pub struct Job(OwnedHandle);

    impl Job {
        pub fn new() -> io::Result<Self> {
            // SAFETY: the handle is checked before it's owned, and the
            // settings are a plain struct that outlives the call
            unsafe {
                let handle = CreateJobObjectW(null(), null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Self(OwnedHandle::from_raw_handle(handle));
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if set == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }

        pub fn add(&self, child: &Child) -> io::Result<()> {
            // SAFETY: both handles are open for as long as they're borrowed
            let added =
                unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) };
            if added == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_address_in_the_output() {
        let line = "2026-12-22T00:00:00Z INF |  https://red-blue-green.trycloudflare.com   |";
        assert_eq!(
            find_address(line).as_deref(),
            Some("https://red-blue-green.trycloudflare.com")
        );
        for line in [
            "Requesting new quick Tunnel on trycloudflare.com...",
            "failed: Post \"https://api.trycloudflare.com/tunnel\": timeout",
            "see https://api.trycloudflare.com",
            "https://evil.example/x.trycloudflare.com",
            "https://developers.cloudflare.com/docs",
        ] {
            assert_eq!(find_address(line), None, "{line}");
        }
    }
}
