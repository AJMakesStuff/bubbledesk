//! Small building blocks shared by all pages. Row text never uses markup, so
//! untrusted names from manifests are shown literally.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::App;

/// Run blocking work on a thread and deliver the result on the UI thread.
pub fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(work());
    });
    glib::spawn_future_local(async move {
        if let Ok(value) = rx.recv().await {
            done(value);
        }
    });
}

/// A scrollable, width limited column.
pub fn page() -> (gtk::Widget, gtk::Box) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 18);
    column.set_margin_top(18);
    column.set_margin_bottom(24);
    column.set_margin_start(16);
    column.set_margin_end(16);
    let clamp = adw::Clamp::builder()
        .maximum_size(900)
        .child(&column)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .hexpand(true)
        .build();
    (scroll.upcast(), column)
}

pub fn group(parent: &gtk::Box, title: &str, description: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(title))
        .description(glib::markup_escape_text(description))
        .build();
    parent.append(&group);
    group
}

pub fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .subtitle_selectable(true)
        .build()
}

/// A read only "label: value" row.
pub fn property(group: &adw::PreferencesGroup, title: &str, value: &str) -> adw::ActionRow {
    let r = row(title, if value.is_empty() { "—" } else { value });
    r.add_css_class("property");
    group.add(&r);
    r
}

pub fn entry(
    group: &adw::PreferencesGroup,
    title: &str,
    text: &str,
    changed: impl Fn(String) + 'static,
) -> adw::EntryRow {
    let r = adw::EntryRow::builder()
        .use_markup(false)
        .title(title)
        .build();
    r.set_text(text);
    r.connect_changed(move |r| changed(r.text().to_string()));
    group.add(&r);
    r
}

pub fn password(group: &adw::PreferencesGroup, title: &str) -> adw::PasswordEntryRow {
    let r = adw::PasswordEntryRow::builder()
        .use_markup(false)
        .title(title)
        .build();
    group.add(&r);
    r
}

pub fn switch(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    active: bool,
    changed: impl Fn(bool) + 'static,
) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .active(active)
        .build();
    r.connect_active_notify(move |r| changed(r.is_active()));
    group.add(&r);
    r
}

/// A drop down over `(value, label)` pairs. An unknown current value is kept
/// as an extra choice so it is never silently replaced.
pub fn combo(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    options: &[(String, String)],
    current: &str,
    changed: impl Fn(String) + 'static,
) -> adw::ComboRow {
    let mut options = options.to_vec();
    if !options.iter().any(|(v, _)| v == current) {
        options.push((current.to_string(), current.to_string()));
    }
    let labels: Vec<&str> = options.iter().map(|(_, l)| l.as_str()).collect();
    let r = adw::ComboRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .model(&gtk::StringList::new(&labels))
        .build();
    r.set_selected(options.iter().position(|(v, _)| v == current).unwrap_or(0) as u32);
    r.connect_selected_notify(move |r| {
        if let Some((value, _)) = options.get(r.selected() as usize) {
            changed(value.clone());
        }
    });
    group.add(&r);
    r
}

pub fn pairs(values: &[&str]) -> Vec<(String, String)> {
    values
        .iter()
        .map(|v| (v.to_string(), v.to_string()))
        .collect()
}

