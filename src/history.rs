//! What was sent and what came back, one file for each time, in the folder of the app. It never gets into a project,
//! because responses often hold tokens.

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
/// All of it is in memory while its project is open
const MOST_IN_ALL: usize = 25_000_000;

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

    pub fn save(&self, folder: &Path) -> Result<(), String> {
        write_file(folder, self.id, self)
    }

    pub fn delete(&self, folder: &Path) {
        remove_file(folder, self.id);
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

/// The newest first. A file that can't be read is left out.
pub fn read<T: DeserializeOwned>(folder: &Path, id: fn(&T) -> u64) -> Vec<T> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let read = |path: PathBuf| serde_json::from_slice(&fs::read(path).ok()?).ok();
    let mut list: Vec<T> = files.filter_map(|file| read(file.path())).collect();
    list.sort_by_key(|past| std::cmp::Reverse(id(past)));
    list
}

/// Lets go of the oldest
pub fn trim(list: &mut Vec<Past>, most: usize, folder: &Path) {
    let mut all = 0;
    let kept = list.iter().take(most).take_while(|past| {
        all += past.body.len() + past.text.len();
        all <= MOST_IN_ALL
    });
    let count = kept.count();
    for past in list.drain(count..) {
        past.delete(folder);
    }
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
    fn keeps_the_newest() {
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
        for id in 1..=5 {
            past(id, 1).save(&folder.0).unwrap();
        }
        let all = || read(&folder.0, |past: &Past| past.id);
        let mut list = all();
        assert_eq!(
            list.iter().map(|past| past.id).collect::<Vec<_>>(),
            [5, 4, 3, 2, 1]
        );
        trim(&mut list, 3, &folder.0);
        assert_eq!((list.len(), &all()), (3, &list));
        // Not more than fits in memory either
        let mut large = vec![past(9, MOST_IN_ALL), past(8, 1)];
        trim(&mut large, 100, &folder.0);
        assert_eq!(large.len(), 1);
    }
}
