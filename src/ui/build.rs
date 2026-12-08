//! Starting builds, recording their results and the Build History page.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use chrono::Local;

use bubbledesk::bubblewrap::cli::BuildOptions;
use bubbledesk::bubblewrap::project::TwaProject;
use bubbledesk::bubblewrap::workflow::{self, BuildOutputs};
use bubbledesk::builds::{export_release, Artifact, Record};
use bubbledesk::credentials::{self, KeyPasswords};
use bubbledesk::projects::{new_id, versions};
use bubbledesk::util::{human_size, safe_file_name};

use super::{job, signing, widgets, App, Page};

/// Obtain the passwords of a keystore: from the keyring, or by asking.
pub fn with_passwords(
    app: &Rc<App>,
    key_path: &Path,
    alias: &str,
    then: impl FnOnce(KeyPasswords) + 'static,
) {
    let record = signing::record_for(app, key_path, alias);
    if let Some(passwords) = record.as_ref().and_then(|r| credentials::load(&r.id)) {
        then(passwords);
        return;
    }
    type Rows = (adw::PasswordEntryRow, adw::PasswordEntryRow, adw::SwitchRow);
    let rows: Rc<RefCell<Option<Rows>>> = Rc::default();
    let built = rows.clone();
    let then = RefCell::new(Some(then));
    let path = key_path.to_path_buf();
    let alias = alias.to_string();
    let app2 = app.clone();
    let description = format!("Keystore {}\nKey alias {alias}", path.display());
    widgets::form(
        app,
        "Signing passwords",
        "Continue",
        |column| {
            let g = widgets::group(column, "", &description);
            let store = widgets::password(&g, "Keystore password");
            let key = widgets::password(&g, "Key password (empty if the same)");
            let remember = adw::SwitchRow::builder()
                .title("Remember in the system keyring")
                .subtitle("Passwords are never written to project or settings files")
                .build();
            g.add(&remember);
            *built.borrow_mut() = Some((store, key, remember));
        },
        move || {
            let guard = rows.borrow();
            let (store, key, remember) = guard.as_ref().ok_or("Internal error")?;
            let store = store.text().to_string();
            if store.is_empty() {
                return Err("Enter the keystore password.".into());
            }
            let key = key.text().to_string();
            let passwords = KeyPasswords {
                key: if key.is_empty() { store.clone() } else { key },
                store,
            };
            if remember.is_active() {
                let id = signing::ensure_record(&app2, &path, &alias);
                if let Err(e) = credentials::store(&id, &passwords) {
                    app2.toast(&format!("{e:#}"));
                }
            }
            if let Some(f) = then.borrow_mut().take() {
                f(passwords);
            }
            Ok(())
        },
    );
}

/// Build the project's APK and App Bundle.
pub fn start(app: &Rc<App>, project_id: &str, options: BuildOptions) {
    let project_id = project_id.to_string();
    app.with_tools(move |app| {
        let Some(dir) = app
            .registry
            .borrow()
            .get(&project_id)
            .map(|e| e.dir.clone())
        else {
            return;
        };
        let project = match TwaProject::load(&dir) {
            Ok(p) => p,
            Err(e) => {
                widgets::error(app, "Cannot read the project", &format!("{e:#}"));
                return;
            }
        };
        if app.bubblewrap().is_none() {
            return;
        }
        let highest = app.history.borrow().highest_built_code(&project_id);
        let app2 = app.clone();
        let id = project_id.clone();
        let proceed = move || {
            if options.skip_signing {
                run(&app2, &id, None, options);
                return;
            }
            let Some(key) = project.key_path() else {
                widgets::error(
                    &app2,
                    "Missing signing key",
                    "Choose a signing key on the project's Signing tab.",
                );
                return;
            };
            if !key.is_file() {
                widgets::error(
                    &app2,
                    "Missing signing key",
                    &format!("{} does not exist.", key.display()),
                );
                return;
            }
            let (app3, id) = (app2.clone(), id.clone());
            with_passwords(&app2, &key, project.key_alias(), move |pw| {
                run(&app3, &id, Some(pw), options);
            });
        };
        let code = TwaProject::load(&dir)
            .map(|p| p.version_code())
            .unwrap_or(1);
        match versions::code_warning(code, highest) {
            Some(warning) => widgets::confirm(
                app,
                "Check the version code",
                &warning,
                "Build Anyway",
                false,
                proceed,
            ),
            None => proceed(),
        }
    });
}

struct Finished {
    outputs: BuildOutputs,
    apk: Option<Artifact>,
    aab: Option<Artifact>,
}

