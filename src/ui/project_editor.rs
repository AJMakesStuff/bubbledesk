//! One project: overview, configuration editor, versions, signing, asset links
//! and building. Edits are held in a working copy until saved.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use serde_json::Value;

use bubbledesk::bubblewrap::cli::{Bubblewrap, BuildOptions};
use bubbledesk::bubblewrap::project::{merge_edits, parse_manifest, TwaProject, ICON_FIELDS};
use bubbledesk::bubblewrap::runner::{self, CommandSpec};
use bubbledesk::bubblewrap::validation;
use bubbledesk::bubblewrap::workflow;
use bubbledesk::projects::{self, versions};

use super::{assetlinks, build, job, signing, widgets, wizard, App, Page};

const TABS: [(&str, &str); 10] = [
    ("overview", "Overview"),
    ("general", "General"),
    ("appearance", "Appearance"),
    ("website", "Website"),
    ("features", "Android Features"),
    ("signing", "Signing"),
    ("version", "Versions"),
    ("advanced", "Advanced"),
    ("assetlinks", "Digital Asset Links"),
    ("build", "Build"),
];

thread_local! {
    /// Unsaved edits per project id, so switching tabs keeps them.
    static DRAFTS: RefCell<BTreeMap<String, Draft>> = RefCell::default();
}

#[derive(Clone)]
struct Draft {
    project: Rc<RefCell<TwaProject>>,
    /// What was on disk when editing started (or was last saved).
    base: Rc<RefCell<serde_json::Map<String, Value>>>,
}

impl Draft {
    fn modified(&self) -> bool {
        self.project.borrow().json != *self.base.borrow()
    }
}

#[derive(Clone)]
struct Editor {
    app: Rc<App>,
    id: String,
    project: Rc<RefCell<TwaProject>>,
    draft: Draft,
    bw: Option<Bubblewrap>,
}

impl Editor {
    fn dirty(&self) -> bool {
        self.draft.modified()
    }

    fn discard(&self) {
        DRAFTS.with(|d| d.borrow_mut().remove(&self.id));
    }

    fn save(&self) -> bool {
        let mut saved = self.project.borrow().clone();
        // Bubblewrap or another tab may have changed the file since editing
        // started; only the edited properties are written over it.
        if let Ok(disk) = TwaProject::load(&saved.dir) {
            saved.json = merge_edits(&self.draft.base.borrow(), &saved.json, &disk.json);
        }
        match saved.save() {
            Ok(()) => {
                *self.draft.base.borrow_mut() = saved.json.clone();
                self.project.borrow_mut().json = saved.json;
                self.app.toast("Configuration saved");
                true
            }
            Err(e) => {
                widgets::error(&self.app, "Could not save", &format!("{e:#}"));
                false
            }
        }
    }

    fn show(&self, tab: &'static str) {
        self.app.show(Page::Project(self.id.clone(), tab));
    }

    /// Whether the installed Bubblewrap understands a manifest property. With
    /// no installation found, everything already in the file stays editable.
    fn supports(&self, key: &str) -> bool {
        match &self.bw {
            Some(bw) if !bw.capabilities.manifest_keys.is_empty() => bw.capabilities.supports(key),
            _ => self.project.borrow().json.contains_key(key),
        }
    }

    fn text(&self, group: &adw::PreferencesGroup, title: &str, key: &'static str) {
        if !self.supports(key) {
            return;
        }
        let current = self.project.borrow().str(key).to_string();
        let project = self.project.clone();
        widgets::entry(group, title, &current, move |v| {
            project.borrow_mut().set_str(key, v.trim());
        });
    }

    fn colour(&self, group: &adw::PreferencesGroup, title: &str, key: &'static str) {
        if !self.supports(key) {
            return;
        }
        let current = self.project.borrow().str(key).to_string();
        let project = self.project.clone();
        widgets::color(
            group,
            title,
            &current,
            move |v| match validation::normalize_color(&v) {
                Ok(hex) => project.borrow_mut().set(key, hex),
                Err(_) if v.is_empty() => {
                    project.borrow_mut().json.remove(key);
                }
                Err(_) => {}
            },
        );
    }

    fn toggle(
        &self,
        group: &adw::PreferencesGroup,
        title: &str,
        help: &str,
        key: &'static str,
        default: bool,
    ) {
        if !self.supports(key) {
            return;
        }
        let current = self.project.borrow().bool(key, default);
        let project = self.project.clone();
        widgets::switch(group, title, help, current, move |v| {
            project.borrow_mut().set(key, v);
        });
    }

    fn choice(
        &self,
        group: &adw::PreferencesGroup,
        title: &str,
        help: &str,
        key: &'static str,
        options: &[(String, String)],
        default: &str,
    ) {
        if !self.supports(key) {
            return;
        }
        let current = {
            let p = self.project.borrow();
            match p.json.get(key).and_then(Value::as_str) {
                Some(v) => v.to_string(),
                None => default.to_string(),
            }
        };
        let project = self.project.clone();
        widgets::combo(group, title, help, options, &current, move |v| {
            project.borrow_mut().set(key, v);
        });
    }
}

