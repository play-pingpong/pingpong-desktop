//! Where everything is on the disk: the workspaces, the requests that aren't saved yet, and the projects from
//! somewhere else

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use pingpong_core::{Result, change_file, write_file};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::draft::Draft;
use crate::project::{DRAFTS, HOME, Opened, Root, is_draft, join, name_of};

/// What the app remembers until the next start
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub active: usize,
    pub spaces: Vec<Space>,
}

/// A workspace, and what belongs to it on this Mac only
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Space {
    pub name: String,
    pub folder: PathBuf,
    drafts: PathBuf,
    /// Projects from somewhere else that are shown with it
    pub projects: Vec<Link>,
    pub selected: Option<String>,
    pub environment: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub folder: PathBuf,
    /// The name of a project that gets its files with the first request that is saved in it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

/// The folder of the app
pub struct Store(pub PathBuf);

/// What a chosen folder is
#[derive(Debug, PartialEq)]
pub enum Choice {
    Workspace(PathBuf),
    /// The projects in it, or the one it is in
    Projects(Vec<PathBuf>),
    New(Link),
}

/// Where to save a request
pub enum Target {
    /// The id of a collection, or of a folder in one
    Place(String),
    NewCollection(String),
}

const COLLECTION: &str = "opencollection: \"1.0.0\"\n";
const WORKSPACE: &str = "opencollection: \"1.0.0\"\ninfo:\n  type: workspace\n";
const REQUEST: &str = "info:\n  type: http\nhttp:\n  method: GET\n  url: \"\"\n";

macro_rules! example {
    ($($path:literal),* $(,)?) => { [$(($path, include_str!(concat!("example/", $path)))),*] };
}
/// The same as in the web app
const EXAMPLE: [(&str, &str); 9] = example![
    "opencollection.yml",
    "products/folder.yml",
    "products/list-products.yml",
    "products/get-product.yml",
    "orders/folder.yml",
    "orders/list-orders.yml",
    "orders/get-order.yml",
    "orders/get-customer.yml",
    "suites/follow-an-order.suite.yaml",
];

impl Store {
    /// There is always a workspace, also after the file of the app got lost or damaged
    pub fn load(&self) -> Result<State> {
        let path = self.0.join("state.json");
        let mut state: State = match fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|_| {
                fs::rename(&path, self.0.join("state.damaged.json")).ok();
                State::default()
            }),
            Err(_) => State::default(),
        };
        if state.spaces.is_empty() {
            let folders = fs::read_dir(self.0.join("workspaces"))
                .into_iter()
                .flatten()
                .flatten();
            let mut folders: Vec<_> = folders.map(|entry| entry.path()).collect();
            folders.retain(|folder| folder.join("workspace.yml").is_file());
            folders.sort();
            for folder in folders {
                self.add(&mut state, folder)?;
            }
            state.active = 0;
        }
        if state.spaces.is_empty() {
            self.create(&mut state, "My workspace")?;
        }
        state.active = state.active.min(state.spaces.len() - 1);
        Ok(state)
    }

    pub fn save(&self, state: &State) -> Result<()> {
        let path = self.0.join("state.json");
        let new = self.0.join("state.json.new");
        let text = serde_json::to_vec_pretty(state).map_err(|error| error.to_string())?;
        fs::write(&new, text)
            .and_then(|()| fs::rename(&new, &path))
            .map_err(|error| problem(&path, error))
    }

    /// Makes a workspace in the folder of the app, and opens it
    pub fn create(&self, state: &mut State, name: &str) -> Result<()> {
        let folder = free(&self.0.join("workspaces"), &slug(name), "");
        create(&folder.join("workspace.yml"), &named(WORKSPACE, name)?)?;
        self.add(state, folder)
    }

    /// Opens a workspace from any folder
    pub fn add(&self, state: &mut State, folder: PathBuf) -> Result<()> {
        if let Some(index) = state.spaces.iter().position(|space| space.folder == folder) {
            state.active = index;
            return Ok(());
        }
        let name = Root::read(HOME, &folder).name;
        // Its unsaved requests are still there when only the file of the app got lost
        let taken = |drafts: &PathBuf| state.spaces.iter().any(|space| space.drafts == *drafts);
        let own = self.0.join("drafts").join(slug(&name_of(&folder)));
        let is_own = folder.starts_with(self.0.join("workspaces")) && !taken(&own);
        let drafts = if is_own {
            own
        } else {
            free(&self.0.join("drafts"), &slug(&name), "")
        };
        if !drafts.join("opencollection.yml").exists() {
            create(
                &drafts.join("opencollection.yml"),
                &named(COLLECTION, "Not saved yet")?,
            )?;
        }
        state.spaces.push(Space {
            name,
            folder,
            drafts,
            ..Space::default()
        });
        state.active = state.spaces.len() - 1;
        Ok(())
    }
}

