//! Freefall client for Windows.
//!
//! The session, protocol, safety and privacy rules come from
//! `freefall-client-core`. This crate adds the Windows backends:
//!
//! - capture: Windows.Graphics.Capture. Full screen (the default): one
//!   monitor item. Private mode (opt-in): one item per top-level window of
//!   the bound process (pid plus creation time), composited on black; no
//!   window, no frame ([`frame`], [`winlist`], `win::capture`).
//! - accessibility: UI Automation, one cache request on the target's own
//!   windows; password fields are never read ([`uia`], `win::ax`).
//! - input: UIA patterns (Invoke, Toggle, Select, Value, SetFocus) for
//!   element lines and posted window messages for raw lines in background
//!   mode, never moving the pointer ([`background`]); SendInput tagged with
//!   EVENT_TAG only in drive mode, refused while a modifier is held ([`keys`]).
//! - user monitor: low-level keyboard and mouse hooks; Esc twice stops
//!   everything, user input takes over ([`hooks`], `win::monitor`).
//!
//! Everything that decides something is OS-neutral and tested on any OS.
//! The `win` module only calls the Windows APIs and is compiled on Windows
//! (checked from a Mac with `make check-windows`).

pub mod background;
pub mod brain;
pub mod frame;
pub mod hooks;
pub mod keys;
pub mod uia;
pub mod winlist;

#[cfg(windows)]
pub mod win;

use std::time::Instant;

use freefall_client_core::consent::Gate;
use freefall_client_core::fakes;
use freefall_client_core::runner::{self, Args, FAKE_TARGET, RunHooks};

pub const CLIENT_NAME: &str = concat!(
    "freefall-windows/",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

/// Shown before the first frame: what is shared, with whom, and how to stop.
pub fn disclosure(a: &Args) -> String {
    let what = match &a.private {
        Some(name) => format!("only the windows of {name} (Private mode)"),
        None => "your full screen (display 1)".into(),
    };
    format!(
        "Freefall is sharing {what} with the brain at {} until this run ends. \
         Windows draws a yellow border around what is shared. Press Esc twice to stop everything. \
         Esc twice may not reach Freefall while a window running as administrator has focus; \
         click another window first, or close this terminal to stop.",
        a.brain
    )
}

/// The binary: `--fake` runs the fake backends on any OS; otherwise the real
/// Windows backends (Windows only).
pub fn main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match runner::parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let print = |line: String| println!("{line}");
    let result = if a.fake {
        // --fake never starts a brain: it is the Start menu entry's check
        // for one that already answers.
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        runner::run_with_output(CLIENT_NAME, &a, backends, RunHooks::fake(), print).map_err(explain)
    } else {
        run_real(&a, print)
    };
    runner::exit_code(result)
}

/// A real run, with the bundled brain started first when none listens
/// (public #1213), before anything is shared.
fn run_real(a: &Args, print: impl FnMut(String)) -> Result<(), String> {
    let exe = std::env::current_exe().unwrap_or_default();
    let ensured = brain::ensure(&a.brain, &exe, brain::START_WAIT)?;
    let mut started = ensured.started;
    if let Some(b) = &started {
        for note in b.notes() {
            eprintln!("brain: {note}");
        }
    }
    // The brain may listen on the next free port (another program held the asked one).
    let a = &Args {
        brain: ensured.url,
        ..a.clone()
    };
    let owner_token = ensured.owner_token;
    // A run without --text only checks the connection: no capture backend,
    // no input hooks; the fake ones stand in and no frame is sent. It still
    // proves the token of the brain this run started.
    let result = if a.text.is_none() {
        let backends = fakes::backends(None).0;
        let hooks = RunHooks {
            owner_token,
            ..RunHooks::fake()
        };
        runner::run_with_output(CLIENT_NAME, a, backends, hooks, print)
    } else {
        real(a, owner_token, print)
    };
    match &mut started {
        // The brain this run started: if it died, its own output says why.
        Some(b) => result.map_err(|e| match b.exited() {
            Some(why) => format!("{e}\n{why}"),
            None => e,
        }),
        None => result.map_err(explain),
    }
}

/// "cannot reach the brain" alone does not say what to do: add how to start
/// one. Only for a brain this run did not start.
pub fn explain(error: String) -> String {
    if error.starts_with("cannot reach the brain:") {
        format!("{error}\n{}", brain::START_HINT)
    } else {
        error
    }
}

#[cfg(windows)]
fn real(a: &Args, owner_token: Option<String>, output: impl FnMut(String)) -> Result<(), String> {
    win::init()?;
    let target = a.private.as_deref().map(win::find_target).transpose()?;
    let backends = win::backends(target, a.mode == freefall_client_core::protocol::Mode::Background)?;
    let monitor = win::monitor::Monitor::start()?;
    let hooks = RunHooks {
        // Unused without --private (full screen binds nothing).
        target: target.unwrap_or(FAKE_TARGET),
        // The session owns the monitor; the hooks come off when it ends.
        user_events: Box::new(move || monitor.drain()),
        // What is shared, printed once the user said yes.
        consent: Some(Gate::terminal(a.yes).sharing(disclosure(a))),
        confirm_ask: None,
        owner_token,
    };
    runner::run_with_output(CLIENT_NAME, a, backends, hooks, output)
}

