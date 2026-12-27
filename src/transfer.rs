//! A project as one zip file, in the same shape as in the web app

use std::collections::BTreeSet;
use std::io::{Cursor, Read, Write};

use pingpong_core::Files;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::project::{HOME, Opened, join};
use crate::space::slug;

/// These keep a harmful file from filling the memory or the disk
const MOST_IN_FILE: u64 = 5_000_000;
const MOST_IN_ALL: usize = 100_000_000;
const MOST_FILES: usize = 20_000;

/// The zip, and how many files stay out because they can't be read as a part of the project. In a folder with other
/// things those can be anything, also something private.
pub fn write(opened: &Opened) -> Result<(Vec<u8>, usize), String> {
    let home = opened.root(HOME).ok_or("No project is open")?;
    let mut paths = BTreeSet::from(["workspace.yml".to_string()]);
    let shared = home.files.keys().filter(|path| {
        let name = path.strip_prefix("environments/");
        name.is_some_and(|name| !name.contains('/')) && !home.is_broken(path)
    });
    paths.extend(shared.cloned());
    let mut left_out = 0;
    for collection in &home.collections {
        let project = &collection.project;
        let environments = project.environments.keys();
        let environments = environments.map(|name| format!("environments/{name}.yml"));
        let own = ["opencollection.yml".to_string()].into_iter();
        let own = own
            .chain(project.requests.keys().cloned())
            .chain(project.folders.keys().cloned())
            .chain(project.suites.keys().cloned())
            .chain(environments);
        paths.extend(own.map(|path| join(&collection.path, &path)));
        left_out += project.problems.len();
    }
    let around = slug(&home.name);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let files = home.files.iter().filter(|(path, _)| paths.contains(*path));
    let write = || {
        for (path, text) in files {
            zip.start_file(format!("{around}/{path}"), SimpleFileOptions::default())?;
            zip.write_all(text.as_bytes())?;
        }
        zip::result::ZipResult::Ok(())
    };
    write().map_err(|error| error.to_string())?;
    let done = zip.finish().map_err(|error| error.to_string())?;
    Ok((done.into_inner(), left_out))
}

fn is_project_file(path: &str) -> bool {
    let is_fine = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part != "__MACOSX"
            && !part.contains(['\\', ':'])
    };
    (path.ends_with(".yml") || path.ends_with(".yaml")) && path.split('/').all(is_fine)
}

/// The files of the project in a zip. They can be inside of a folder.
pub fn read(zip: &[u8]) -> Result<Files, String> {
    let not_zip = |_| "It isn't a zip file.".to_string();
    let mut zip = ZipArchive::new(Cursor::new(zip)).map_err(not_zip)?;
    if zip.len() > MOST_FILES {
        return Err(format!("It has more than {MOST_FILES} files."));
    }
    let (mut files, mut all) = (Files::new(), 0);
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|error| error.to_string())?;
        let path = entry.name().map_err(|error| error.to_string())?;
        let path = path.into_owned();
        if !entry.is_file() || !is_project_file(&path) {
            continue;
        }
        // What the zip says about a size doesn't have to be true
        let mut text = Vec::new();
        let mut entry = entry.take(MOST_IN_FILE + 1);
        entry
            .read_to_end(&mut text)
            .map_err(|error| error.to_string())?;
        all += text.len();
        if text.len() as u64 > MOST_IN_FILE || all > MOST_IN_ALL {
            return Err(format!("{path} is too large."));
        }
        let text = String::from_utf8(text).map_err(|_| format!("{path} isn't text."))?;
        files.insert(path, text);
    }
    let main = |path: &&String| {
        ["workspace.yml", "opencollection.yml"].contains(&path.rsplit('/').next().unwrap_or(path))
    };
    // The outermost one
    let main = files
        .keys()
        .filter(main)
        .min_by_key(|path| path.matches('/').count());
    let main = main.ok_or("It has no PingPong project in it.")?;
    let around = main
        .rfind('/')
        .map_or(String::new(), |end| main[..=end].into());
    let inside = |(path, text): (String, String)| Some((path.strip_prefix(&around)?.into(), text));
    Ok(files.into_iter().filter_map(inside).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Root;
    use crate::project::tests::{COLLECTION, TestFolder};

    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (path, text) in files {
            zip.start_file(*path, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn takes_only_the_project_along() {
        let request =
            "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: http://a.test\n";
        let workspace = "opencollection: \"1.0.0\"\ninfo:\n  name: Work\n  type: workspace\ncollections:\n  - name: Shop\n    path: api\n";
        let kept = [
            ("workspace.yml", workspace),
            ("environments/dev.yml", "name: dev\nvariables: []\n"),
            ("api/opencollection.yml", COLLECTION.1),
            ("api/sub/a.yml", request),
        ];
        let others = [
            ("docker-compose.yml", "password: x"),
            ("api/notes.yml", "- private"),
            ("api/.env.yml", "a: 1"),
        ];
        let folder = TestFolder::new(&[&kept[..], &others[..]].concat());
        let opened = Opened {
            roots: vec![Root::read(HOME, &folder.0)],
        };
        let (zip, left_out) = write(&opened).unwrap();
        let expected = kept.map(|(path, text)| (path.to_string(), text.to_string()));
        assert_eq!((read(&zip).unwrap(), left_out), (Files::from(expected), 1));
    }

    #[test]
    fn a_hostile_zip_does_no_harm() {
        let main = ("x/opencollection.yml", COLLECTION.1);
        let files = [
            main,
            ("x/../../evil.yml", "a"),
            ("/etc/evil.yml", "a"),
            ("x/run.sh", "a"),
            ("x/.git/a.yml", "a"),
        ];
        let found = read(&zip(&files)).unwrap();
        assert_eq!(found.keys().collect::<Vec<_>>(), ["opencollection.yml"]);
        let large = "a".repeat(MOST_IN_FILE as usize + 1);
        assert!(
            read(&zip(&[main, ("x/a.yml", &large)]))
                .unwrap_err()
                .contains("too large")
        );
        assert!(read(b"no").is_err() && read(&zip(&[("a.yml", "a")])).is_err());
    }
}
