//! Android Debug Bridge. Nothing here runs unless the user asks for it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Result};

use crate::bubblewrap::runner::{capture, CommandSpec};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub serial: String,
    /// `device`, `unauthorized`, `offline`, ...
    pub state: String,
    pub model: String,
    pub product: String,
    pub name: String,
    pub android_version: String,
}

impl Device {
    pub fn connection(&self) -> &'static str {
        if self.serial.starts_with("emulator-") {
            "Emulator"
        } else if self.serial.contains(':') || self.serial.contains("._adb") {
            "Wi-Fi"
        } else {
            "USB"
        }
    }
    pub fn authorized(&self) -> bool {
        self.state == "device"
    }
}

/// Parse `adb devices -l`.
pub fn parse_devices(output: &str) -> Vec<Device> {
    output
        .lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let serial = words.next()?.to_string();
            let mut state = words.next()?.to_string();
            let mut d = Device::default();
            for word in words {
                match word.split_once(':') {
                    Some(("model", v)) => d.model = v.replace('_', " "),
                    Some(("product", v)) => d.product = v.to_string(),
                    Some(("device", v)) => d.name = v.to_string(),
                    _ => {}
                }
            }
            if state == "no" {
                state = "no permissions".into();
            }
            d.serial = serial;
            d.state = state;
            Some(d)
        })
        .collect()
}

/// `host:port` for `adb connect` and `adb pair`.
pub fn validate_endpoint(endpoint: &str) -> Result<()> {
    let ok = endpoint.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty()
            && !host.starts_with('-')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
            && port.parse::<u16>().is_ok_and(|p| p > 0)
    });
    if !ok {
        bail!("Enter an address such as 192.168.1.20:5555.");
    }
    Ok(())
}

pub struct Adb {
    pub program: PathBuf,
}

