//! The signing key manager and key selection dialogs.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;

use bubbledesk::android::signing::{backup_keystore, CertificateInfo, KeyRecord, Keytool, NewKey};
use bubbledesk::bubblewrap::project::TwaProject;
use bubbledesk::bubblewrap::validation;
use bubbledesk::credentials::{self, KeyPasswords};
use bubbledesk::projects::new_id;

use super::{build, widgets, App};

pub const KEY_WARNING: &str = "Back up keystores and passwords somewhere safe. If a signing key is lost you may be unable to update an app you have distributed. With Google Play App Signing an upload key can usually be reset; apps distributed any other way cannot be recovered.";

pub fn keytool(app: &Rc<App>) -> Option<Keytool> {
    let program = app
        .tools
        .borrow()
        .keytool
        .clone()
        .or_else(|| bubbledesk::dependencies::find_on_path("keytool"));
    if program.is_none() {
        widgets::error(
            app,
            "keytool was not found",
            "Install or select a JDK on the Dependencies page.",
        );
    }
    program.map(|program| Keytool { program })
}

pub fn record_for(app: &Rc<App>, path: &Path, alias: &str) -> Option<KeyRecord> {
    app.keys
        .borrow()
        .iter()
        .find(|k| k.path == path && k.alias == alias)
        .cloned()
}

/// Make sure a key is listed in the manager and return its id.
pub fn ensure_record(app: &Rc<App>, path: &Path, alias: &str) -> String {
    if let Some(existing) = record_for(app, path, alias) {
        return existing.id;
    }
    let id = new_id();
    let name = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Signing key".into());
    app.keys.borrow_mut().push(KeyRecord {
        id: id.clone(),
        name,
        path: path.to_path_buf(),
        alias: alias.to_string(),
        certificate: None,
    });
    app.save_keys();
    id
}

pub fn cache_certificate(app: &Rc<App>, path: &Path, alias: &str, info: &CertificateInfo) {
    let id = ensure_record(app, path, alias);
    if let Some(r) = app.keys.borrow_mut().iter_mut().find(|k| k.id == id) {
        r.certificate = Some(info.clone());
    }
    app.save_keys();
}

/// Read a certificate, asking for passwords if the keyring has none.
pub fn inspect(
    app: &Rc<App>,
    path: &Path,
    alias: &str,
    then: impl FnOnce(&Rc<App>, CertificateInfo) + 'static,
) {
    let Some(tool) = keytool(app) else { return };
    let (app2, path2, alias2) = (app.clone(), path.to_path_buf(), alias.to_string());
    build::with_passwords(app, path, alias, move |pw| {
        let (p, a) = (path2.clone(), alias2.clone());
        widgets::background(
            move || tool.inspect(&p, &a, &pw.store),
            move |result| match result {
                Ok(info) => {
                    cache_certificate(&app2, &path2, &alias2, &info);
                    then(&app2, info);
                }
                Err(e) => widgets::error(&app2, "Could not read the key", &format!("{e:#}")),
            },
        );
    });
}

/// Check that both passwords open the key.
pub fn verify(app: &Rc<App>, path: &Path, alias: &str) {
    let Some(tool) = keytool(app) else { return };
    let (app2, path2, alias2) = (app.clone(), path.to_path_buf(), alias.to_string());
    build::with_passwords(app, path, alias, move |pw| {
        let (p, a) = (path2.clone(), alias2.clone());
        widgets::background(
            move || tool.verify(&p, &a, &pw),
            move |result| match result {
                Ok(info) => {
                    cache_certificate(&app2, &path2, &alias2, &info);
                    app2.toast("The keystore and key passwords are correct");
                }
                Err(e) => {
                    // A stored password that no longer works must be re-asked.
                    // Other failures say nothing about the password.
                    let wrong = ["Incorrect keystore password.", "Incorrect key password."];
                    if wrong.contains(&e.to_string().as_str()) {
                        if let Some(r) = record_for(&app2, &path2, &alias2) {
                            let _ = credentials::delete(&r.id);
                        }
                    }
                    widgets::error(&app2, "Verification failed", &format!("{e:#}"));
                }
            },
        );
    });
}

/// Form rows for creating a key, shared by this page and the wizard.
#[derive(Clone)]
pub struct NewKeyRows {
    pub directory: adw::EntryRow,
    pub file: adw::EntryRow,
    pub alias: adw::EntryRow,
    pub store: adw::PasswordEntryRow,
    pub store_again: adw::PasswordEntryRow,
    pub key: adw::PasswordEntryRow,
    pub full_name: adw::EntryRow,
    pub unit: adw::EntryRow,
    pub organization: adw::EntryRow,
    pub country: adw::EntryRow,
    pub years: adw::SpinRow,
    pub remember: adw::SwitchRow,
}

