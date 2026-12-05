//! Connected Android devices through ADB. Every device action is user initiated.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;

use bubbledesk::android::adb::{Adb, Device};
use bubbledesk::bubblewrap::project::TwaProject;

use super::{widgets, App, Page};

fn adb(app: &Rc<App>) -> Option<Adb> {
    let program = app.tools.borrow().adb.clone();
    program.map(|program| Adb { program })
}

/// Run an ADB action in the background and report the result.
fn device_task<T: Send + 'static>(
    app: &Rc<App>,
    doing: &str,
    work: impl FnOnce(Adb) -> anyhow::Result<T> + Send + 'static,
    done: impl FnOnce(&Rc<App>, T) + 'static,
) {
    let Some(adb) = adb(app) else {
        widgets::error(
            app,
            "ADB was not found",
            "Install the Android platform tools or set the ADB path on the Dependencies page.",
        );
        return;
    };
    app.toast(doing);
    let app = app.clone();
    widgets::background(
        move || work(adb),
        move |result| match result {
            Ok(value) => done(&app, value),
            Err(e) => widgets::error(&app, "Device command failed", &format!("{e:#}")),
        },
    );
}

/// Install (or update) an APK on a device the user picks.
pub fn install_on_device(app: &Rc<App>, apk: PathBuf) {
    app.with_tools(move |app| {
        device_task(
            app,
            "Looking for devices…",
            |adb| adb.devices(),
            move |app, devices| {
                let ready: Vec<Device> = devices.into_iter().filter(Device::authorized).collect();
                if ready.is_empty() {
                    widgets::error(app, "No authorised device", "Connect a device with USB debugging enabled and accept the prompt on its screen.");
                    return;
                }
                let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
                column.set_margin_top(12);
                column.set_margin_bottom(18);
                column.set_margin_start(16);
                column.set_margin_end(16);
                let g = widgets::group(&column, "", &apk.display().to_string());
                let dialog = adw::Dialog::builder()
                    .title("Install on device")
                    .content_width(520)
                    .build();
                for device in ready {
                    let row = widgets::row(&device.name, &format!("{} · {}", device.serial, device.connection()));
                    row.set_subtitle_selectable(false);
                    row.set_activatable(true);
                    let (a, d, apk) = (app.clone(), dialog.clone(), apk.clone());
                    row.connect_activated(move |_| {
                        d.close();
                        let (apk, serial) = (apk.clone(), device.serial.clone());
                        device_task(
                            &a,
                            "Installing…",
                            move |adb| adb.install(&serial, &apk),
                            |app, _| app.toast("Installed"),
                        );
                    });
                    g.add(&row);
                }
                let toolbar = adw::ToolbarView::new();
                toolbar.add_top_bar(&adw::HeaderBar::new());
                toolbar.set_content(Some(&column));
                dialog.set_child(Some(&toolbar));
                dialog.present(Some(&app.window));
            },
        );
    });
}

