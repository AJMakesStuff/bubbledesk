//! Dependencies page and first run guidance. Android components are installed
//! by Bubblewrap's own setup and by `sdkmanager`, which show their licences.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;

use bubbledesk::android::sdk;
use bubbledesk::bubblewrap::prompts::{Answer, PromptResponder};
use bubbledesk::bubblewrap::runner::{self, CommandSpec, RunContext};
use bubbledesk::dependencies::{self, Dependency, Health, Id};

use super::{job, widgets, App, Page};

fn run_command(ctx: &RunContext, spec: &CommandSpec, what: &str) -> anyhow::Result<()> {
    ctx.line(format!("$ {}", spec.preview()));
    let out = runner::run_pty(spec, ctx, &mut PromptResponder::new(|_| Answer::AskUser))?;
    if !out.success() {
        anyhow::bail!(
            "{what} failed with exit code {}.\n{}",
            out.code,
            tail(&out.lines)
        );
    }
    Ok(())
}

fn tail(lines: &[String]) -> String {
    lines[lines.len().saturating_sub(25)..].join("\n")
}

fn command_job(app: &Rc<App>, title: &'static str, spec: CommandSpec) {
    job::run(
        app,
        title,
        false,
        move |ctx| run_command(ctx, &spec, title),
        move |app, result, report| {
            if let Err(e) = result {
                if !report.cancelled {
                    widgets::error(app, &format!("{title} failed"), &format!("{e:#}"));
                }
            }
            app.refresh_tools(|| {});
        },
    );
}

/// `npm install -g @bubblewrap/cli`, user local when the global one is read only.
pub fn install_bubblewrap(app: &Rc<App>) {
    let Some(npm) = app.tools.borrow().npm.clone() else {
        widgets::error(app, "npm is not installed", "Install Node.js and npm with your distribution's package manager, then re-run diagnostics.");
        return;
    };
    let local = app.dirs.npm_prefix();
    let env = dependencies::node_env(
        &app.settings.borrow().custom_env,
        app.tools.borrow().node.as_deref(),
    );
    let app2 = app.clone();
    widgets::background(
        move || {
            let prefix = dependencies::npm_global_prefix(&npm, &env)?;
            let mut plan = dependencies::plan_install(&npm, &prefix, &local);
            plan.command.env = env;
            anyhow::Ok(plan)
        },
        move |result| match result {
            Err(e) => widgets::error(&app2, "Could not query npm", &format!("{e:#}")),
            Ok(plan) => {
                let place = match &plan.local_prefix {
                    Some(p) => format!("The global npm folder is not writable, so it is installed for your user in {}. sudo is never used.", p.display()),
                    None => "It is installed into your global npm folder.".to_string(),
                };
                let body = format!("{}\n\n{place}", plan.command.preview());
                let app3 = app2.clone();
                widgets::confirm(
                    &app2,
                    "Install the latest Bubblewrap?",
                    &body,
                    "Install",
                    false,
                    move || {
                        let command = plan.command.clone();
                        let local = plan.local_prefix.clone();
                        job::run(
                            &app3,
                            "Installing Bubblewrap",
                            false,
                            move |ctx| run_command(ctx, &command, "npm install"),
                            move |app, result, report| {
                                match result {
                                    Ok(()) => {
                                        if let Some(prefix) = local {
                                            app.settings.borrow_mut().bubblewrap_path =
                                                Some(prefix.join("bin/bubblewrap"));
                                        } else {
                                            // A previously configured path would hide the new copy.
                                            app.settings.borrow_mut().bubblewrap_path = None;
                                        }
                                        app.save_settings();
                                    }
                                    Err(e) if !report.cancelled => widgets::error(
                                        app,
                                        "Installation failed",
                                        &format!("{e:#}"),
                                    ),
                                    Err(_) => {}
                                }
                                app.refresh_tools(|| {});
                            },
                        );
                    },
                );
            }
        },
    );
}