pub fn build(app: &Rc<App>, id: &str, tab: &'static str) -> gtk::Widget {
    let Some(entry) = app.registry.borrow().get(id).cloned() else {
        return adw::StatusPage::builder()
            .title("Project not found")
            .build()
            .upcast();
    };
    // Untouched drafts are reloaded, so changes made by Bubblewrap show up.
    let kept = DRAFTS.with(|d| d.borrow().get(id).cloned().filter(Draft::modified));
    let draft = match kept {
        Some(d) => d,
        None => match TwaProject::load(&entry.dir) {
            Ok(p) => {
                let draft = Draft {
                    base: Rc::new(RefCell::new(p.json.clone())),
                    project: Rc::new(RefCell::new(p)),
                };
                DRAFTS.with(|d| d.borrow_mut().insert(id.to_string(), draft.clone()));
                draft
            }
            Err(e) => return broken(app, id, &format!("{e:#}")),
        },
    };
    let editor = Editor {
        app: app.clone(),
        id: id.to_string(),
        project: draft.project.clone(),
        draft,
        bw: app.tools.borrow().bubblewrap.clone(),
    };

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    // Wraps onto further rows, so no tab is ever out of reach.
    let tabs = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(TABS.len() as u32)
        .column_spacing(2)
        .row_spacing(2)
        .build();
    tabs.set_margin_start(12);
    tabs.set_margin_end(12);
    tabs.set_margin_top(6);
    tabs.set_margin_bottom(6);
    let advanced_mode = app.settings.borrow().advanced_mode;
    for (key, label) in TABS {
        let button = gtk::ToggleButton::builder()
            .label(label)
            .active(key == tab)
            .css_classes(["flat"])
            .build();
        let editor = editor.clone();
        button.connect_clicked(move |_| editor.show(key));
        tabs.insert(&button, -1);
    }
    root.append(&tabs);

    let (scroll, column) = widgets::page();
    match tab {
        "general" => general(&editor, &column),
        "appearance" => appearance(&editor, &column),
        "website" => website(&editor, &column),
        "features" => features(&editor, &column),
        "signing" => signing_tab(&editor, &column),
        "version" => version_tab(&editor, &column),
        "advanced" => advanced(&editor, &column, advanced_mode),
        "assetlinks" => assetlinks::project_tab(app, id, &column),
        "build" => build_tab(&editor, &column),
        _ => overview(&editor, &column),
    }
    root.append(&scroll);

    if matches!(
        tab,
        "general" | "appearance" | "website" | "features" | "signing" | "version"
    ) {
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&save_bar(&editor, tab));
    }
    root.upcast()
}

/// Shown when the configuration cannot be parsed: offer repair, not overwrite.
fn broken(app: &Rc<App>, id: &str, message: &str) -> gtk::Widget {
    let (root, column) = widgets::page();
    let g = widgets::group(&column, "This project cannot be opened", message);
    let Some(dir) = app.registry.borrow().get(id).map(|e| e.dir.clone()) else {
        return root;
    };
    widgets::property(&g, "Folder", &dir.display().to_string());
    let flow = widgets::actions(&column);
    let manifest = dir.join("twa-manifest.json");
    if manifest.is_file() {
        let (a, id2) = (app.clone(), id.to_string());
        let path = manifest.clone();
        flow.append(&widgets::button("Edit Raw JSON", "", move || {
            raw_editor(&a, &id2, &path);
        }));
    }
    let (a, id) = (app.clone(), id.to_string());
    flow.append(&widgets::button(
        "Remove from BubbleDesk",
        "Files are kept",
        move || {
            a.registry.borrow_mut().remove(&id);
            a.save_registry();
            a.show(Page::Projects);
        },
    ));
    root
}

fn save_bar(editor: &Editor, tab: &'static str) -> gtk::Widget {
    let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    bar.set_margin_start(12);
    bar.set_margin_end(12);
    bar.set_margin_top(8);
    bar.set_margin_bottom(8);
    let flow = widgets::actions(&bar);
    let e = editor.clone();
    let save = widgets::button(
        "Save Changes",
        "A backup of the previous file is kept",
        move || {
            let problems = e.project.borrow().problems();
            if problems.is_empty() {
                e.save();
            } else {
                let e2 = e.clone();
                widgets::confirm(
                    &e.app,
                    "Save with problems?",
                    &format!(
                        "Bubblewrap will not build until these are fixed:\n• {}",
                        problems.join("\n• ")
                    ),
                    "Save Anyway",
                    false,
                    move || {
                        e2.save();
                    },
                );
            }
        },
    );
    save.add_css_class("suggested-action");
    flow.append(&save);
    let e = editor.clone();
    flow.append(&widgets::button("Discard Changes", "", move || {
        e.discard();
        e.show(tab);
    }));
    let e = editor.clone();
    flow.append(&widgets::button(
        "Restore Previous…",
        "Restore a backed up configuration",
        move || restore_dialog(&e, tab),
    ));
    let e = editor.clone();
    flow.append(&widgets::button(
        "Refresh from Disk",
        "Reload twa-manifest.json",
        move || {
            let e2 = e.clone();
            let reload = move || {
                e2.discard();
                e2.show(tab);
            };
            if e.dirty() {
                widgets::confirm(
                    &e.app,
                    "Discard unsaved changes?",
                    "Reloading replaces what you have edited.",
                    "Reload",
                    true,
                    reload,
                );
            } else {
                reload();
            }
        },
    ));
    let e = editor.clone();
    flow.append(&widgets::button("View / Edit JSON…", "", move || {
        if e.dirty() {
            e.app.toast("Save or discard your changes first");
        } else {
            let path = e.project.borrow().dir.join("twa-manifest.json");
            raw_editor(&e.app, &e.id, &path);
        }
    }));
    let e = editor.clone();
    flow.append(&widgets::button(
        "Apply to Android Project",
        "Save, then run bubblewrap update",
        move || {
            if e.save() {
                regenerate(&e.app, &e.id);
            }
        },
    ));
    bar.upcast()
}

pub fn regenerate(app: &Rc<App>, id: &str) {
    let id = id.to_string();
    app.with_tools(move |app| {
        let Some(bw) = app.bubblewrap() else { return };
        let Some(dir) = app.registry.borrow().get(&id).map(|e| e.dir.clone()) else {
            return;
        };
        let app2 = app.clone();
        widgets::confirm(
            app,
            "Regenerate the Android project?",
            "bubblewrap update replaces the generated Android files. Manual edits to them are lost. twa-manifest.json is backed up and your version is kept.",
            "Regenerate",
            false,
            move || {
                job::run(
                    &app2,
                    "bubblewrap update",
                    false,
                    move |ctx| workflow::update_project(&bw, &dir, ctx),
                    |app, result, report| {
                        if let Err(e) = result {
                            if !report.cancelled {
                                widgets::error(app, "Update failed", &format!("{e:#}"));
                            }
                        }
                        app.reload();
                    },
                );
            },
        );
    });
}

