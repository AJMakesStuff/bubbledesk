//! The "My Projects" page.

use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;

use bubbledesk::bubblewrap::project::TwaProject;
use bubbledesk::projects::{self, Entry, Sort};

use super::{widgets, App, Page};

/// Icon source for a project: the local file if one was chosen, else the URL.
pub fn icon_source(project: &TwaProject) -> String {
    match project.meta().local_icons.get("iconUrl") {
        Some(name) => project.icons_dir().join(name).display().to_string(),
        None => project.str("iconUrl").to_string(),
    }
}

pub fn project_row(app: &Rc<App>, entry: &Entry) -> adw::ActionRow {
    let project = TwaProject::load(&entry.dir).ok();
    let subtitle = match &project {
        Some(p) => format!(
            "{} · {} ({}) · {}",
            p.str("packageId"),
            p.version_name(),
            p.version_code(),
            entry.dir.display()
        ),
        None => format!("Missing or unreadable: {}", entry.dir.display()),
    };
    let row = widgets::row(&entry.title(), &subtitle);
    row.set_subtitle_selectable(false);
    row.add_prefix(&widgets::app_icon(
        &project.as_ref().map(icon_source).unwrap_or_default(),
        32,
    ));
    let id = entry.id.clone();
    let a = app.clone();
    let star = widgets::icon_button(
        if entry.favorite {
            "starred-symbolic"
        } else {
            "non-starred-symbolic"
        },
        if entry.favorite {
            "Remove from favourites"
        } else {
            "Add to favourites"
        },
        move || {
            if let Some(e) = a.registry.borrow_mut().get_mut(&id) {
                e.favorite = !e.favorite;
            }
            a.save_registry();
            a.reload();
        },
    );
    row.add_suffix(&star);
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row.set_activatable(true);
    let (a, id) = (app.clone(), entry.id.clone());
    row.connect_activated(move |_| a.show(Page::Project(id.clone(), "overview")));
    row
}

/// Register a folder, or every project found below it.
pub fn import_from(app: &Rc<App>, dir: &Path) {
    let found = projects::scan(dir, 3);
    if found.is_empty() {
        widgets::error(
            app,
            "No Bubblewrap project found",
            &format!(
                "No twa-manifest.json was found in {} or up to three folders below it.",
                dir.display()
            ),
        );
        return;
    }
    let mut added = Vec::new();
    let mut failures = Vec::new();
    for path in found {
        match app.registry.borrow_mut().add(&path) {
            Ok(id) => added.push(id),
            Err(e) => failures.push(format!("{e:#}")),
        }
    }
    app.save_registry();
    if !failures.is_empty() {
        widgets::error(
            app,
            "Some projects could not be imported",
            &failures.join("\n"),
        );
    }
    if added.len() == 1 {
        app.toast("Project imported");
        app.show(Page::Project(added.remove(0), "overview"));
    } else if !added.is_empty() {
        app.toast(&format!("{} projects imported", added.len()));
        app.show(Page::Projects);
    }
}

pub fn import(app: &Rc<App>) {
    let a = app.clone();
    widgets::pick_folder(
        app,
        "Choose a project folder (or a folder of projects)",
        move |dir| {
            import_from(&a, &dir);
        },
    );
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    let flow = widgets::actions(&column);
    let a = app.clone();
    let create = widgets::button("Create Project", "", move || a.show(Page::Create));
    create.add_css_class("suggested-action");
    flow.append(&create);
    let a = app.clone();
    flow.append(&widgets::button(
        "Import…",
        "Finds folders containing twa-manifest.json",
        move || import(&a),
    ));

    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search projects")
        .hexpand(true)
        .build();
    let sort = gtk::DropDown::from_strings(&["Sort by name", "Recently added"]);
    let archived = gtk::ToggleButton::builder()
        .label("Archived")
        .tooltip_text("Show archived projects")
        .build();
    controls.append(&search);
    controls.append(&sort);
    controls.append(&archived);
    column.append(&controls);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let empty = gtk::Label::builder()
        .label("No projects to show.")
        .css_classes(["dim-label"])
        .build();
    column.append(&list);
    column.append(&empty);

    let app = app.clone();
    let fill: Rc<dyn Fn()> = {
        let (list, search, sort, archived) =
            (list.clone(), search.clone(), sort.clone(), archived.clone());
        Rc::new(move || {
            list.remove_all();
            let order = if sort.selected() == 1 {
                Sort::Recent
            } else {
                Sort::Name
            };
            let entries: Vec<Entry> = app
                .registry
                .borrow()
                .search(&search.text(), order, archived.is_active())
                .into_iter()
                .cloned()
                .collect();
            list.set_visible(!entries.is_empty());
            empty.set_visible(entries.is_empty());
            for entry in &entries {
                list.append(&project_row(&app, entry));
            }
        })
    };
    fill();
    let f = fill.clone();
    search.connect_search_changed(move |_| f());
    let f = fill.clone();
    sort.connect_selected_notify(move |_| f());
    archived.connect_toggled(move |_| fill());
    root
}