impl Space {
    pub fn open(&self) -> Opened {
        let mut roots = vec![
            Root::read(DRAFTS, &self.drafts),
            Root::read(HOME, &self.folder),
        ];
        for Link { folder, new } in &self.projects {
            let key = folder.to_string_lossy();
            roots.push(match new {
                Some(name) if !folder.join("opencollection.yml").exists() => {
                    Root::planned(&key, folder, name.clone())
                }
                _ => Root::read(&key, folder),
            });
        }
        Opened { roots }
    }
}

/// A new request that isn't saved anywhere yet, or the one that nobody has typed in so far
pub fn new_request(opened: &Opened) -> Result<String> {
    let root = opened.root(DRAFTS).ok_or("No workspace is open")?;
    let ids = |path: &String| format!("{DRAFTS}|:{path}");
    let paths = root
        .collections
        .iter()
        .flat_map(|collection| collection.project.requests.keys());
    let mut empty = Draft::default();
    change_file(REQUEST, |file| empty = Draft::read(file))?;
    if let Some(id) = paths
        .map(ids)
        .find(|id| opened.draft(id).as_ref() == Some(&empty))
    {
        return Ok(id);
    }
    let path = free(&root.folder, "request", ".yml");
    create(&path, REQUEST)?;
    Ok(ids(&name_of(&path)))
}

/// Saves a request in a collection, and returns its new id
pub fn keep(opened: &Opened, id: &str, name: &str, target: &Target) -> Result<String> {
    let text = opened.text(id).ok_or("The request is not there any more")?;
    let (root, collection, folder) = match target {
        Target::NewCollection(name) => {
            let home = opened.root(HOME).ok_or("No workspace is open")?;
            let path = add_collection(
                home,
                name,
                &[("opencollection.yml", &named(COLLECTION, name)?)],
            )?;
            (home, path, String::new())
        }
        Target::Place(place) => {
            let (root, collection, folder) = opened
                .find(place)
                .ok_or("The collection is not there any more")?;
            (root, collection.path.clone(), folder)
        }
    };
    let place = root.folder.join(&collection);
    let main = place.join("opencollection.yml");
    // A project that was only planned gets its files now
    if !main.exists() {
        create(&main, &named(COLLECTION, &root.name)?)?;
    }
    let path = free(&place.join(&folder), &slug(name), ".yml");
    create(&path, &named(text, name)?)?;
    if is_draft(id) {
        remove(opened, id, &|path| {
            fs::remove_file(path).map_err(|error| problem(path, error))
        })?;
    }
    Ok(format!(
        "{}|{collection}:{}",
        root.key,
        join(&folder, &name_of(&path))
    ))
}

/// Gives a request or a collection another name. Its file stays where it is, because suites can name it.
pub fn rename(opened: &Opened, id: &str, name: &str) -> Result<()> {
    let (root, collection, path) = opened.find(id).ok_or("It is not there any more")?;
    let path = if path.is_empty() {
        "opencollection.yml"
    } else {
        &path
    };
    let path = join(&collection.path, path);
    let before = root
        .files
        .get(&path)
        .ok_or("Its file is not there any more")?;
    written(
        write_file(&root.folder, &path, before, &named(before, name)?),
        &path,
    )
}

/// Removes a request, or a collection of the workspace. `remove` gets the file or folder.
pub fn remove(opened: &Opened, id: &str, remove: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    let (root, collection, path) = opened.find(id).ok_or("It is not there any more")?;
    if !path.is_empty() {
        return remove(&root.folder.join(&collection.path).join(path));
    }
    if root.key != HOME || collection.path.is_empty() {
        return Err("Only a collection of the workspace can be removed".into());
    }
    remove(&root.folder.join(&collection.path))?;
    change_workspace(root, |list| {
        list.retain(|entry| entry["path"].as_str().map(tidy) != Some(collection.path.as_str()));
    })
}

