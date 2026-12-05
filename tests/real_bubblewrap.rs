//! End to end tests against the installed Bubblewrap CLI.
//!
//! They are ignored by default because they need Bubblewrap, a configured JDK
//! 17 and an Android SDK. Run them with:
//!
//! ```text
//! cargo test --test real_bubblewrap -- --ignored --nocapture
//! ```
//!
//! The APK build test also needs the SDK build tools, with their licence already
//! accepted by you; the test never accepts a licence.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;

use serde_json::{json, Map};

use bubbledesk::android::signing::{Keytool, NewKey};
use bubbledesk::bubblewrap::cli::BuildOptions;
use bubbledesk::bubblewrap::project::TwaProject;
use bubbledesk::bubblewrap::runner::{Event, RunContext};
use bubbledesk::bubblewrap::workflow::{self, IconSource, NewProject};
use bubbledesk::credentials::KeyPasswords;
use bubbledesk::dependencies::{self, Toolchain};
use bubbledesk::storage::{AppDirs, Settings};

/// Serve a manifest and an icon on the loopback interface.
fn website() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let manifest = Arc::new(
        json!({
            "name": "Local Test App",
            "short_name": "LocalTest",
            "start_url": "/",
            "display": "standalone",
            "theme_color": "#336699",
            "background_color": "#ffffff",
            "icons": [{ "src": format!("{base}/icon.png"), "sizes": "512x512", "type": "image/png" }],
        })
        .to_string(),
    );
    let mut icon = Vec::new();
    image::RgbaImage::from_pixel(512, 512, image::Rgba([40, 90, 150, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut icon),
            image::ImageFormat::Png,
        )
        .unwrap();
    let icon = Arc::new(icon);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (manifest, icon) = (manifest.clone(), icon.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    return;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let (kind, body): (&str, &[u8]) = if request.contains("/icon.png") {
                    ("image/png", &icon)
                } else {
                    ("application/manifest+json", manifest.as_bytes())
                };
                let mut stream = reader.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            });
        }
    });
    base
}

fn toolchain(root: &std::path::Path) -> Toolchain {
    dependencies::detect(
        &Settings::default(),
        &AppDirs::under(root),
        &dependencies::bubblewrap_config_path(),
    )
}

fn context() -> RunContext {
    RunContext::new(|event| match event {
        Event::Step(s) => println!("== {s}"),
        Event::Line(l) => println!("{l}"),
        // Nothing may be left for a person to answer.
        Event::Ask(p) => panic!("unhandled Bubblewrap prompt: {p:?}"),
        Event::Screen(_) => {}
    })
}

fn passwords() -> KeyPasswords {
    KeyPasswords {
        store: "test-only-password".into(),
        key: "test-only-password".into(),
    }
}

#[test]
#[ignore = "needs an installed and configured Bubblewrap"]
fn generates_updates_and_builds_a_project() {
    // A space in the path catches quoting mistakes.
    let temp = tempfile::Builder::new()
        .prefix("bubbledesk e2e ")
        .tempdir()
        .unwrap();
    let tools = toolchain(temp.path());
    let bw = tools
        .bubblewrap
        .clone()
        .expect("Bubblewrap is not installed");
    let keytool = Keytool {
        program: tools.keytool.clone().expect("keytool is not available"),
    };

    let key = temp.path().join("keys/test.keystore");
    keytool
        .generate(
            &NewKey {
                path: key.clone(),
                alias: "android".into(),
                full_name: "Test Only".into(),
                organizational_unit: String::new(),
                organization: String::new(),
                country: String::new(),
                validity_days: 10_000,
            },
            &passwords(),
        )
        .unwrap();

    let base = website();
    let mut overrides = Map::new();
    for (name, value) in [
        ("name", json!("Local Test App")),
        ("launcherName", json!("LocalTest")),
        ("packageId", json!("com.example.localtest")),
        ("host", json!("example.com")),
        ("startUrl", json!("/")),
        ("display", json!("standalone")),
        ("orientation", json!("portrait")),
        ("themeColor", json!("#336699")),
        ("backgroundColor", json!("#FFFFFF")),
        ("appVersion", json!("2.3.4")),
        ("appVersionCode", json!(7)),
    ] {
        overrides.insert(name.into(), value);
    }
    // Long enough that Bubblewrap wraps the questions that show the path.
    let project = temp
        .path()
        .join(
            "a rather long folder name that makes the questions wrap "
                .repeat(2)
                .trim(),
        )
        .join("and then some more of the same to be quite certain of it")
        .join("Local Test");
    workflow::generate_project(
        &bw,
        &NewProject {
            directory: project.clone(),
            manifest_url: format!("{base}/manifest.json"),
            overrides,
            icons: BTreeMap::from([(
                "iconUrl".to_string(),
                IconSource::Url(format!("{base}/icon.png")),
            )]),
            key_path: key.clone(),
            key_alias: "android".into(),
        },
        &context(),
    )
    .unwrap();

    let loaded = TwaProject::load(&project).unwrap();
    assert_eq!(loaded.str("packageId"), "com.example.localtest");
    assert_eq!(loaded.str("host"), "example.com");
    assert_eq!(loaded.str("orientation"), "portrait");
    assert_eq!(loaded.version_name(), "2.3.4");
    assert_eq!(loaded.version_code(), 7);
    assert_eq!(
        loaded.number("minSdkVersion"),
        Some(workflow::MIN_SDK_VERSION)
    );
    assert_eq!(loaded.key_path(), Some(key));
    assert!(project.join("app/build.gradle").is_file());
    let gradle = std::fs::read_to_string(project.join("app/build.gradle")).unwrap();
    assert!(gradle.contains("com.example.localtest"));
    assert!(!loaded.needs_update());

    // Unknown properties survive an update.
    let mut edited = loaded.clone();
    edited.set("myCustomProperty", json!({ "keep": true }));
    edited.save().unwrap();
    workflow::update_project(&bw, &project, &context()).unwrap();
    let after = TwaProject::load(&project).unwrap();
    assert_eq!(after.json["myCustomProperty"], json!({ "keep": true }));
    assert_eq!(after.version_code(), 7);

    let has_build_tools = tools
        .report
        .iter()
        .any(|d| d.id == dependencies::Id::BuildTools && d.health == dependencies::Health::Ok);
    if !has_build_tools {
        println!("SKIPPED APK build: Android build tools are not installed.");
        return;
    }
    let outputs = workflow::build_project(
        &bw,
        &project,
        Some(&passwords()),
        &BuildOptions {
            skip_pwa_validation: true,
            ..Default::default()
        },
        &context(),
    )
    .unwrap();
    assert!(outputs.apk.is_some_and(|p| p.is_file()));
    assert!(outputs.aab.is_some_and(|p| p.is_file()));
}
