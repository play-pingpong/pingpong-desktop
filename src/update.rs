//! Looks whether there is a newer version, gets it, and puts it in the place of this one when the app ends. It only asks
//! our website for a small file and the download, and sends nothing about anybody.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use pingpong_core::{Certificates, Client, Incoming, Outgoing};

/// Only what we signed for other people's Macs with our certificate from Apple. Neither the website nor GitHub can
/// bring anything else into the app.
const OURS: &str = "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"BZ2JB93F6F\"";
const NAME: &str = "app.playpingpong.desktop";
pub const DOWNLOADS: &str = "https://www.playpingpong.app/downloads";
pub const CHANGES: &str = "https://www.playpingpong.app/changelog";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn numbers(version: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<_>> = version.split('.').map(|part| part.parse().ok()).collect();
    parts.filter(|parts| parts.len() == 3)
}

/// A newer version
#[derive(Clone, PartialEq, Debug)]
pub enum Update {
    /// It is on this Mac and checked, and comes with the next start
    Ready { version: String, folder: PathBuf },
    /// The app can't put it in place, so people have to get it
    ByHand { version: String },
}

impl Update {
    pub fn version(&self) -> &str {
        match self {
            Self::Ready { version, .. } | Self::ByHand { version } => version,
        }
    }
}

/// Where new versions come from. Nowhere while somebody works on the app itself, and only a test can say another place.
pub fn site() -> Option<String> {
    if cfg!(feature = "driver") {
        std::env::var("PINGPONG_SITE").ok()
    } else if cfg!(any(test, debug_assertions)) {
        None
    } else {
        Some("https://www.playpingpong.app".into())
    }
}

/// The version in the file, when it is newer than this one
fn newer(file: &str, current: &str) -> Option<String> {
    let file: serde_json::Value = serde_json::from_str(file).ok()?;
    let version = file["version"].as_str()?;
    (numbers(version)? > numbers(current)?).then(|| version.into())
}

fn get(url: String, seconds: u64) -> Result<Incoming, String> {
    let agent = concat!("pingpong-desktop/", env!("CARGO_PKG_VERSION"));
    let client = Client::new(agent, None, None, false, &Certificates::default())?;
    let answer = client.send(&Outgoing {
        method: "GET".into(),
        url,
        headers: Default::default(),
        body: None,
        timeout: seconds * 1000,
        follow_redirects: true,
        max_redirects: 5,
    })?;
    match answer.status {
        200 => Ok(answer),
        status => Err(format!("The server answered with {status}")),
    }
}

/// Finds a version that is newer than `current`, and gets it into `folder`, which only this uses. Nothing goes wrong
/// when there is no answer, because the app asks again.
pub fn look(site: &str, current: &str, folder: PathBuf) -> Option<Update> {
    let answer = get(format!("{site}/desktop.json"), 10).ok()?;
    let version = newer(&answer.text(), current)?;
    Some(match prepare(site, &version, &folder) {
        Ok(()) => Update::Ready { version, folder },
        Err(problem) => {
            eprintln!("PingPong {version} can't be installed by itself: {problem}");
            Update::ByHand { version }
        }
    })
}

/// The app that is running, such as /Applications/PingPong.app
fn this_app() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let app = program.ancestors().nth(3)?;
    (app.extension()? == "app").then(|| app.into())
}

fn run(program: &str, args: &[&OsStr]) -> Result<String, String> {
    let done = Command::new(program).args(args).output();
    let done = done.map_err(|error| format!("{program}: {error}"))?;
    if !done.status.success() {
        let problem = String::from_utf8_lossy(&done.stderr);
        return Err(format!("{program}: {}", problem.trim()));
    }
    Ok(String::from_utf8_lossy(&done.stdout).trim().into())
}

fn check_signature(file: &Path, rule: &str) -> Result<(), String> {
    let rule = format!("-R={rule}");
    let args = ["--verify", "--deep", "--strict", &rule].map(OsStr::new);
    run(
        "/usr/bin/codesign",
        &[&args[..], &[file.as_os_str()]].concat(),
    )
    .map(drop)
}

fn check_app(app: &Path) -> Result<(), String> {
    check_signature(app, &format!("{OURS} and identifier \"{NAME}\""))
}

/// Also the version, because an old one of ours with a known problem has our signature too
fn check(app: &Path, version: &str) -> Result<(), String> {
    check_app(app)?;
    let args = ["-extract", "CFBundleShortVersionString", "raw"].map(OsStr::new);
    let info = app.join("Contents/Info.plist");
    let found = run(
        "/usr/bin/plutil",
        &[&args[..], &[info.as_os_str()]].concat(),
    )?;
    match found == version {
        true => Ok(()),
        false => Err(format!("The download has version {found}")),
    }
}