fn package_dialog(app: &Rc<App>, serial: String) {
    // Suggest the packages of the managed projects.
    let packages: Vec<String> = app
        .registry
        .borrow()
        .projects
        .iter()
        .filter_map(|e| TwaProject::load(&e.dir).ok())
        .map(|p| p.str("packageId").to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let entry = adw::EntryRow::builder().title("Package ID").build();
    if let Some(first) = packages.first() {
        entry.set_text(first);
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    let g = widgets::group(&column, "Application", "");
    g.add(&entry);

    if !packages.is_empty() {
        let mine = widgets::group(&column, "Your projects", "");
        for p in packages {
            let row = widgets::row(&p, "");
            row.set_activatable(true);
            let e = entry.clone();
            row.connect_activated(move |_| e.set_text(&p));
            mine.add(&row);
        }
    }

    let output = widgets::text_view("", false);
    let flow = widgets::actions(&column);
    let (a, e, s) = (app.clone(), entry.clone(), serial.clone());
    flow.append(&widgets::button("Launch", "", move || {
        let (s, p) = (s.clone(), e.text().trim().to_string());
        device_task(
            &a,
            "Launching…",
            move |adb| adb.launch(&s, &p),
            |app, _| app.toast("Launched"),
        );
    }));
    let (a, e, s, out) = (app.clone(), entry.clone(), serial.clone(), output.clone());
    flow.append(&widgets::button(
        "View Logs",
        "Recent log lines of the running app",
        move || {
            let (s, p, out) = (s.clone(), e.text().trim().to_string(), out.clone());
            device_task(
                &a,
                "Reading logs…",
                move |adb| adb.logs(&s, &p),
                move |_, text| {
                    out.buffer().set_text(&text);
                },
            );
        },
    ));
    let (a, s, out) = (app.clone(), serial.clone(), output.clone());
    flow.append(&widgets::button(
        "List Installed Apps",
        "Third party packages",
        move || {
            let (s, out) = (s.clone(), out.clone());
            device_task(
                &a,
                "Listing…",
                move |adb| adb.installed_packages(&s),
                move |_, list| {
                    out.buffer().set_text(&list.join("\n"));
                },
            );
        },
    ));
    let (a, e, s) = (app.clone(), entry, serial);
    let uninstall = widgets::button("Uninstall…", "", move || {
        let package = e.text().trim().to_string();
        if let Err(err) = bubbledesk::bubblewrap::validation::validate_package_id(&package) {
            widgets::error(&a, "Invalid package ID", &err.to_string());
            return;
        }
        let (a2, s) = (a.clone(), s.clone());
        widgets::confirm(
            &a,
            "Uninstall this application?",
            &format!(
                "{package} and all of its data will be removed from {s}. This cannot be undone."
            ),
            "Uninstall",
            true,
            move || {
                device_task(
                    &a2,
                    "Uninstalling…",
                    move |adb| adb.uninstall(&s, &package),
                    |app, _| app.toast("Uninstalled"),
                );
            },
        );
    });
    uninstall.add_css_class("destructive-action");
    flow.append(&uninstall);
    column.append(&widgets::scroller(&output, 220));

    let dialog = adw::Dialog::builder()
        .title("Manage application")
        .content_width(760)
        .content_height(600)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&gtk::ScrolledWindow::builder().child(&column).build()));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(&app.window));
}

fn endpoint_dialog(app: &Rc<App>, pairing: bool, refresh: Rc<dyn Fn()>) {
    let address = adw::EntryRow::builder()
        .title("IP address and port")
        .build();
    let code = adw::EntryRow::builder().title("Pairing code").build();
    let (a, ad, c) = (app.clone(), address.clone(), code.clone());
    widgets::form(
        app,
        if pairing {
            "Pair a device"
        } else {
            "Connect wirelessly"
        },
        if pairing { "Pair" } else { "Connect" },
        |column| {
            let g = widgets::group(
                column,
                "",
                if pairing {
                    "On Android 11+: Developer options → Wireless debugging → Pair device with pairing code."
                } else {
                    "Use the address shown on the Wireless debugging screen (it differs from the pairing port)."
                },
            );
            g.add(&address);
            if pairing {
                g.add(&code);
            }
        },
        move || {
            let endpoint = ad.text().trim().to_string();
            bubbledesk::android::adb::validate_endpoint(&endpoint).map_err(|e| e.to_string())?;
            let code = c.text().trim().to_string();
            let refresh = refresh.clone();
            device_task(
                &a,
                "Contacting the device…",
                move |adb| {
                    if pairing {
                        adb.pair(&endpoint, &code)
                    } else {
                        adb.connect(&endpoint)
                    }
                },
                move |app, output| {
                    app.toast(output.lines().last().unwrap_or("Done"));
                    refresh();
                },
            );
            Ok(())
        },
    );
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    let controls = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&controls);
    let devices = gtk::Box::new(gtk::Orientation::Vertical, 18);
    column.append(&devices);

    let refresh: Rc<dyn Fn()> = {
        let (app, devices) = (app.clone(), devices.clone());
        Rc::new(move || fill(&app, &devices))
    };

    let flow = widgets::actions(&controls);
    let r = refresh.clone();
    let button = widgets::button("Refresh", "", move || r());
    button.add_css_class("suggested-action");
    flow.append(&button);
    let (a, r) = (app.clone(), refresh.clone());
    flow.append(&widgets::button(
        "Pair Device…",
        "Wireless debugging pairing",
        move || {
            endpoint_dialog(&a, true, r.clone());
        },
    ));
    let (a, r) = (app.clone(), refresh.clone());
    flow.append(&widgets::button(
        "Connect Wirelessly…",
        "adb connect",
        move || {
            endpoint_dialog(&a, false, r.clone());
        },
    ));

    let help = widgets::group(&column, "Preparing your device", "");
    for (title, text) in [
        ("1. Enable developer options", "Settings → About phone → tap “Build number” seven times."),
        ("2. Enable USB debugging", "Settings → System → Developer options → USB debugging."),
        ("3. Authorise this computer", "Connect the cable, unlock the phone and accept the debugging prompt."),
        ("Linux permissions", "If the device shows “no permissions”, install your distribution's Android udev rules package and reconnect."),
    ] {
        help.add(&widgets::row(title, text));
    }
    let a = app.clone();
    app.with_tools(move |_| {
        if a.current_page() == Page::Devices {
            refresh();
        }
    });
    root
}