impl Adb {
    fn run(&self, args: &[&str], seconds: u64, what: &str) -> Result<String> {
        let spec = CommandSpec::new(&self.program).args(args.iter().copied());
        let out = capture(&spec, Duration::from_secs(seconds))?;
        let text = format!("{}{}", out.stdout, out.stderr);
        // adb often reports failures with exit code 0. Only these commands are
        // judged by their text: logs may contain any of these phrases.
        let reports_in_text = args
            .iter()
            .any(|a| matches!(*a, "connect" | "pair" | "install" | "uninstall"));
        let failed = !out.success()
            || (reports_in_text
                && [
                    "Failure [",
                    "failed to connect",
                    "cannot connect",
                    "Failed: ",
                ]
                .iter()
                .any(|m| text.contains(m)));
        if failed {
            if text.contains("unauthorized") {
                bail!("The device has not authorised this computer. Unlock it and accept the USB debugging prompt.\n{text}");
            }
            if text.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") {
                bail!("The installed app was signed with a different key. Uninstall it first.\n{text}");
            }
            if text.contains("INSTALL_FAILED_VERSION_DOWNGRADE") {
                bail!("The device has a newer version code installed.\n{text}");
            }
            if text.contains("No activities found") {
                bail!("The app is not installed on this device.\n{}", text.trim());
            }
            bail!("{what} failed.\n{}", text.trim());
        }
        Ok(text)
    }

    fn on(&self, serial: &str, args: &[&str], seconds: u64, what: &str) -> Result<String> {
        if serial.is_empty() || serial.starts_with('-') {
            bail!("invalid device serial");
        }
        let mut all = vec!["-s", serial];
        all.extend_from_slice(args);
        self.run(&all, seconds, what)
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        let mut list = parse_devices(&self.run(&["devices", "-l"], 30, "Listing devices")?);
        for d in list.iter_mut().filter(|d| d.authorized()) {
            let prop = |name: &str| {
                self.on(&d.serial, &["shell", "getprop", name], 10, "getprop")
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            };
            d.android_version = prop("ro.build.version.release");
            let maker = prop("ro.product.manufacturer");
            let model = prop("ro.product.model");
            if !model.is_empty() {
                d.name = format!("{maker} {model}").trim().to_string();
                d.model = model;
            }
        }
        Ok(list)
    }

    /// Install or update (`-r`) an APK.
    pub fn install(&self, serial: &str, apk: &Path) -> Result<String> {
        if !apk.is_file() {
            bail!("{} does not exist.", apk.display());
        }
        let apk = apk.to_string_lossy();
        self.on(serial, &["install", "-r", &apk], 600, "Installation")
    }

    pub fn launch(&self, serial: &str, package: &str) -> Result<()> {
        crate::bubblewrap::validation::validate_package_id(package)?;
        let out = self.on(
            serial,
            &[
                "shell",
                "monkey",
                "-p",
                package,
                "-c",
                "android.intent.category.LAUNCHER",
                "1",
            ],
            30,
            "Launching",
        )?;
        if out.contains("No activities found") {
            bail!("{package} is not installed on this device.");
        }
        Ok(())
    }

    /// Removes the app and its data. Callers must confirm with the user first.
    pub fn uninstall(&self, serial: &str, package: &str) -> Result<()> {
        crate::bubblewrap::validation::validate_package_id(package)?;
        self.on(serial, &["uninstall", package], 120, "Uninstalling")?;
        Ok(())
    }

    pub fn installed_packages(&self, serial: &str) -> Result<Vec<String>> {
        let out = self.on(
            serial,
            &["shell", "pm", "list", "packages", "-3"],
            60,
            "Listing applications",
        )?;
        let mut list: Vec<String> = out
            .lines()
            .filter_map(|l| l.trim().strip_prefix("package:"))
            .map(str::to_string)
            .collect();
        list.sort();
        Ok(list)
    }

    /// Recent log lines of a running application.
    pub fn logs(&self, serial: &str, package: &str) -> Result<String> {
        crate::bubblewrap::validation::validate_package_id(package)?;
        let pid = self
            .on(
                serial,
                &["shell", "pidof", "-s", package],
                20,
                "Finding the app process",
            )
            .unwrap_or_default();
        let pid = pid.trim();
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            bail!("{package} is not running. Launch it, then read the logs again. A TWA shows web content inside the browser's process.");
        }
        self.on(
            serial,
            &["logcat", "-d", "-t", "2000", &format!("--pid={pid}")],
            60,
            "Reading logs",
        )
    }

    pub fn pair(&self, endpoint: &str, code: &str) -> Result<String> {
        validate_endpoint(endpoint)?;
        if code.is_empty() || !code.chars().all(|c| c.is_ascii_digit()) {
            bail!("The pairing code is the number shown on the device.");
        }
        self.run(&["pair", endpoint, code], 60, "Pairing")
    }

    pub fn connect(&self, endpoint: &str) -> Result<String> {
        validate_endpoint(endpoint)?;
        self.run(&["connect", endpoint], 30, "Connecting")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_listing() {
        let out = "* daemon started successfully\nList of devices attached\n\
R58M123 device usb:1-2 product:a51 model:SM_A515F device:a51 transport_id:1\n\
192.168.1.5:5555 unauthorized transport_id:2\n\
emulator-5554 offline\n\n";
        let d = parse_devices(out);
        assert_eq!(d.len(), 3);
        assert_eq!(
            (d[0].model.as_str(), d[0].connection()),
            ("SM A515F", "USB")
        );
        assert!(!d[1].authorized());
        assert_eq!(d[1].connection(), "Wi-Fi");
        assert_eq!(d[2].connection(), "Emulator");
    }

    #[test]
    fn validates_endpoints() {
        validate_endpoint("192.168.1.20:5555").unwrap();
        for bad in ["192.168.1.20", "-x:1", "host:99999", "a b:1", ":5"] {
            assert!(validate_endpoint(bad).is_err(), "{bad}");
        }
    }
}