/// A hexadecimal text field paired with a colour picker.
pub fn color(
    group: &adw::PreferencesGroup,
    title: &str,
    current: &str,
    changed: impl Fn(String) + 'static,
) -> adw::EntryRow {
    let r = adw::EntryRow::builder()
        .use_markup(false)
        .title(title)
        .build();
    r.set_text(current);
    let picker =
        gtk::ColorDialogButton::new(Some(gtk::ColorDialog::builder().with_alpha(false).build()));
    picker.set_valign(gtk::Align::Center);
    picker.set_tooltip_text(Some("Pick a colour"));
    if let Ok(rgba) = gdk::RGBA::parse(current) {
        picker.set_rgba(&rgba);
    }
    r.add_suffix(&picker);
    let updating = Rc::new(std::cell::Cell::new(false));
    let guard = updating.clone();
    let p = picker.clone();
    r.connect_changed(move |r| {
        let text = r.text().to_string();
        let valid = bubbledesk::bubblewrap::validation::normalize_color(&text);
        if text.is_empty() || valid.is_ok() {
            r.remove_css_class("error");
        } else {
            r.add_css_class("error");
        }
        if let Ok(hex) = valid {
            if !guard.get() {
                guard.set(true);
                if let Ok(rgba) = gdk::RGBA::parse(&hex) {
                    p.set_rgba(&rgba);
                }
                guard.set(false);
            }
        }
        changed(text);
    });
    let entry = r.clone();
    picker.connect_rgba_notify(move |p| {
        if !updating.get() {
            updating.set(true);
            let c = p.rgba();
            let byte = |v: f32| (v * 255.0).round() as u8;
            entry.set_text(&format!(
                "#{:02X}{:02X}{:02X}",
                byte(c.red()),
                byte(c.green()),
                byte(c.blue())
            ));
            updating.set(false);
        }
    });
    group.add(&r);
    r
}

pub fn button(label: &str, tooltip: &str, clicked: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build();
    if !tooltip.is_empty() {
        b.set_tooltip_text(Some(tooltip));
    }
    b.connect_clicked(move |_| clicked());
    b
}

pub fn icon_button(icon: &str, tooltip: &str, clicked: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    b.connect_clicked(move |_| clicked());
    b
}

/// A wrapping row of buttons.
pub fn actions(parent: &gtk::Box) -> gtk::FlowBox {
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(8)
        .row_spacing(8)
        .max_children_per_line(8)
        .halign(gtk::Align::Start)
        .build();
    parent.append(&flow);
    flow
}

/// Add a file or folder chooser button to an entry row.
pub fn browse_suffix(app: &Rc<App>, row: &adw::EntryRow, folder: bool, title: &'static str) {
    let app = app.clone();
    let target = row.clone();
    let b = icon_button("folder-open-symbolic", title, move || {
        let target = target.clone();
        let set = move |p: PathBuf| target.set_text(&p.to_string_lossy());
        if folder {
            pick_folder(&app, title, set);
        } else {
            pick_file(&app, title, &[], set);
        }
    });
    row.add_suffix(&b);
}

pub fn pick_folder(app: &Rc<App>, title: &str, chosen: impl FnOnce(PathBuf) + 'static) {
    gtk::FileDialog::builder()
        .title(title)
        .modal(true)
        .build()
        .select_folder(Some(&app.window), gio::Cancellable::NONE, move |result| {
            if let Some(path) = result.ok().and_then(|f| f.path()) {
                chosen(path);
            }
        });
}

pub fn pick_file(
    app: &Rc<App>,
    title: &str,
    mime_types: &[&str],
    chosen: impl FnOnce(PathBuf) + 'static,
) {
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    if !mime_types.is_empty() {
        let filter = gtk::FileFilter::new();
        for m in mime_types {
            filter.add_mime_type(m);
        }
        dialog.set_default_filter(Some(&filter));
    }
    dialog.open(Some(&app.window), gio::Cancellable::NONE, move |result| {
        if let Some(path) = result.ok().and_then(|f| f.path()) {
            chosen(path);
        }
    });
}

/// Ask where to save. The desktop dialog confirms before replacing a file.
pub fn save_file(app: &Rc<App>, title: &str, name: &str, chosen: impl FnOnce(PathBuf) + 'static) {
    gtk::FileDialog::builder()
        .title(title)
        .initial_name(name)
        .modal(true)
        .build()
        .save(Some(&app.window), gio::Cancellable::NONE, move |result| {
            if let Some(path) = result.ok().and_then(|f| f.path()) {
                chosen(path);
            }
        });
}

pub fn save_text(app: &Rc<App>, title: &str, name: &str, text: String) {
    let app2 = app.clone();
    save_file(
        app,
        title,
        name,
        move |path| match bubbledesk::util::atomic_write(&path, text.as_bytes()) {
            Ok(()) => app2.toast(&format!("Saved {}", path.display())),
            Err(e) => error(&app2, "Could not save the file", &format!("{e:#}")),
        },
    );
}

