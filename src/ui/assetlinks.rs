//! Digital Asset Links tab of a project.

use std::rc::Rc;

use adw::prelude::*;
use chrono::Local;

use bubbledesk::android::assetlinks::{generate, hosted_url, normalize_fingerprint, verify};
use bubbledesk::bubblewrap::project::TwaProject;
use bubbledesk::bubblewrap::prompts::{Answer, PromptResponder};
use bubbledesk::bubblewrap::runner;
use bubbledesk::projects::DalStatus;

use super::{job, signing, website, widgets, App};

const LOCAL_NAME: &str = "Local signing key";
const PLAY_NAME: &str = "Google Play app signing";

/// `bubblewrap fingerprint add|remove`, keeping unknown properties.
fn change(app: &Rc<App>, id: &str, add: bool, value: String, name: String) {
    let id = id.to_string();
    app.with_tools(move |app| {
        let Some(bw) = app.bubblewrap() else { return };
        let Some(dir) = app.registry.borrow().get(&id).map(|e| e.dir.clone()) else {
            return;
        };
        let known = bw.capabilities.manifest_keys.clone();
        job::run(
            app,
            "Updating fingerprints",
            false,
            move |ctx| {
                let before = TwaProject::load(&dir)?;
                before.backup()?;
                let spec = bw.fingerprint(
                    &dir,
                    if add { "add" } else { "remove" },
                    Some(&value),
                    add.then_some(name.as_str()),
                )?;
                ctx.line(format!("$ {}", spec.preview()));
                let out =
                    runner::run_pty(&spec, ctx, &mut PromptResponder::new(|_| Answer::AskUser))?;
                if !out.success() {
                    anyhow::bail!("bubblewrap fingerprint failed with exit code {}", out.code);
                }
                let mut after = TwaProject::load(&dir)?;
                after.restore_unknown(&before.json, &known);
                after.save()
            },
            |app, result, report| {
                if let Err(e) = result {
                    if !report.cancelled {
                        widgets::error(app, "Could not change fingerprints", &format!("{e:#}"));
                    }
                }
                app.reload();
            },
        );
    });
}

fn add_dialog(app: &Rc<App>, id: &str) {
    let value = adw::EntryRow::builder()
        .title("SHA-256 fingerprint")
        .build();
    let kind = adw::ComboRow::builder()
        .title("Where it comes from")
        .model(&gtk::StringList::new(&[PLAY_NAME, LOCAL_NAME, "Other"]))
        .build();
    let (v, k, a, id) = (value.clone(), kind.clone(), app.clone(), id.to_string());
    widgets::form(
        app,
        "Add certificate fingerprint",
        "Add",
        |column| {
            let g = widgets::group(
                column,
                "",
                "For Google Play, copy the SHA-256 of the app signing key certificate from Play Console → Test and release → Setup → App signing.",
            );
            g.add(&value);
            g.add(&kind);
        },
        move || {
            let fp = normalize_fingerprint(&v.text()).map_err(|e| e.to_string())?;
            let name = [PLAY_NAME, LOCAL_NAME, "Other"][k.selected().min(2) as usize];
            change(&a, &id, true, fp, name.to_string());
            Ok(())
        },
    );
}