/// Adds the example, and returns the id of its first request
pub fn add_example(opened: &Opened) -> Result<String> {
    let home = opened.root(HOME).ok_or("No workspace is open")?;
    let path = add_collection(home, "Example shop", &EXAMPLE)?;
    Ok(format!("{HOME}|{path}:products/list-products.yml"))
}

fn add_collection(home: &Root, name: &str, files: &[(&str, &str)]) -> Result<String> {
    let folder = free(&home.folder.join("collections"), &slug(name), "");
    for (path, text) in files {
        create(&folder.join(path), text)?;
    }
    let path = format!("collections/{}", name_of(&folder));
    change_workspace(home, |list| {
        list.push(json!({ "name": name, "path": path }))
    })?;
    Ok(path)
}

fn change_workspace(home: &Root, change: impl FnOnce(&mut Vec<Value>)) -> Result<()> {
    let path = "workspace.yml";
    let before = home
        .files
        .get(path)
        .ok_or("The workspace has no workspace.yml")?;
    let text = change_file(before, |file| {
        let mut list = file
            .get("collections")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        change(&mut list);
        file.insert("collections".into(), list.into());
    })?;
    written(write_file(&home.folder, path, before, &text), path)
}

fn tidy(path: &str) -> &str {
    let path = path.strip_prefix("./").unwrap_or(path);
    path.strip_suffix('/').unwrap_or(path)
}

fn written(result: Result<bool>, path: &str) -> Result<()> {
    match result? {
        true => Ok(()),
        false => Err(format!(
            "{path} was changed by another program just now. Please try again."
        )),
    }
}

fn named(text: &str, name: &str) -> Result<String> {
    change_file(text, |file: &mut Map<String, Value>| {
        let info = file.entry("info").or_insert(json!({}));
        if info.is_null() {
            *info = json!({});
        }
        if let Some(info) = info.as_object_mut() {
            info.insert("name".into(), name.into());
        }
    })
}

/// A name for a file, as the web app makes them
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for letter in name.to_lowercase().chars() {
        if letter.is_alphanumeric() {
            slug.push(letter);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.chars().take(60).collect();
    match slug.trim_matches('-') {
        "" => "untitled".into(),
        // These have a meaning in a project
        name @ ("folder" | "opencollection" | "workspace" | "environments") => format!("{name}-1"),
        name => name.into(),
    }
}

/// The first path that isn't taken: `a.yml`, `a-2.yml` and so on
fn free(folder: &Path, name: &str, ending: &str) -> PathBuf {
    let numbered = |count| match count {
        1 => folder.join(format!("{name}{ending}")),
        _ => folder.join(format!("{name}-{count}{ending}")),
    };
    (1..)
        .map(numbered)
        .find(|path| !path.exists())
        .unwrap_or_default()
}

/// Makes a new file and never replaces one
fn create(path: &Path, text: &str) -> Result<()> {
    let written = (|| {
        fs::create_dir_all(path.parent().unwrap_or(path))?;
        File::options()
            .write(true)
            .create_new(true)
            .open(path)?
            .write_all(text.as_bytes())
    })();
    written.map_err(|error| problem(path, error))
}

fn problem(path: &Path, error: std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// No folder is refused. One that has no project gets one, without writing anything yet.
pub fn look_at(folder: &Path) -> Result<Choice> {
    let folder = folder
        .canonicalize()
        .map_err(|error| problem(folder, error))?;
    if folder.join("opencollection.yml").is_file() {
        return Ok(Choice::Projects(vec![folder]));
    }
    if folder.join("workspace.yml").is_file() {
        return Ok(Choice::Workspace(folder));
    }
    // A folder inside a project
    let mut around = folder.ancestors().skip(1);
    if let Some(project) = around.find(|folder| folder.join("opencollection.yml").is_file()) {
        return Ok(Choice::Projects(vec![project.into()]));
    }
    let (inside, is_empty) = search(&folder);
    if !inside.is_empty() {
        return Ok(Choice::Projects(inside));
    }
    let new = Some(name_of(&folder));
    // Files of other tools end in .yml too, and would look like broken requests. So the project gets its own folder.
    let folder = if is_empty {
        folder
    } else {
        free(&folder, "pingpong", "")
    };
    Ok(Choice::New(Link { folder, new }))
}

/// The projects in a folder, and whether it is empty. It ends soon, also when somebody chooses the whole disk.
fn search(folder: &Path) -> (Vec<PathBuf>, bool) {
    const MOST_FILES: usize = 20_000;
    const MOST_LEVELS: usize = 5;
    const MOST_PROJECTS: usize = 20;
    let (mut found, mut is_empty, mut count) = (Vec::new(), true, 0);
    let mut left = VecDeque::from([(folder.to_path_buf(), 0)]);
    while let Some((folder, level)) = left.pop_front() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            count += 1;
            if count > MOST_FILES || found.len() == MOST_PROJECTS {
                return (found, is_empty);
            }
            let name = entry.file_name();
            // Such as .git and .DS_Store
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            is_empty = false;
            // Links aren't followed, so this never goes around in circles
            if !entry.file_type().is_ok_and(|kind| kind.is_dir())
                || name == "node_modules"
                || name == "target"
            {
                continue;
            }
            let path = entry.path();
            if path.join("opencollection.yml").is_file() {
                found.push(path);
            } else if level < MOST_LEVELS {
                left.push_back((path, level + 1));
            }
        }
    }
    found.sort();
    (found, is_empty)
}