pub fn copy(app: &Rc<App>, text: &str) {
    app.window.clipboard().set_text(text);
    app.toast("Copied to the clipboard");
}

pub fn open(app: &Rc<App>, target: &str) {
    if let Err(e) = bubbledesk::platform::open_external(target) {
        error(app, "Could not open it", &format!("{e}\n{target}"));
    }
}

/// Suggested corrective action for common failures.
fn advice(text: &str) -> Option<&'static str> {
    let t = text.to_lowercase();
    let table: [(&[&str], &str); 12] = [
        (&["incorrect keystore password", "incorrect key password", "keystore was tampered"], "Check the passwords. You can verify them on the Signing Keys page."),
        (&["no space left", "insufficient disk"], "Free some disk space and try again."),
        (&["permission denied", "eacces", "read-only file system"], "Check that you own the folder and may write to it."),
        (&["jdk version not supported", "jdkpath"], "Select a JDK 17 on the Dependencies page."),
        (&["androidsdk", "sdkmanager", "build-tools"], "Check the Android SDK on the Dependencies page."),
        (&["network connection", "enotfound", "econnrefused", "fetch failed", "etimedout"], "Check your internet connection and that the address is reachable."),
        (&["failed to download icon", "invalid content-type"], "Make sure every icon URL returns an image, or choose a local file."),
        (&["unauthorized", "not authorised"], "Unlock the device and accept the USB debugging prompt."),
        (&["gradle", "execution failed for task"], "Expand the output for the Gradle error; the project's Advanced tab can run Gradle directly."),
        (&["manifest"], "Check the web app manifest on the Website Check page."),
        (&["package"], "Use a package ID such as com.example.app."),
        (&["cancelled"], "Nothing else is required."),
    ];
    table
        .iter()
        .find(|(needles, _)| needles.iter().any(|n| t.contains(n)))
        .map(|(_, hint)| *hint)
}

/// A short explanation with the full technical output behind an expander.
pub fn error(app: &Rc<App>, title: &str, detail: &str) {
    let detail = bubbledesk::util::Redactor::default().redact(detail);
    let mut summary: String = detail
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(240)
        .collect();
    if let Some(hint) = advice(&detail) {
        summary = format!("{summary}\n\nSuggestion: {hint}");
    }
    let dialog = adw::AlertDialog::new(Some(title), Some(&summary));
    if detail.lines().count() > 1 || detail.len() > 240 {
        let expander = gtk::Expander::new(Some("Technical details"));
        expander.set_child(Some(&text_view_scroller(&detail, 220)));
        dialog.set_extra_child(Some(&expander));
    }
    dialog.add_response("close", "Close");
    dialog.present(Some(&app.window));
}

pub fn text_view(text: &str, editable: bool) -> gtk::TextView {
    let view = gtk::TextView::builder()
        .editable(editable)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(8)
        .right_margin(8)
        .top_margin(8)
        .bottom_margin(8)
        .css_classes(["log-view"])
        .build();
    view.buffer().set_text(text);
    view
}

pub fn view_text(view: &gtk::TextView) -> String {
    let b = view.buffer();
    b.text(&b.start_iter(), &b.end_iter(), false).to_string()
}

pub fn scroller(child: &impl IsA<gtk::Widget>, height: i32) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .min_content_height(height)
        .propagate_natural_height(true)
        .max_content_height(height.max(420))
        .has_frame(true)
        .css_classes(["card"])
        .build()
}

pub fn text_view_scroller(text: &str, height: i32) -> gtk::ScrolledWindow {
    scroller(&text_view(text, false), height)
}