impl NewKeyRows {
    pub fn new(app: &Rc<App>, column: &gtk::Box, directory: &Path, file: &str) -> Self {
        let g = widgets::group(column, "Keystore", KEY_WARNING);
        let none = |_| {};
        let dir = widgets::entry(&g, "Keystore folder", &directory.to_string_lossy(), none);
        widgets::browse_suffix(app, &dir, true, "Choose folder");
        let file = widgets::entry(&g, "Keystore file name", file, none);
        let alias = widgets::entry(&g, "Key alias", "android", none);
        let store = widgets::password(&g, "Keystore password (6+ characters)");
        let store_again = widgets::password(&g, "Repeat keystore password");
        let key = widgets::password(&g, "Key password (empty to use the keystore password)");
        let remember = adw::SwitchRow::builder()
            .title("Remember passwords in the system keyring")
            .active(true)
            .build();
        g.add(&remember);
        let g = widgets::group(column, "Certificate information", "");
        let full_name = widgets::entry(&g, "Your name", "", none);
        let unit = widgets::entry(&g, "Organisational unit (optional)", "", none);
        let organization = widgets::entry(&g, "Organisation (optional)", "", none);
        let country = widgets::entry(&g, "Two letter country code (optional)", "", none);
        let years = adw::SpinRow::with_range(1.0, 100.0, 1.0);
        years.set_title("Validity in years");
        years.set_subtitle("Google Play requires validity beyond October 2033");
        years.set_value(30.0);
        g.add(&years);
        Self {
            directory: dir,
            file,
            alias,
            store,
            store_again,
            key,
            full_name,
            unit,
            organization,
            country,
            years,
            remember,
        }
    }

    /// Validate and return the key request, passwords and "remember".
    pub fn read(&self) -> Result<(NewKey, KeyPasswords, bool), String> {
        let text = |r: &adw::EntryRow| r.text().trim().to_string();
        let file = text(&self.file);
        if file.is_empty() || file.contains('/') {
            return Err("Enter a keystore file name without slashes.".into());
        }
        let path = PathBuf::from(text(&self.directory)).join(file);
        bubbledesk::util::check_shell_safe_path(&path).map_err(|e| e.to_string())?;
        let store = self.store.text().to_string();
        if store != self.store_again.text() {
            return Err("The keystore passwords do not match.".into());
        }
        validation::validate_password(&store).map_err(|e| e.to_string())?;
        let key = match self.key.text().to_string() {
            k if k.is_empty() => store.clone(),
            k => k,
        };
        validation::validate_password(&key).map_err(|e| e.to_string())?;
        let alias = text(&self.alias);
        validation::validate_alias(&alias).map_err(|e| e.to_string())?;
        let full_name = text(&self.full_name);
        if full_name.is_empty() {
            return Err("Enter your name for the certificate.".into());
        }
        let country = text(&self.country).to_uppercase();
        if !country.is_empty() && country.len() != 2 {
            return Err("The country code has two letters.".into());
        }
        Ok((
            NewKey {
                path,
                alias,
                full_name,
                organizational_unit: text(&self.unit),
                organization: text(&self.organization),
                country,
                validity_days: self.years.value() as u32 * 365,
            },
            KeyPasswords { store, key },
            self.remember.is_active(),
        ))
    }
}

fn generate_dialog(app: &Rc<App>) {
    let rows: Rc<RefCell<Option<NewKeyRows>>> = Rc::default();
    let built = rows.clone();
    let directory = app.settings.borrow().default_project_dir.join("keys");
    let app2 = app.clone();
    widgets::form(
        app,
        "Generate signing key",
        "Generate",
        |column| {
            *built.borrow_mut() =
                Some(NewKeyRows::new(app, column, &directory, "release.keystore"));
        },
        move || {
            let (new, passwords, remember) =
                rows.borrow().as_ref().ok_or("Internal error")?.read()?;
            if new.path.exists() {
                return Err("That file already exists; keys are never overwritten.".into());
            }
            let tool = keytool(&app2).ok_or("keytool was not found")?;
            let app3 = app2.clone();
            app2.toast("Generating the key…");
            widgets::background(
                move || {
                    tool.generate(&new, &passwords)?;
                    let info = tool.inspect(&new.path, &new.alias, &passwords.store)?;
                    anyhow::Ok((new, passwords, info))
                },
                move |result| match result {
                    Ok((new, passwords, info)) => {
                        cache_certificate(&app3, &new.path, &new.alias, &info);
                        if remember {
                            let id = ensure_record(&app3, &new.path, &new.alias);
                            if let Err(e) = credentials::store(&id, &passwords) {
                                app3.toast(&format!("{e:#}"));
                            }
                        }
                        app3.toast("Signing key created. Back it up now.");
                        app3.reload();
                    }
                    Err(e) => widgets::error(&app3, "Could not create the key", &format!("{e:#}")),
                },
            );
            Ok(())
        },
    );
}