#[cfg(target_os = "macos")]
pub fn move_to_trash(path: &Path) -> Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let moved = NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None);
    moved.map_err(|error| error.localizedDescription().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Kind;
    use crate::project::tests::{COLLECTION as SHOP, TestFolder};

    fn start(folder: &TestFolder) -> (Store, State) {
        let store = Store(folder.0.canonicalize().unwrap().join("app"));
        let state = store.load().unwrap();
        (store, state)
    }

    fn delete(path: &Path) -> Result<()> {
        if path.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        }
        .map_err(|error| error.to_string())
    }

    fn names(opened: &Opened) -> Vec<String> {
        opened.nodes().into_iter().map(|node| node.name).collect()
    }

    #[test]
    fn starts_with_a_workspace() {
        let folder = TestFolder::new(&[("other/a.txt", "")]);
        let (store, mut state) = start(&folder);
        assert_eq!(
            (state.spaces.len(), &*state.spaces[0].name),
            (1, "My workspace")
        );
        assert!(state.spaces[0].open().problems().is_empty());

        store.create(&mut state, "Work").unwrap();
        state.spaces[1].environment = Some("dev".into());
        store.save(&state).unwrap();
        assert_eq!(store.load().unwrap(), state);
        new_request(&state.spaces[0].open()).unwrap();

        // Nothing is lost when only the file of the app is damaged
        fs::write(store.0.join("state.json"), "{").unwrap();
        let again = store.load().unwrap();
        assert_eq!(
            again
                .spaces
                .iter()
                .map(|space| &*space.name)
                .collect::<Vec<_>>(),
            ["My workspace", "Work"]
        );
        assert_eq!(names(&again.spaces[0].open()), ["New request"]);
        assert!(store.0.join("state.damaged.json").exists());
    }

    #[test]
    fn saves_a_request_in_a_collection() {
        let folder = TestFolder::new(&[("other/a.txt", "")]);
        let (_, state) = start(&folder);
        let space = &state.spaces[0];
        let id = new_request(&space.open()).unwrap();
        assert!(is_draft(&id));
        assert_eq!(new_request(&space.open()).unwrap(), id);
        let opened = space.open();
        let mut draft = opened.draft(&id).unwrap();
        draft.set_url("https://a.test/users?page=1");
        assert_eq!(opened.save(&id, &draft), Ok(true));
        assert_eq!(names(&space.open()), ["a.test/users"]);
        let second = new_request(&space.open()).unwrap();
        assert_ne!(second, id);

        let kept = keep(
            &space.open(),
            &id,
            "List: users",
            &Target::NewCollection("My API".into()),
        )
        .unwrap();
        assert_eq!(kept, "home|collections/my-api:list-users.yml");
        let opened = space.open();
        assert_eq!(names(&opened), ["New request", "My API"]);
        assert_eq!(opened.draft(&kept), Some(draft));
        assert_eq!(
            opened.request(&kept).unwrap().info.name.as_deref(),
            Some("List: users")
        );

        // Another one with the same name, in the same collection
        let place = Target::Place("home|collections/my-api:".into());
        let other = keep(&opened, &second, "List  users", &place).unwrap();
        assert_eq!(other, "home|collections/my-api:list-users-2.yml");
        rename(&space.open(), &other, "Other").unwrap();
        rename(&space.open(), "home|collections/my-api:", "Our API").unwrap();
        let nodes = space.open().nodes();
        let Kind::Folder(inside) = &nodes[0].kind else {
            panic!()
        };
        assert_eq!(
            (&*nodes[0].name, inside.len(), &*inside[0].name),
            ("Our API", 2, "Other")
        );

        remove(&space.open(), &other, &delete).unwrap();
        assert!(space.open().request(&other).is_none() && space.open().request(&kept).is_some());
        remove(&space.open(), "home|collections/my-api:", &delete).unwrap();
        assert!(space.open().nodes().is_empty() && space.open().problems().is_empty());
        assert!(space.folder.join("workspace.yml").exists());
    }

    #[test]
    fn adds_the_example() {
        let folder = TestFolder::new(&[("other/a.txt", "")]);
        let (_, state) = start(&folder);
        for _ in 0..2 {
            let id = add_example(&state.spaces[0].open()).unwrap();
            let opened = state.spaces[0].open();
            assert!(opened.request(&id).is_some() && opened.problems().is_empty());
        }
        assert_eq!(
            names(&state.spaces[0].open()),
            ["Example shop", "Example shop"]
        );
    }

    #[test]
    fn accepts_every_folder() {
        let folder = TestFolder::new(&[
            ("project/opencollection.yml", SHOP.1),
            ("project/users/folder.yml", "info:\n  name: Users\n"),
            ("work/workspace.yml", WORKSPACE),
            ("code/docker-compose.yml", "services: {}\n"),
            ("code/node_modules/x/opencollection.yml", SHOP.1),
            ("mono/a/api/opencollection.yml", SHOP.1),
            ("mono/b/opencollection.yml", SHOP.1),
            ("mono/b/inner/opencollection.yml", SHOP.1),
            ("empty/.DS_Store", ""),
        ]);
        let root = folder.0.canonicalize().unwrap();
        let look = |path: &str| look_at(&root.join(path)).unwrap();
        let new = |path: &str, name: &str| {
            Choice::New(Link {
                folder: root.join(path),
                new: Some(name.into()),
            })
        };
        assert_eq!(
            look("project"),
            Choice::Projects(vec![root.join("project")])
        );
        assert_eq!(
            look("project/users"),
            Choice::Projects(vec![root.join("project")])
        );
        assert_eq!(look("work"), Choice::Workspace(root.join("work")));
        assert_eq!(
            look("mono"),
            Choice::Projects(vec![root.join("mono/a/api"), root.join("mono/b")])
        );
        assert_eq!(look("empty"), new("empty", "empty"));
        assert_eq!(look("code"), new("code/pingpong", "code"));
        assert!(look_at(&root.join("gone")).is_err());

        // Nothing is written before the first request is saved, and then only in its own folder
        let (_, mut state) = start(&folder);
        let space = &mut state.spaces[0];
        let Choice::New(link) = look("code") else {
            panic!()
        };
        space.projects.push(link);
        assert_eq!(names(&space.open()), ["code"]);
        assert!(!root.join("code/pingpong").exists());
        let id = new_request(&space.open()).unwrap();
        let place = space.open().places()[0].0.clone();
        let kept = keep(&space.open(), &id, "Health", &Target::Place(place)).unwrap();
        assert!(space.open().request(&kept).is_some() && space.open().problems().is_empty());
        let made: Vec<_> = pingpong_core::read_folder(&root.join("code/pingpong"))
            .unwrap()
            .0
            .into_keys()
            .collect();
        assert_eq!(made, ["health.yml", "opencollection.yml"]);
        assert_eq!(
            look("code"),
            Choice::Projects(vec![root.join("code/pingpong")])
        );
    }
}