fn check_updates(app: &Rc<App>) {
    let tools = app.tools.borrow();
    let (Some(npm), current) = (
        tools.npm.clone(),
        tools.bubblewrap.as_ref().and_then(|b| b.version.clone()),
    ) else {
        drop(tools);
        app.toast("npm is required to check for updates");
        return;
    };
    let env = dependencies::node_env(&app.settings.borrow().custom_env, tools.node.as_deref());
    drop(tools);
    app.toast("Asking the npm registry…");
    let app = app.clone();
    widgets::background(
        move || dependencies::latest_version(&npm, &env),
        move |result| match result {
            Err(e) => widgets::error(&app, "Update check failed", &format!("{e:#}")),
            Ok(latest) if current.as_deref() == Some(latest.as_str()) => {
                app.toast(&format!("Bubblewrap {latest} is up to date"));
            }
            Ok(latest) => {
                let current = current.unwrap_or_else(|| "not installed".into());
                let major = |v: &str| v.split('.').next().unwrap_or("").to_string();
                let warning = if major(&latest) != major(&current) {
                    "\n\nThis is a new major version. It may be incompatible with existing projects; back them up first."
                } else {
                    "\n\nUpdating regenerates Android projects with newer templates on their next update."
                };
                let a = app.clone();
                widgets::confirm(
                    &app,
                    "A different version is available",
                    &format!("Installed: {current}\nLatest: {latest}{warning}"),
                    "Update…",
                    false,
                    move || install_bubblewrap(&a),
                );
            }
        },
    );
}

/// Bubblewrap asks about JDK and SDK setup when its configuration is empty.
fn bubblewrap_setup(app: &Rc<App>) {
    let Some(bw) = app.bubblewrap() else { return };
    match bw.doctor() {
        Ok(spec) => command_job(app, "Bubblewrap setup and doctor", spec),
        Err(e) => widgets::error(app, "Not supported", &e.to_string()),
    }
}

/// Save a JDK or SDK directory, preferring `bubblewrap updateConfig`.
fn set_directory(app: &Rc<App>, jdk: bool, dir: PathBuf) {
    if jdk {
        match dependencies::jdk_version(&dir) {
            Some(v) if v.starts_with("17.0") => {}
            Some(v) => {
                widgets::error(
                    app,
                    "Incorrect Java version",
                    &format!("Bubblewrap requires JDK 17; this is {v}."),
                );
                return;
            }
            None => {
                widgets::error(
                    app,
                    "Not a JDK folder",
                    "Choose the folder that contains the “release” file and “bin/java”.",
                );
                return;
            }
        }
    } else if !sdk::accepted_by_bubblewrap(&dir) {
        widgets::error(
            app,
            "Invalid Android SDK path",
            "The folder needs a “tools” or “bin” folder from the Android command line tools.",
        );
        return;
    }
    {
        let mut s = app.settings.borrow_mut();
        if jdk {
            s.jdk_path = Some(dir.clone());
        } else {
            s.android_sdk_path = Some(dir.clone());
        }
    }
    app.save_settings();

    let config = dependencies::bubblewrap_config_path();
    let (old_jdk, old_sdk) = dependencies::read_bubblewrap_config(&config);
    let (j, s): (Option<&Path>, Option<&Path>) = if jdk {
        (Some(&dir), None)
    } else {
        (None, Some(&dir))
    };
    let bw = app.tools.borrow().bubblewrap.clone();
    match bw.filter(|_| old_jdk.is_some() && old_sdk.is_some()) {
        Some(bw) => match bw.update_config(j, s) {
            Ok(spec) => command_job(app, "bubblewrap updateConfig", spec),
            Err(e) => widgets::error(app, "Not supported", &e.to_string()),
        },
        None => {
            match dependencies::write_bubblewrap_config(&config, j, s) {
                Ok(()) => app.toast("Saved to Bubblewrap's configuration"),
                Err(e) => widgets::error(app, "Could not save", &format!("{e:#}")),
            }
            app.refresh_tools(|| {});
        }
    }
}