fn restore_dialog(editor: &Editor, tab: &'static str) {
    let backups = editor.project.borrow().backups();
    if backups.is_empty() {
        editor.app.toast("There are no backups yet");
        return;
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    let g = widgets::group(
        &column,
        "",
        "The current file is backed up before restoring.",
    );
    let dialog = adw::Dialog::builder()
        .title("Restore configuration")
        .content_width(560)
        .content_height(480)
        .build();
    for backup in backups {
        let name = backup
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let row = widgets::row(&name, "");
        let a = editor.app.clone();
        let path = backup.clone();
        row.add_suffix(&widgets::button("View", "", move || {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let d = adw::Dialog::builder()
                .title("Backup")
                .content_width(640)
                .content_height(520)
                .build();
            let t = adw::ToolbarView::new();
            t.add_top_bar(&adw::HeaderBar::new());
            t.set_content(Some(&widgets::text_view_scroller(&text, 440)));
            d.set_child(Some(&t));
            d.present(Some(&a.window));
        }));
        let e = editor.clone();
        let d = dialog.clone();
        row.add_suffix(&widgets::button("Restore", "", move || {
            let result =
                TwaProject::load(&e.project.borrow().dir).and_then(|mut p| p.restore(&backup));
            match result {
                Ok(()) => {
                    d.close();
                    e.discard();
                    e.app.toast("Configuration restored");
                    e.show(tab);
                }
                Err(err) => widgets::error(&e.app, "Could not restore", &format!("{err:#}")),
            }
        }));
        g.add(&row);
    }
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&gtk::ScrolledWindow::builder().child(&column).build()));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(&editor.app.window));
}

fn raw_editor(app: &Rc<App>, id: &str, path: &std::path::Path) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let view = widgets::text_view(&text, true);
    view.set_wrap_mode(gtk::WrapMode::None);
    let scroll = widgets::scroller(&view, 420);
    let app2 = app.clone();
    let (path, id) = (path.to_path_buf(), id.to_string());
    let v = view.clone();
    widgets::form(
        app,
        "twa-manifest.json",
        "Save",
        |column| column.append(&scroll),
        move || {
            let json = parse_manifest(&widgets::view_text(&v)).map_err(|e| format!("{e:#}"))?;
            let dir = path.parent().ok_or("No project folder")?.to_path_buf();
            TwaProject { dir, json }
                .save()
                .map_err(|e| format!("{e:#}"))?;
            DRAFTS.with(|d| d.borrow_mut().remove(&id));
            app2.toast("Saved; the previous file was backed up");
            app2.reload();
            Ok(())
        },
    );
}

// ----- tabs ------------------------------------------------------------------

fn overview(editor: &Editor, column: &gtk::Box) {
    let app = &editor.app;
    let Some(entry) = app.registry.borrow().get(&editor.id).cloned() else {
        return;
    };
    let p = editor.project.borrow().clone();

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    head.append(&widgets::app_icon(&super::projects::icon_source(&p), 72));
    let names = gtk::Box::new(gtk::Orientation::Vertical, 4);
    names.set_valign(gtk::Align::Center);
    names.append(
        &gtk::Label::builder()
            .label(p.str("name"))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["title-2"])
            .build(),
    );
    names.append(
        &gtk::Label::builder()
            .label(p.str("packageId"))
            .xalign(0.0)
            .selectable(true)
            .css_classes(["dim-label"])
            .build(),
    );
    head.append(&names);
    column.append(&head);

    let g = widgets::group(column, "Overview", "");
    widgets::property(&g, "Website", &p.website_url());
    widgets::property(
        &g,
        "Current version",
        &format!("{} (code {})", p.version_name(), p.version_code()),
    );
    widgets::property(&g, "Location", &entry.dir.display().to_string());
    let history = app.history.borrow();
    let last = history.last_for(&entry.id);
    widgets::property(
        &g,
        "Last build",
        &last
            .map(|r| r.date.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "Never".into()),
    );
    widgets::property(
        &g,
        "Build status",
        match last {
            Some(r) if r.success => "Successful",
            Some(_) => "Failed",
            None => "Not built",
        },
    );
    drop(history);
    widgets::property(
        &g,
        "Signing configuration",
        &match p.key_path() {
            Some(path) => format!(
                "{} · alias {}{}",
                path.display(),
                p.key_alias(),
                if path.is_file() {
                    ""
                } else {
                    " · FILE MISSING"
                }
            ),
            None => "Not configured".into(),
        },
    );
    widgets::property(
        &g,
        "Digital Asset Links",
        &match entry.asset_links.checked {
            Some(when) => format!(
                "{} on {}",
                if entry.asset_links.verified {
                    "Verified"
                } else {
                    "Problems found"
                },
                when.format("%Y-%m-%d %H:%M")
            ),
            None => "Not checked".into(),
        },
    );
    if p.needs_update() {
        widgets::property(
            &g,
            "Android project",
            "Out of date: it will be regenerated before the next build",
        );
    }

    let flow = widgets::actions(column);
    let e = editor.clone();
    let build_button = widgets::button("Build", "", move || {
        e.show("build");
        build::start(&e.app, &e.id, BuildOptions::default());
    });
    build_button.add_css_class("suggested-action");
    flow.append(&build_button);
    let a = app.clone();
    let dir = entry.dir.clone();
    flow.append(&widgets::button("Open Folder", "", move || {
        widgets::open(&a, &dir.to_string_lossy());
    }));
    let e = editor.clone();
    flow.append(&widgets::button(
        "Rename…",
        "Name shown in BubbleDesk",
        move || {
            rename(&e);
        },
    ));
    let e = editor.clone();
    flow.append(&widgets::button("Duplicate…", "", move || duplicate(&e)));
    let e = editor.clone();
    flow.append(&widgets::button(
        "Export…",
        "Zip the project without keys or build output",
        move || export(&e),
    ));
    let e = editor.clone();
    flow.append(&widgets::button(
        if entry.archived {
            "Unarchive"
        } else {
            "Archive"
        },
        "Hide from the project list",
        move || {
            if let Some(entry) = e.app.registry.borrow_mut().get_mut(&e.id) {
                entry.archived = !entry.archived;
            }
            e.app.save_registry();
            e.show("overview");
        },
    ));
    let e = editor.clone();
    let remove = widgets::button("Remove…", "", move || remove_project(&e));
    remove.add_css_class("destructive-action");
    flow.append(&remove);
}

