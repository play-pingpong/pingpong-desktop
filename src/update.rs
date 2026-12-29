//! Looks whether there is a newer version, gets it, and has it put in the place of this one when the app ends. Velopack
//! does the work, in the same way on every system. This adds what it leaves out: it only takes what we signed, and it
//! sends nothing about anybody.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;

use pingpong_core::{Certificates, Client, Incoming, Outgoing};
use velopack::bundle::{Manifest, load_bundle_from_file};
use velopack::locator::{LocationContext, auto_locate_app_manifest};
use velopack::sources::UpdateSource;
use velopack::{Error, UpdateCheck, UpdateManager, VelopackApp, VelopackAsset, VelopackAssetFeed};

/// Only what we signed for other people's Macs with our certificate from Apple. Neither the website nor GitHub can
/// bring anything else into the app.
const OURS: &str = "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"BZ2JB93F6F\"";
const NAME: &str = "app.playpingpong.desktop";
pub const DOWNLOADS: &str = "https://www.playpingpong.app/downloads";
pub const CHANGES: &str = "https://www.playpingpong.app/changelog";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A newer version
#[derive(Clone)]
pub enum Update {
    /// It is on this computer and checked, and comes with the next start
    Ready(Box<Ready>),
    /// The app can't put it in place, so people have to get it
    ByHand { version: String },
}

#[derive(Clone)]
pub struct Ready {
    asset: VelopackAsset,
    site: String,
    folder: PathBuf,
}

impl Update {
    pub fn version(&self) -> &str {
        match self {
            Self::Ready(ready) => &ready.asset.Version,
            Self::ByHand { version } => version,
        }
    }