fn sdk_package(app: &Rc<App>, package: String) {
    let tools = app.tools.borrow().clone();
    let (Some(dir), Some(jdk)) = (tools.android_sdk, tools.jdk) else {
        widgets::error(app, "SDK and JDK required", "Run Bubblewrap setup first.");
        return;
    };
    let Some(manager) = sdk::sdkmanager(&dir) else {
        widgets::error(
            app,
            "sdkmanager not found",
            "The Android command line tools are missing.",
        );
        return;
    };
    let spec = CommandSpec::new(manager)
        .arg("--install")
        .arg(package)
        .arg(format!("--sdk_root={}", dir.display()))
        .env("JAVA_HOME", jdk.display().to_string())
        .env("ANDROID_HOME", dir.display().to_string());
    command_job(app, "sdkmanager", spec);
}

fn set_tool(app: &Rc<App>, id: Id, path: Option<PathBuf>) {
    {
        let mut s = app.settings.borrow_mut();
        match id {
            Id::Node => s.node_path = path,
            Id::Npm => s.npm_path = path,
            Id::Bubblewrap => s.bubblewrap_path = path,
            Id::Adb => s.adb_path = path,
            Id::Jdk => s.jdk_path = path,
            Id::AndroidSdk => s.android_sdk_path = path,
            _ => {}
        }
    }
    app.save_settings();
    app.refresh_tools(|| {});
}

fn dependency_row(app: &Rc<App>, group: &adw::PreferencesGroup, dep: &Dependency) {
    let (icon, class, word) = match dep.health {
        Health::Ok => ("object-select-symbolic", "success", "Compatible"),
        Health::Warning => ("dialog-warning-symbolic", "warning", "Needs attention"),
        Health::Missing => ("dialog-error-symbolic", "error", "Missing"),
    };
    let mut lines = vec![if dep.version.is_empty() {
        word.to_string()
    } else {
        format!("Version {} · {word}", dep.version)
    }];
    if let Some(path) = &dep.location {
        lines.push(path.display().to_string());
    }
    if !dep.detail.is_empty() {
        lines.push(dep.detail.clone());
    }
    let row = widgets::row(dep.name, &lines.join("\n"));
    row.add_prefix(&widgets::status_icon(icon, class, word));
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let id = dep.id;
    let a = app.clone();
    match id {
        Id::Node | Id::Npm | Id::Adb | Id::Bubblewrap => {
            if id == Id::Bubblewrap {
                let a2 = app.clone();
                if dep.health == Health::Missing {
                    let b =
                        widgets::button("Install", "npm install -g @bubblewrap/cli", move || {
                            install_bubblewrap(&a2)
                        });
                    b.add_css_class("suggested-action");
                    buttons.append(&b);
                } else {
                    buttons.append(&widgets::button("Check for Update", "", move || {
                        check_updates(&a2)
                    }));
                }
            }
            buttons.append(&widgets::icon_button(
                "folder-open-symbolic",
                "Choose the executable",
                move || {
                    let a2 = a.clone();
                    widgets::pick_file(&a, "Choose executable", &[], move |p| {
                        set_tool(&a2, id, Some(p))
                    });
                },
            ));
        }
        Id::Jdk | Id::AndroidSdk => {
            let jdk = id == Id::Jdk;
            buttons.append(&widgets::button(
                if jdk {
                    "Select JDK…"
                } else {
                    "Select SDK…"
                },
                "Reuse an existing installation",
                move || {
                    let a2 = a.clone();
                    widgets::pick_folder(&a, "Choose folder", move |p| set_directory(&a2, jdk, p));
                },
            ));
            if dep.health == Health::Warning {
                if let Some(path) = dep.location.clone() {
                    let a2 = app.clone();
                    buttons.append(&widgets::button(
                        "Use Detected",
                        "Save this folder for Bubblewrap",
                        move || {
                            set_directory(&a2, jdk, path.clone());
                        },
                    ));
                }
            }
        }
        Id::PlatformTools | Id::BuildTools => {
            if dep.health != Health::Ok {
                let package = if id == Id::PlatformTools {
                    Some("platform-tools".to_string())
                } else {
                    app.tools
                        .borrow()
                        .bubblewrap
                        .as_ref()
                        .and_then(|b| b.capabilities.build_tools_version.clone())
                        .map(|v| format!("build-tools;{v}"))
                };
                if let Some(package) = package {
                    buttons.append(&widgets::button(
                        "Install…",
                        "Runs sdkmanager; you will be asked to accept its licence",
                        move || {
                            sdk_package(&a, package.clone());
                        },
                    ));
                }
            }
        }
        Id::CommandLineTools => {}
    }
    // Offer to drop a configured path that no longer works.
    let configured = {
        let s = app.settings.borrow();
        match id {
            Id::Node => s.node_path.is_some(),
            Id::Npm => s.npm_path.is_some(),
            Id::Bubblewrap => s.bubblewrap_path.is_some(),
            Id::Adb => s.adb_path.is_some(),
            Id::Jdk => s.jdk_path.is_some(),
            Id::AndroidSdk => s.android_sdk_path.is_some(),
            _ => false,
        }
    };
    if configured && dep.health != Health::Ok {
        let a = app.clone();
        buttons.append(&widgets::button(
            "Reset Path",
            "Return to automatic detection",
            move || set_tool(&a, id, None),
        ));
    }
    row.add_suffix(&buttons);
    group.add(&row);
}

