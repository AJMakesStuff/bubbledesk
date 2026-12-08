//! The GTK4 / Libadwaita front end.

pub mod assetlinks;
pub mod build;
pub mod dashboard;
pub mod devices;
pub mod job;
pub mod project_editor;
pub mod projects;
pub mod settings;
pub mod setup;
pub mod signing;
pub mod website;
pub mod widgets;
pub mod wizard;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use bubbledesk::android::signing::KeyRecord;
use bubbledesk::builds::History;
use bubbledesk::dependencies::{self, Toolchain};
use bubbledesk::projects::Registry;
use bubbledesk::storage::{self, AppDirs, Appearance, Settings};

pub const APP_ID: &str = "org.bubbledesk.BubbleDesk";

#[derive(Clone, PartialEq)]
pub enum Page {
    Dashboard,
    Projects,
    /// Project id and the tab to open.
    Project(String, &'static str),
    Create,
    Keys,
    History,
    Devices,
    Website,
    Generator,
    Dependencies,
    Settings,
}

const NAVIGATION: [(Page, &str, &str); 10] = [
    (Page::Dashboard, "Dashboard", "go-home-symbolic"),
    (Page::Projects, "My Projects", "folder-symbolic"),
    (Page::Create, "Create Application", "list-add-symbolic"),
    (Page::Keys, "Signing Keys", "dialog-password-symbolic"),
    (
        Page::History,
        "Build History",
        "document-open-recent-symbolic",
    ),
    (Page::Devices, "Connected Devices", "phone-symbolic"),
    (Page::Website, "Website Check", "web-browser-symbolic"),
    (
        Page::Generator,
        "Manifest Generator",
        "text-x-generic-symbolic",
    ),
    (
        Page::Dependencies,
        "Dependencies",
        "applications-system-symbolic",
    ),
    (Page::Settings, "Settings", "preferences-system-symbolic"),
];

pub struct App {
    pub application: adw::Application,
    pub window: adw::ApplicationWindow,
    pub dirs: AppDirs,
    pub settings: RefCell<Settings>,
    pub registry: RefCell<Registry>,
    pub history: RefCell<History>,
    pub keys: RefCell<Vec<KeyRecord>>,
    pub tools: RefCell<Toolchain>,
    /// False until the first dependency scan has finished.
    pub tools_ready: Cell<bool>,
    /// Dependency scans started, the newest one applied and those still running.
    scans: Cell<u64>,
    applied_scan: Cell<u64>,
    scanning: Cell<u32>,
    pub job: RefCell<Option<Rc<job::Job>>>,
    pub task_button: gtk::Button,
    toasts: adw::ToastOverlay,
    content: adw::Bin,
    title: adw::WindowTitle,
    list: gtk::ListBox,
    split: adw::OverlaySplitView,
    page: RefCell<Page>,
    wizard: RefCell<Option<Rc<wizard::Wizard>>>,
}

pub fn run() -> glib::ExitCode {
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::default())
        .build();
    application.connect_startup(|_| load_style());
    let state: Rc<RefCell<Option<Rc<App>>>> = Rc::default();
    application.connect_activate(move |application| {
        let existing = state.borrow().clone();
        match existing {
            Some(app) => app.window.present(),
            None => match App::new(application) {
                Ok(app) => {
                    *state.borrow_mut() = Some(app.clone());
                    app.window.present();
                    app.start();
                }
                Err(e) => {
                    eprintln!("bubbledesk: {e:#}");
                    application.quit();
                }
            },
        }
    });
    application.run()
}

fn load_style() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("../../resources/styles/style.css"));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        // Lets an uninstalled development build find the application icon.
        // Release builds must not embed the build directory.
        #[cfg(debug_assertions)]
        gtk::IconTheme::for_display(&display)
            .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/resources/icons"));
    }
    gtk::Window::set_default_icon_name(APP_ID);
}

impl App {
    fn new(application: &adw::Application) -> anyhow::Result<Rc<Self>> {
        let dirs = AppDirs::system()?;
        let settings = Settings::load(&dirs);
        let window = adw::ApplicationWindow::builder()
            .application(application)
            .title("BubbleDesk")
            .default_width(settings.window_width)
            .default_height(settings.window_height)
            .width_request(360)
            .height_request(420)
            .build();
        if settings.remember_window_size && settings.window_maximized {
            window.maximize();
        }

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["navigation-sidebar"])
            .build();
        for (_, label, icon) in NAVIGATION {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.append(&gtk::Image::from_icon_name(icon));
            row.append(&gtk::Label::builder().label(label).xalign(0.0).build());
            row.set_margin_top(6);
            row.set_margin_bottom(6);
            list.append(&row);
        }
        let sidebar = adw::ToolbarView::new();
        let sidebar_header = adw::HeaderBar::new();
        sidebar_header.set_title_widget(Some(&adw::WindowTitle::new("BubbleDesk", "")));
        sidebar.add_top_bar(&sidebar_header);
        sidebar.set_content(Some(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        ));