fn rename(editor: &Editor) {
    let current = editor
        .app
        .registry
        .borrow()
        .get(&editor.id)
        .map(|e| e.title())
        .unwrap_or_default();
    let row = adw::EntryRow::builder().title("Name").build();
    row.set_text(&current);
    let e = editor.clone();
    let r = row.clone();
    widgets::form(
        &editor.app,
        "Rename project",
        "Rename",
        |column| {
            widgets::group(
                column,
                "",
                "Changes the name in BubbleDesk only. The Android application name is on the General tab.",
            )
            .add(&row);
        },
        move || {
            if let Some(entry) = e.app.registry.borrow_mut().get_mut(&e.id) {
                let name = r.text().trim().to_string();
                entry.label = (!name.is_empty()).then_some(name);
            }
            e.app.save_registry();
            e.show("overview");
            Ok(())
        },
    );
}

fn duplicate(editor: &Editor) {
    let source = editor.project.borrow().dir.clone();
    let e = editor.clone();
    widgets::pick_folder(
        &editor.app,
        "Choose an empty folder for the copy",
        move |target| {
            let result = projects::duplicate(&source, &target)
                .and_then(|_| e.app.registry.borrow_mut().add(&target));
            match result {
                Ok(id) => {
                    e.app.save_registry();
                    e.app
                        .toast("Duplicated. Change the package ID if this is a different app.");
                    e.app.show(Page::Project(id, "general"));
                }
                Err(err) => widgets::error(&e.app, "Could not duplicate", &format!("{err:#}")),
            }
        },
    );
}

fn export(editor: &Editor) {
    let (source, name) = {
        let p = editor.project.borrow();
        (
            p.dir.clone(),
            format!("{}.zip", bubbledesk::util::safe_file_name(p.str("name"))),
        )
    };
    let app = editor.app.clone();
    widgets::save_file(&editor.app, "Export project", &name, move |target| {
        let a = app.clone();
        widgets::background(
            move || {
                // The save dialog already asked before replacing.
                projects::export_zip_replacing(&source, &target)?;
                anyhow::Ok(target)
            },
            move |result| match result {
                Ok(t) => a.toast(&format!(
                    "Exported {} (signing keys not included)",
                    t.display()
                )),
                Err(e) => widgets::error(&a, "Export failed", &format!("{e:#}")),
            },
        );
    });
}

fn remove_project(editor: &Editor) {
    let dir = editor.project.borrow().dir.clone();
    let delete = adw::SwitchRow::builder()
        .title("Also delete the project folder")
        .subtitle("Permanent. Refused if the folder contains a signing key.")
        .build();
    let e = editor.clone();
    let d = delete.clone();
    let path = dir.display().to_string();
    widgets::form(
        &editor.app,
        "Remove project",
        "Remove",
        |column| {
            widgets::group(
                column,
                "",
                &format!("Files in {path} are kept unless you choose otherwise."),
            )
            .add(&delete);
        },
        move || {
            if d.is_active() {
                if e.app.job.borrow().as_ref().is_some_and(|j| j.is_running()) {
                    return Err("Wait for the running task to finish first.".into());
                }
                let holds_key = e
                    .app
                    .keys
                    .borrow()
                    .iter()
                    .any(|k| k.path.starts_with(&dir) && k.path.is_file());
                if holds_key {
                    return Err("This folder contains a signing key listed in BubbleDesk. Move it somewhere safe first.".into());
                }
                projects::delete_files(&dir).map_err(|err| format!("{err:#}"))?;
            }
            e.discard();
            e.app.registry.borrow_mut().remove(&e.id);
            e.app.save_registry();
            e.app.show(Page::Projects);
            Ok(())
        },
    );
}

fn general(editor: &Editor, column: &gtk::Box) {
    let g = widgets::group(column, "Application", "");
    editor.text(&g, "Application name (up to 50 characters)", "name");
    editor.text(&g, "Short name on the launcher (up to 12)", "launcherName");
    editor.text(&g, "Android package ID", "packageId");
    widgets::property(
        &g,
        "Package ID note",
        "Changing it creates a different application as far as Android and Google Play are concerned.",
    );

    let bw = editor.bw.as_ref().map(|b| &b.capabilities);
    let g = widgets::group(column, "Display", "");
    let modes = wizard::display_options(bw);
    editor.choice(
        &g,
        "Display mode",
        "How much browser and system UI is shown",
        "display",
        &modes,
        "standalone",
    );
    let orientations = wizard::orientation_options(bw);
    editor.choice(
        &g,
        "Orientation",
        "Lock the screen orientation",
        "orientation",
        &orientations,
        "default",
    );
}

fn appearance(editor: &Editor, column: &gtk::Box) {
    let g = widgets::group(
        column,
        "Icons",
        "HTTP(S) URLs, or choose a local PNG or JPEG (copied into the project).",
    );
    for (title, key) in [
        ("Application icon", "iconUrl"),
        ("Maskable icon", "maskableIconUrl"),
        ("Monochrome icon", "monochromeIconUrl"),
    ] {
        if !editor.supports(key) {
            continue;
        }
        let p = editor.project.borrow();
        let preview_source = match p.local_icon(key) {
            Some((_, path)) => path.display().to_string(),
            None => p.str(key).to_string(),
        };
        let current = p.str(key).to_string();
        drop(p);
        let preview = widgets::app_icon(&preview_source, 32);
        let project = editor.project.clone();
        let row = widgets::entry(&g, title, &current, move |v| {
            project.borrow_mut().set_str(key, v.trim());
        });
        row.add_prefix(&preview);
        let e = editor.clone();
        row.add_suffix(&widgets::icon_button(
            "folder-open-symbolic",
            "Choose a local image",
            move || {
                let e2 = e.clone();
                widgets::pick_file(
                    &e.app,
                    "Choose an icon",
                    &["image/png", "image/jpeg"],
                    move |path| {
                        let result = {
                            let p = e2.project.borrow();
                            workflow::adopt_local_icon(&p, key, &path)
                        };
                        match result {
                            Ok(name) => {
                                // A placeholder URL; the real one is set while Bubblewrap runs.
                                e2.project
                                    .borrow_mut()
                                    .set_str(key, &format!("http://127.0.0.1/{name}"));
                                e2.show("appearance");
                            }
                            Err(err) => {
                                widgets::error(&e2.app, "Cannot use this icon", &format!("{err:#}"))
                            }
                        }
                    },
                );
            },
        ));
    }

    let g = widgets::group(column, "Colours", "");
    editor.colour(&g, "Theme / status bar colour", "themeColor");
    editor.colour(
        &g,
        "Theme / status bar colour (dark mode)",
        "themeColorDark",
    );
    editor.colour(&g, "Navigation bar colour", "navigationColor");
    editor.colour(
        &g,
        "Navigation bar colour (dark mode)",
        "navigationColorDark",
    );
    editor.colour(&g, "Navigation divider colour", "navigationDividerColor");
    editor.colour(
        &g,
        "Navigation divider colour (dark mode)",
        "navigationDividerColorDark",
    );
    editor.colour(&g, "Splash screen background", "backgroundColor");

    if editor.supports("splashScreenFadeOutDuration") {
        let g = widgets::group(column, "Splash screen", "");
        let spin = adw::SpinRow::with_range(0.0, 5000.0, 50.0);
        spin.set_title("Fade out duration (milliseconds)");
        spin.set_value(
            editor
                .project
                .borrow()
                .number("splashScreenFadeOutDuration")
                .unwrap_or(300) as f64,
        );
        let project = editor.project.clone();
        spin.connect_value_notify(move |s| {
            project
                .borrow_mut()
                .set("splashScreenFadeOutDuration", s.value() as u64);
        });
        g.add(&spin);
    }
}

