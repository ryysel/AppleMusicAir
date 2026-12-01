//! Runtime dependency checks and the small installable subset.
//!
//! The firmware provides aplay, D-Bus, Bluetooth and Quasar; those cannot be
//! installed from Entware. FFmpeg is the one package we can install safely via
//! opkg when it is missing.

use crate::config::DependencyOptions;
use anyhow::{bail, ensure, Result};
use serde::Serialize;
use std::{path::Path, process::Stdio, time::Duration};

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub path: String,
    pub required: bool,
    pub ok: bool,
    pub installable: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub ok: bool,
    pub checks: Vec<Check>,
}

impl Report {
    pub fn missing_required(&self) -> Vec<&Check> {
        self.checks
            .iter()
            .filter(|check| check.required && !check.ok)
            .collect()
    }
    pub fn text(&self) -> String {
        let mut out = String::new();
        for check in &self.checks {
            let state = if check.ok { "ok" } else { "missing" };
            let required = if check.required {
                "required"
            } else {
                "optional"
            };
            out.push_str(&format!(
                "{}: {state} ({required}, {})\n",
                check.name, check.path
            ));
        }
        out
    }
}

fn exists(path: &str) -> bool {
    Path::new(path).is_file()
}

fn ffmpeg_works(path: &str) -> bool {
    exists(path)
        && std::process::Command::new(path)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
}

fn entry(name: &str, path: &str, required: bool, installable: bool) -> Check {
    let ok = if name == "ffmpeg" {
        ffmpeg_works(path)
    } else {
        exists(path)
    };
    Check {
        name: name.into(),
        path: path.into(),
        required,
        ok,
        installable,
    }
}

/// Check configured FFmpeg/aplay plus the optional Bluetooth/AirPlay helpers.
pub fn check(ffmpeg: &str, aplay: &str) -> Report {
    let opkg = exists("/opt/bin/opkg");
    let checks = vec![
        entry("ffmpeg", ffmpeg, true, opkg),
        entry("aplay", aplay, true, false),
        entry("dbus-send", "/usr/bin/dbus-send", false, false),
        entry("bluetoothctl", "/usr/bin/bluetoothctl", false, false),
        entry("bluealsa", "/usr/bin/bluealsa", false, false),
        entry("bluealsa-aplay", "/usr/bin/bluealsa-aplay", false, false),
        entry("quasar maind", "/system/vendor/quasar/maind", false, false),
        entry("opkg", "/opt/bin/opkg", false, false),
    ];
    Report {
        ok: checks.iter().all(|check| !check.required || check.ok),
        checks,
    }
}

async fn opkg(args: &[&str]) -> Result<()> {
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new("/opt/bin/opkg")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await??;
    if !output.status.success() {
        bail!(
            "opkg {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Install the subset that Entware can provide. Firmware tools are reported but
/// never replaced: a second aplay/BlueALSA would fight the station daemons.
pub async fn install_missing(report: &Report) -> Result<Report> {
    if report
        .checks
        .iter()
        .any(|check| check.name == "ffmpeg" && !check.ok && check.installable)
    {
        println!("dependencies_install package=ffmpeg");
        opkg(&["update"]).await?;
        // A missing binary or a broken shared-library link can coexist with an
        // "installed" opkg database entry, e.g. after a manual cleanup.
        opkg(&[
            "install",
            "--force-reinstall",
            "ffmpeg",
            "libffmpeg",
            "libopus",
            "shine",
            "libx264",
            "zlib",
            "libbz2",
            "libmbedtls",
        ])
        .await?;
        ensure!(
            ffmpeg_works("/opt/bin/ffmpeg"),
            "opkg reported ffmpeg installed, but it still does not run"
        );
    }
    Ok(check(
        report
            .checks
            .iter()
            .find(|check| check.name == "ffmpeg")
            .map(|check| check.path.as_str())
            .unwrap_or("/opt/bin/ffmpeg"),
        report
            .checks
            .iter()
            .find(|check| check.name == "aplay")
            .map(|check| check.path.as_str())
            .unwrap_or("/usr/bin/aplay"),
    ))
}

pub async fn ensure(options: &DependencyOptions, ffmpeg: &str, aplay: &str) -> Result<Report> {
    let report = check(ffmpeg, aplay);
    if !options.check_on_start || report.ok {
        return Ok(report);
    }
    for check in report.missing_required() {
        println!("dependency_missing name={} path={}", check.name, check.path);
    }
    if !options.auto_install {
        println!("dependency_auto_install=off");
        return Ok(report);
    }
    let report = install_missing(&report).await?;
    for check in report.missing_required() {
        println!(
            "dependency_still_missing name={} path={}",
            check.name, check.path
        );
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_distinguishes_required_and_optional() {
        let report = check("/definitely/missing/ffmpeg", "/bin/sh");
        assert!(!report.ok);
        let missing: Vec<_> = report.missing_required();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].name, "ffmpeg");
    }

    #[test]
    fn text_lists_every_check() {
        let report = check("/definitely/missing/ffmpeg", "/bin/sh");
        let text = report.text();
        assert!(text.contains("ffmpeg: missing"));
        assert!(text.contains("aplay: ok"));
    }
}