// shortcut: doesn't look at the macOS that a version needs, look at LSMinimumSystemVersion before the app needs more than 13
fn prepare(site: &str, version: &str, folder: &Path) -> Result<(), String> {
    let text = |error: std::io::Error| error.to_string();
    let app = this_app().ok_or("This isn't an app in a folder")?;
    check_app(&app)?;
    let place = app.parent().ok_or("The app has no folder")?;
    // Fails for people who may not change it, and for an app that still is in the download
    let probe = place.join(".PingPong-update");
    fs::create_dir(&probe).map_err(text)?;
    fs::remove_dir(&probe).map_err(text)?;
    if fs::read_to_string(folder.join("failed")).is_ok_and(|failed| failed == version) {
        return Err("It didn't work the last time".into());
    }
    let new = folder.join("PingPong.app");
    // It was ready before, but the app ended in another way, such as with a crash
    if new.exists() && check(&new, version).is_ok() {
        return Ok(());
    }

    let disk = folder.join("disk");
    let detach = || {
        run(
            "/usr/bin/hdiutil",
            &["detach".as_ref(), "-force".as_ref(), disk.as_ref()],
        )
    };
    // Only there when the app ended in the middle of this
    detach().ok();
    if folder.exists() {
        fs::remove_dir_all(folder).map_err(text)?;
    }
    fs::create_dir_all(&disk).map_err(text)?;
    if fs::metadata(folder).map_err(text)?.dev() != fs::metadata(place).map_err(text)?.dev() {
        return Err("The app is on another disk".into());
    }
    let image = folder.join("PingPong.dmg");
    let answer = get(format!("{site}/download/PingPong-v{version}.dmg"), 600)?;
    fs::write(&image, answer.body).map_err(text)?;
    check_signature(&image, OURS)?;
    let attach = [
        "attach",
        "-quiet",
        "-readonly",
        "-nobrowse",
        "-noautoopen",
        "-mountpoint",
    ];
    let attach = attach.map(OsStr::new);
    run(
        "/usr/bin/hdiutil",
        &[&attach[..], &[disk.as_ref(), image.as_ref()]].concat(),
    )?;
    let copied = run(
        "/usr/bin/ditto",
        &[disk.join("PingPong.app").as_ref(), new.as_ref()],
    );
    // macOS can still be looking at it. It is only untidy when it stays, and the next time tries again.
    for _ in 0..10 {
        if detach().is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    copied?;
    fs::remove_file(&image).ok();
    check(&new, version)
}

/// Puts the new version in the place of this one. Only when the app ends, because macOS compares a running app with its
/// files, for example before it may read the keychain.
pub fn install(version: &str, folder: &Path) {
    let Some(app) = this_app() else { return };
    let (new, old) = (folder.join("PingPong.app"), folder.join("Old.app"));
    // Checked again, because it can have been there for days
    let done = check(&new, version).and_then(|()| {
        fs::rename(&app, &old).map_err(|error| error.to_string())?;
        fs::rename(&new, &app).map_err(|error| {
            // Without this, there would be no app at all
            fs::rename(&old, &app).ok();
            error.to_string()
        })
    });
    match done {
        Ok(()) => fs::remove_dir_all(folder).ok(),
        Err(problem) => {
            eprintln!("PingPong {version} couldn't be installed: {problem}");
            fs::write(folder.join("failed"), version).ok()
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_is_newer() {
        let of = |version: &str| newer(&format!("{{\"version\": \"{version}\"}}"), "0.9.0");
        assert_eq!(of("0.10.0").as_deref(), Some("0.10.0"));
        for other in ["0.9.0", "0.8.12", "1.0", "1.0.0-beta", "<b>9.9.9</b>", ""] {
            assert_eq!(of(other), None, "{other}");
        }
        assert_eq!(newer("<html>", "0.9.0"), None);
    }

    #[test]
    fn takes_only_apps_that_we_signed() {
        // Signed by Apple, but not by us
        let calculator = Path::new("/System/Applications/Calculator.app");
        assert!(check_signature(calculator, "anchor apple").is_ok());
        assert!(check_app(calculator).is_err());

        // Has our name, but anybody can sign it like this
        let folder = std::env::temp_dir().join(format!("pingpong-update-{}", std::process::id()));
        let app = folder.join("PingPong.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::copy("/usr/bin/true", app.join("Contents/MacOS/PingPong")).unwrap();
        let info = include_str!("../packaging/Info.plist").replace("VERSION", "9.9.9");
        fs::write(app.join("Contents/Info.plist"), info).unwrap();
        let sign = ["--force", "--sign", "-"].map(OsStr::new);
        run("/usr/bin/codesign", &[&sign[..], &[app.as_ref()]].concat()).unwrap();
        assert!(check_signature(&app, &format!("identifier \"{NAME}\"")).is_ok());
        assert!(check(&app, "9.9.9").is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