    /// What is new in it
    pub fn changes(&self) -> String {
        format!("{CHANGES}#v{}", self.version())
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

/// Has to be the first thing in the app, because Velopack also starts it to finish an update
pub fn start() {
    // By default it installs what it finds on the disk, before anybody has checked the signature
    VelopackApp::build().set_auto_apply_on_startup(false).run();
}

fn get(url: String, seconds: u64) -> Result<Incoming, Error> {
    let agent = concat!("pingpong-desktop/", env!("CARGO_PKG_VERSION"));
    let client = Client::new(agent, None, None, false, &Certificates::default());
    let answer = client.and_then(|client| {
        client.send(&Outgoing {
            method: "GET".into(),
            url,
            headers: Default::default(),
            body: None,
            timeout: seconds * 1000,
            follow_redirects: true,
            max_redirects: 5,
        })
    });
    let answer = answer.map_err(Error::Other)?;
    match answer.status {
        200 => Ok(answer),
        status => Err(Error::Other(format!("The server answered with {status}"))),
    }
}

/// Our website. Velopack has a source for websites too, but that one sends a number that is different for every person.
struct Site(String);

impl UpdateSource for Site {
    fn get_release_feed(
        &self,
        channel: &str,
        _: &Manifest,
        _: &str,
    ) -> Result<VelopackAssetFeed, Error> {
        let list = get(format!("{}/updates/releases.{channel}.json", self.0), 10)?;
        read_list(&list.text())
    }

    fn download_release_entry(
        &self,
        asset: &VelopackAsset,
        file: &Path,
        _: Option<Sender<i16>>,
    ) -> Result<(), Error> {
        let package = get(format!("{}/updates/{}", self.0, asset.FileName), 600)?;
        Ok(fs::write(file, package.body)?)
    }
}

/// Velopack writes a package to the name that the list gives it, so that may not lead to another folder
fn read_list(text: &str) -> Result<VelopackAssetFeed, Error> {
    let mut list: VelopackAssetFeed = serde_json::from_str(text)?;
    list.Assets.retain(|asset| {
        let name = &asset.FileName;
        let is_plain = |c: char| c.is_ascii_alphanumeric() || ".-_".contains(c);
        asset.PackageId == NAME && name.ends_with(".nupkg") && name.chars().all(is_plain)
    });
    Ok(list)
}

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

/// Finds a version that is newer than `have`, and gets it. `folder` is only used by this. Nothing goes wrong when there
/// is no answer, because the app asks again.
pub fn look(site: &str, have: &str, folder: PathBuf) -> Option<Update> {
    // Fails when the app wasn't made by packaging/release.sh, and such an app isn't for other people
    let manager = UpdateManager::new(Site(site.into()), None, None).ok()?;
    let UpdateCheck::UpdateAvailable(found) = manager.check_for_updates().ok()? else {
        return None;
    };
    let version = found.TargetFullRelease.Version.clone();
    if version == have {
        return None;
    }
    let ready = Ready {
        asset: found.TargetFullRelease.clone(),
        site: site.into(),
        folder,
    };
    let done = ready.can_install().and_then(|()| {
        let got = manager.download_updates(&found, None);
        got.map_err(|error| error.to_string())?;
        ready.check()
    });
    Some(match done {
        Ok(()) => Update::Ready(Box::new(ready)),
        Err(problem) => {
            eprintln!("PingPong {version} can't be installed by itself: {problem}");
            Update::ByHand { version }
        }
    })
}

impl Ready {
    /// Remembers which version was tried, to not try one again and again that doesn't work
    fn tried(&self) -> PathBuf {
        self.folder.join("tried")
    }

    fn can_install(&self) -> Result<(), String> {
        let text = |error: std::io::Error| error.to_string();
        let app = this_app().ok_or("This isn't an app in a folder")?;
        check_app(&app)?;
        // Fails for people who may not change it, and for an app that still is in the download. Velopack would ask
        // them for the password of an administrator.
        let probe = app.with_file_name(".PingPong-update");
        fs::create_dir(&probe).map_err(text)?;
        fs::remove_dir(&probe).map_err(text)?;
        match fs::read_to_string(self.tried()) {
            Ok(tried) if tried == self.asset.Version => Err("It didn't work the last time".into()),
            _ => Ok(()),
        }
    }

    /// Velopack only looks whether the package is complete. This unpacks it like Velopack does, and looks who made it.
    fn check(&self) -> Result<(), String> {
        let place = auto_locate_app_manifest(LocationContext::FromCurrentExe);
        let place = place.map_err(|error| error.to_string())?;
        let package = place.get_packages_dir().join(&self.asset.FileName);
        let app = self.folder.join("PingPong.app");
        fs::remove_dir_all(&self.folder).ok();
        fs::create_dir_all(&app).map_err(|error| error.to_string())?;
        let done = load_bundle_from_file(&package)
            .and_then(
                |bundle| match bundle.get_file_names()?.iter().all(|name| is_inside(name)) {
                    true => bundle.extract_lib_contents_to_path(&app, |_| {}),
                    false => Err(Error::Other(
                        "The package has files for other folders".into(),
                    )),
                },
            )
            .map_err(|error| error.to_string())
            .and_then(|()| check(&app, &self.asset.Version));
        fs::remove_dir_all(&self.folder).ok();
        if done.is_err() {
            // Otherwise Velopack takes it for a good one the next time
            fs::remove_file(&package).ok();
        }
        done
    }

    /// Starts the updater, which waits until the app has ended. Only then, because macOS compares a running app with its
    /// files, for example before it may read the keychain.
    pub fn install(&self, opens_again: bool) -> Result<(), String> {
        let text = |error: Error| error.to_string();
        let manager = UpdateManager::new(Site(self.site.clone()), None, None).map_err(text)?;
        // Checked again, because it can have been there for days
        self.check()?;
        fs::create_dir_all(&self.folder)
            .and_then(|()| fs::write(self.tried(), &self.asset.Version))
            .map_err(|error| error.to_string())?;
        manager
            .wait_exit_then_apply_updates(&self.asset, true, opens_again, Vec::<String>::new())
            .map_err(text)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_packages_with_a_plain_name() {
        let names = |id: &str, name: &str| {
            let list = format!(
                r#"{{"Assets":[{{"PackageId":"{id}","Version":"9.9.9","Type":"Full","FileName":"{name}","SHA1":"","Size":1}}]}}"#
            );
            read_list(&list).unwrap().Assets.len()
        };
        assert_eq!(
            names(NAME, "app.playpingpong.desktop-9.9.9-osx-full.nupkg"),
            1
        );
        for other in [
            "../a.nupkg",
            "/tmp/a.nupkg",
            "a/b.nupkg",
            "a.sh",
            "a.nupkg?b",
            "",
        ] {
            assert_eq!(names(NAME, other), 0, "{other}");
        }
        assert_eq!(names("another.app", "a.nupkg"), 0);
        assert!(read_list("<html>").is_err());
    }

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
        let info = include_str!("../packaging/Info.plist").replace("VERSION", "9.9.9");
        fs::write(app.join("Contents/Info.plist"), info).unwrap();
        let sign = ["--force", "--sign", "-"].map(OsStr::new);
        run("/usr/bin/codesign", &[&sign[..], &[app.as_ref()]].concat()).unwrap();
        assert!(check_signature(&app, &format!("identifier \"{NAME}\"")).is_ok());
        assert!(check(&app, "9.9.9").is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