pub fn page(app: &Rc<App>) -> gtk::Widget {
    let (root, column) = widgets::page();
    let flow = widgets::actions(&column);
    let a = app.clone();
    let refresh = widgets::button("Re-run Diagnostics", "", move || {
        a.tools_ready.set(false);
        a.refresh_tools(|| {});
        a.reload();
    });
    refresh.add_css_class("suggested-action");
    flow.append(&refresh);
    let a = app.clone();
    flow.append(&widgets::button(
        "Run Bubblewrap Setup",
        "Offers to download JDK 17 and the Android SDK (bubblewrap doctor)",
        move || bubblewrap_setup(&a),
    ));
    if !app.tools_ready.get() {
        let spinner = gtk::Spinner::new();
        spinner.start();
        column.append(&spinner);
        return root;
    }
    let g = widgets::group(
        &column,
        "Dependencies",
        "Nothing is installed or updated without your approval.",
    );
    let report = app.tools.borrow().report.clone();
    for dep in &report {
        dependency_row(app, &g, dep);
    }
    root
}

/// Shown once, after the first dependency scan.
pub fn first_run(app: &Rc<App>) {
    let ready = app.tools.borrow().ready_to_build();
    let missing: Vec<&str> = app
        .tools
        .borrow()
        .report
        .iter()
        .filter(|d| d.health != Health::Ok)
        .map(|d| d.name)
        .collect();
    let body = if ready && missing.is_empty() {
        "Your development environment is ready. Choose “Create Application” to package your website.".to_string()
    } else if ready {
        format!(
            "You can create and build applications. Some parts are not installed yet:\n\n• {}\n\nBubblewrap offers to install missing build tools during the first build, after showing their licence. Device features need the platform tools.",
            missing.join("\n• ")
        )
    } else {
        format!(
            "BubbleDesk packages websites with Google's Bubblewrap. Some tools need attention:\n\n• {}\n\nOn the Dependencies page you can install Bubblewrap, then run its setup to download JDK 17 and the Android SDK, or point to existing installations.",
            missing.join("\n• ")
        )
    };
    let dialog = adw::AlertDialog::new(Some("Welcome to BubbleDesk"), Some(&body));
    dialog.add_response("later", "Later");
    dialog.add_response("open", if ready { "Get Started" } else { "Set Up Now" });
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    let a = app.clone();
    dialog.connect_response(None, move |_, response| {
        a.settings.borrow_mut().setup_complete = true;
        a.save_settings();
        if response == "open" {
            a.show(if ready {
                Page::Create
            } else {
                Page::Dependencies
            });
        }
    });
    dialog.present(Some(&app.window));
}