/// Pick a keystore, read its aliases and register one of them.
pub fn import_dialog(app: &Rc<App>, then: impl Fn(&Rc<App>, KeyRecord) + 'static) {
    let app2 = app.clone();
    let then = Rc::new(then);
    widgets::pick_file(app, "Choose a keystore", &[], move |path| {
        let password: Rc<RefCell<Option<(adw::PasswordEntryRow, adw::EntryRow)>>> = Rc::default();
        let built = password.clone();
        let app3 = app2.clone();
        let file = path.clone();
        widgets::form(
            &app2,
            "Import keystore",
            "Read Keys",
            |column| {
                let g = widgets::group(column, "", &path.display().to_string());
                let pw = widgets::password(&g, "Keystore password");
                let alias = widgets::entry(&g, "Key alias (empty to list them)", "", |_| {});
                *built.borrow_mut() = Some((pw, alias));
            },
            move || {
                let guard = password.borrow();
                let (pw, alias) = guard.as_ref().ok_or("Internal error")?;
                let tool = keytool(&app3).ok_or("keytool was not found")?;
                // Listing is quick and the answer decides whether to close.
                let entries = tool.list(&file, &pw.text()).map_err(|e| format!("{e:#}"))?;
                let wanted = alias.text().trim().to_string();
                let keys: Vec<&CertificateInfo> = entries
                    .iter()
                    .filter(|e| e.entry_type.contains("PrivateKey"))
                    .filter(|e| wanted.is_empty() || e.alias.eq_ignore_ascii_case(&wanted))
                    .collect();
                match keys.as_slice() {
                    [] => Err("No matching private key in this keystore.".into()),
                    [one] => {
                        cache_certificate(&app3, &file, &one.alias, one);
                        if let Some(r) = record_for(&app3, &file, &one.alias) {
                            then(&app3, r);
                        }
                        Ok(())
                    }
                    many => Err(format!(
                        "Several keys found; enter one alias: {}",
                        many.iter()
                            .map(|k| k.alias.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )),
                }
            },
        );
    });
}

/// Choose a saved key (or import one).
pub fn choose_key(app: &Rc<App>, chosen: impl Fn(KeyRecord) + 'static) {
    let chosen = Rc::new(chosen);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    let dialog = adw::Dialog::builder()
        .title("Choose a signing key")
        .content_width(560)
        .build();
    let g = widgets::group(&column, "Saved keys", "");
    let keys = app.keys.borrow().clone();
    if keys.is_empty() {
        g.add(&widgets::row(
            "No saved keys",
            "Import an existing keystore below.",
        ));
    }
    for record in keys {
        let row = widgets::row(
            &record.name,
            &format!("{} · alias {}", record.path.display(), record.alias),
        );
        row.set_activatable(true);
        row.set_subtitle_selectable(false);
        let (d, c) = (dialog.clone(), chosen.clone());
        row.connect_activated(move |_| {
            d.close();
            c(record.clone());
        });
        g.add(&row);
    }
    let flow = widgets::actions(&column);
    let (a, d, c) = (app.clone(), dialog.clone(), chosen.clone());
    flow.append(&widgets::button("Import Keystore…", "", move || {
        d.close();
        let c = c.clone();
        import_dialog(&a, move |_, record| c(record));
    }));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .child(&column)
            .propagate_natural_height(true)
            .build(),
    ));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(&app.window));
}

fn associated(app: &Rc<App>, record: &KeyRecord) -> Vec<String> {
    app.registry
        .borrow()
        .projects
        .iter()
        .filter(|e| {
            TwaProject::load(&e.dir).is_ok_and(|p| {
                p.key_path().as_deref() == Some(record.path.as_path())
                    && p.key_alias() == record.alias
            })
        })
        .map(|e| e.title())
        .collect()
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    widgets::group(&column, "Keep your keys safe", KEY_WARNING);
    let flow = widgets::actions(&column);
    let a = app.clone();
    let generate = widgets::button("Generate Keystore…", "", move || generate_dialog(&a));
    generate.add_css_class("suggested-action");
    flow.append(&generate);
    let a = app.clone();
    flow.append(&widgets::button("Import Keystore…", "", move || {
        import_dialog(&a, |app, _| app.reload());
    }));

    let keys = app.keys.borrow().clone();
    if keys.is_empty() {
        widgets::group(
            &column,
            "No signing keys yet",
            "Generate one, or import a keystore you already use.",
        );
    }
    for record in keys {
        key_group(app, &column, record);
    }
    root
}

