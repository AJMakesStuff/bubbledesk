//! Process execution. Arguments are always passed as a list, never through a
//! shell. Interactive commands run on a pseudo terminal.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};

use crate::util::{LineAssembler, Redactor};

pub const PTY_ROWS: u16 = 40;
/// Wide enough that Bubblewrap's prompts never wrap.
pub const PTY_COLS: u16 = 160;

#[derive(Clone, Debug, Default)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    /// Environment variables that are never shown in previews or logs.
    pub secret_env: BTreeMap<String, String>,
}

impl CommandSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }
    pub fn args<I: IntoIterator<Item = S>, S: Into<String>>(mut self, args: I) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }
    pub fn secret(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.secret_env.insert(key.into(), value.into());
        self
    }

    pub fn redactor(&self) -> Redactor {
        Redactor::new(self.secret_env.values().cloned())
    }

    /// A copyable, shell quoted rendering without any secret.
    pub fn preview(&self) -> String {
        let quote = |s: &str| {
            let plain = !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@+".contains(c));
            if plain {
                s.to_string()
            } else {
                format!("'{}'", s.replace('\'', r"'\''"))
            }
        };
        let mut words = vec![quote(&self.program.to_string_lossy())];
        words.extend(self.args.iter().map(|a| quote(a)));
        self.redactor().redact(&words.join(" "))
    }
}

/// Cooperative cancellation shared between the UI and worker threads.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Writes keystrokes into the currently running pseudo terminal.
#[derive(Clone, Default)]
pub struct PtyInput(Arc<Mutex<Option<Box<dyn Write + Send>>>>);

impl PtyInput {
    pub fn send(&self, bytes: &[u8]) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(w) => w.write_all(bytes).and_then(|_| w.flush()).is_ok(),
            None => false,
        }
    }
    fn set(&self, writer: Option<Box<dyn Write + Send>>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = writer;
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    /// A named step of a multi step operation started.
    Step(String),
    Line(String),
    /// The visible terminal screen, for interactive commands.
    Screen(String),
    /// The running program needs an answer from the user.
    Ask(crate::bubblewrap::prompts::Prompt),
}

#[derive(Clone)]
pub struct RunContext {
    pub events: Arc<dyn Fn(Event) + Send + Sync>,
    pub cancel: CancelToken,
    pub input: PtyInput,
}

impl RunContext {
    pub fn new(events: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self {
            events: Arc::new(events),
            cancel: CancelToken::default(),
            input: PtyInput::default(),
        }
    }
    pub fn emit(&self, event: Event) {
        (self.events)(event)
    }
    pub fn step(&self, name: impl Into<String>) {
        self.emit(Event::Step(name.into()));
    }
    pub fn line(&self, line: impl Into<String>) {
        self.emit(Event::Line(line.into()));
    }
    pub fn check_cancelled(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            bail!(Cancelled);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cancelled by the user.")
    }
}
impl std::error::Error for Cancelled {}

#[derive(Debug)]
pub struct Outcome {
    pub code: i32,
    /// Redacted output lines.
    pub lines: Vec<String>,
}