fn website(editor: &Editor, column: &gtk::Box) {
    let g = widgets::group(column, "Website", "");
    editor.text(&g, "Host (without https://)", "host");
    editor.text(&g, "Start URL path", "startUrl");
    editor.text(&g, "Web app manifest URL", "webManifestUrl");
    editor.text(&g, "Full scope URL", "fullScopeUrl");

    let flow = widgets::actions(column);
    let e = editor.clone();
    flow.append(&widgets::button(
        "Refresh from Web Manifest…",
        "Read name, colours, icons and start URL from the website",
        move || refresh_from_manifest(&e),
    ));
}

fn refresh_from_manifest(editor: &Editor) {
    let url = editor.project.borrow().str("webManifestUrl").to_string();
    if url.is_empty() {
        editor.app.toast("Enter the web app manifest URL first");
        return;
    }
    editor.app.toast("Downloading the manifest…");
    let e = editor.clone();
    widgets::background(
        move || bubbledesk::pwa::discovery::load_manifest(&url),
        move |result| match result {
            Ok(m) => {
                let mut changes: Vec<(&str, String)> = vec![
                    ("name", m.name().to_string()),
                    ("launcherName", m.short_name()),
                    ("startUrl", m.start_path()),
                ];
                for (key, field) in [
                    ("themeColor", "theme_color"),
                    ("backgroundColor", "background_color"),
                ] {
                    if let Ok(c) = validation::normalize_color(m.str(field)) {
                        changes.push((key, c));
                    }
                }
                let local: Vec<&str> = {
                    let p = e.project.borrow();
                    ICON_FIELDS
                        .into_iter()
                        .filter(|f| p.local_icon(f).is_some())
                        .collect()
                };
                for (key, purpose, size) in [
                    ("iconUrl", "any", 512),
                    ("maskableIconUrl", "maskable", 512),
                    ("monochromeIconUrl", "monochrome", 48),
                ] {
                    if let (Some(icon), false) = (m.best_icon(purpose, size), local.contains(&key))
                    {
                        changes.push((key, icon.url.to_string()));
                    }
                }
                {
                    let p = e.project.borrow();
                    changes.retain(|(k, v)| !v.is_empty() && p.str(k) != v);
                }
                if changes.is_empty() {
                    e.app
                        .toast("The configuration already matches the manifest");
                    return;
                }
                let summary = changes
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let e2 = e.clone();
                widgets::confirm(
                    &e.app,
                    "Apply values from the manifest?",
                    &summary,
                    "Apply",
                    false,
                    move || {
                        for (k, v) in &changes {
                            e2.project.borrow_mut().set_str(k, v);
                        }
                        e2.app.toast("Applied — remember to save");
                        e2.show("website");
                    },
                );
            }
            Err(err) => widgets::error(&e.app, "Invalid web manifest", &format!("{err:#}")),
        },
    );
}

fn features(editor: &Editor, column: &gtk::Box) {
    if editor.bw.is_none() {
        widgets::group(
            column,
            "Bubblewrap not found",
            "Only options already present in the file are shown. Install Bubblewrap to see everything it supports.",
        );
    }
    let g = widgets::group(column, "Android integration", "");
    editor.toggle(
        &g,
        "Notification delegation",
        "Show the site's web push notifications as Android notifications",
        "enableNotifications",
        false,
    );
    editor.toggle(
        &g,
        "Site settings shortcut",
        "Long pressing the icon offers a shortcut to the site's settings",
        "enableSiteSettingsShortcut",
        true,
    );
    let capabilities = editor.bw.as_ref().map(|b| b.capabilities.clone());
    for (name, title, help) in wizard::FEATURES {
        if !capabilities
            .as_ref()
            .is_some_and(|c| c.supports_feature(name))
        {
            continue;
        }
        let current = editor.project.borrow().feature_enabled(name);
        let project = editor.project.clone();
        widgets::switch(&g, title, help, current, move |v| {
            project.borrow_mut().set_feature(name, v);
        });
    }
    editor.toggle(
        &g,
        "ChromeOS only",
        "Prevent installation on non-ChromeOS devices",
        "isChromeOSOnly",
        false,
    );
    editor.toggle(
        &g,
        "Meta Quest",
        "Build for Meta Quest devices",
        "isMetaQuest",
        false,
    );

    let g = widgets::group(column, "Behaviour", "");
    editor.choice(
        &g,
        "Fallback when TWA is unavailable",
        "Custom Tabs shows browser UI; WebView renders inside the app and needs the INTERNET permission",
        "fallbackType",
        &[
            ("customtabs".into(), "Custom Tabs".into()),
            ("webview".into(), "WebView".into()),
        ],
        "customtabs",
    );
    editor.choice(
        &g,
        "Launch handler",
        "Which window handles a new launch",
        "launchHandlerClientMode",
        &wizard::launch_options(),
        "",
    );
    if editor.supports("minSdkVersion") {
        let spin = adw::SpinRow::with_range(19.0, 40.0, 1.0);
        spin.set_title("Minimum Android API level");
        spin.set_subtitle("Builds currently need 24 (Android 7.0) or higher");
        spin.set_value(
            editor
                .project
                .borrow()
                .number("minSdkVersion")
                .unwrap_or(21) as f64,
        );
        let project = editor.project.clone();
        spin.connect_value_notify(move |s| {
            project.borrow_mut().set("minSdkVersion", s.value() as u64);
        });
        g.add(&spin);
    }

    if editor.supports("additionalTrustedOrigins") {
        let g = widgets::group(
            column,
            "Additional trusted origins",
            "Other hosts opened without browser UI, separated by commas. Each needs its own assetlinks.json.",
        );
        let current = editor
            .project
            .borrow()
            .json
            .get("additionalTrustedOrigins")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let project = editor.project.clone();
        widgets::entry(&g, "Hosts", &current, move |v| {
            let list: Vec<Value> = v
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Value::from)
                .collect();
            project.borrow_mut().set("additionalTrustedOrigins", list);
        });
    }

    for (key, title, help) in wizard::JSON_OPTIONS {
        if !editor.supports(key) {
            continue;
        }
        let g = widgets::group(column, title, help);
        let current = editor
            .project
            .borrow()
            .json
            .get(key)
            .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
            .unwrap_or_default();
        let row = widgets::row(
            "JSON value",
            if current.is_empty() {
                "Not set"
            } else {
                "Configured"
            },
        );
        let e = editor.clone();
        row.add_suffix(&widgets::button("Edit…", "", move || {
            let e2 = e.clone();
            wizard::edit_json(&e.app, title, key, &current, move |value| {
                match value {
                    Some(v) => e2.project.borrow_mut().set(key, v),
                    None => {
                        e2.project.borrow_mut().json.remove(key);
                    }
                }
                e2.show("features");
            });
        }));
        g.add(&row);
    }
}