fn fill(app: &Rc<App>, holder: &gtk::Box) {
    while let Some(child) = holder.first_child() {
        holder.remove(&child);
    }
    let Some(adb) = adb(app) else {
        let g = widgets::group(
            holder,
            "ADB is not available",
            "Install the Android platform tools, or set the ADB path on the Dependencies page.",
        );
        let row = widgets::row("Dependencies", "");
        let a = app.clone();
        row.add_suffix(&widgets::button("Open", "", move || {
            a.show(Page::Dependencies)
        }));
        g.add(&row);
        return;
    };
    let spinner = gtk::Spinner::new();
    spinner.start();
    holder.append(&spinner);
    let (app, holder) = (app.clone(), holder.clone());
    widgets::background(
        move || adb.devices(),
        move |result| {
            while let Some(child) = holder.first_child() {
                holder.remove(&child);
            }
            let list = match result {
                Ok(l) => l,
                Err(e) => {
                    widgets::group(&holder, "Could not list devices", &format!("{e:#}"));
                    return;
                }
            };
            if list.is_empty() {
                widgets::group(
                    &holder,
                    "No devices connected",
                    "Connect a device and press Refresh.",
                );
                return;
            }
            for device in list {
                let g = widgets::group(
                    &holder,
                    if device.name.is_empty() {
                        &device.serial
                    } else {
                        &device.name
                    },
                    "",
                );
                widgets::property(&g, "Model", &device.model);
                widgets::property(&g, "Android version", &device.android_version);
                widgets::property(&g, "Connection", device.connection());
                widgets::property(&g, "Serial number", &device.serial);
                let status = widgets::property(
                    &g,
                    "Authorisation",
                    match device.state.as_str() {
                        "device" => "Authorised",
                        "unauthorized" => "Not authorised: accept the prompt on the device",
                        other => other,
                    },
                );
                if device.authorized() {
                    let (a, serial) = (app.clone(), device.serial.clone());
                    status.add_suffix(&widgets::button(
                        "Install APK…",
                        "Install or update",
                        move || {
                            let (a2, serial) = (a.clone(), serial.clone());
                            widgets::pick_file(&a, "Choose an APK", &[], move |apk| {
                                let serial = serial.clone();
                                device_task(
                                    &a2,
                                    "Installing…",
                                    move |adb| adb.install(&serial, &apk),
                                    |app, _| app.toast("Installed"),
                                );
                            });
                        },
                    ));
                    let (a, serial) = (app.clone(), device.serial.clone());
                    status.add_suffix(&widgets::button(
                        "Apps & Logs…",
                        "Launch, uninstall, view logs",
                        move || {
                            package_dialog(&a, serial.clone());
                        },
                    ));
                }
            }
        },
    );
}