#[cfg(not(windows))]
fn real(a: &Args, owner_token: Option<String>, _: impl FnMut(String)) -> Result<(), String> {
    let _ = RunHooks {
        target: FAKE_TARGET,
        user_events: Box::new(Vec::new),
        consent: Some(Gate::terminal(a.yes)),
        confirm_ask: None,
        owner_token,
    };
    Err("the real Windows backends run on Windows only; use --fake here".into())
}

/// One task for the GUI: the same runner and backends as the CLI, with the
/// terminal's yes/no and confirmation inputs replaced by the GUI's boxes.
///
/// `brain` and `owner_token` come from [`brain::ensure`], which the GUI keeps
/// alive across tasks so the brain is started once, not once per request.
/// `stop` is set by the GUI's Stop button: the session sees it as Esc twice.
/// The GUI's callbacks, kept together so the runner call has one argument.
pub type GuiOutput = Box<dyn FnMut(String)>;
pub type GuiAsk = Box<dyn FnMut(&str) -> Option<String>>;

/// Everything one task needs: the brain it talks to, what to ask, and the
/// GUI's yes/no boxes and output sink.
pub struct GuiTask {
    pub brain: String,
    pub owner_token: Option<String>,
    pub text: String,
    pub mode: freefall_client_core::protocol::Mode,
    pub private: Option<String>,
    pub seconds: u64,
    pub stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub output: GuiOutput,
    pub ask: GuiAsk,
    pub confirm: freefall_client_core::safety::ConfirmAsk,
}

pub fn run_gui_task(task: GuiTask) -> Result<(), String> {
    let GuiTask {
        brain,
        owner_token,
        text,
        mode,
        private,
        seconds,
        stop,
        output,
        ask,
        confirm,
    } = task;
    let a = Args {
        brain,
        text: Some(text),
        mode,
        private,
        fake: false,
        seconds,
        yes: false,
    };
    #[cfg(windows)]
    {
        win::init()?;
        let target = a.private.as_deref().map(win::find_target).transpose()?;
        let backends = win::backends(target, a.mode == freefall_client_core::protocol::Mode::Background)?;
        let monitor = win::monitor::Monitor::start()?;
        let started = Instant::now();
        let stop_flag = stop;
        let hooks = RunHooks {
            target: target.unwrap_or(FAKE_TARGET),
            user_events: Box::new(move || {
                let mut events = monitor.drain();
                if stop_flag.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    // The InputArbiter treats two Esc keydowns inside a
                    // second as "stop everything" (same as Esc twice).
                    let t = started.elapsed().as_secs_f64();
                    events.push(freefall_client_core::safety::UserEvent {
                        kind: freefall_client_core::safety::UserEventKind::KeyDown { escape: true },
                        tag: 0,
                        t,
                    });
                    events.push(freefall_client_core::safety::UserEvent {
                        kind: freefall_client_core::safety::UserEventKind::KeyDown { escape: true },
                        tag: 0,
                        t: t + 0.1,
                    });
                }
                events
            }),
            consent: Some(
                freefall_client_core::consent::Gate::new(freefall_client_core::consent::default_path(), false, ask)
                    .sharing(disclosure(&a)),
            ),
            confirm_ask: Some(confirm),
            owner_token,
        };
        runner::run_with_output(CLIENT_NAME, &a, backends, hooks, output)
    }
    #[cfg(not(windows))]
    {
        let _ = (stop, output, ask, confirm);
        Err("the real Windows backends run on Windows only; use --fake here".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_name_reports_the_package_release() {
        let release = CLIENT_NAME.strip_prefix("freefall-windows/").unwrap();
        assert!(release.split('.').eq(env!("CARGO_PKG_VERSION").split('.').take(2)));
    }

    #[test]
    fn the_disclosure_names_what_is_shared() {
        let full = runner::parse_args(&["--fake".to_string()]).unwrap();
        assert!(disclosure(&full).contains("full screen"));
        assert!(disclosure(&full).contains("Esc twice"));
        assert!(
            disclosure(&full).contains("running as administrator has focus"),
            "the hooks' known gap is said"
        );
        let private = runner::parse_args(&["--private".to_string(), "notepad".to_string()]).unwrap();
        assert!(disclosure(&private).contains("only the windows of notepad"));
    }

    #[test]
    fn a_refused_brain_says_how_to_start_one() {
        let refused = "cannot reach the brain: connection refused (os error 10061)".to_string();
        let explained = explain(refused.clone());
        assert!(explained.starts_with(&refused));
        assert!(explained.contains("freefall-brain.cmd"), "{explained}");
        assert!(explained.contains("--port"), "{explained}");
        let other = "handshake failed: bad response".to_string();
        assert_eq!(explain(other.clone()), other);
    }

    #[test]
    fn real_backends_say_where_they_run() {
        #[cfg(not(windows))]
        assert!(
            real(&runner::parse_args(&[]).unwrap(), None, |_| {})
                .unwrap_err()
                .contains("Windows only")
        );
    }
}