fn run(app: &Rc<App>, project_id: &str, passwords: Option<KeyPasswords>, options: BuildOptions) {
    let Some(bw) = app.bubblewrap() else { return };
    let Some(entry) = app.registry.borrow().get(project_id).cloned() else {
        return;
    };
    let Ok(project) = TwaProject::load(&entry.dir) else {
        return;
    };
    let name = entry.title();
    let (version, code) = (project.version_name().to_string(), project.version_code());
    let release_dir = match &app.settings.borrow().default_output_dir {
        Some(dir) => dir.join(safe_file_name(&name)),
        None => entry.dir.join("releases"),
    };
    let dir = entry.dir.clone();
    let work_name = name.clone();
    // Unsigned packages must not pass for releases.
    let work_version = if options.skip_signing {
        format!("{version}-unsigned")
    } else {
        version.clone()
    };
    // The configuration as it is now; it may be edited while the build runs.
    let used_config = project.to_text();
    let project_id = project_id.to_string();
    job::run(
        app,
        &format!("Build {name} {version} ({code})"),
        false,
        move |ctx| {
            let outputs = workflow::build_project(&bw, &dir, passwords.as_ref(), &options, ctx)?;
            // Bubblewrap overwrites its outputs, so keep a copy of each release.
            ctx.step("Saving the release files");
            let keep = |p: &Option<PathBuf>| -> anyhow::Result<Option<Artifact>> {
                p.as_ref()
                    .map(|p| {
                        let copy =
                            export_release(p, &release_dir, &work_name, &work_version, code)?;
                        Artifact::read(&copy)
                    })
                    .transpose()
            };
            let apk = keep(&outputs.apk)?;
            let aab = keep(&outputs.aab)?;
            Ok(Finished { outputs, apk, aab })
        },
        move |app, result, report| {
            let id = new_id();
            let logs = app.dirs.logs_dir();
            let log = logs.join(format!("{id}.log"));
            let log = bubbledesk::util::atomic_write(&log, report.lines.join("\n").as_bytes())
                .is_ok()
                .then_some(log);
            let config = logs.join(format!("{id}.twa-manifest.json"));
            let config = bubbledesk::util::atomic_write(&config, used_config.as_bytes())
                .is_ok()
                .then_some(config);
            let mut record = Record {
                id: id.clone(),
                project_id: project_id.clone(),
                project_name: name.clone(),
                version_name: version.clone(),
                version_code: code,
                date: Local::now(),
                duration_secs: report.seconds,
                release_notes: entry.release_notes.clone(),
                log,
                config,
                ..Default::default()
            };
            let message = match &result {
                Ok(done) => {
                    record.success = true;
                    record.apk = done.apk.clone();
                    record.aab = done.aab.clone();
                    format!("{name} {version} built successfully")
                }
                Err(e) => {
                    record.error = if report.cancelled {
                        "Cancelled".into()
                    } else {
                        format!("{e:#}")
                    };
                    format!("{name} {version}: build failed")
                }
            };
            // A cancelled build is neither a success nor a failure.
            if !report.cancelled {
                {
                    let mut history = app.history.borrow_mut();
                    history.add(record.clone());
                    history.apply_retention(app.settings.borrow().log_retention);
                }
                app.save_history();
                if result.is_ok() {
                    if let Some(e) = app.registry.borrow_mut().get_mut(&project_id) {
                        let notes = e.release_notes.clone();
                        e.record_version(&version, code, &notes);
                    }
                    app.save_registry();
                }
                if app.settings.borrow().build_notifications {
                    let n = gtk::gio::Notification::new("BubbleDesk");
                    n.set_body(Some(&message));
                    app.application.send_notification(Some("build"), &n);
                }
            }
            app.reload();
            match result {
                Ok(done) => show_result(app, &record, &done.outputs),
                Err(e) if !report.cancelled => {
                    widgets::error(app, "Build failed", &format!("{e:#}"))
                }
                Err(_) => {}
            }
        },
    );
}

fn show_result(app: &Rc<App>, record: &Record, outputs: &BuildOutputs) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 14);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    artifact_groups(app, record, &column);
    let originals = [&outputs.apk, &outputs.aab]
        .into_iter()
        .flatten()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let g = widgets::group(&column, "Bubblewrap output files", "");
    widgets::property(&g, "Generated", &originals);
    let dialog = adw::Dialog::builder()
        .title("Build succeeded")
        .content_width(640)
        .content_height(560)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&gtk::ScrolledWindow::builder().child(&column).build()));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(&app.window));
}