        let content = adw::Bin::new();
        let title = adw::WindowTitle::new("Dashboard", "");
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&title));
        let toggle = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Show or hide the sidebar (F9)")
            .active(!settings.sidebar_collapsed)
            .build();
        header.pack_start(&toggle);
        let task_button = gtk::Button::builder()
            .label("Show running task")
            .css_classes(["suggested-action"])
            .visible(false)
            .build();
        header.pack_end(&task_button);
        let main = adw::ToolbarView::new();
        main.add_top_bar(&header);
        main.set_content(Some(&content));

        let split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar)
            .content(&main)
            .max_sidebar_width(250.0)
            .show_sidebar(!settings.sidebar_collapsed)
            .build();
        split
            .bind_property("show-sidebar", &toggle, "active")
            .bidirectional()
            .sync_create()
            .build();
        let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            760.0,
            adw::LengthUnit::Sp,
        ));
        breakpoint.add_setter(&split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(breakpoint);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&split));
        window.set_content(Some(&toasts));

        let app = Rc::new(App {
            application: application.clone(),
            window,
            registry: RefCell::new(Registry::load(&dirs.projects_file())),
            history: RefCell::new(History::load(&dirs.history_file())),
            keys: RefCell::new(storage::load_json(&dirs.keys_file())),
            tools: RefCell::default(),
            tools_ready: Cell::new(false),
            scans: Cell::new(0),
            applied_scan: Cell::new(0),
            scanning: Cell::new(0),
            job: RefCell::default(),
            task_button,
            toasts,
            content,
            title,
            list,
            split,
            page: RefCell::new(Page::Dashboard),
            wizard: RefCell::default(),
            settings: RefCell::new(settings),
            dirs,
        });
        app.apply_appearance();
        Ok(app)
    }

    /// Connect signals and load the first page.
    fn start(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            let Some(app) = weak.upgrade() else { return };
            if let Some((page, ..)) = NAVIGATION.get(row.index() as usize) {
                app.show(page.clone());
                if app.split.is_collapsed() {
                    app.split.set_show_sidebar(false);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.task_button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let job = app.job.borrow().clone();
                if let Some(job) = job {
                    job.present(&app);
                }
            }
        });
        let f9 = gio::SimpleAction::new("toggle-sidebar", None);
        let split = self.split.clone();
        f9.connect_activate(move |_, _| split.set_show_sidebar(!split.shows_sidebar()));
        self.window.add_action(&f9);
        self.application
            .set_accels_for_action("win.toggle-sidebar", &["F9"]);

        let app = self.clone();
        self.window.connect_close_request(move |window| {
            let running = app.job.borrow().as_ref().is_some_and(|j| j.is_running());
            if running {
                let app2 = app.clone();
                widgets::confirm(
                    &app,
                    "A task is still running",
                    "Closing BubbleDesk cancels it.",
                    "Cancel Task and Quit",
                    true,
                    move || {
                        let job = app2.job.borrow().clone();
                        if let Some(job) = job {
                            job.cancel();
                        }
                        let app3 = app2.clone();
                        // Wait for the process group to stop: it is only
                        // killed forcibly after a few seconds.
                        let mut ticks = 0;
                        glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                            ticks += 1;
                            let running =
                                app3.job.borrow().as_ref().is_some_and(|j| j.is_running());
                            if running && ticks < 80 {
                                return glib::ControlFlow::Continue;
                            }
                            app3.save_window_state();
                            app3.application.quit();
                            glib::ControlFlow::Break
                        });
                    },
                );
                return glib::Propagation::Stop;
            }
            let _ = window;
            app.save_window_state();
            glib::Propagation::Proceed
        });

        let first_run = !self.settings.borrow().setup_complete;
        if first_run || self.settings.borrow().auto_check_dependencies {
            let app = self.clone();
            self.refresh_tools(move || {
                if first_run {
                    setup::first_run(&app);
                }
            });
        }
        // After the scan has started, so the page shows it as running.
        self.show(Page::Dashboard);
    }

    fn save_window_state(&self) {
        {
            let mut s = self.settings.borrow_mut();
            s.sidebar_collapsed = !self.split.is_collapsed() && !self.split.shows_sidebar();
            if s.remember_window_size {
                s.window_maximized = self.window.is_maximized();
                if !s.window_maximized {
                    s.window_width = self.window.width();
                    s.window_height = self.window.height();
                }
            }
        }
        self.save_settings();
    }

    pub fn apply_appearance(&self) {
        let scheme = match self.settings.borrow().appearance {
            Appearance::System => adw::ColorScheme::Default,
            Appearance::Light => adw::ColorScheme::ForceLight,
            Appearance::Dark => adw::ColorScheme::ForceDark,
        };
        adw::StyleManager::default().set_color_scheme(scheme);
    }

    pub fn current_page(&self) -> Page {
        self.page.borrow().clone()
    }

    pub fn show(self: &Rc<Self>, page: Page) {
        *self.page.borrow_mut() = page.clone();
        let nav = match &page {
            Page::Project(..) => Page::Projects,
            other => other.clone(),
        };
        if let Some(index) = NAVIGATION.iter().position(|(p, ..)| *p == nav) {
            self.list
                .select_row(self.list.row_at_index(index as i32).as_ref());
            self.title.set_title(NAVIGATION[index].1);
        }
        self.title.set_subtitle("");
        // These pages need the tools even when checking at start is turned off.
        let needs_tools = matches!(page, Page::Dependencies | Page::Create | Page::Project(..));
        if needs_tools && !self.tools_ready.get() && !self.scanning() {
            self.refresh_tools(|| {});
        }
        let widget: gtk::Widget = match page {
            Page::Dashboard => dashboard::build(self),
            Page::Projects => projects::build(self),
            Page::Project(id, tab) => {
                if let Some(entry) = self.registry.borrow().get(&id) {
                    self.title.set_title(&entry.title());
                    self.title.set_subtitle(&entry.dir.display().to_string());
                }
                project_editor::build(self, &id, tab)
            }
            Page::Create => {
                // The wizard keeps its answers while the user visits other pages.
                let existing = self.wizard.borrow().clone();
                let wizard = existing.unwrap_or_else(|| {
                    let w = wizard::Wizard::new(self);
                    *self.wizard.borrow_mut() = Some(w.clone());
                    w
                });
                wizard.widget()
            }
            Page::Keys => signing::build(self),
            Page::History => build::history_page(self),
            Page::Devices => devices::build(self),
            Page::Website => website::checker(self),
            Page::Generator => website::generator(self),
            Page::Dependencies => setup::page(self),
            Page::Settings => settings::build(self),
        };
        self.content.set_child(Some(&widget));
    }

    /// Rebuild the visible page after data changed.
    pub fn reload(self: &Rc<Self>) {
        self.show(self.current_page());
    }

    pub fn discard_wizard(&self) {
        self.wizard.borrow_mut().take();
    }

    pub fn toast(&self, message: &str) {
        let toast = adw::Toast::builder()
            .title(glib::markup_escape_text(message))
            .timeout(4)
            .build();
        self.toasts.add_toast(toast);
    }

    fn report_save(&self, result: anyhow::Result<()>) {
        if let Err(e) = result {
            self.toast(&format!("Could not save: {e:#}"));
        }
    }

    pub fn save_settings(&self) {
        self.report_save(self.settings.borrow().save(&self.dirs));
    }
    pub fn save_registry(&self) {
        self.report_save(self.registry.borrow().save(&self.dirs.projects_file()));
    }
    pub fn save_history(&self) {
        self.report_save(self.history.borrow().save(&self.dirs.history_file()));
    }
    pub fn save_keys(&self) {
        self.report_save(storage::save_json(
            &self.dirs.keys_file(),
            &*self.keys.borrow(),
        ));
    }

    /// Re-run dependency detection in the background.
    pub fn refresh_tools(self: &Rc<Self>, then: impl FnOnce() + 'static) {
        let settings = self.settings.borrow().clone();
        let dirs = self.dirs.clone();
        let app = self.clone();
        let scan = self.scans.get() + 1;
        self.scans.set(scan);
        self.scanning.set(self.scanning.get() + 1);
        widgets::background(
            move || dependencies::detect(&settings, &dirs, &dependencies::bubblewrap_config_path()),
            move |tools| {
                app.scanning.set(app.scanning.get().saturating_sub(1));
                // An older scan finishing late must not replace a newer result.
                if scan > app.applied_scan.get() {
                    app.applied_scan.set(scan);
                    *app.tools.borrow_mut() = tools;
                    let first = !app.tools_ready.replace(true);
                    match app.current_page() {
                        Page::Dashboard | Page::Dependencies => app.reload(),
                        Page::Project(..) if first => app.reload(),
                        Page::Create if first => {
                            let wizard = app.wizard.borrow().clone();
                            if let Some(wizard) = wizard {
                                wizard.tools_found();
                            }
                        }
                        _ => {}
                    }
                }
                then();
            },
        );
    }

    pub fn scanning(&self) -> bool {
        self.scanning.get() > 0
    }

    /// Run `then` once the dependency scan has happened at least once.
    pub fn with_tools(self: &Rc<Self>, then: impl FnOnce(&Rc<App>) + 'static) {
        if self.tools_ready.get() {
            then(self);
        } else {
            let app = self.clone();
            self.refresh_tools(move || then(&app));
        }
    }

    /// The Bubblewrap installation, or an explanatory error dialog.
    pub fn bubblewrap(self: &Rc<Self>) -> Option<bubbledesk::bubblewrap::cli::Bubblewrap> {
        let found = self.tools.borrow().bubblewrap.clone();
        if found.is_none() {
            if self.tools_ready.get() {
                widgets::error(
                    self,
                    "Bubblewrap is not installed",
                    "Open the Dependencies page to install or locate it.",
                );
            } else {
                self.toast("Still checking dependencies — try again in a moment.");
                self.refresh_tools(|| {});
            }
        }
        found
    }
}