fn key_group(app: &Rc<App>, column: &gtk::Box, record: KeyRecord) {
    let missing = !record.path.is_file();
    let g = widgets::group(
        column,
        &record.name,
        if missing {
            "The keystore file is missing."
        } else {
            ""
        },
    );
    widgets::property(&g, "Location", &record.path.display().to_string());
    widgets::property(&g, "Key alias", &record.alias);
    let projects = associated(app, &record);
    widgets::property(&g, "Used by", &projects.join(", "));
    match &record.certificate {
        Some(c) => {
            let details = adw::ExpanderRow::builder()
                .title("Certificate")
                .subtitle(format!("Expires {}", c.valid_until))
                .use_markup(false)
                .build();
            for (title, value) in [
                ("Owner", &c.owner),
                ("Issuer", &c.issuer),
                ("Created", &c.created),
                ("Valid from", &c.valid_from),
                ("Expires", &c.valid_until),
                ("SHA-1", &c.sha1),
            ] {
                details.add_row(&widgets::row(title, value));
            }
            g.add(&details);
            let row = widgets::property(&g, "SHA-256 fingerprint", &c.sha256);
            let (a, value) = (app.clone(), c.sha256.clone());
            row.add_suffix(&widgets::icon_button(
                "edit-copy-symbolic",
                "Copy fingerprint",
                move || {
                    widgets::copy(&a, &value);
                },
            ));
        }
        None => {
            widgets::property(&g, "Certificate", "Use “Inspect” to read it.");
        }
    }

    let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&spacer);
    let flow = widgets::actions(&spacer);
    if !missing {
        let (a, r) = (app.clone(), record.clone());
        flow.append(&widgets::button(
            "Inspect",
            "Read certificate details",
            move || {
                inspect(&a, &r.path, &r.alias, |app, _| app.reload());
            },
        ));
        let (a, r) = (app.clone(), record.clone());
        flow.append(&widgets::button(
            "Verify",
            "Check both passwords",
            move || {
                verify(&a, &r.path, &r.alias);
            },
        ));
        let (a, r) = (app.clone(), record.clone());
        flow.append(&widgets::button(
            "Export Certificate…",
            "Public certificate (PEM)",
            move || {
                let (a2, r) = (a.clone(), r.clone());
                widgets::save_file(
                    &a,
                    "Export certificate",
                    &format!("{}.pem", r.alias),
                    move |target| {
                        let Some(tool) = keytool(&a2) else { return };
                        let (a3, r2) = (a2.clone(), r.clone());
                        build::with_passwords(&a2, &r.path, &r.alias, move |pw| {
                            widgets::background(
                                move || {
                                    // The save dialog already asked before replacing.
                                    tool.export_certificate_replacing(
                                        &r2.path, &r2.alias, &pw.store, &target,
                                    )
                                },
                                move |result| match result {
                                    Ok(()) => a3.toast("Certificate exported"),
                                    Err(e) => {
                                        widgets::error(&a3, "Export failed", &format!("{e:#}"))
                                    }
                                },
                            );
                        });
                    },
                );
            },
        ));
        let (a, r) = (app.clone(), record.clone());
        flow.append(&widgets::button(
            "Back Up…",
            "Copy the keystore to another folder",
            move || {
                let (a2, path) = (a.clone(), r.path.clone());
                widgets::pick_folder(&a, "Back up keystore to", move |dir| match backup_keystore(
                    &path, &dir,
                ) {
                    Ok(t) => a2.toast(&format!("Backed up to {}", t.display())),
                    Err(e) => widgets::error(&a2, "Backup failed", &format!("{e:#}")),
                });
            },
        ));
    }
    let (a, r) = (app.clone(), record.clone());
    flow.append(&widgets::button(
        "Forget Saved Passwords",
        "",
        move || match credentials::delete(&r.id) {
            Ok(()) => a.toast("Passwords removed from the keyring"),
            Err(e) => widgets::error(&a, "Keyring error", &format!("{e:#}")),
        },
    ));
    let a = app.clone();
    flow.append(&widgets::button(
        "Remove from List",
        "The keystore file is not deleted",
        move || {
            let (a2, id) = (a.clone(), record.id.clone());
            widgets::confirm(
            &a,
            "Remove this key from BubbleDesk?",
            "The keystore file stays where it is. Saved passwords are removed from the keyring.",
            "Remove",
            true,
            move || {
                let _ = credentials::delete(&id);
                a2.keys.borrow_mut().retain(|k| k.id != id);
                a2.save_keys();
                a2.reload();
            },
        );
        },
    ));
}
