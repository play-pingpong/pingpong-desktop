//! Looks whether there is a newer version, gets it, and has it put in the place of this one when the app ends. Velopack
//! does the work, in the same way on every system. This adds what it leaves out: it only takes what we signed, and it
//! sends nothing about anybody.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use pingpong_core::{Certificates, Client, Incoming, Outgoing};
use velopack::bundle::Manifest;
use velopack::locator::{LocationContext, auto_locate_app_manifest};
use velopack::sources::UpdateSource;
use velopack::{Error, UpdateCheck, UpdateManager, VelopackApp, VelopackAsset, VelopackAssetFeed};

#[cfg(target_os = "macos")]
#[path = "update/macos.rs"]
mod system;

pub const NAME: &str = "app.playpingpong.desktop";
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
        system::can_replace_app()?;
        match fs::read_to_string(self.tried()) {
            Ok(tried) if tried == self.asset.Version => Err("It didn't work the last time".into()),
            _ => Ok(()),
        }
    }

    /// Velopack only looks whether the package is complete, so this looks who made it
    fn check(&self) -> Result<(), String> {
        let place = auto_locate_app_manifest(LocationContext::FromCurrentExe);
        let place = place.map_err(|error| error.to_string())?;
        let package = place.get_packages_dir().join(&self.asset.FileName);
        fs::remove_dir_all(&self.folder).ok();
        let done = system::check_package(&package, &self.asset.Version, &self.folder);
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

/// Windows and Linux have nothing yet that says who made a package, so people get the new version from the website
#[cfg(not(target_os = "macos"))]
mod system {
    use std::path::Path;

    const PROBLEM: &str = "Nothing says yet who made an update for this system";

    pub fn can_replace_app() -> Result<(), String> {
        Err(PROBLEM.into())
    }

    pub fn check_package(_: &Path, _: &str, _: &Path) -> Result<(), String> {
        Err(PROBLEM.into())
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
}