fn signing_tab(editor: &Editor, column: &gtk::Box) {
    let p = editor.project.borrow().clone();
    let g = widgets::group(
        column,
        "Signing key",
        "Updates of an installed app must be signed with the same key. Keep backups.",
    );
    widgets::property(
        &g,
        "Keystore",
        &p.key_path()
            .map(|k| k.display().to_string())
            .unwrap_or_default(),
    );
    widgets::property(&g, "Key alias", p.key_alias());

    let flow = widgets::actions(column);
    let e = editor.clone();
    flow.append(&widgets::button("Choose Another Key…", "", move || {
        let e2 = e.clone();
        signing::choose_key(&e.app, move |record| {
            let e3 = e2.clone();
            widgets::confirm(
                &e2.app,
                "Change the signing key?",
                "An app signed with a different key cannot update existing installations, and Google Play may reject it. Digital Asset Links must list the new fingerprint.",
                "Change Key",
                true,
                move || {
                    e3.project
                        .borrow_mut()
                        .set_signing_key(&record.path, &record.alias);
                    if let Some(entry) = e3.app.registry.borrow_mut().get_mut(&e3.id) {
                        entry.signing_key = Some(record.id.clone());
                    }
                    e3.app.save_registry();
                    e3.show("signing");
                    e3.app.toast("Key selected — save to apply");
                },
            );
        });
    }));
    if let Some(path) = p.key_path().filter(|k| k.is_file()) {
        let a = editor.app.clone();
        let alias = p.key_alias().to_string();
        let k = path.clone();
        flow.append(&widgets::button("Verify Passwords", "", move || {
            signing::verify(&a, &k, &alias);
        }));
        let a = editor.app.clone();
        let alias = p.key_alias().to_string();
        flow.append(&widgets::button("Add to Key Manager", "", move || {
            signing::ensure_record(&a, &path, &alias);
            a.toast("Listed on the Signing Keys page");
        }));
    }
}

fn version_tab(editor: &Editor, column: &gtk::Box) {
    let p = editor.project.borrow().clone();
    let disk = TwaProject::load(&p.dir).unwrap_or_else(|_| p.clone());
    let g = widgets::group(
        column,
        "Version",
        &format!(
            "Saved: {} (code {})",
            disk.version_name(),
            disk.version_code()
        ),
    );
    let warning = widgets::row("Version code check", "");
    let highest = editor.app.history.borrow().highest_built_code(&editor.id);
    let update_warning: Rc<dyn Fn(u64)> = {
        let warning = warning.clone();
        Rc::new(move |code| match versions::code_warning(code, highest) {
            // Rebuilding the saved release is only worth a mention.
            Some(text) => {
                warning.set_subtitle(&text);
                warning.set_visible(true);
            }
            None => warning.set_visible(false),
        })
    };

    let project = editor.project.clone();
    let name = widgets::entry(&g, "Version name", p.version_name(), move |v| {
        let mut p = project.borrow_mut();
        let code = p.version_code();
        p.set_version(v.trim(), code);
    });
    let code = adw::SpinRow::with_range(1.0, validation::MAX_VERSION_CODE as f64, 1.0);
    code.set_title("Version code");
    code.set_value(p.version_code() as f64);
    let project = editor.project.clone();
    let check = update_warning.clone();
    code.connect_value_notify(move |s| {
        let mut p = project.borrow_mut();
        let name = p.version_name().to_string();
        p.set_version(&name, s.value() as u64);
        check(s.value() as u64);
    });
    g.add(&code);
    g.add(&warning);
    update_warning(p.version_code());

    let flow = widgets::actions(column);
    for (label, part) in [
        ("Major +1", versions::Part::Major),
        ("Minor +1", versions::Part::Minor),
        ("Patch +1", versions::Part::Patch),
    ] {
        let (name, code, disk_code) = (name.clone(), code.clone(), disk.version_code());
        flow.append(&widgets::button(
            label,
            "Also raises the version code once",
            move || {
                name.set_text(&versions::bump(&name.text(), part));
                code.set_value((disk_code + 1) as f64);
            },
        ));
    }
    let c = code.clone();
    flow.append(&widgets::button("Code +1", "", move || {
        c.set_value(c.value() + 1.0)
    }));

    let notes_group = widgets::group(
        column,
        "Release notes",
        "Stored in BubbleDesk with each build.",
    );
    let notes = widgets::text_view(
        &editor
            .app
            .registry
            .borrow()
            .get(&editor.id)
            .map(|e| e.release_notes.clone())
            .unwrap_or_default(),
        true,
    );
    notes.set_monospace(false);
    notes_group.add(&widgets::scroller(&notes, 110));
    let e = editor.clone();
    notes.buffer().connect_changed(move |b| {
        let text = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
        if let Some(entry) = e.app.registry.borrow_mut().get_mut(&e.id) {
            entry.release_notes = text;
        }
        e.app.save_registry();
    });

    let flow = widgets::actions(column);
    let e = editor.clone();
    let release = widgets::button("Save and Build New Release", "", move || {
        if e.save() {
            e.show("build");
            build::start(&e.app, &e.id, BuildOptions::default());
        }
    });
    release.add_css_class("suggested-action");
    flow.append(&release);

    let history = widgets::group(column, "Version history", "");
    let list = editor
        .app
        .registry
        .borrow()
        .get(&editor.id)
        .map(|e| e.versions.clone())
        .unwrap_or_default();
    for v in list.iter().rev() {
        history.add(&widgets::row(
            &format!("{} (code {})", v.name, v.code),
            &format!(
                "{}{}{}",
                v.date.format("%Y-%m-%d"),
                if v.notes.is_empty() { "" } else { "\n" },
                v.notes
            ),
        ));
    }
}