pub fn project_tab(app: &Rc<App>, id: &str, column: &gtk::Box) {
    let Some(dir) = app.registry.borrow().get(id).map(|e| e.dir.clone()) else {
        return;
    };
    let Ok(project) = TwaProject::load(&dir) else {
        return;
    };
    let host = project.str("host").to_string();
    let package = project.str("packageId").to_string();
    let url = hosted_url(&host);

    widgets::group(
        column,
        "Why this matters",
        "Android shows your site without browser controls only after it verifies assetlinks.json. If the file is missing or wrong, the app displays a browser address bar.",
    );
    let g = widgets::group(
        column,
        "Certificate fingerprints",
        "List every certificate that signs an installed copy. Apps installed from Google Play are signed with Google's app signing key, not your local upload key, so Play distribution normally needs the Play fingerprint.",
    );
    let fingerprints = project.fingerprints();
    if fingerprints.is_empty() {
        g.add(&widgets::row("None added yet", "Add your local key below."));
    }
    for (name, value) in &fingerprints {
        let row = widgets::row(if name.is_empty() { "Unnamed" } else { name }, value);
        let (a, v) = (app.clone(), value.clone());
        row.add_suffix(&widgets::icon_button(
            "edit-copy-symbolic",
            "Copy fingerprint",
            move || {
                widgets::copy(&a, &v);
            },
        ));
        let (a, v, i) = (app.clone(), value.clone(), id.to_string());
        row.add_suffix(&widgets::icon_button(
            "user-trash-symbolic",
            "Remove fingerprint",
            move || {
                let (a2, v, i) = (a.clone(), v.clone(), i.clone());
                widgets::confirm(
                    &a,
                    "Remove this fingerprint?",
                    "Apps signed with it will stop being verified once you upload the new file.",
                    "Remove",
                    true,
                    move || change(&a2, &i, false, v, String::new()),
                );
            },
        ));
        g.add(&row);
    }
    let flow = widgets::actions(column);
    if let Some(key) = project.key_path().filter(|k| k.is_file()) {
        let (a, i) = (app.clone(), id.to_string());
        let alias = project.key_alias().to_string();
        let existing: Vec<String> = fingerprints
            .iter()
            .filter_map(|(_, v)| normalize_fingerprint(v).ok())
            .collect();
        flow.append(&widgets::button(
            "Add Local Key Fingerprint",
            "Read it from the project's keystore",
            move || {
                let (i, existing) = (i.clone(), existing.clone());
                signing::inspect(&a, &key, &alias, move |app, info| {
                    if normalize_fingerprint(&info.sha256).is_ok_and(|f| existing.contains(&f)) {
                        app.toast("The local key is already listed");
                    } else {
                        change(app, &i, true, info.sha256, LOCAL_NAME.into());
                    }
                });
            },
        ));
    }
    let (a, i) = (app.clone(), id.to_string());
    flow.append(&widgets::button(
        "Add Fingerprint…",
        "For example the Google Play key",
        move || {
            add_dialog(&a, &i);
        },
    ));

    let g = widgets::group(
        column,
        "assetlinks.json",
        "Upload it to exactly this address:",
    );
    let row = widgets::property(&g, "Hosting location", &url);
    let (a, u) = (app.clone(), url.clone());
    row.add_suffix(&widgets::icon_button(
        "edit-copy-symbolic",
        "Copy address",
        move || {
            widgets::copy(&a, &u);
        },
    ));
    let values: Vec<String> = fingerprints.iter().map(|(_, v)| v.clone()).collect();
    match generate(&package, &values) {
        Ok(json) => {
            column.append(&widgets::text_view_scroller(&json, 190));
            let flow = widgets::actions(column);
            let (a, j) = (app.clone(), json.clone());
            flow.append(&widgets::button("Copy JSON", "", move || {
                widgets::copy(&a, &j)
            }));
            let a = app.clone();
            flow.append(&widgets::button(
                "Export assetlinks.json…",
                "",
                move || {
                    widgets::save_text(&a, "Export asset links", "assetlinks.json", json.clone());
                },
            ));
        }
        Err(e) => {
            widgets::property(&g, "Not ready", &e.to_string());
        }
    }

    let results = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let flow = widgets::actions(column);
    let (a, i, holder) = (app.clone(), id.to_string(), results.clone());
    let (h, p, expected) = (host.clone(), package.clone(), values.clone());
    let check = widgets::button("Verify Hosted File", "Download and check it", move || {
        while let Some(child) = holder.first_child() {
            holder.remove(&child);
        }
        let spinner = gtk::Spinner::new();
        spinner.start();
        holder.append(&spinner);
        let (h, p, expected) = (h.clone(), p.clone(), expected.clone());
        let (a, i, holder) = (a.clone(), i.clone(), holder.clone());
        widgets::background(
            move || verify(&h, &p, &expected),
            move |result| {
                while let Some(child) = holder.first_child() {
                    holder.remove(&child);
                }
                match result {
                    Ok(checks) => {
                        use bubbledesk::pwa::diagnostics::Status;
                        let verified = !expected_empty(&checks)
                            && checks.iter().all(|c| c.status == Status::Passed);
                        website::check_list(&holder, "Verification", &checks);
                        if let Some(e) = a.registry.borrow_mut().get_mut(&i) {
                            e.asset_links = DalStatus {
                                checked: Some(Local::now()),
                                verified,
                            };
                        }
                        a.save_registry();
                    }
                    Err(e) => widgets::error(
                        &a,
                        "Digital Asset Links verification failed",
                        &format!("{e:#}"),
                    ),
                }
            },
        );
    });
    check.add_css_class("suggested-action");
    flow.append(&check);
    let (a, u) = (app.clone(), url);
    flow.append(&widgets::button("Open in Browser", "", move || {
        widgets::open(&a, &u)
    }));
    column.append(&results);

    let g = widgets::group(column, "How to publish the file", "");
    for (title, text) in [
        ("Standard web hosting", "Create a folder named .well-known in the site's document root and upload assetlinks.json into it. It must be served with status 200, type application/json and without redirects."),
        ("Apache", "Place the file in DocumentRoot/.well-known/. If dot folders are blocked, allow it:\n<Directory \"/var/www/html/.well-known\">\n  Require all granted\n</Directory>\nAddType application/json .json"),
        ("Nginx", "location = /.well-known/assetlinks.json {\n  root /var/www/html;\n  default_type application/json;\n}"),
        ("cPanel", "In File Manager enable “Show hidden files”, create public_html/.well-known/ and upload the file there."),
        ("Static hosting", "Add .well-known/assetlinks.json to the published output folder. Check that your build tool and host do not skip dot folders or rewrite the path to index.html."),
        ("GitHub Pages", "The file must be at the root of the domain, so use your user or organisation site or a custom domain, not a project sub path. Add an empty file named .nojekyll (or include: [\".well-known\"] in _config.yml) so the folder is published."),
    ] {
        let row = adw::ExpanderRow::builder().title(title).build();
        row.add_row(
            &gtk::Label::builder()
                .label(text)
                .wrap(true)
                .selectable(true)
                .xalign(0.0)
                .margin_top(10)
                .margin_bottom(10)
                .margin_start(12)
                .margin_end(12)
                .build(),
        );
        g.add(&row);
    }
}

/// True when no fingerprint was actually compared.
fn expected_empty(checks: &[bubbledesk::pwa::diagnostics::Check]) -> bool {
    !checks.iter().any(|c| c.title == "Certificate fingerprint")
}
