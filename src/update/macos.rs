//! Who made an update for macOS: the signature that Apple checks too

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use velopack::Error;
use velopack::bundle::load_bundle_from_file;

use super::NAME;

/// Only what we signed for other people's Macs with our certificate from Apple. Neither the website nor GitHub can
/// bring anything else into the app.
const OURS: &str = "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"BZ2JB93F6F\"";

/// Velopack unpacks a file to wherever its name leads, which happens before the signature can be checked
fn is_inside(name: &str) -> bool {
    let is_plain = |part: &str| !["", ".", ".."].contains(&part) && !part.contains('\\');
    let is_ours = name.starts_with("lib/app/Contents/") || !name.contains("lib/");
    // A link could lead out too, and this is the only one that an app of ours has
    let is_link = name.contains("__symlink");
    name.split('/').all(is_plain)
        && is_ours
        && (!is_link || name == "lib/app/Contents/MacOS/sq.version.__symlink")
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

/// Fails for people who may not change the app, and for one that still is in the download. Velopack would ask them for
/// the password of an administrator.
pub fn can_replace_app() -> Result<(), String> {
    let text = |error: std::io::Error| error.to_string();
    let app = this_app().ok_or("This isn't an app in a folder")?;
    check_app(&app)?;
    let probe = app.with_file_name(".PingPong-update");
    fs::create_dir(&probe).map_err(text)?;
    fs::remove_dir(&probe).map_err(text)
}

/// Unpacks it in `folder` like Velopack does, and looks who made it
pub fn check_package(package: &Path, version: &str, folder: &Path) -> Result<(), String> {
    let app = folder.join("PingPong.app");
    fs::create_dir_all(&app).map_err(|error| error.to_string())?;
    load_bundle_from_file(package)
        .and_then(
            |bundle| match bundle.get_file_names()?.iter().all(|name| is_inside(name)) {
                true => bundle.extract_lib_contents_to_path(&app, |_| {}),
                false => Err(Error::Other(
                    "The package has files for other folders".into(),
                )),
            },
        )
        .map_err(|error| error.to_string())?;
    check(&app, version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_only_into_its_folder() {
        for name in [
            "app.playpingpong.desktop.nuspec",
            "_rels/.rels",
            "lib/app/Contents/MacOS/PingPong",
            "lib/app/Contents/MacOS/sq.version.__symlink",
        ] {
            assert!(is_inside(name), "{name}");
        }
        for name in [
            "lib/app/Contents/../../../.zshrc",
            "lib/app//etc/hosts",
            "lib/app/PingPong",
            ".lib/app/./.zshrc",
            "lib/app/Contents/a\\..\\b",
            "lib/app/Contents/out.__symlink",
        ] {
            assert!(!is_inside(name), "{name}");
        }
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
        let info = include_str!("../../packaging/Info.plist").replace("VERSION", "9.9.9");
        fs::write(app.join("Contents/Info.plist"), info).unwrap();
        let sign = ["--force", "--sign", "-"].map(OsStr::new);
        run("/usr/bin/codesign", &[&sign[..], &[app.as_ref()]].concat()).unwrap();
        assert!(check_signature(&app, &format!("identifier \"{NAME}\"")).is_ok());
        assert!(check(&app, "9.9.9").is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
