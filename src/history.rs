//! What was sent and what came back, one file for each time, in the folder of the app. It never gets into a project,
//! because responses often hold tokens. Nothing is ever thrown away by itself, so only a short index of it is in memory.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pingpong_core::Incoming;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::project::{Answer, size};

/// A few larger ones would push everything else out
const MOST_IN_BODY: usize = 5_000_000;
const INDEX: &str = "index.jsonl";

/// What the list shows of a request that was sent
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Brief {
    pub id: u64,
    pub request: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub environment: Option<String>,
    pub status: u16,
    pub time: Option<u64>,
}

/// A line of the index. New ones are only added at its end.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Line {
    Gone { gone: u64 },
    Sent(Brief),
}

/// The same request on one day, the latest first
#[derive(Debug, PartialEq)]
pub struct Group {
    pub key: String,
    /// When its day began, in microseconds
    pub day: u64,
    /// The places in the list
    pub places: Vec<usize>,
}

/// Puts the same requests of a day together, at the place of the latest one. Another environment is another request.
pub fn groups(
    list: &[Brief],
    is_shown: impl Fn(&Brief) -> bool,
    is_grouped: bool,
    day_start: impl Fn(u64) -> u64,
) -> Vec<Group> {
    let (mut groups, mut known) = (Vec::<Group>::new(), HashMap::new());
    let mut day = u64::MAX;
    for (place, sent) in list.iter().enumerate().filter(|(_, sent)| is_shown(sent)) {
        // The list is sorted, so most are on the same day as the one before
        if sent.id < day {
            day = day_start(sent.id);
        }
        let Brief {
            id,
            method,
            url,
            environment,
            ..
        } = sent;
        let key = match is_grouped {
            true => format!("{day} {method} {url} {environment:?}"),
            false => id.to_string(),
        };
        let index = *known.entry(key.clone()).or_insert(groups.len());
        if index == groups.len() {
            let places = Vec::new();
            groups.push(Group { key, day, places });
        }
        groups[index].places.push(place);
    }
    groups
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Past {
    /// When it was sent, in microseconds. It is the name of its file too.
    pub id: u64,
    pub request: String,
    pub name: String,
    pub method: String,
    /// As it is written in the request, so secret values aren't in it
    pub url: String,
    pub environment: Option<String>,
    /// The file of the request at that time
    pub text: String,
    pub status: u16,
    pub status_text: String,
    pub time: Option<u64>,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Why the body isn't here
    pub note: Option<String>,
}

/// What is known before there is an answer
pub struct Sent {
    pub request: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub environment: Option<String>,
    pub text: String,
}

impl Past {
    /// None when nothing came back
    pub fn new(sent: Sent, answer: &Answer) -> Option<Self> {
        let incoming = answer.incoming.as_ref()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let (body, note) = match std::str::from_utf8(&incoming.body) {
            Ok(_) if incoming.body.len() > MOST_IN_BODY => {
                let size = size(incoming.body.len());
                let note = format!("The history doesn't keep bodies as large as this one, {size}.");
                (String::new(), Some(note))
            }
            Ok(text) => (text.to_string(), None),
            Err(_) => {
                let note = "The history keeps only text, and this body was something else.";
                (String::new(), Some(note.into()))
            }
        };
        Some(Past {
            id: u64::try_from(now.as_micros()).ok()?,
            request: sent.request,
            name: sent.name,
            method: sent.method,
            url: sent.url,
            environment: sent.environment,
            text: sent.text,
            status: incoming.status,
            status_text: incoming.status_text.clone(),
            time: answer.result.response_time,
            headers: incoming.headers.clone(),
            body,
            note,
        })
    }

    pub fn incoming(&self) -> Incoming {
        Incoming {
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            body: self.body.clone().into_bytes(),
        }
    }

    pub fn brief(&self) -> Brief {
        Brief {
            id: self.id,
            request: self.request.clone(),
            name: self.name.clone(),
            method: self.method.clone(),
            url: self.url.clone(),
            environment: self.environment.clone(),
            status: self.status,
            time: self.time,
        }
    }

    pub fn save(&self, folder: &Path) -> Result<(), String> {
        write_file(folder, self.id, self)?;
        add_line(folder, &Line::Sent(self.brief()))
    }
}

fn file(folder: &Path, id: u64) -> PathBuf {
    folder.join(format!("{id}.json"))
}

pub fn write_file(folder: &Path, id: u64, what: &impl Serialize) -> Result<(), String> {
    let written = (|| {
        fs::create_dir_all(folder)?;
        let mut options = File::options();
        options.write(true).create_new(true);
        // Only for the person whose Mac this is
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
            .open(file(folder, id))?
            .write_all(&serde_json::to_vec(what)?)
    })();
    written.map_err(|error: std::io::Error| format!("{}: {error}", folder.display()))
}

pub fn remove_file(folder: &Path, id: u64) {
    fs::remove_file(file(folder, id)).ok();
}

fn add_line(folder: &Path, line: &Line) -> Result<(), String> {
    let mut options = File::options();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = (|| {
        // Starts a new line too, because the last one can have been cut off
        let line = format!("\n{}\n", serde_json::to_string(line)?);
        options.open(folder.join(INDEX))?.write_all(line.as_bytes())
    })();
    written.map_err(|error: std::io::Error| format!("{}: {error}", folder.display()))
}

/// Everything that was sent, the newest first
pub fn read(folder: &Path) -> Vec<Brief> {
    let Ok(index) = fs::read(folder.join(INDEX)) else {
        // From before there was an index
        let list: Vec<_> = read_files(folder, |past: &Past| past.id);
        let list: Vec<_> = list.iter().map(Past::brief).collect();
        for sent in list.iter().rev() {
            add_line(folder, &Line::Sent(sent.clone())).ok();
        }
        return list;
    };
    let (mut list, mut gone) = (Vec::new(), HashSet::new());
    for line in index.split(|byte| *byte == b'\n') {
        match serde_json::from_slice(line) {
            Ok(Line::Sent(sent)) => list.push(sent),
            Ok(Line::Gone { gone: id }) => drop(gone.insert(id)),
            Err(_) => {}
        }
    }
    list.retain(|sent| !gone.contains(&sent.id));
    list.sort_by_key(|sent| std::cmp::Reverse(sent.id));
    list
}

/// With its request and response
pub fn load(folder: &Path, id: u64) -> Option<Past> {
    serde_json::from_slice(&fs::read(file(folder, id)).ok()?).ok()
}

pub fn delete(folder: &Path, id: u64) {
    remove_file(folder, id);
    add_line(folder, &Line::Gone { gone: id }).ok();
}

/// How many bytes it takes
pub fn size_of(folder: &Path) -> u64 {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| Some(file.metadata().ok()?.len()))
        .sum()
}

