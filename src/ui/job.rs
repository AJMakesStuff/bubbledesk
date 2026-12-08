//! A long running operation: live output, prompts, an embedded terminal for
//! anything unexpected, elapsed time and cancellation.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use adw::prelude::*;
use gtk::{gdk, glib};

use bubbledesk::bubblewrap::prompts::{Prompt, PromptKind};
use bubbledesk::bubblewrap::runner::{Cancelled, Event, RunContext};
use bubbledesk::util::Redactor;

use super::{widgets, App};

/// Lines kept in memory for the view and the saved log.
const MAX_LINES: usize = 20_000;

pub struct Job {
    title: String,
    dialog: adw::Dialog,
    step: gtk::Label,
    elapsed: gtk::Label,
    progress: gtk::ProgressBar,
    log: gtk::TextView,
    terminal: gtk::TextView,
    terminal_expander: gtk::Expander,
    cancel_button: gtk::Button,
    ctx: RefCell<Option<RunContext>>,
    lines: RefCell<Vec<String>>,
    started: Instant,
    running: Cell<bool>,
}

pub struct Report {
    pub lines: Vec<String>,
    pub seconds: u64,
    pub cancelled: bool,
}

impl Job {
    pub fn is_running(&self) -> bool {
        self.running.get()
    }

    pub fn cancel(&self) {
        if let Some(ctx) = self.ctx.borrow().as_ref() {
            ctx.cancel.cancel();
            self.step.set_text("Cancelling…");
        }
    }

    pub fn present(&self, app: &Rc<App>) {
        self.dialog.present(Some(&app.window));
    }

    fn append(&self, line: &str) {
        let mut lines = self.lines.borrow_mut();
        if lines.len() >= MAX_LINES {
            lines.drain(..1000);
            self.log
                .buffer()
                .set_text(&format!("{}\n", lines.join("\n")));
        }
        lines.push(line.to_string());
        let buffer = self.log.buffer();
        let mut end = buffer.end_iter();
        buffer.insert(&mut end, line);
        buffer.insert(&mut end, "\n");
        let mark = buffer.create_mark(None, &buffer.end_iter(), false);
        self.log.scroll_mark_onscreen(&mark);
        buffer.delete_mark(&mark);
    }

    fn send(&self, bytes: &[u8]) {
        if let Some(ctx) = self.ctx.borrow().as_ref() {
            ctx.input.send(bytes);
        }
    }

    fn show_terminal(&self) {
        self.terminal_expander.set_expanded(true);
        self.terminal.grab_focus();
    }
}

fn key_bytes(key: gdk::Key, state: gdk::ModifierType) -> Option<Vec<u8>> {
    use gdk::Key;
    if state.contains(gdk::ModifierType::CONTROL_MASK) {
        let c = key.to_unicode()?.to_ascii_lowercase();
        return c.is_ascii_lowercase().then(|| vec![c as u8 - b'a' + 1]);
    }
    let fixed: Option<&[u8]> = match key {
        Key::Return | Key::KP_Enter => Some(b"\r"),
        Key::BackSpace => Some(b"\x7f"),
        Key::Tab => Some(b"\t"),
        Key::Escape => Some(b"\x1b"),
        Key::Up => Some(b"\x1b[A"),
        Key::Down => Some(b"\x1b[B"),
        Key::Right => Some(b"\x1b[C"),
        Key::Left => Some(b"\x1b[D"),
        Key::Home => Some(b"\x1b[H"),
        Key::End => Some(b"\x1b[F"),
        Key::Delete => Some(b"\x1b[3~"),
        _ => None,
    };
    if let Some(f) = fixed {
        return Some(f.to_vec());
    }
    let c = key.to_unicode().filter(|c| !c.is_control())?;
    Some(c.to_string().into_bytes())
}

