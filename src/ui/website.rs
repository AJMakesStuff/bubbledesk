//! Website compatibility checker and web app manifest generator.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use bubbledesk::pwa::diagnostics::{self, Check, Level, Status};
use bubbledesk::pwa::manifest::{
    registration_snippet, DraftIcon, ManifestDraft, DISPLAY_VALUES, ORIENTATION_VALUES,
};

use super::{widgets, App};

/// Render checks grouped by how much they matter.
pub fn check_list(parent: &gtk::Box, title: &str, checks: &[Check]) {
    for (level, heading) in [
        (Level::Mandatory, "Mandatory"),
        (Level::Recommended, "Recommended"),
        (Level::Optional, "Optional"),
    ] {
        let subset: Vec<&Check> = checks.iter().filter(|c| c.level == level).collect();
        if subset.is_empty() {
            continue;
        }
        let g = widgets::group(parent, &format!("{title}: {heading}"), "");
        for check in subset {
            let (icon, class, word) = match check.status {
                Status::Passed => ("object-select-symbolic", "success", "Passed"),
                Status::Warning => ("dialog-warning-symbolic", "warning", "Warning"),
                Status::Failed => ("dialog-error-symbolic", "error", "Failed"),
                Status::NotChecked => ("dialog-question-symbolic", "dim-label", "Not checked"),
            };
            let row = widgets::row(&check.title, &check.detail);
            row.add_prefix(&widgets::status_icon(icon, class, word));
            row.add_suffix(
                &gtk::Label::builder()
                    .label(word)
                    .css_classes([class])
                    .build(),
            );
            g.add(&row);
        }
    }
}

thread_local! {
    static LAST_SITE: RefCell<String> = RefCell::default();
    static DRAFT: Rc<RefCell<ManifestDraft>> = Rc::new(RefCell::new(ManifestDraft {
        start_url: "/".into(),
        scope: "/".into(),
        display: "standalone".into(),
        theme_color: "#336699".into(),
        background_color: "#FFFFFF".into(),
        icons: vec![
            DraftIcon { src: "/icons/icon-192.png".into(), size: 192, purpose: "any".into() },
            DraftIcon { src: "/icons/icon-512.png".into(), size: 512, purpose: "any".into() },
            DraftIcon { src: String::new(), size: 512, purpose: "maskable".into() },
        ],
        shortcuts: vec![(String::new(), String::new()); 3],
        ..Default::default()
    }));
}

pub fn checker(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    let g = widgets::group(
        &column,
        "Check a website",
        "This inspects the HTML, manifest and asset links. It cannot prove that a site fully works as a Progressive Web App; also test it in a browser.",
    );
    let site = widgets::entry(
        &g,
        "Website address",
        &LAST_SITE.with(|s| s.borrow().clone()),
        |v| {
            LAST_SITE.with(|s| *s.borrow_mut() = v);
        },
    );
    let manifest = widgets::entry(
        &g,
        "Manifest URL (optional, found automatically)",
        "",
        |_| {},
    );
    let results = gtk::Box::new(gtk::Orientation::Vertical, 18);
    let flow = widgets::actions(&column);
    let (a, r, s, m) = (app.clone(), results.clone(), site.clone(), manifest);
    let run = Rc::new(move || {
        while let Some(child) = r.first_child() {
            r.remove(&child);
        }
        let spinner = gtk::Spinner::new();
        spinner.start();
        r.append(&spinner);
        let (url, manifest) = (s.text().to_string(), m.text().to_string());
        let (a, r) = (a.clone(), r.clone());
        widgets::background(
            move || diagnostics::run(&url, Some(&manifest)),
            move |result| {
                while let Some(child) = r.first_child() {
                    r.remove(&child);
                }
                match result {
                    Ok(checks) => check_list(&r, "Results", &checks),
                    Err(e) => widgets::error(&a, "Could not check the website", &format!("{e:#}")),
                }
            },
        );
    });
    let go = run.clone();
    site.connect_entry_activated(move |_| go());
    let button = widgets::button("Run Checks", "", move || run());
    button.add_css_class("suggested-action");
    flow.append(&button);
    column.append(&results);
    root
}