fn build_tab(editor: &Editor, column: &gtk::Box) {
    let p = editor.project.borrow().clone();
    if editor.dirty() {
        widgets::group(
            column,
            "Unsaved changes",
            "Builds use the saved configuration.",
        );
    }
    let g = widgets::group(
        column,
        "Build",
        "bubblewrap build produces both a signed APK (for devices) and an Android App Bundle (for Google Play).",
    );
    widgets::property(
        &g,
        "Version",
        &format!("{} (code {})", p.version_name(), p.version_code()),
    );
    let unsigned = adw::SwitchRow::builder()
        .title("Skip signing")
        .subtitle("--skipSigning: unsigned packages cannot be installed or published")
        .build();
    g.add(&unsigned);
    let skip_validation = adw::SwitchRow::builder()
        .title("Skip PWA validation")
        .subtitle("--skipPwaValidation")
        .build();
    g.add(&skip_validation);

    let flow = widgets::actions(column);
    let (e, u, s) = (editor.clone(), unsigned.clone(), skip_validation.clone());
    let build_button = widgets::button("Build APK and AAB", "", move || {
        build::start(
            &e.app,
            &e.id,
            BuildOptions {
                skip_signing: u.is_active(),
                skip_pwa_validation: s.is_active(),
                extra_args: Vec::new(),
            },
        );
    });
    build_button.add_css_class("suggested-action");
    flow.append(&build_button);
    let e = editor.clone();
    flow.append(&widgets::button(
        "Update Android Project",
        "bubblewrap update",
        move || regenerate(&e.app, &e.id),
    ));

    let records: Vec<_> = editor
        .app
        .history
        .borrow()
        .records
        .iter()
        .filter(|r| r.project_id == editor.id)
        .cloned()
        .collect();
    if let Some(latest) = records.iter().find(|r| r.success) {
        build::artifact_groups(&editor.app, latest, column);
    }
    let history = widgets::group(column, "Previous builds", "");
    if records.is_empty() {
        history.add(&widgets::row("No builds yet", ""));
    }
    for record in records.into_iter().take(10) {
        history.add(&build::record_row(&editor.app, record));
    }
}

fn run_in_project(editor: &Editor, title: &str, spec: CommandSpec, interactive: bool) {
    job::run(
        &editor.app,
        title,
        interactive,
        move |ctx| {
            ctx.line(format!("$ {}", spec.preview()));
            let out = runner::run_pty(&spec, ctx, &mut runner::ManualResponder)?;
            if !out.success() && !interactive {
                anyhow::bail!("exit code {}", out.code);
            }
            Ok(())
        },
        |app, _, _| app.reload(),
    );
}