/// The files of a folder, the newest first. One that can't be read is left out.
pub fn read_files<T: DeserializeOwned>(folder: &Path, id: fn(&T) -> u64) -> Vec<T> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let read = |path: PathBuf| serde_json::from_slice(&fs::read(path).ok()?).ok();
    let mut list: Vec<T> = files.filter_map(|file| read(file.path())).collect();
    list.sort_by_key(|past| std::cmp::Reverse(id(past)));
    list
}

/// When the day of this moment began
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::TestFolder;

    #[test]
    fn keeps_everything() {
        let folder = TestFolder::new(&[("broken.json", "{")]);
        let past = |id: u64, body: usize| Past {
            id,
            request: "home|:a.yml".into(),
            name: "A".into(),
            method: "GET".into(),
            url: "{{host}}/a".into(),
            environment: None,
            text: String::new(),
            status: 200,
            status_text: "OK".into(),
            time: Some(3),
            headers: Vec::new(),
            body: "x".repeat(body),
            note: None,
        };
        // Files from before there was an index
        for id in 1..=2 {
            write_file(&folder.0, id, &past(id, 1)).unwrap();
        }
        let ids = || {
            let list = read(&folder.0).into_iter();
            list.map(|sent| sent.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(), [2, 1]);
        for id in 3..=5 {
            past(id, 1).save(&folder.0).unwrap();
        }
        // The app was closed while it wrote a line
        let index = folder.0.join(INDEX);
        let mut text = fs::read_to_string(&index).unwrap();
        text += "{\"id\": 6, \"requ";
        fs::write(&index, text).unwrap();
        past(7, 2).save(&folder.0).unwrap();
        delete(&folder.0, 4);
        assert_eq!(ids(), [7, 5, 3, 2, 1]);
        assert_eq!(load(&folder.0, 7).unwrap(), past(7, 2));
        assert!(load(&folder.0, 4).is_none() && size_of(&folder.0) > 100);
    }

    #[test]
    fn puts_the_same_requests_of_a_day_together() {
        let sent = |id: u64, url: &str, environment: Option<&str>| Brief {
            id,
            request: String::new(),
            name: String::new(),
            method: "GET".into(),
            url: url.into(),
            environment: environment.map(String::from),
            status: 200,
            time: None,
        };
        let list = [
            sent(29, "a", None),
            sent(28, "b", None),
            sent(27, "a", None),
            sent(26, "a", Some("dev")),
            sent(12, "a", None),
        ];
        let places = |is_grouped: bool| {
            let groups = groups(&list, |sent| sent.id != 28, is_grouped, |id| id / 10 * 10);
            let groups = groups.into_iter();
            groups
                .map(|group| (group.day, group.places))
                .collect::<Vec<_>>()
        };
        let all = [(20, vec![0, 2]), (20, vec![3]), (10, vec![4])];
        assert_eq!(places(true), all);
        assert_eq!(places(false).len(), 4);
    }
}
