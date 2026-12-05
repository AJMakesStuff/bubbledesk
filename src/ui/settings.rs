//! Application settings, saved as they are changed.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;

use bubbledesk::storage::{Appearance, Settings};

use super::{widgets, App};

/// `NAME=value` lines. Password variables are refused: they are never stored.
pub fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (name, value) = line
            .split_once('=')
            .ok_or_else(|| format!("Missing \"=\" in: {line}"))?;
        let name = name.trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("Invalid variable name: {name}"));
        }
        if name.to_ascii_uppercase().contains("PASSWORD") {
            return Err(format!("{name}: passwords cannot be stored in settings."));
        }
        map.insert(name.to_string(), value.to_string());
    }
    Ok(map)
}

fn change(app: &Rc<App>, edit: impl FnOnce(&mut Settings)) {
    edit(&mut app.settings.borrow_mut());
    app.save_settings();
}

fn path_row(
    app: &Rc<App>,
    group: &adw::PreferencesGroup,
    title: &'static str,
    current: Option<PathBuf>,
    folder: bool,
    set: fn(&mut Settings, Option<PathBuf>),
) {
    let a = app.clone();
    let text = current
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let row = widgets::entry(group, title, &text, move |v| {
        let v = v.trim().to_string();
        change(&a, |s| set(s, (!v.is_empty()).then(|| PathBuf::from(v))));
    });
    widgets::browse_suffix(app, &row, folder, title);
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    let s = app.settings.borrow().clone();

    let g = widgets::group(&column, "Appearance and behaviour", "");
    let a = app.clone();
    widgets::combo(
        &g,
        "Appearance",
        "",
        &widgets::pairs(&["System", "Light", "Dark"]),
        match s.appearance {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        },
        move |v| {
            change(&a, |s| {
                s.appearance = match v.as_str() {
                    "Light" => Appearance::Light,
                    "Dark" => Appearance::Dark,
                    _ => Appearance::System,
                }
            });
            a.apply_appearance();
        },
    );
    let a = app.clone();
    widgets::switch(
        &g,
        "Remember window size",
        "",
        s.remember_window_size,
        move |v| change(&a, |s| s.remember_window_size = v),
    );
    let a = app.clone();
    widgets::switch(
        &g,
        "Build completion notifications",
        "",
        s.build_notifications,
        move |v| change(&a, |s| s.build_notifications = v),
    );
    let a = app.clone();
    widgets::switch(
        &g,
        "Check dependencies at start",
        "",
        s.auto_check_dependencies,
        move |v| change(&a, |s| s.auto_check_dependencies = v),
    );
    let a = app.clone();
    widgets::switch(
        &g,
        "Advanced mode",
        "Command previews, custom arguments, terminals and Gradle tools on each project",
        s.advanced_mode,
        move |v| change(&a, |s| s.advanced_mode = v),
    );

    let g = widgets::group(&column, "Defaults", "");
    let a = app.clone();
    let row = widgets::entry(
        &g,
        "Default project folder",
        &s.default_project_dir.to_string_lossy(),
        move |v| {
            if !v.trim().is_empty() {
                change(&a, |s| s.default_project_dir = PathBuf::from(v.trim()));
            }
        },
    );
    widgets::browse_suffix(app, &row, true, "Default project folder");
    path_row(
        app,
        &g,
        "Build output folder (empty: releases/ in each project)",
        s.default_output_dir.clone(),
        true,
        |s, v| s.default_output_dir = v,
    );
    let a = app.clone();
    widgets::entry(
        &g,
        "Package ID prefix (e.g. com.mycompany)",
        &s.package_prefix,
        move |v| change(&a, |s| s.package_prefix = v.trim().to_string()),
    );
    let mut keys = vec![(String::new(), "None".to_string())];
    keys.extend(
        app.keys
            .borrow()
            .iter()
            .map(|k| (k.id.clone(), format!("{} ({})", k.name, k.alias))),
    );
    let a = app.clone();
    widgets::combo(
        &g,
        "Default signing configuration",
        "",
        &keys,
        s.default_signing_key.as_deref().unwrap_or(""),
        move |v| change(&a, |s| s.default_signing_key = (!v.is_empty()).then_some(v)),
    );
    let retention = adw::SpinRow::with_range(0.0, 1000.0, 10.0);
    retention.set_title("Build logs to keep (0 keeps all)");
    retention.set_value(s.log_retention as f64);
    let a = app.clone();
    retention.connect_value_notify(move |r| change(&a, |s| s.log_retention = r.value() as usize));
    g.add(&retention);

    let g = widgets::group(
        &column,
        "Tool locations",
        "Leave empty to detect automatically. JDK and SDK are best set on the Dependencies page, which also updates Bubblewrap.",
    );
    path_row(
        app,
        &g,
        "Bubblewrap executable",
        s.bubblewrap_path.clone(),
        false,
        |s, v| s.bubblewrap_path = v,
    );
    path_row(
        app,
        &g,
        "Node.js executable",
        s.node_path.clone(),
        false,
        |s, v| s.node_path = v,
    );
    path_row(
        app,
        &g,
        "npm executable",
        s.npm_path.clone(),
        false,
        |s, v| s.npm_path = v,
    );
    path_row(
        app,
        &g,
        "Android SDK folder",
        s.android_sdk_path.clone(),
        true,
        |s, v| s.android_sdk_path = v,
    );
    path_row(app, &g, "JDK folder", s.jdk_path.clone(), true, |s, v| {
        s.jdk_path = v
    });
    path_row(
        app,
        &g,
        "ADB executable",
        s.adb_path.clone(),
        false,
        |s, v| s.adb_path = v,
    );
    let a = app.clone();
    widgets::entry(&g, "Code editor command", &s.code_editor, move |v| {
        change(&a, |s| s.code_editor = v)
    });
    let a = app.clone();
    widgets::entry(&g, "Android Studio command", &s.android_studio, move |v| {
        change(&a, |s| s.android_studio = v)
    });
    let flow = widgets::actions(&column);
    let a = app.clone();
    flow.append(&widgets::button(
        "Apply Tool Locations",
        "Re-run dependency detection",
        move || {
            a.toast("Checking dependencies…");
            a.refresh_tools(|| {});
        },
    ));

    let g = widgets::group(&column, "Storage", "Everything stays on this computer.");
    for (title, path) in [
        ("Configuration", &app.dirs.config),
        ("Data", &app.dirs.data),
        ("State and logs", &app.dirs.state),
        ("Cache", &app.dirs.cache),
    ] {
        widgets::property(&g, title, &path.display().to_string());
    }
    root
}