fn advanced(editor: &Editor, column: &gtk::Box, advanced_mode: bool) {
    let app = &editor.app;
    if !advanced_mode {
        let g = widgets::group(
            column,
            "Advanced mode is off",
            "It shows command previews, custom arguments, a project terminal and Gradle tools.",
        );
        let a = app.clone();
        let e = editor.clone();
        let row = widgets::row("Enable advanced mode", "");
        row.add_suffix(&widgets::button("Enable", "", move || {
            a.settings.borrow_mut().advanced_mode = true;
            a.save_settings();
            e.show("advanced");
        }));
        g.add(&row);
        return;
    }
    let dir = editor.project.borrow().dir.clone();
    widgets::group(
        column,
        "Generated files may be overwritten",
        "Anything you edit under app/ or in the Gradle files is replaced the next time Bubblewrap updates the project. Lasting settings belong in twa-manifest.json.",
    );

    if let Some(bw) = editor.bw.clone() {
        let g = widgets::group(
            column,
            "Build command",
            "Passwords are passed in the environment and never appear here.",
        );
        let args = adw::EntryRow::builder()
            .title("Extra arguments for bubblewrap build")
            .build();
        g.add(&args);
        let preview = widgets::row("Command", "");
        g.add(&preview);
        let make: Rc<dyn Fn() -> anyhow::Result<(BuildOptions, String)>> = {
            let (bw, dir, args) = (bw.clone(), dir.clone(), args.clone());
            Rc::new(move || {
                let options = BuildOptions {
                    extra_args: bubbledesk::util::split_args(&args.text())?,
                    ..Default::default()
                };
                let text = bw.build(&dir, &options)?.preview();
                Ok((options, text))
            })
        };
        let show: Rc<dyn Fn()> = {
            let (make, preview) = (make.clone(), preview.clone());
            Rc::new(move || match make() {
                Ok((_, text)) => preview.set_subtitle(&text),
                Err(e) => preview.set_subtitle(&e.to_string()),
            })
        };
        show();
        let s = show.clone();
        args.connect_changed(move |_| s());
        let (a, pr) = (app.clone(), preview.clone());
        preview.add_suffix(&widgets::icon_button(
            "edit-copy-symbolic",
            "Copy command",
            move || {
                widgets::copy(&a, &pr.subtitle().unwrap_or_default());
            },
        ));
        let flow = widgets::actions(column);
        let e = editor.clone();
        flow.append(&widgets::button("Run This Build", "", move || {
            match make() {
                Ok((options, _)) => build::start(&e.app, &e.id, options),
                Err(err) => widgets::error(&e.app, "Invalid arguments", &err.to_string()),
            }
        }));
        let e = editor.clone();
        let (bw2, d2) = (bw.clone(), dir.clone());
        flow.append(&widgets::button(
            "Merge Web Manifest",
            "bubblewrap merge: copy web manifest changes into twa-manifest.json",
            move || merge(&e, &bw2, &d2),
        ));
    }

    let g = widgets::group(
        column,
        "Environment variables",
        "NAME=value, one per line. Applied to every Bubblewrap command. Do not put passwords here.",
    );
    let current = app
        .settings
        .borrow()
        .custom_env
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n");
    let env_view = widgets::text_view(&current, true);
    g.add(&widgets::scroller(&env_view, 90));
    let flow = widgets::actions(column);
    let a = app.clone();
    flow.append(&widgets::button(
        "Save Environment",
        "",
        move || match super::settings::parse_env(&widgets::view_text(&env_view)) {
            Ok(map) => {
                a.settings.borrow_mut().custom_env = map;
                a.save_settings();
                a.refresh_tools(|| {});
                a.toast("Environment saved");
            }
            Err(e) => widgets::error(&a, "Invalid environment", &e),
        },
    ));

    let g = widgets::group(column, "Tools", "");
    let tool = |title: &str, help: &str, label: &str, action: Box<dyn Fn()>| {
        let row = widgets::row(title, help);
        row.add_suffix(&widgets::button(label, "", action));
        g.add(&row);
    };
    let e = editor.clone();
    let d = dir.clone();
    tool(
        "Project terminal",
        "Your shell in the project folder",
        "Open",
        Box::new(move || {
            let spec = CommandSpec::new(bubbledesk::platform::user_shell()).cwd(&d);
            run_in_project(&e, "Project terminal", spec, true);
        }),
    );
    for (title, arguments) in [
        (
            "Gradle: assemble release",
            vec!["assembleRelease", "--stacktrace", "--console=plain"],
        ),
        ("Gradle: list tasks", vec!["tasks", "--console=plain"]),
    ] {
        let e = editor.clone();
        let d = dir.clone();
        tool(
            title,
            "Runs ./gradlew with full output",
            "Run",
            Box::new(move || {
                let gradlew = d.join("gradlew");
                if !gradlew.is_file() {
                    e.app.toast("Generate the Android project first");
                    return;
                }
                let mut spec = CommandSpec::new(gradlew).args(arguments.clone()).cwd(&d);
                spec.env = e.app.settings.borrow().custom_env.clone();
                let tools = e.app.tools.borrow();
                if let Some(jdk) = &tools.jdk {
                    spec.env
                        .insert("JAVA_HOME".into(), jdk.display().to_string());
                }
                if let Some(sdk) = &tools.android_sdk {
                    spec.env
                        .insert("ANDROID_HOME".into(), sdk.display().to_string());
                }
                drop(tools);
                run_in_project(&e, title, spec, false);
            }),
        );
    }
    let a = app.clone();
    let d = dir.clone();
    tool(
        "Android project folder",
        "Open in the file manager",
        "Open",
        Box::new(move || widgets::open(&a, &d.to_string_lossy())),
    );
    for (title, studio) in [("Android Studio", true), ("External code editor", false)] {
        let a = app.clone();
        let d = dir.clone();
        tool(
            title,
            "Configured on the Settings page",
            "Open",
            Box::new(move || {
                let configured = {
                    let s = a.settings.borrow();
                    if studio {
                        s.android_studio.clone()
                    } else {
                        s.code_editor.clone()
                    }
                };
                open_with(&a, &configured, studio, &d);
            }),
        );
    }
}

fn open_with(app: &Rc<App>, configured: &str, studio: bool, dir: &std::path::Path) {
    let candidates: &[&str] = if studio {
        &["studio", "android-studio", "studio.sh"]
    } else {
        &["code", "codium", "gnome-text-editor"]
    };
    let words = bubbledesk::util::split_args(configured).unwrap_or_default();
    let (program, args) = match words.split_first() {
        Some((first, rest)) => (std::path::PathBuf::from(first), rest.to_vec()),
        None => match candidates
            .iter()
            .find_map(|c| bubbledesk::dependencies::find_on_path(c))
        {
            Some(p) => (p, Vec::new()),
            None => {
                widgets::error(
                    app,
                    "No program found",
                    "Set its path on the Settings page.",
                );
                return;
            }
        },
    };
    match std::process::Command::new(&program)
        .args(args)
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => bubbledesk::platform::reap(child),
        Err(e) => widgets::error(
            app,
            "Could not start it",
            &format!("{}: {e}", program.display()),
        ),
    }
}

fn merge(editor: &Editor, bw: &Bubblewrap, dir: &std::path::Path) {
    if editor.dirty() {
        editor.app.toast("Save or discard your changes first");
        return;
    }
    let spec = match bw.command("merge") {
        Ok(s) => s.arg("--skipVersionUpgrade").cwd(dir),
        Err(e) => {
            widgets::error(&editor.app, "Not supported", &e.to_string());
            return;
        }
    };
    let before = editor.project.borrow().clone();
    let known = bw.capabilities.manifest_keys.clone();
    let e = editor.clone();
    job::run(
        &editor.app,
        "bubblewrap merge",
        false,
        move |ctx| {
            before.backup()?;
            let out = runner::run_pty(&spec, ctx, &mut runner::ManualResponder)?;
            if !out.success() {
                anyhow::bail!("bubblewrap merge failed with exit code {}", out.code);
            }
            let mut after = TwaProject::load(&before.dir)?;
            after.restore_unknown(&before.json, &known);
            // Chosen local images are not replaced by the website's icons.
            for field in ICON_FIELDS {
                if before.local_icon(field).is_some() {
                    after.set_str(field, before.str(field));
                }
            }
            after.save()
        },
        move |app, result, report| {
            if let Err(err) = result {
                if !report.cancelled {
                    widgets::error(app, "Merge failed", &format!("{err:#}"));
                }
            }
            e.discard();
            app.reload();
        },
    );
}