pub fn confirm(
    app: &Rc<App>,
    title: &str,
    body: &str,
    action: &str,
    destructive: bool,
    yes: impl FnOnce() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(title), Some(body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("yes", action);
    dialog.set_response_appearance(
        "yes",
        if destructive {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    dialog.set_close_response("cancel");
    let yes = std::cell::RefCell::new(Some(yes));
    dialog.connect_response(None, move |_, response| {
        if response == "yes" {
            if let Some(f) = yes.borrow_mut().take() {
                f();
            }
        }
    });
    dialog.present(Some(&app.window));
}

/// A dialog with form rows and one primary action. `submit` returns an error
/// message to keep the dialog open.
pub fn form(
    app: &Rc<App>,
    title: &str,
    action: &str,
    build: impl FnOnce(&gtk::Box),
    submit: impl Fn() -> Result<(), String> + 'static,
) -> adw::Dialog {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 14);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    build(&column);
    let problem = gtk::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .css_classes(["error"])
        .visible(false)
        .build();
    column.append(&problem);
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(560)
        .build();
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::builder()
        .label(action)
        .css_classes(["suggested-action"])
        .build();
    header.pack_end(&ok);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .child(&column)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build(),
    ));
    dialog.set_child(Some(&toolbar));
    let d = dialog.clone();
    ok.connect_clicked(move |_| match submit() {
        Ok(()) => {
            d.close();
        }
        Err(message) => {
            problem.set_text(&message);
            problem.set_visible(true);
        }
    });
    dialog.present(Some(&app.window));
    dialog
}

pub fn status_icon(icon: &str, class: &str, tooltip: &str) -> gtk::Image {
    let image = gtk::Image::from_icon_name(icon);
    image.add_css_class(class);
    image.set_tooltip_text(Some(tooltip));
    image
}

/// An image decoded from untrusted bytes, or a generic placeholder icon.
pub fn set_image_bytes(image: &gtk::Image, bytes: Vec<u8>) {
    match gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
        Ok(texture) => image.set_paintable(Some(&texture)),
        Err(_) => image.set_icon_name(Some("image-missing-symbolic")),
    }
}

/// Show the icon at a URL or local path without blocking the interface.
pub fn app_icon(source: &str, size: i32) -> gtk::Image {
    let image = gtk::Image::from_icon_name("application-x-executable-symbolic");
    image.set_pixel_size(size);
    image.add_css_class("app-icon-preview");
    load_icon(&image, source);
    image
}

/// Downloaded icons, so redrawing a list does not fetch them all again.
const ICON_CACHE_TIME: Duration = Duration::from_secs(300);
const ICON_CACHE_ENTRIES: usize = 64;
const ICON_CACHE_MAX_BYTES: usize = 1 << 20;

thread_local! {
    static ICONS: RefCell<HashMap<String, (Instant, Vec<u8>)>> = RefCell::default();
}

pub fn load_icon(image: &gtk::Image, source: &str) {
    if source.is_empty() {
        image.set_icon_name(Some("application-x-executable-symbolic"));
        return;
    }
    let source = source.to_string();
    let target = image.clone();
    let remote = source.starts_with("http://") || source.starts_with("https://");
    let cached = ICONS.with(|c| {
        c.borrow()
            .get(&source)
            .filter(|(when, _)| when.elapsed() < ICON_CACHE_TIME)
            .map(|(_, bytes)| bytes.clone())
    });
    if let Some(bytes) = cached {
        set_image_bytes(image, bytes);
        return;
    }
    let key = source.clone();
    background(
        move || {
            use bubbledesk::pwa::discovery;
            if remote {
                discovery::fetch(&source, discovery::MAX_ICON)
                    .ok()
                    .filter(|r| r.status == 200)
                    .map(|r| r.body)
            } else {
                std::fs::metadata(&source)
                    .ok()
                    .filter(|m| m.len() <= discovery::MAX_ICON)
                    .and_then(|_| std::fs::read(&source).ok())
            }
        },
        move |bytes| match bytes {
            Some(b) => {
                if remote && b.len() <= ICON_CACHE_MAX_BYTES {
                    ICONS.with(|c| {
                        let mut c = c.borrow_mut();
                        if c.len() >= ICON_CACHE_ENTRIES {
                            c.clear();
                        }
                        c.insert(key, (Instant::now(), b.clone()));
                    });
                }
                set_image_bytes(&target, b)
            }
            None => target.set_icon_name(Some("image-missing-symbolic")),
        },
    );
}