/// One group per package with every action on it.
pub fn artifact_groups(app: &Rc<App>, record: &Record, parent: &gtk::Box) {
    for (kind, artifact) in [("APK", &record.apk), ("App Bundle (AAB)", &record.aab)] {
        let Some(artifact) = artifact else { continue };
        let g = widgets::group(parent, kind, "");
        let path = artifact.path.clone();
        let exists = path.is_file();
        widgets::property(&g, "File", &path.display().to_string());
        widgets::property(
            &g,
            "Size",
            &if exists {
                human_size(artifact.size)
            } else {
                "File no longer exists".into()
            },
        );
        widgets::property(&g, "SHA-256", &artifact.sha256);
        let buttons = gtk::Box::new(gtk::Orientation::Vertical, 0);
        buttons.set_margin_top(8);
        let flow = widgets::actions(&buttons);
        let a = app.clone();
        let p = path.clone();
        flow.append(&widgets::button("Open Folder", "", move || {
            if let Some(dir) = p.parent() {
                widgets::open(&a, &dir.to_string_lossy());
            }
        }));
        let a = app.clone();
        let p = path.clone();
        flow.append(&widgets::button("Copy Path", "", move || {
            widgets::copy(&a, &p.to_string_lossy());
        }));
        if exists {
            let a = app.clone();
            let p = path.clone();
            flow.append(&widgets::button(
                "Export…",
                "Copy to another folder",
                move || {
                    export(&a, &p);
                },
            ));
            let a = app.clone();
            let p = path.clone();
            let expected = artifact.sha256.clone();
            flow.append(&widgets::button(
                "Verify Checksum",
                "Recalculate SHA-256 and compare",
                move || verify_checksum(&a, p.clone(), expected.clone()),
            ));
            let a = app.clone();
            let p = path.clone();
            flow.append(&widgets::button("File Information", "", move || {
                file_info(&a, &p);
            }));
            if kind == "APK" {
                let a = app.clone();
                let p = path.clone();
                flow.append(&widgets::button("Install on Device…", "", move || {
                    super::devices::install_on_device(&a, p.clone());
                }));
            }
        }
        parent.append(&buttons);
    }
}

fn export(app: &Rc<App>, source: &Path) {
    let name = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let app2 = app.clone();
    let source = source.to_path_buf();
    widgets::pick_folder(app, "Export to folder", move |dir| {
        // Existing files are never replaced.
        let target = bubbledesk::util::unused_path(&dir.join(&name));
        match std::fs::copy(&source, &target) {
            Ok(_) => app2.toast(&format!("Exported to {}", target.display())),
            Err(e) => widgets::error(&app2, "Export failed", &e.to_string()),
        }
    });
}

fn verify_checksum(app: &Rc<App>, path: PathBuf, expected: String) {
    let app = app.clone();
    widgets::background(
        move || bubbledesk::util::sha256_file(&path),
        move |result| match result {
            Ok(sum) if sum == expected => app.toast("Checksum matches the recorded value"),
            Ok(sum) => widgets::error(
                &app,
                "Checksum differs",
                &format!("The file changed after it was built.\nNow: {sum}\nThen: {expected}"),
            ),
            Err(e) => widgets::error(&app, "Could not read the file", &format!("{e:#}")),
        },
    );
}