impl Outcome {
    pub fn success(&self) -> bool {
        self.code == 0
    }
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

/// Run to completion and capture stdout and stderr. Used for quick, non
/// interactive tools (version checks, adb, keytool).
pub fn capture(spec: &CommandSpec, timeout: Duration) -> Result<Captured> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .envs(&spec.env)
        .envs(&spec.secret_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("cannot start {}", spec.program.display()))?;
    // Output is collected as it arrives; the channel disconnects at end of file.
    let drain = |mut r: Box<dyn Read + Send>| {
        let (done, finished) = mpsc::channel::<()>();
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = output.clone();
        std::thread::spawn(move || {
            let _done = done;
            let mut buf = [0u8; 4096];
            loop {
                match r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => sink
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend_from_slice(&buf[..n]),
                }
            }
        });
        (output, finished)
    };
    let out = drain(Box::new(child.stdout.take().context("no stdout")?));
    let err = drain(Box::new(child.stderr.take().context("no stderr")?));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > timeout {
            crate::platform::kill_process_group(child.id(), true);
            let _ = child.wait();
            bail!("{} did not finish in time", spec.program.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // A background grandchild may keep the pipes open; do not wait forever.
    let read = |(output, finished): (Arc<Mutex<Vec<u8>>>, mpsc::Receiver<()>)| {
        let _ = finished.recv_timeout(Duration::from_secs(2));
        let bytes = output.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let redactor = spec.redactor();
    Ok(Captured {
        code: status.code().unwrap_or(-1),
        stdout: read(out),
        stderr: redactor.redact(&read(err)),
    })
}

#[derive(Debug)]
pub struct Captured {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Captured {
    pub fn success(&self) -> bool {
        self.code == 0
    }
    /// Turn a failed run into an error carrying the technical output.
    pub fn require_success(self, what: &str) -> Result<Self> {
        if self.success() {
            return Ok(self);
        }
        let detail = format!("{}\n{}", self.stdout.trim(), self.stderr.trim());
        bail!(
            "{what} failed (exit code {}).\n{}",
            self.code,
            Redactor::default().redact(detail.trim())
        )
    }
}

/// Called with the current screen after output arrives; returns keystrokes to
/// send, or events to raise for the user.
pub trait Responder {
    fn respond(&mut self, screen: &vt100::Screen, ctx: &RunContext);
}

/// No automatic answers: the user drives the terminal.
pub struct ManualResponder;
impl Responder for ManualResponder {
    fn respond(&mut self, _: &vt100::Screen, _: &RunContext) {}
}

/// Run a command on a pseudo terminal, streaming output until it exits.
pub fn run_pty(
    spec: &CommandSpec,
    ctx: &RunContext,
    responder: &mut dyn Responder,
) -> Result<Outcome> {
    ctx.check_cancelled()?;
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: PTY_ROWS,
            cols: PTY_COLS,
            pixel_width: 0,
            pixel_height: 0,
        })
        .context("cannot open a pseudo terminal")?;
    let mut cmd = CommandBuilder::new(&spec.program);
    cmd.args(&spec.args);
    cmd.env("TERM", "xterm-256color");
    for (k, v) in spec.env.iter().chain(spec.secret_env.iter()) {
        cmd.env(k, v);
    }
    match &spec.cwd {
        Some(dir) => cmd.cwd(dir),
        None => cmd.cwd(std::env::current_dir()?),
    }
    let mut child = pair
        .slave
        .spawn_command(cmd)
        .with_context(|| format!("cannot start {}", spec.program.display()))?;
    drop(pair.slave);
    let pid = child.process_id().unwrap_or(0);

    let mut reader = pair.master.try_clone_reader()?;
    ctx.input.set(Some(pair.master.take_writer()?));
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let redactor = spec.redactor();
    let mut parser = vt100::Parser::new(PTY_ROWS, PTY_COLS, 0);
    let mut assembler = LineAssembler::default();
    let mut lines = Vec::new();
    let push_line = |line: String, lines: &mut Vec<String>| {
        let line = redactor.redact(&line);
        ctx.line(line.clone());
        lines.push(line);
    };
    let mut cancelled_at: Option<Instant> = None;
    let mut exited_at: Option<Instant> = None;
    let mut status = None;
    let mut dirty = false;
    let mut last_screen = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                parser.process(&chunk);
                for line in assembler.push(&chunk) {
                    push_line(line, &mut lines);
                }
                dirty = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Quiet moment: the program may be waiting for input.
                if dirty && cancelled_at.is_none() {
                    responder.respond(parser.screen(), ctx);
                }
                if dirty {
                    ctx.emit(Event::Screen(redactor.redact(&parser.screen().contents())));
                    dirty = false;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if dirty && last_screen.elapsed() > Duration::from_millis(200) {
            ctx.emit(Event::Screen(redactor.redact(&parser.screen().contents())));
            last_screen = Instant::now();
        }
        if ctx.cancel.is_cancelled() {
            match cancelled_at {
                None => {
                    crate::platform::kill_process_group(pid, false);
                    cancelled_at = Some(Instant::now());
                }
                Some(at) if at.elapsed() > Duration::from_secs(3) => {
                    crate::platform::kill_process_group(pid, true);
                    if at.elapsed() > Duration::from_secs(6) {
                        break;
                    }
                }
                Some(_) => {}
            }
        }
        if status.is_none() {
            if let Some(s) = child.try_wait()? {
                status = Some(s);
                exited_at = Some(Instant::now());
            }
        }
        // Daemons (for example Gradle) may hold the terminal open after exit.
        if exited_at.is_some_and(|at| at.elapsed() > Duration::from_secs(2)) {
            break;
        }
    }
    if let Some(line) = assembler.finish() {
        push_line(line, &mut lines);
    }
    ctx.emit(Event::Screen(redactor.redact(&parser.screen().contents())));
    ctx.input.set(None);
    let status = match status {
        Some(s) => s,
        None => child.wait()?,
    };
    if ctx.cancel.is_cancelled() {
        crate::platform::kill_process_group(pid, true);
        bail!(Cancelled);
    }
    Ok(Outcome {
        code: i32::try_from(status.exit_code()).unwrap_or(-1),
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> CommandSpec {
        CommandSpec::new("/bin/sh").arg("-c").arg(script)
    }

    #[test]
    fn captures_exit_code_and_both_streams() {
        let c = capture(
            &sh("echo out; echo err >&2; exit 3"),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(
            (c.code, c.stdout.trim(), c.stderr.trim()),
            (3, "out", "err")
        );
        assert!(c.require_success("thing").is_err());
    }

    #[test]
    fn keeps_output_when_a_background_process_holds_the_pipe() {
        let c = capture(&sh("echo early; sleep 5 &"), Duration::from_secs(10)).unwrap();
        assert_eq!(c.stdout.trim(), "early");
    }

    #[test]
    fn arguments_are_not_interpreted_by_a_shell() {
        let spec = CommandSpec::new("/bin/echo").arg("$(id); `x` ünï code");
        let c = capture(&spec, Duration::from_secs(5)).unwrap();
        assert_eq!(c.stdout.trim(), "$(id); `x` ünï code");
    }

    #[test]
    fn pty_streams_lines_redacts_and_reports_exit_code() {
        let ctx = RunContext::new(|_| {});
        let spec = sh("echo \"pw=$SECRET\"; echo done; exit 2").secret("SECRET", "topsecret1");
        let out = run_pty(&spec, &ctx, &mut ManualResponder).unwrap();
        assert_eq!(out.code, 2);
        assert!(out.text().contains("done"));
        assert!(!out.text().contains("topsecret1"));
        assert!(!spec.preview().contains("topsecret1"));
    }

    #[test]
    fn cancellation_stops_the_whole_process_group() {
        let ctx = RunContext::new(|_| {});
        let cancel = ctx.cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            cancel.cancel();
        });
        let started = Instant::now();
        let err = run_pty(&sh("sleep 30 & sleep 30"), &ctx, &mut ManualResponder).unwrap_err();
        assert!(err.is::<Cancelled>());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn works_in_directories_with_spaces_and_unicode() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("my prøject 日本");
        std::fs::create_dir(&dir).unwrap();
        let ctx = RunContext::new(|_| {});
        let out = run_pty(&sh("pwd").cwd(&dir), &ctx, &mut ManualResponder).unwrap();
        assert!(out.text().contains("my prøject 日本"), "{}", out.text());
    }
}