pub fn generator(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    let draft = DRAFT.with(Rc::clone);
    let preview = widgets::text_view("", false);
    let problems = gtk::Label::builder().wrap(true).xalign(0.0).build();
    let refresh: Rc<dyn Fn()> = {
        let (draft, preview, problems) = (draft.clone(), preview.clone(), problems.clone());
        Rc::new(move || {
            let d = draft.borrow();
            preview.buffer().set_text(&d.to_json());
            let list = d.problems();
            problems.set_css_classes(&[if list.is_empty() {
                "success"
            } else {
                "warning"
            }]);
            problems.set_text(&if list.is_empty() {
                "The manifest passes validation.".to_string()
            } else {
                format!("• {}", list.join("\n• "))
            });
        })
    };
    let field = |group: &adw::PreferencesGroup,
                 title: &str,
                 current: String,
                 set: fn(&mut ManifestDraft, String)| {
        let (d, r) = (draft.clone(), refresh.clone());
        widgets::entry(group, title, &current, move |v| {
            set(&mut d.borrow_mut(), v);
            r();
        });
    };
    let now = draft.borrow().clone();

    let g = widgets::group(
        &column,
        "Identity",
        "BubbleDesk never changes your website; export the file and upload it yourself.",
    );
    field(&g, "Name", now.name.clone(), |d, v| d.name = v);
    field(&g, "Short name", now.short_name.clone(), |d, v| {
        d.short_name = v
    });
    field(&g, "Description", now.description.clone(), |d, v| {
        d.description = v
    });
    field(&g, "Language (e.g. en-GB)", now.lang.clone(), |d, v| {
        d.lang = v
    });
    field(
        &g,
        "Categories (comma separated)",
        now.categories.join(", "),
        |d, v| {
            d.categories = v
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        },
    );

    let g = widgets::group(&column, "Navigation and display", "");
    field(&g, "Start URL", now.start_url.clone(), |d, v| {
        d.start_url = v
    });
    field(&g, "Scope", now.scope.clone(), |d, v| d.scope = v);
    let (d, r) = (draft.clone(), refresh.clone());
    widgets::combo(
        &g,
        "Display mode",
        "",
        &widgets::pairs(&DISPLAY_VALUES),
        &now.display,
        move |v| {
            d.borrow_mut().display = v;
            r();
        },
    );
    let orientations: Vec<(String, String)> = ORIENTATION_VALUES
        .iter()
        .map(|v| {
            (
                v.to_string(),
                if v.is_empty() { "Not set" } else { v }.to_string(),
            )
        })
        .collect();
    let (d, r) = (draft.clone(), refresh.clone());
    widgets::combo(
        &g,
        "Orientation",
        "",
        &orientations,
        &now.orientation,
        move |v| {
            d.borrow_mut().orientation = v;
            r();
        },
    );
    let (d, r) = (draft.clone(), refresh.clone());
    widgets::color(&g, "Theme colour", &now.theme_color, move |v| {
        d.borrow_mut().theme_color = v;
        r();
    });
    let (d, r) = (draft.clone(), refresh.clone());
    widgets::color(&g, "Background colour", &now.background_color, move |v| {
        d.borrow_mut().background_color = v;
        r();
    });

    let g = widgets::group(
        &column,
        "Icons",
        "Paths or URLs of images on your website. Leave a path empty to omit it.",
    );
    for (index, icon) in now.icons.iter().enumerate() {
        let (d, r) = (draft.clone(), refresh.clone());
        widgets::entry(
            &g,
            &format!("{0}×{0} “{1}” icon", icon.size, icon.purpose),
            &icon.src,
            move |v| {
                d.borrow_mut().icons[index].src = v;
                r();
            },
        );
    }

    let g = widgets::group(&column, "Shortcuts", "Optional name and URL pairs.");
    for (index, (name, url)) in now.shortcuts.iter().enumerate() {
        let (d, r) = (draft.clone(), refresh.clone());
        widgets::entry(
            &g,
            &format!("Shortcut {} name", index + 1),
            name,
            move |v| {
                d.borrow_mut().shortcuts[index].0 = v;
                r();
            },
        );
        let (d, r) = (draft.clone(), refresh.clone());
        widgets::entry(&g, &format!("Shortcut {} URL", index + 1), url, move |v| {
            d.borrow_mut().shortcuts[index].1 = v;
            r();
        });
    }

    let g = widgets::group(&column, "Preview and export", "");
    let file_name = adw::ComboRow::builder()
        .title("File name")
        .model(&gtk::StringList::new(&[
            "manifest.webmanifest",
            "manifest.json",
        ]))
        .build();
    g.add(&file_name);
    column.append(&problems);
    column.append(&widgets::scroller(&preview, 260));
    let snippet = widgets::row("HTML to add inside <head>", "");
    let g = widgets::group(&column, "", "");
    g.add(&snippet);
    let name_of = {
        let file_name = file_name.clone();
        move || {
            if file_name.selected() == 1 {
                "manifest.json"
            } else {
                "manifest.webmanifest"
            }
        }
    };
    snippet.set_subtitle(&registration_snippet(name_of()));
    let (s, n) = (snippet.clone(), name_of.clone());
    file_name.connect_selected_notify(move |_| s.set_subtitle(&registration_snippet(n())));
    let (a, s) = (app.clone(), snippet.clone());
    snippet.add_suffix(&widgets::icon_button(
        "edit-copy-symbolic",
        "Copy snippet",
        move || {
            widgets::copy(&a, &s.subtitle().unwrap_or_default());
        },
    ));

    let flow = widgets::actions(&column);
    let (a, d) = (app.clone(), draft.clone());
    flow.append(&widgets::button("Copy JSON", "", move || {
        widgets::copy(&a, &d.borrow().to_json());
    }));
    let a = app.clone();
    let export = widgets::button("Export Manifest…", "", move || {
        let list = draft.borrow().problems();
        let (a2, text, name) = (a.clone(), draft.borrow().to_json(), name_of());
        let save = move || widgets::save_text(&a2, "Export manifest", name, text);
        if list.is_empty() {
            save();
        } else {
            widgets::confirm(
                &a,
                "Export with problems?",
                &list.join("\n"),
                "Export Anyway",
                false,
                save,
            );
        }
    });
    export.add_css_class("suggested-action");
    flow.append(&export);
    refresh();
    root
}