fn new_job(app: &Rc<App>, title: &str, interactive: bool) -> Rc<Job> {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);

    let status = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let step = gtk::Label::builder()
        .label(if interactive {
            "Click the terminal and type. Enter “exit” to finish."
        } else {
            "Starting…"
        })
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .css_classes(["heading"])
        .build();
    let elapsed = gtk::Label::builder()
        .label("00:00")
        .css_classes(["numeric", "dim-label"])
        .tooltip_text("Elapsed time")
        .build();
    status.append(&step);
    status.append(&elapsed);
    column.append(&status);
    let progress = gtk::ProgressBar::new();
    column.append(&progress);

    let log = widgets::text_view("", false);
    let log_expander = gtk::Expander::builder()
        .label("Console output")
        .expanded(!interactive)
        .child(&widgets::scroller(&log, 220))
        .build();
    column.append(&log_expander);

    let terminal = widgets::text_view("", false);
    terminal.set_wrap_mode(gtk::WrapMode::None);
    terminal.set_cursor_visible(false);
    terminal.set_tooltip_text(Some("Click, then type to answer the running program"));
    let terminal_expander = gtk::Expander::builder()
        .label("Terminal (type here to answer unexpected questions)")
        .expanded(interactive)
        .child(&widgets::scroller(&terminal, 240))
        .build();
    column.append(&terminal_expander);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.set_margin_top(8);
    buttons.set_margin_bottom(8);
    buttons.set_margin_end(16);
    let cancel_button = gtk::Button::builder()
        .label(if interactive { "Stop" } else { "Cancel" })
        .css_classes(["destructive-action"])
        .build();

    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(820)
        .content_height(640)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .child(&column)
            .vexpand(true)
            .build(),
    ));
    // Always reachable, however much output is expanded above.
    toolbar.add_bottom_bar(&buttons);
    dialog.set_child(Some(&toolbar));

    let job = Rc::new(Job {
        title: title.to_string(),
        dialog,
        step,
        elapsed,
        progress,
        log,
        terminal,
        terminal_expander,
        cancel_button: cancel_button.clone(),
        ctx: RefCell::default(),
        lines: RefCell::default(),
        started: Instant::now(),
        running: Cell::new(true),
    });

    let a = app.clone();
    let j = Rc::downgrade(&job);
    buttons.append(&widgets::button("Copy Log", "", move || {
        if let Some(j) = j.upgrade() {
            widgets::copy(&a, &j.lines.borrow().join("\n"));
        }
    }));
    let a = app.clone();
    let j = Rc::downgrade(&job);
    buttons.append(&widgets::button("Export Log…", "", move || {
        if let Some(j) = j.upgrade() {
            let text = j.lines.borrow().join("\n");
            widgets::save_text(&a, "Export log", "bubbledesk-log.txt", text);
        }
    }));
    buttons.append(&cancel_button);
    let j = Rc::downgrade(&job);
    cancel_button.connect_clicked(move |_| {
        if let Some(j) = j.upgrade() {
            j.cancel();
        }
    });

    let keys = gtk::EventControllerKey::new();
    let j = Rc::downgrade(&job);
    keys.connect_key_pressed(move |_, key, _, state| {
        // Leave Ctrl+Shift shortcuts (copy) to the text view.
        if state.contains(gdk::ModifierType::SHIFT_MASK)
            && state.contains(gdk::ModifierType::CONTROL_MASK)
        {
            return glib::Propagation::Proceed;
        }
        match (j.upgrade(), key_bytes(key, state)) {
            (Some(j), Some(bytes)) if j.is_running() => {
                j.send(&bytes);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    job.terminal.add_controller(keys);
    job
}

/// Ask the user the question the running program is waiting on.
fn answer_prompt(app: &Rc<App>, job: &Rc<Job>, prompt: Prompt) {
    if prompt.kind == PromptKind::Unknown {
        job.show_terminal();
        job.step
            .set_text("Waiting for your answer in the terminal below");
        job.present(app);
        return;
    }
    let (heading, yes, no) = match prompt.kind {
        PromptKind::SdkTerms => ("Android SDK Terms and Conditions", "I Accept", "Decline"),
        PromptKind::SdkManagerLicense => ("Android SDK Licence Agreement", "I Accept", "Decline"),
        PromptKind::InstallJdk => ("Install JDK 17?", "Download and Install", "Use My Own"),
        PromptKind::InstallSdk => (
            "Install the Android SDK?",
            "Download and Install",
            "Use My Own",
        ),
        k if k.is_password() => ("Signing Password", "Send", "Cancel Task"),
        k if k.is_confirm() => ("Bubblewrap asks", "Yes", "No"),
        _ => ("Bubblewrap needs input", "Send", "Cancel Task"),
    };
    let mut body = prompt.message.clone();
    if let Some(e) = &prompt.error {
        body = format!("{body}\n\nPrevious answer was rejected: {e}");
    }
    if prompt.kind == PromptKind::SdkTerms {
        body = "The Android SDK is covered by Google's terms at https://developer.android.com/studio/terms.html. Read them before accepting.".into();
    }
    let dialog = adw::AlertDialog::new(Some(heading), Some(&body));
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let input: Option<gtk::Editable> = if prompt.kind.is_confirm() {
        None
    } else if prompt.kind.is_password() {
        let e = gtk::PasswordEntry::builder().show_peek_icon(true).build();
        extra.append(&e);
        Some(e.upcast())
    } else {
        let e = gtk::Entry::new();
        extra.append(&e);
        Some(e.upcast())
    };
    if matches!(
        prompt.kind,
        PromptKind::SdkManagerLicense | PromptKind::UpdateProject
    ) {
        let text = widgets::text_view(&prompt.context, false);
        extra.append(&widgets::scroller(&text, 280));
        dialog.set_content_width(720);
    }
    if prompt.kind == PromptKind::SdkTerms {
        let link = gtk::LinkButton::with_label(
            "https://developer.android.com/studio/terms.html",
            "Open the terms in a browser",
        );
        extra.append(&link);
    }
    dialog.set_extra_child(Some(&extra));
    dialog.add_response("no", no);
    dialog.add_response("terminal", "Use Terminal");
    dialog.add_response("yes", yes);
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    dialog.set_close_response("terminal");
    let job = job.clone();
    // Bubblewrap keeps a rejected answer on the line; erase it (Ctrl+U) first.
    let erase = if prompt.error.is_some() { "\u{15}" } else { "" };
    dialog.connect_response(None, move |_, response| match (response, &input) {
        ("terminal", _) => job.show_terminal(),
        ("yes", Some(input)) => {
            let answer = format!("{erase}{}\r", input.text());
            job.send(answer.as_bytes());
        }
        ("yes", None) => job.send(b"y\r"),
        ("no", None) => job.send(b"n\r"),
        _ => job.cancel(),
    });
    dialog.present(Some(&app.window));
}

/// Run `work` on a thread with a visible job dialog. Only one job runs at a
/// time, so two builds can never write to the same project.
pub fn run<T: Send + 'static>(
    app: &Rc<App>,
    title: &str,
    interactive: bool,
    work: impl FnOnce(&RunContext) -> anyhow::Result<T> + Send + 'static,
    done: impl FnOnce(&Rc<App>, anyhow::Result<T>, Report) + 'static,
) {
    if app.job.borrow().as_ref().is_some_and(|j| j.is_running()) {
        widgets::error(
            app,
            "Another task is running",
            "Wait for it to finish or cancel it first.",
        );
        let job = app.job.borrow().clone();
        if let Some(job) = job {
            job.present(app);
        }
        return;
    }
    let job = new_job(app, title, interactive);
    let (tx, rx) = async_channel::unbounded::<Event>();
    let ctx = RunContext::new(move |event| {
        let _ = tx.send_blocking(event);
    });
    *job.ctx.borrow_mut() = Some(ctx.clone());
    *app.job.borrow_mut() = Some(job.clone());
    app.task_button.set_label("Show running task");
    app.task_button.set_visible(true);
    job.present(app);

    let ticker = job.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
        if !ticker.is_running() {
            return glib::ControlFlow::Break;
        }
        let s = ticker.started.elapsed().as_secs();
        ticker
            .elapsed
            .set_text(&format!("{:02}:{:02}", s / 60, s % 60));
        // Exact progress is unknown, so the bar only shows activity.
        ticker.progress.pulse();
        glib::ControlFlow::Continue
    });

    let (result_tx, result_rx) = async_channel::bounded(1);
    let closer = rx.clone();
    std::thread::spawn(move || {
        // Closes the event channel even if the work panics, so the job ends.
        struct Close(async_channel::Receiver<Event>);
        impl Drop for Close {
            fn drop(&mut self) {
                self.0.close();
            }
        }
        let close = Close(closer);
        let result = work(&ctx);
        drop(close);
        let _ = result_tx.send_blocking(result);
    });

    let app = app.clone();
    glib::spawn_future_local(async move {
        let handle = |event: Event| match event {
            Event::Step(s) => {
                job.step.set_text(&s);
                job.append(&format!("── {s}"));
            }
            Event::Line(l) => {
                // Bubblewrap reports its own stages in its output.
                if l.contains("Building the Android App") {
                    job.step.set_text("Compiling the APK with Gradle");
                } else if l.contains("Generated Android APK") {
                    job.step.set_text("Building the App Bundle");
                } else if l.contains("Generating Android Project") {
                    job.step.set_text("Generating the Android project");
                }
                job.append(&l);
            }
            Event::Screen(s) => job.terminal.buffer().set_text(s.trim_end()),
            Event::Ask(prompt) => answer_prompt(&app, &job, prompt),
        };
        // The channel closes when the worker drops its context.
        while let Ok(event) = rx.recv().await {
            handle(event);
        }
        let result = match result_rx.recv().await {
            Ok(r) => r,
            Err(_) => Err(anyhow::anyhow!("The task stopped unexpectedly.")),
        };
        job.running.set(false);
        job.ctx.borrow_mut().take();
        job.progress.set_fraction(1.0);
        job.progress.set_visible(false);
        job.cancel_button.set_visible(false);
        let cancelled = result.as_ref().err().is_some_and(|e| e.is::<Cancelled>());
        let outcome = match &result {
            Ok(_) => "Finished successfully".to_string(),
            Err(_) if cancelled => "Cancelled".to_string(),
            Err(e) => {
                let text = Redactor::default().redact(&format!("{e:#}"));
                job.append(&text);
                job.step.add_css_class("error");
                format!("Failed: {}", text.lines().next().unwrap_or_default())
            }
        };
        if result.is_ok() {
            job.step.add_css_class("success");
        }
        job.step.set_text(&outcome);
        app.task_button.set_label("Show last task");
        app.toast(&format!("{}: {outcome}", job.title));
        let report = Report {
            lines: job.lines.borrow().clone(),
            seconds: job.started.elapsed().as_secs(),
            cancelled,
        };
        done(&app, result, report);
    });
}