fn file_info(app: &Rc<App>, path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let modified = meta
        .modified()
        .ok()
        .map(|t| {
            chrono::DateTime::<Local>::from(t)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default();
    let body = format!(
        "{}\n\nSize: {} ({} bytes)\nModified: {modified}",
        path.display(),
        human_size(meta.len()),
        meta.len()
    );
    let dialog = adw::AlertDialog::new(Some("File information"), Some(&body));
    dialog.add_response("close", "Close");
    dialog.present(Some(&app.window));
}

// ----- history -------------------------------------------------------------

pub fn history_page(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    if app.history.borrow().records.is_empty() {
        return adw::StatusPage::builder()
            .icon_name("document-open-recent-symbolic")
            .title("No builds yet")
            .description("Builds you run are listed here with their logs and files.")
            .build()
            .upcast();
    }
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search by project, version or date")
        .hexpand(true)
        .build();
    let filter = gtk::DropDown::from_strings(&["All builds", "Successful", "Failed"]);
    controls.append(&search);
    controls.append(&filter);
    column.append(&controls);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    column.append(&list);

    let app = app.clone();
    let fill: Rc<dyn Fn()> = {
        let (list, search, filter) = (list.clone(), search.clone(), filter.clone());
        Rc::new(move || {
            list.remove_all();
            let success = match filter.selected() {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            };
            let records: Vec<Record> = app
                .history
                .borrow()
                .filter(&search.text(), success)
                .into_iter()
                .take(300)
                .cloned()
                .collect();
            for record in records {
                list.append(&record_row(&app, record));
            }
        })
    };
    fill();
    let f = fill.clone();
    search.connect_search_changed(move |_| f());
    filter.connect_selected_notify(move |_| fill());
    root
}

pub fn record_row(app: &Rc<App>, record: Record) -> adw::ActionRow {
    let row = widgets::row(
        &format!(
            "{} {} ({})",
            record.project_name, record.version_name, record.version_code
        ),
        &format!(
            "{} · {} s · {}",
            record.date.format("%Y-%m-%d %H:%M"),
            record.duration_secs,
            if record.success {
                "Successful"
            } else {
                "Failed"
            }
        ),
    );
    row.add_prefix(&if record.success {
        widgets::status_icon("object-select-symbolic", "success", "Successful")
    } else {
        widgets::status_icon("dialog-error-symbolic", "error", "Failed")
    });
    row.set_activatable(true);
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let app = app.clone();
    row.connect_activated(move |_| record_dialog(&app, record.clone()));
    row
}

fn record_dialog(app: &Rc<App>, record: Record) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 14);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    let g = widgets::group(&column, "Build", "");
    widgets::property(&g, "Project", &record.project_name);
    widgets::property(
        &g,
        "Version",
        &format!("{} (code {})", record.version_name, record.version_code),
    );
    widgets::property(
        &g,
        "Date",
        &record.date.format("%Y-%m-%d %H:%M:%S").to_string(),
    );
    widgets::property(&g, "Duration", &format!("{} s", record.duration_secs));
    widgets::property(
        &g,
        "Result",
        if record.success {
            "Successful"
        } else {
            "Failed"
        },
    );
    if !record.error.is_empty() {
        widgets::property(&g, "Error", &record.error);
    }
    if !record.release_notes.is_empty() {
        widgets::property(&g, "Release notes", &record.release_notes);
    }
    artifact_groups(app, &record, &column);

    let log_text = record
        .log
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok());
    if let Some(log) = &log_text {
        let expander = gtk::Expander::new(Some("Build log"));
        expander.set_child(Some(&widgets::text_view_scroller(log, 260)));
        column.append(&expander);
    }

    let dialog = adw::Dialog::builder()
        .title("Build details")
        .content_width(680)
        .content_height(640)
        .build();
    let flow = widgets::actions(&column);
    if let Some(log) = log_text {
        let a = app.clone();
        flow.append(&widgets::button("Export Log…", "", move || {
            widgets::save_text(&a, "Export build log", "build.log", log.clone());
        }));
    }
    if record.config.as_ref().is_some_and(|p| p.is_file())
        && app.registry.borrow().get(&record.project_id).is_some()
    {
        let a = app.clone();
        let r = record.clone();
        let d = dialog.clone();
        flow.append(&widgets::button(
            "Rebuild This Configuration…",
            "Restore the configuration used for this build, then build",
            move || {
                d.close();
                rebuild(&a, r.clone());
            },
        ));
    }
    let a = app.clone();
    let id = record.id.clone();
    let d = dialog.clone();
    flow.append(&widgets::button(
        "Remove Record",
        "Release files are kept",
        move || {
            let (a2, id, d) = (a.clone(), id.clone(), d.clone());
            widgets::confirm(
                &a,
                "Remove this build record?",
                "Its log and saved configuration are deleted. APK and AAB files are kept.",
                "Remove",
                true,
                move || {
                    a2.history.borrow_mut().remove(&id);
                    a2.save_history();
                    d.close();
                    a2.reload();
                },
            );
        },
    ));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&gtk::ScrolledWindow::builder().child(&column).build()));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(&app.window));
}

fn rebuild(app: &Rc<App>, record: Record) {
    let app2 = app.clone();
    widgets::confirm(
        app,
        "Restore and rebuild?",
        "The project's twa-manifest.json is replaced with the one used for this build. The current file is backed up. Website content and icons are fetched as they are today.",
        "Restore and Build",
        false,
        move || {
            let Some(dir) = app2
                .registry
                .borrow()
                .get(&record.project_id)
                .map(|e| e.dir.clone())
            else {
                return;
            };
            let Some(config) = record.config.clone() else {
                return;
            };
            match TwaProject::load(&dir).and_then(|mut p| p.restore(&config)) {
                Ok(()) => {
                    app2.show(Page::Project(record.project_id.clone(), "build"));
                    start(&app2, &record.project_id, BuildOptions::default());
                }
                Err(e) => widgets::error(&app2, "Could not restore", &format!("{e:#}")),
            }
        },
    );
}
