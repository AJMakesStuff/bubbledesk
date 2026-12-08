//! Overview built only from real data.

use std::rc::Rc;

use adw::prelude::*;

use bubbledesk::bubblewrap::cli::BuildOptions;
use bubbledesk::dependencies::Health;
use bubbledesk::projects::Sort;

use super::{build, projects, widgets, App, Page};

fn stat(parent: &gtk::FlowBox, value: usize, label: &str) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("card");
    card.add_css_class("stat-card");
    card.set_width_request(170);
    card.append(
        &gtk::Label::builder()
            .label(value.to_string())
            .css_classes(["stat-value"])
            .build(),
    );
    card.append(
        &gtk::Label::builder()
            .label(label)
            .css_classes(["dim-label"])
            .build(),
    );
    parent.append(&card);
}

/// Let the user pick one project, then act on it.
fn choose_project(app: &Rc<App>, title: &str, chosen: impl Fn(&Rc<App>, String) + 'static) {
    let list: Vec<(String, String, String)> = app
        .registry
        .borrow()
        .search("", Sort::Name, false)
        .iter()
        .map(|p| (p.id.clone(), p.title(), p.dir.display().to_string()))
        .collect();
    if list.is_empty() {
        app.toast("No projects yet — create or import one first");
        return;
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    let g = widgets::group(&column, "", "");
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(520)
        .build();
    let chosen = Rc::new(chosen);
    for (id, name, path) in list {
        let row = widgets::row(&name, &path);
        row.set_subtitle_selectable(false);
        row.set_activatable(true);
        let (app, chosen, dialog_ref) = (app.clone(), chosen.clone(), dialog.clone());
        row.connect_activated(move |_| {
            dialog_ref.close();
            chosen(&app, id.clone());
        });
        g.add(&row);
    }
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

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();

    let flow = widgets::actions(&column);
    let a = app.clone();
    let create = widgets::button("Create Application", "", move || a.show(Page::Create));
    create.add_css_class("suggested-action");
    flow.append(&create);
    let a = app.clone();
    flow.append(&widgets::button(
        "Import Project…",
        "Add a folder containing twa-manifest.json",
        move || projects::import(&a),
    ));
    let a = app.clone();
    flow.append(&widgets::button("Open Project", "", move || {
        choose_project(&a, "Open project", |app, id| {
            app.show(Page::Project(id, "overview"))
        });
    }));
    let a = app.clone();
    flow.append(&widgets::button("Build Application", "", move || {
        choose_project(&a, "Build application", |app, id| {
            app.show(Page::Project(id.clone(), "build"));
            build::start(app, &id, BuildOptions::default());
        });
    }));
    let a = app.clone();
    flow.append(&widgets::button("Manage Signing Keys", "", move || {
        a.show(Page::Keys)
    }));

    let stats = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(12)
        .row_spacing(12)
        .homogeneous(true)
        .max_children_per_line(3)
        .build();
    {
        let history = app.history.borrow();
        let total = app
            .registry
            .borrow()
            .projects
            .iter()
            .filter(|p| !p.archived)
            .count();
        stat(&stats, total, "Projects");
        stat(&stats, history.successes(), "Successful builds");
        stat(&stats, history.failures(), "Failed builds");
    }
    column.append(&stats);

    let env = widgets::group(&column, "Environment", "");
    if app.tools_ready.get() {
        let tools = app.tools.borrow();
        widgets::property(
            &env,
            "Bubblewrap version",
            tools
                .bubblewrap
                .as_ref()
                .and_then(|b| b.version.as_deref())
                .unwrap_or("Not installed"),
        );
        let problems: Vec<&str> = tools
            .report
            .iter()
            .filter(|d| d.health != Health::Ok)
            .map(|d| d.name)
            .collect();
        let row = widgets::row(
            if tools.ready_to_build() {
                "Ready to build"
            } else {
                "Setup incomplete"
            },
            &if problems.is_empty() {
                "All dependencies were found.".to_string()
            } else {
                format!("Needs attention: {}", problems.join(", "))
            },
        );
        row.add_prefix(&if tools.ready_to_build() {
            widgets::status_icon("object-select-symbolic", "success", "Ready")
        } else {
            widgets::status_icon("dialog-warning-symbolic", "warning", "Incomplete")
        });
        let a = app.clone();
        row.add_suffix(&widgets::button("Dependencies", "", move || {
            a.show(Page::Dependencies)
        }));
        env.add(&row);
    } else if !app.scanning() {
        let row = widgets::row("Dependencies not checked yet", "");
        let a = app.clone();
        row.add_suffix(&widgets::button("Check", "", move || {
            a.refresh_tools(|| {});
            a.reload();
        }));
        env.add(&row);
    } else {
        let row = widgets::row("Checking dependencies…", "");
        let spinner = gtk::Spinner::new();
        spinner.start();
        row.add_suffix(&spinner);
        env.add(&row);
    }

    let recent = widgets::group(&column, "Recent projects", "");
    let entries: Vec<_> = app
        .registry
        .borrow()
        .search("", Sort::Recent, false)
        .into_iter()
        .take(5)
        .cloned()
        .collect();
    if entries.is_empty() {
        recent.add(&widgets::row(
            "No projects yet",
            "Create an application from your website or import an existing one.",
        ));
    }
    for entry in entries {
        recent.add(&projects::project_row(app, &entry));
    }

    let activity = widgets::group(&column, "Recent build activity", "");
    let records: Vec<_> = app
        .history
        .borrow()
        .records
        .iter()
        .take(5)
        .cloned()
        .collect();
    if records.is_empty() {
        activity.add(&widgets::row("No builds yet", ""));
    }
    for record in records {
        activity.add(&build::record_row(app, record));
    }
    root
}
