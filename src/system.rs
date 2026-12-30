//! What is different on macOS, Windows and Linux: where the app keeps its things, the trash, the time, and some words

use std::path::{Path, PathBuf};

pub const fn pick(mac: &'static str, windows: &'static str, linux: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else if cfg!(windows) {
        windows
    } else {
        linux
    }
}

/// A shortcut with Cmd on a Mac, and with Ctrl on the others
macro_rules! keys {
    ($rest:literal) => {
        $crate::system::pick(
            concat!("cmd-", $rest),
            concat!("ctrl-", $rest),
            concat!("ctrl-", $rest),
        )
    };
}
pub(crate) use keys;

pub const COMPUTER: &str = pick("Mac", "PC", "computer");
pub const TRASH: &str = pick("Trash", "Recycle Bin", "Trash");
pub const SHOW_FILE: &str = pick("Show in Finder", "Show in Explorer", "Show in Files");
pub const FULL_SCREEN: &str = pick("ctrl-cmd-f", "f11", "f11");
/// Where secret values are
pub const VAULT: &str = pick("keychain", "Credential Manager", "keyring");

/// Where the app keeps the history, drafts and settings
pub fn data_folder() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let set = |name| {
        let folder = std::env::var_os(name).map(PathBuf::from);
        folder.filter(|folder| folder.is_absolute())
    };
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/PingPong")
    } else if cfg!(windows) {
        // Not next to the app in Local, because taking the app off the computer empties that
        let roaming = set("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
        roaming.join("PingPong")
    } else {
        let shared = set("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        shared.join("pingpong")
    }
}

#[cfg(target_os = "macos")]
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let moved = NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None);
    moved.map_err(|error| error.localizedDescription().to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|error| error.to_string())
}

/// When the day of this moment began, both in millionths of a second
#[cfg(target_os = "macos")]
pub fn day_start(id: u64) -> u64 {
    use objc2_foundation::{NSCalendar, NSDate};
    let date = NSDate::dateWithTimeIntervalSince1970(id as f64 / 1e6);
    let start = NSCalendar::currentCalendar().startOfDayForDate(&date);
    (start.timeIntervalSince1970() * 1e6) as u64
}

/// The day and the time, as this Mac writes them
#[cfg(target_os = "macos")]
pub fn moment(id: u64) -> (String, String) {
    use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle};
    let date = NSDate::dateWithTimeIntervalSince1970(id as f64 / 1e6);
    let write = |day, time| {
        let format = NSDateFormatter::new();
        format.setDoesRelativeDateFormatting(true);
        format.setDateStyle(day);
        format.setTimeStyle(time);
        format.stringFromDate(&date).to_string()
    };
    let (none, medium) = (
        NSDateFormatterStyle::NoStyle,
        NSDateFormatterStyle::MediumStyle,
    );
    (write(medium, none), write(none, medium))
}

#[cfg(not(target_os = "macos"))]
fn local(id: u64) -> chrono::DateTime<chrono::Local> {
    let moment = chrono::DateTime::from_timestamp_micros(id as i64).unwrap_or_default();
    moment.with_timezone(&chrono::Local)
}

/// When the day of this moment began, both in millionths of a second
#[cfg(not(target_os = "macos"))]
pub fn day_start(id: u64) -> u64 {
    let day = local(id).date_naive().and_time(chrono::NaiveTime::MIN);
    // In a few places the clock is put forward at midnight, and that day begins later
    let start = (0..4).find_map(|hours| {
        let start = day + chrono::Duration::hours(hours);
        start.and_local_timezone(chrono::Local).earliest()
    });
    start.map_or(id, |start| start.timestamp_micros().max(0) as u64)
}

/// The day and the time
#[cfg(not(target_os = "macos"))]
pub fn moment(id: u64) -> (String, String) {
    let moment = local(id);
    let ago = chrono::Local::now().date_naive() - moment.date_naive();
    let day = match ago.num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => moment.format("%-d %b %Y").to_string(),
    };
    (day, moment.format("%H:%M:%S").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_days() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64;
        let start = day_start(now);
        assert!(start <= now && now - start < 25 * 3_600_000_000);
        assert_eq!(day_start(start), start);
        assert!(day_start(start - 1_000_000) < start);
        assert_eq!(moment(now).0, moment(start).0);
        assert_ne!(moment(start - 1_000_000).0, moment(start).0);
    }
}
