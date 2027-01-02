//! Where everything is on the disk: the projects, and their requests that aren't saved yet. A project is a folder with
//! collections and environments. The files call it a workspace, as other tools do, and people never see that word.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use pingpong_core::{Files, OnFailure, Result, Suite, change_file, write_file};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::draft::{Draft, Entry};
use crate::project::{DRAFTS, HOME, Opened, Root, is_draft, join, name_of, settings_of};
use crate::run::Setup;

/// What the app remembers until the next start
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The version of the app that was here the last time. Nothing from before 0.2.0.
    pub version: String,
    pub settings: Settings,
    pub active: usize,
    pub spaces: Vec<Space>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// As macOS is
    #[default]
    System,
    Light,
    Dark,
}

/// They count for all projects
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub editor_size: u16,
    pub saves_history: bool,
    /// Shows the same request on one day as one
    pub groups_history: bool,
    pub looks_for_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            appearance: Appearance::System,
            editor_size: 12,
            saves_history: true,
            groups_history: true,
            looks_for_updates: true,
        }
    }
}

/// A project, and what belongs to it on this Mac only
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Space {
    pub name: String,
    pub folder: PathBuf,
    /// It gets its files with the first request that is saved in it
    pub is_new: bool,
    /// It isn't in the list any more. Opening its folder brings it back as it was.
    pub is_closed: bool,
    drafts: PathBuf,
    /// Folders from somewhere else that somebody added to it
    pub projects: Vec<Link>,
    pub selected: Option<String>,
    /// The open requests
    pub tabs: Vec<String>,
    pub environment: Option<String>,
    /// Which list was open the last time. Nothing before the first time.
    pub shows_history: Option<bool>,
    /// How each collection runs, by its id
    pub setups: BTreeMap<String, Setup>,
    /// By the id of the request. The next start asks about them again.
    pub stuck: BTreeMap<String, Stuck>,
}

/// Changes that could not be saved. The person decides what happens with them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stuck {
    pub draft: Draft,
    pub problem: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub folder: PathBuf,
    /// The name of a collection that gets its files with the first request that is saved in it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

/// The folder of the app
pub struct Store(pub PathBuf);

/// The project in a folder that somebody chose
#[derive(Debug, PartialEq)]
pub struct Found {
    pub folder: PathBuf,
    /// Its name, when it has no files yet
    pub new: Option<String>,
    /// Collections around it that belong to it
    pub others: Vec<PathBuf>,
}

/// An environment that somebody edits
#[derive(Clone)]
pub struct Environment {
    /// The key of what it belongs to
    pub root: String,
    /// Its file, and what was in it. A new one has none.
    pub file: Option<(String, String)>,
}

/// Where to save a request
pub enum Target {
    /// The id of a collection, or of a folder in one
    Place(String),
    NewCollection(String),
}

const COLLECTION: &str = "opencollection: \"1.0.0\"\n";
const WORKSPACE: &str = "opencollection: \"1.0.0\"\ninfo:\n  type: workspace\n";
const FOLDER: &str = "info:\n  type: folder\n";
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
    /// There is always a project, also after the file of the app got lost or damaged
    pub fn load(&self) -> Result<State> {
        let path = self.0.join("state.json");
        let mut state: State = match fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|_| {
                fs::rename(&path, self.0.join("state.damaged.json")).ok();
                State::default()
            }),
            // For somebody new, nothing is new
            Err(_) => State {
                version: crate::update::VERSION.into(),
                ..Default::default()
            },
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
                self.add(&mut state, Found::at(folder))?;
            }
            state.active = 0;
        }
        self.settle(&mut state)?;
        Ok(state)
    }

    /// Makes sure that a project is open which is still in the list
    pub fn settle(&self, state: &mut State) -> Result<()> {
        let is_there = |space: &Space| !space.is_closed;
        if state.spaces.get(state.active).is_some_and(is_there) {
            return Ok(());
        }
        match state.spaces.iter().position(is_there) {
            Some(index) => state.active = index,
            None => self.create(state, "Default project")?,
        }
        Ok(())
    }

    pub fn save(&self, state: &State) -> Result<()> {
        let path = self.0.join("state.json");
        let new = self.0.join("state.json.new");
        let text = serde_json::to_vec_pretty(state).map_err(|error| error.to_string())?;
        fs::write(&new, text)
            .and_then(|()| fs::rename(&new, &path))
            .map_err(|error| problem(&path, error))
    }

    /// Makes a project in the folder of the app, and opens it
    pub fn create(&self, state: &mut State, name: &str) -> Result<()> {
        let folder = free(&self.0.join("workspaces"), &slug(name), "");
        create(&folder.join("workspace.yml"), &named(WORKSPACE, name)?)?;
        self.add(state, Found::at(folder))
    }

    /// Makes a project from files that came from somewhere else. The caller has checked their paths.
    pub fn import(&self, state: &mut State, name: &str, files: &Files) -> Result<()> {
        let folder = free(&self.0.join("workspaces"), &slug(name), "");
        for (path, text) in files {
            create(&folder.join(path), text)?;
        }
        self.add(state, Found::at(folder))
    }

    /// Whether the files of a project are in the folder of the app, and not in one that somebody chose
    pub fn has(&self, space: &Space) -> bool {
        space.folder.starts_with(&self.0)
    }

    /// Opens a project. One that was open before is as it was then.
    pub fn add(&self, state: &mut State, found: Found) -> Result<()> {
        let Found {
            folder,
            new,
            others,
        } = found;
        let links = |others: Vec<PathBuf>| {
            let link = |folder| Link { folder, new: None };
            others.into_iter().map(link).collect::<Vec<_>>()
        };
        if let Some(index) = state.spaces.iter().position(|space| space.folder == folder) {
            state.active = index;
            let space = &mut state.spaces[index];
            space.is_closed = false;
            for link in links(others) {
                if !space.projects.iter().any(|it| it.folder == link.folder) {
                    space.projects.push(link);
                }
            }
            return Ok(());
        }
        let is_new = new.is_some();
        let name = new.unwrap_or_else(|| Root::read(HOME, &folder).name);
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
            is_new,
            drafts,
            projects: links(others),
            ..Space::default()
        });
        state.active = state.spaces.len() - 1;
        Ok(())
    }
}

impl Space {
    /// What is unsaved and its history go to the Trash with a project of the app
    pub fn folders(&self) -> [PathBuf; 4] {
        let (history, runs) = (self.history(), self.runs());
        [self.folder.clone(), self.drafts.clone(), history, runs]
    }

    /// How earlier runs went
    pub fn runs(&self) -> PathBuf {
        self.beside("runs")
    }

    /// Beside its unsaved requests, and never in the project
    pub fn history(&self) -> PathBuf {
        self.beside("history")
    }

    fn beside(&self, what: &str) -> PathBuf {
        let app = self.drafts.parent().and_then(Path::parent);
        let app = app.unwrap_or(&self.drafts);
        app.join(what).join(name_of(&self.drafts))
    }

    /// Whether another collection can be in it. One that is nothing but a collection has no place for it.
    pub fn can_grow(&self) -> bool {
        !self.folder.join("opencollection.yml").is_file()
    }

    fn home(&self) -> Root {
        if self.is_new && !is_project(&self.folder) {
            let mut home = Root::planned(HOME, &self.folder, self.name.clone());
            home.collections.clear();
            return home;
        }
        Root::read(HOME, &self.folder)
    }

    pub fn open(&self) -> Opened {
        let mut roots = vec![Root::read(DRAFTS, &self.drafts), self.home()];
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
    let root = opened.root(DRAFTS).ok_or("No project is open")?;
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

/// A request that isn't saved yet, with this text
pub fn copy_of(opened: &Opened, text: &str) -> Result<String> {
    let root = opened.root(DRAFTS).ok_or("No project is open")?;
    let path = free(&root.folder, "request", ".yml");
    create(&path, text)?;
    Ok(format!("{DRAFTS}|:{}", name_of(&path)))
}

/// Saves a request in a collection, and returns its new id
pub fn keep(opened: &Opened, id: &str, name: &str, target: &Target) -> Result<String> {
    let text = opened.text(id).ok_or("The request is not there any more")?;
    let new = keep_text(opened, text, name, target)?;
    if is_draft(id) {
        remove(opened, id, &delete_file)?;
    }
    Ok(new)
}

/// For what has no place to keep it
pub fn delete_file(path: &Path) -> Result<()> {
    fs::remove_file(path).map_err(|error| problem(path, error))
}

/// Whether nobody has typed anything in it
pub fn is_untouched(opened: &Opened, id: &str) -> bool {
    opened.text(id).is_some_and(|text| text == REQUEST)
}

/// Saves a request with this text in a collection, and returns its id
pub fn keep_text(opened: &Opened, text: &str, name: &str, target: &Target) -> Result<String> {
    let (root, collection, folder) = match target {
        Target::NewCollection(name) => {
            let home = opened.root(HOME).ok_or("No project is open")?;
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
    // A collection that was only planned gets its files now
    if !main.exists() {
        create(&main, &named(COLLECTION, &root.name)?)?;
    }
    let path = free(&place.join(&folder), &slug(name), ".yml");
    create(&path, &named(text, name)?)?;
    Ok(format!(
        "{}|{collection}:{}",
        root.key,
        join(&folder, &name_of(&path))
    ))
}

/// Gives a request or a collection another name. Its file stays where it is, because suites can name it.
pub fn rename(opened: &Opened, id: &str, name: &str) -> Result<()> {
    let (root, collection, path) = opened.find(id).ok_or("It is not there any more")?;
    let path = match path.as_str() {
        "" => "opencollection.yml".into(),
        _ if root.files.contains_key(&join(&collection.path, &path)) => path,
        // A folder doesn't need a file, and gets one for its name
        _ => {
            let path = format!("{path}/folder.yml");
            if !root.files.contains_key(&join(&collection.path, &path)) {
                let file = root.folder.join(&collection.path).join(&path);
                return create(&file, &named(FOLDER, name)?);
            }
            path
        }
    };
    let path = join(&collection.path, &path);
    let before = root
        .files
        .get(&path)
        .ok_or("Its file is not there any more")?;
    written(
        write_file(&root.folder, &path, before, &named(before, name)?),
        &path,
    )
}

/// Removes a request, or a collection of the project. `remove` gets the file or folder.
pub fn remove(opened: &Opened, id: &str, remove: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    let (root, collection, path) = opened.find(id).ok_or("It is not there any more")?;
    if !path.is_empty() {
        return remove(&root.folder.join(&collection.path).join(path));
    }
    if root.key != HOME || collection.path.is_empty() {
        return Err("Only a collection of the project can be removed".into());
    }
    remove(&root.folder.join(&collection.path))?;
    unlist(root, &collection.path)
}

fn unlist(home: &Root, path: &str) -> Result<()> {
    change_workspace(home, |list| {
        list.retain(|entry| entry["path"].as_str().map(tidy) != Some(path));
    })
}

pub fn new_folder(opened: &Opened, place: &str, name: &str) -> Result<()> {
    let (root, collection, path) = opened.find(place).ok_or("It is not there any more")?;
    begin(root)?;
    let around = root.folder.join(&collection.path).join(path);
    let folder = free(&around, &slug(name), "");
    create(&folder.join("folder.yml"), &named(FOLDER, name)?)
}

/// The id of the settings of a collection or folder. A folder gets its file for them now.
pub fn settings(opened: &Opened, id: &str, name: &str) -> Result<String> {
    let (root, collection, path) = opened.find(id).ok_or("It is not there any more")?;
    let settings = settings_of(id);
    if opened.text(&settings).is_none() {
        if path.is_empty() {
            begin(root)?;
        } else {
            let folder = root.folder.join(&collection.path).join(path);
            create(&folder.join("folder.yml"), &named(FOLDER, name)?)?;
        }
    }
    Ok(settings)
}

/// Makes a copy beside a request, and returns its id
pub fn duplicate(opened: &Opened, id: &str) -> Result<String> {
    let (root, collection, path) = opened.find(id).ok_or("It is not there any more")?;
    let text = opened.text(id).ok_or("The request is not there any more")?;
    if root.key == DRAFTS {
        return copy_of(opened, text);
    }
    let old = opened
        .request(id)
        .and_then(|request| request.info.name.clone());
    let name = format!("{} copy", old.unwrap_or("Request".into()));
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let around = root.folder.join(&collection.path).join(folder);
    let copy = free(&around, &slug(&name), ".yml");
    create(&copy, &named(text, &name)?)?;
    let path = join(folder, &name_of(&copy));
    Ok(format!("{}|{}:{path}", root.key, collection.path))
}

/// Moves a request into another collection or folder. Suites in its collection still find it.
pub fn move_request(opened: &Opened, id: &str, place: &str) -> Result<String> {
    let gone = "It is not there any more";
    let (root, collection, path) = opened.find(id).ok_or(gone)?;
    let (there, target, folder) = opened.find(place).ok_or(gone)?;
    let from = root.folder.join(&collection.path).join(&path);
    let around = there.folder.join(&target.path).join(&folder);
    let old = name_of(&from);
    let to = free(&around, old.strip_suffix(".yml").unwrap_or(&old), ".yml");
    let new = join(&folder, &name_of(&to));
    let is_same = root.key == there.key && collection.path == target.path;
    let mut suites = Vec::new();
    let start = join(&collection.path, "");
    for (file, text) in &root.files {
        let is_own = start.is_empty() || file.starts_with(&format!("{start}/"));
        if !is_own || !file.ends_with(".suite.yaml") {
            continue;
        }
        let changed = change_file(text, |file| {
            let steps = file.get_mut("steps").and_then(Value::as_array_mut);
            for step in steps
                .into_iter()
                .flatten()
                .filter(|step| step["request"] == *path)
            {
                step["request"] = new.clone().into();
            }
        });
        if let Some(changed) = changed.ok().filter(|changed| changed != text) {
            suites.push((file, text, changed));
        }
    }
    if let Some((suite, ..)) = suites.first().filter(|_| !is_same) {
        return Err(format!(
            "{suite} uses this request, so it can only move inside of its collection."
        ));
    }
    fs::create_dir_all(&around).map_err(|error| problem(&around, error))?;
    fs::rename(&from, &to).map_err(|error| problem(&from, error))?;
    for (file, before, after) in suites {
        written(write_file(&root.folder, file, before, &after), file)?;
    }
    Ok(format!("{}|{}:{new}", there.key, target.path))
}

/// Adds a collection from another tool, and returns the id of its first request
pub fn add_import(
    opened: &Opened,
    name: &str,
    files: &[(String, String)],
    first: Option<&str>,
) -> Result<Option<String>> {
    let home = opened.root(HOME).ok_or("No project is open")?;
    let files = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()));
    let path = add_collection(home, name, &files.collect::<Vec<_>>())?;
    Ok(first.map(|first| format!("{HOME}|{path}:{first}")))
}

/// Makes an empty collection in the project
pub fn new_collection(opened: &Opened, name: &str) -> Result<()> {
    let home = opened.root(HOME).ok_or("No project is open")?;
    let main = named(COLLECTION, name)?;
    add_collection(home, name, &[("opencollection.yml", &main)]).map(drop)
}

/// Gives the project another name
pub fn rename_project(opened: &Opened, name: &str) -> Result<()> {
    let home = opened.root(HOME).ok_or("No project is open")?;
    let mut paths = ["workspace.yml", "opencollection.yml"].into_iter();
    // One without files keeps its name in the app until it has some
    let Some((path, before)) = paths.find_map(|path| Some((path, home.files.get(path)?))) else {
        return Ok(());
    };
    written(
        write_file(&home.folder, path, before, &named(before, name)?),
        path,
    )
}

/// Moves a collection into another project, with the environments that its requests can use
pub fn move_collection(opened: &Opened, id: &str, other: &Space) -> Result<Vec<Copied>> {
    let (root, collection, _) = opened.find(id).ok_or("It is not there any more")?;
    if root.key != HOME || collection.path.is_empty() {
        return Err("Only a collection of the project can be moved".into());
    }
    let there = other.home();
    check_can_grow(&there)?;
    let mut copies = Vec::new();
    let environments = root.files.iter();
    for (path, text) in environments.filter(|(path, _)| path.starts_with("environments/")) {
        let mut to = there.folder.join(path);
        // Another one with this name can have other values, so both stay
        let is_new = fs::read_to_string(&to).ok().as_ref() != Some(text);
        if is_new {
            let (around, name) = (to.parent().unwrap_or(&to), to.file_stem());
            let name = name.unwrap_or_default().to_string_lossy();
            to = free(around, &name, ".yml");
            create(&to, text)?;
        }
        let from = root.folder.join(path);
        copies.push(Copied { from, to, is_new });
    }
    let from = root.folder.join(&collection.path);
    let folder = free(&there.folder.join("collections"), &name_of(&from), "");
    let failed = |error| problem(&folder, error);
    fs::create_dir_all(folder.parent().unwrap_or(&folder)).map_err(failed)?;
    // shortcut: only on the same disk, copy and remove it when somebody has projects on two
    fs::rename(&from, &folder).map_err(failed)?;
    let path = format!("collections/{}", name_of(&folder));
    if let Err(problem) = change_workspace(&there, |list| {
        list.push(json!({ "name": collection.name, "path": path }))
    }) {
        fs::rename(&folder, &from).ok();
        return Err(problem);
    }
    unlist(root, &collection.path)?;
    let own = collection.project.environments.keys();
    copies.extend(own.map(|name| {
        let path = format!("environments/{name}.yml");
        Copied {
            from: from.join(&path),
            to: folder.join(path),
            is_new: true,
        }
    }));
    Ok(copies)
}

/// An environment that is at another place now, or there too. Its secret values have to follow.
pub struct Copied {
    pub from: PathBuf,
    pub to: PathBuf,
    /// The same one wasn't there before
    pub is_new: bool,
}

/// What can be changed in a suite
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SuiteForm {
    pub name: String,
    pub description: String,
    /// Nothing for the one in use
    pub environment: String,
    pub goes_on: bool,
    /// The paths of its requests in the collection
    pub steps: Vec<String>,
}

impl SuiteForm {
    pub fn read(suite: &Suite) -> Self {
        let steps = suite.steps.iter().map(|step| step.request.clone());
        SuiteForm {
            name: suite.info.name.clone(),
            description: suite.info.description.clone().unwrap_or_default(),
            environment: suite.environment.clone().unwrap_or_default(),
            goes_on: suite.on_failure == OnFailure::Continue,
            steps: steps.collect(),
        }
    }

    fn write(&self, file: &mut Map<String, Value>) {
        let put = |file: &mut Map<String, Value>, key: &str, text: &str| {
            if text.is_empty() {
                file.shift_remove(key);
            } else {
                file.insert(key.into(), text.into());
            }
        };
        let info = file.entry("info").or_insert(json!({}));
        if let Some(info) = info.as_object_mut() {
            put(info, "name", &self.name);
            put(info, "description", &self.description);
        }
        put(file, "environment", &self.environment);
        if self.goes_on {
            file.insert("onFailure".into(), "continue".into());
        } else if file.contains_key("onFailure") {
            file.insert("onFailure".into(), "stop".into());
        }
        let steps = self.steps.iter().map(|path| json!({ "request": path }));
        file.insert("steps".into(), steps.collect());
    }
}

/// The path that a new suite gets
pub fn new_suite(opened: &Opened, id: &str, name: &str) -> Result<String> {
    let (root, collection, _) = opened.find(id).ok_or("It is not there any more")?;
    let folder = root.folder.join(&collection.path).join("suites");
    let path = free(&folder, &slug(name), ".suite.yaml");
    Ok(format!("suites/{}", name_of(&path)))
}

/// Changes a suite of a collection, or adds one when there is no path
pub fn save_suite(opened: &Opened, id: &str, path: Option<&str>, form: &SuiteForm) -> Result<()> {
    let (root, collection, _) = opened.find(id).ok_or("It is not there any more")?;
    let Some(path) = path else {
        let path = join(&collection.path, &new_suite(opened, id, &form.name)?);
        let text = change_file("pingpong: \"1.0\"\n", |file| form.write(file))?;
        return create(&root.folder.join(path), &text);
    };
    let path = join(&collection.path, path);
    let before = root.files.get(&path);
    let before = before.ok_or("The suite is not there any more")?;
    let text = change_file(before, |file| form.write(file))?;
    written(write_file(&root.folder, &path, before, &text), &path)
}

impl Environment {
    /// Its file when it has this name
    pub fn path(&self, name: &str) -> String {
        match &self.file {
            Some((path, _)) if name_of_environment(path) == name => path.clone(),
            Some((path, _)) => {
                let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                join(folder, &format!("{}.yml", slug(name)))
            }
            None => format!("environments/{}.yml", slug(name)),
        }
    }

    /// Whether its file is still as it was when it was opened
    pub fn is_current(&self, opened: &Opened, name: &str) -> Result<bool> {
        let root = opened.root(&self.root).ok_or("It is not there any more")?;
        let path = self.path(name);
        let is_same = self.file.as_ref().is_some_and(|(old, _)| *old == path);
        if !is_same && root.folder.join(&path).exists() {
            let name = name_of_environment(&path);
            return Err(format!("There already is an environment called {name}."));
        }
        let Some((old, text)) = &self.file else {
            return Ok(true);
        };
        let old = root.folder.join(old);
        let now = fs::read_to_string(&old).map_err(|error| problem(&old, error))?;
        Ok(now == *text)
    }

    /// False when another program changed it just now. Nothing is written then.
    pub fn save(&self, opened: &Opened, name: &str, variables: Vec<Entry>) -> Result<bool> {
        if !self.is_current(opened, name)? {
            return Ok(false);
        }
        let root = opened.root(&self.root).ok_or("It is not there any more")?;
        let path = self.path(name);
        let change = |file: &mut Map<String, Value>| {
            if self.file.as_ref().is_none_or(|(old, _)| *old != path) {
                file.insert("name".into(), name.into());
            }
            file.insert("variables".into(), variables.into());
        };
        let Some((old, text)) = &self.file else {
            begin(root)?;
            let text = change_file("name: \"\"\n", change)?;
            return create(&root.folder.join(&path), &text).map(|()| true);
        };
        if !write_file(&root.folder, old, text, &change_file(text, change)?)? {
            return Ok(false);
        }
        if *old != path {
            let (from, to) = (root.folder.join(old), root.folder.join(&path));
            fs::rename(&from, &to).map_err(|error| problem(&from, error))?;
            rename_in_suites(root, old, &path)?;
        }
        Ok(true)
    }
}

/// Suites name the environment that they use
fn rename_in_suites(root: &Root, old: &str, new: &str) -> Result<()> {
    let around = old.split("environments/").next().unwrap_or_default();
    let (old, new) = (name_of_environment(old), name_of_environment(new));
    for (path, text) in &root.files {
        if !path.starts_with(around) || !path.ends_with(".suite.yaml") {
            continue;
        }
        // One that can't be read stays as it is
        let changed = change_file(text, |file| {
            if file.get("environment").and_then(Value::as_str) == Some(old) {
                file.insert("environment".into(), new.into());
            }
        });
        if let Some(changed) = changed.ok().filter(|changed| changed != text) {
            written(write_file(&root.folder, path, text, &changed), path)?;
        }
    }
    Ok(())
}

pub fn name_of_environment(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".yml").unwrap_or(name)
}

/// What was only planned gets its files now
fn begin(root: &Root) -> Result<()> {
    if is_project(&root.folder) {
        return Ok(());
    }
    let (path, text) = match root.key.as_str() {
        HOME => ("workspace.yml", WORKSPACE),
        _ => ("opencollection.yml", COLLECTION),
    };
    create(&root.folder.join(path), &named(text, &root.name)?)
}

/// Adds the example, and returns the id of its first request
pub fn add_example(opened: &Opened) -> Result<String> {
    let home = opened.root(HOME).ok_or("No project is open")?;
    let path = add_collection(home, "Example shop", &EXAMPLE)?;
    Ok(format!("{HOME}|{path}:products/list-products.yml"))
}

/// A project can also be nothing but one collection. Then there is no place for a second one.
fn check_can_grow(home: &Root) -> Result<()> {
    if home.can_grow() {
        return Ok(());
    }
    Err(format!(
        "{} is a single collection, so another one can't be in it.",
        home.name
    ))
}

fn add_collection(home: &Root, name: &str, files: &[(&str, &str)]) -> Result<String> {
    check_can_grow(home)?;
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
    let new;
    let before = match home.files.get(path) {
        Some(text) => text,
        // A new project gets its files now
        None => {
            begin(home)?;
            new = named(WORKSPACE, &home.name)?;
            &new
        }
    };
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
pub fn slug(name: &str) -> String {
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

fn is_project(folder: &Path) -> bool {
    let files = ["workspace.yml", "opencollection.yml"];
    files.iter().any(|file| folder.join(file).is_file())
}

impl Found {
    pub fn at(folder: PathBuf) -> Self {
        Found {
            folder,
            new: None,
            others: Vec::new(),
        }
    }
}

/// No folder is refused. One that has no project gets one, without writing anything yet.
pub fn look_at(folder: &Path) -> Result<Found> {
    let folder = folder
        .canonicalize()
        .map_err(|error| problem(folder, error))?;
    // The folder itself, or one that is inside a project
    if let Some(project) = folder.ancestors().find(|folder| is_project(folder)) {
        return Ok(Found::at(project.into()));
    }
    let (mut others, is_empty) = search(&folder);
    if others.len() == 1 {
        return Ok(Found::at(others.remove(0)));
    }
    // The one that was made for this folder before, also when `pingpong` was taken
    let is_own = |other: &PathBuf| {
        let name = name_of(other);
        let name = name.trim_end_matches(|letter: char| letter == '-' || letter.is_ascii_digit());
        other.parent() == Some(&folder) && name == "pingpong"
    };
    if let Some(index) = others.iter().position(is_own) {
        let own = others.remove(index);
        return Ok(Found {
            others,
            ..Found::at(own)
        });
    }
    let new = Some(name_of(&folder));
    // Files of other tools end in .yml too, and would look like broken requests. So the project gets its own folder.
    let folder = if is_empty {
        folder
    } else {
        free(&folder, "pingpong", "")
    };
    Ok(Found {
        folder,
        new,
        others,
    })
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
            if is_project(&path) {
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
    fn starts_with_a_project() {
        let folder = TestFolder::new(&[("other/a.txt", "")]);
        let (store, mut state) = start(&folder);
        assert_eq!(
            (state.spaces.len(), &*state.spaces[0].name),
            (1, "Default project")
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
            ["Default project", "Work"]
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
        let at = |path: &str| Found::at(root.join(path));
        let new = |path: &str, name: &str| Found {
            new: Some(name.into()),
            ..at(path)
        };
        assert_eq!(look("project"), at("project"));
        assert_eq!(look("project/users"), at("project"));
        assert_eq!(look("work"), at("work"));
        assert_eq!(look("empty"), new("empty", "empty"));
        assert_eq!(look("code"), new("code/pingpong", "code"));
        // Several collections in one folder are one project
        let others = vec![root.join("mono/a/api"), root.join("mono/b")];
        let mono = Found {
            others: others.clone(),
            ..new("mono/pingpong", "mono")
        };
        assert_eq!(look("mono"), mono);
        assert!(look_at(&root.join("gone")).is_err());

        // Nothing is written before the first request is saved, and then only in its own folder
        let (store, mut state) = start(&folder);
        store.add(&mut state, look("mono")).unwrap();
        let space = state.spaces[1].clone();
        assert_eq!((state.active, &*space.name), (1, "mono"));
        assert_eq!(names(&space.open()), ["Shop", "Shop"]);
        assert!(!root.join("mono/pingpong").exists());
        let id = new_request(&space.open()).unwrap();
        let target = Target::NewCollection("Health".into());
        let kept = keep(&space.open(), &id, "Health", &target).unwrap();
        assert!(space.open().request(&kept).is_some() && space.open().problems().is_empty());
        let made: Vec<_> = pingpong_core::read_folder(&root.join("mono/pingpong"))
            .unwrap()
            .0
            .into_keys()
            .collect();
        assert_eq!(
            made,
            [
                "collections/health/health.yml",
                "collections/health/opencollection.yml",
                "workspace.yml"
            ]
        );
        // It is found again, and is the same project
        let mono = Found {
            others,
            ..at("mono/pingpong")
        };
        assert_eq!(look("mono"), mono);
        state.spaces[1].is_closed = true;
        state.active = 0;
        store.add(&mut state, look("mono")).unwrap();
        assert_eq!((state.active, state.spaces.len()), (1, 2));
        assert!(!state.spaces[1].is_closed);
        assert_eq!(names(&state.spaces[1].open()), ["Health", "Shop", "Shop"]);
    }

    #[test]
    fn moves_a_collection_into_another_project() {
        let folder = TestFolder::new(&[("shop/opencollection.yml", SHOP.1), ("code/main.rs", "")]);
        let root = folder.0.canonicalize().unwrap();
        let (store, mut state) = start(&folder);
        let look = |path: &str| look_at(&root.join(path)).unwrap();
        store.add(&mut state, look("code")).unwrap();
        store.add(&mut state, look("shop")).unwrap();
        let [home, code, shop] = &state.spaces[..] else {
            panic!()
        };
        let environment = |value: &str| format!("variables:\n  - name: a\n    value: {value}\n");
        let write = |space: &Space, path: &str, value: &str| {
            create(&space.folder.join(path), &environment(value)).unwrap()
        };
        write(home, "environments/dev.yml", "1");
        write(home, "environments/live.yml", "1");
        let id = add_example(&home.open()).unwrap();
        let collection = "home|collections/example-shop:";
        move_collection(&home.open(), collection, code).unwrap();
        assert!(home.open().nodes().is_empty() && home.open().problems().is_empty());
        assert_eq!(names(&code.open()), ["Example shop"]);
        assert_eq!(code.open().environments(&id), ["dev", "live"]);

        // Nothing is replaced there, and an environment that is the same is not there twice
        write(home, "environments/dev-1.yml", "3");
        fs::write(home.folder.join("environments/dev.yml"), environment("2")).unwrap();
        add_example(&home.open()).unwrap();
        move_collection(&home.open(), collection, code).unwrap();
        assert_eq!(names(&code.open()), ["Example shop", "Example shop"]);
        let environments = code.open().environments(&id);
        assert_eq!(environments, ["dev", "dev-1", "dev-2", "live"]);
        assert!(code.open().problems().is_empty());

        // A project that is nothing but a collection has no place for another one
        add_example(&home.open()).unwrap();
        assert!(!shop.can_grow());
        assert!(move_collection(&home.open(), collection, shop).is_err());
        assert!(add_example(&shop.open()).is_err());
        assert_eq!(names(&home.open()), ["Example shop"]);
    }

    #[test]
    fn saves_environments_in_their_files() {
        let folder = TestFolder::new(&[
            ("shop/opencollection.yml", SHOP.1),
            (
                "shop/environments/dev.yml",
                "# ours\nname: dev\nvariables:\n  - name: a # first\n    value: 1a\n  - name: b\n    secret: true\n",
            ),
            (
                "shop/smoke.suite.yaml",
                "pingpong: \"1.0\"\ninfo:\n  name: Smoke\nenvironment: dev # fast\nsteps:\n  - request: a.yml\n",
            ),
            ("code/main.rs", ""),
        ]);
        let root = folder.0.canonicalize().unwrap();
        let (store, mut state) = start(&folder);
        for path in ["shop", "code"] {
            store
                .add(&mut state, look_at(&root.join(path)).unwrap())
                .unwrap();
        }
        let [_, shop, code] = &state.spaces[..] else {
            panic!()
        };
        let read = |path: &str| fs::read_to_string(root.join(path)).unwrap();
        let old = |opened: &Opened, path: &str| Environment {
            root: HOME.into(),
            file: Some((path.into(), opened.root(HOME).unwrap().files[path].clone())),
        };
        let entry = |name: &str, value: &str| {
            Entry::from_iter([
                ("name".to_string(), name.into()),
                ("value".to_string(), value.into()),
            ])
        };

        // Only what changed is written, and suites still find it under its new name
        let opened = shop.open();
        let dev = old(&opened, "environments/dev.yml");
        let mut secret = entry("b", "");
        secret.shift_remove("value");
        secret.insert("secret".into(), true.into());
        let variables = vec![entry("a", "2b"), secret];
        assert_eq!(dev.save(&opened, "Live", variables.clone()), Ok(true));
        assert!(!root.join("shop/environments/dev.yml").exists());
        assert_eq!(
            read("shop/environments/live.yml"),
            "# ours\nname: Live\nvariables:\n  - name: a # first\n    value: \"2b\"\n  - name: b\n    secret: true\n"
        );
        assert!(read("shop/smoke.suite.yaml").contains("environment: live # fast\n"));

        // Nothing is replaced: not the changes of another program, and not another environment
        let opened = shop.open();
        let live = old(&opened, "environments/live.yml");
        let theirs = read("shop/environments/live.yml").replace("2b", "3c");
        fs::write(root.join("shop/environments/live.yml"), &theirs).unwrap();
        assert_eq!(live.save(&opened, "live", variables.clone()), Ok(false));
        let new = Environment {
            root: HOME.into(),
            file: None,
        };
        assert!(new.save(&opened, "Live", Vec::new()).is_err());
        assert_eq!(read("shop/environments/live.yml"), theirs);

        // What isn't saved in the project yet can use them too
        let id = new_request(&shop.open()).unwrap();
        assert_eq!(shop.open().environments(&id), ["live"]);

        // A new project gets its files with its first environment
        assert_eq!(new.save(&code.open(), "dev", variables), Ok(true));
        assert!(root.join("code/pingpong/workspace.yml").is_file());
        let id = new_request(&code.open()).unwrap();
        assert_eq!(code.open().environments(&id), ["dev"]);
        assert!(code.open().problems().is_empty());
    }

    #[test]
    fn arranges_requests_in_folders() {
        let folder = TestFolder::new(&[
            ("shop/opencollection.yml", SHOP.1),
            (
                "shop/a.yml",
                "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: https://a.test\n",
            ),
            (
                "shop/old/b.yml",
                "info:\n  type: http\nhttp:\n  method: GET\n  url: https://b.test\n",
            ),
            (
                "shop/smoke.suite.yaml",
                "pingpong: \"1.0\"\ninfo:\n  name: Smoke\nsteps:\n  - request: a.yml # first\n",
            ),
            ("work/workspace.yml", &named(WORKSPACE, "Work").unwrap()),
        ]);
        let root = folder.0.canonicalize().unwrap();
        let (store, mut state) = start(&folder);
        store
            .add(&mut state, look_at(&root.join("shop")).unwrap())
            .unwrap();
        let shop = state.spaces[1].clone();
        let read = |path: &str| fs::read_to_string(root.join("shop").join(path)).unwrap();
        // An empty folder is there too, and one without a file can still get a name
        new_folder(&shop.open(), "home|:", "New users").unwrap();
        rename(&shop.open(), "home|:old", "Older").unwrap();
        let nodes = shop.open().nodes();
        let Kind::Folder(inside) = &nodes[0].kind else {
            panic!()
        };
        let inside: Vec<_> = inside.iter().map(|node| &*node.name).collect();
        assert_eq!(inside, ["A", "Older", "New users"]);

        // A suite still finds a request that moved, and one that it uses can't leave the collection
        let id = move_request(&shop.open(), "home|:a.yml", "home|:new-users").unwrap();
        assert_eq!(id, "home|:new-users/a.yml");
        assert!(read("smoke.suite.yaml").contains("- request: new-users/a.yml # first"));
        let copy = duplicate(&shop.open(), &id).unwrap();
        assert_eq!(copy, "home|:new-users/a-copy.yml");
        store
            .add(&mut state, look_at(&root.join("work")).unwrap())
            .unwrap();
        let mut both = state.spaces[2].clone();
        both.projects.push(Link {
            folder: root.join("shop"),
            new: None,
        });
        add_example(&both.open()).unwrap();
        let shop_key = root.join("shop");
        let linked = |path: &str| format!("{}|:{path}", shop_key.display());
        let there = "home|collections/example-shop:orders";
        let refused = move_request(&both.open(), &linked("new-users/a.yml"), there);
        assert!(refused.unwrap_err().contains("smoke.suite.yaml uses"));
        let moved = move_request(&both.open(), &linked("new-users/a-copy.yml"), there).unwrap();
        assert_eq!(moved, "home|collections/example-shop:orders/a-copy.yml");
        assert!(both.open().request(&moved).is_some() && both.open().problems().is_empty());

        // What a folder gives counts before what its collection gives
        let settings = settings(&shop.open(), "home|:new-users", "New users").unwrap();
        let opened = shop.open();
        assert!(opened.is_settings(&settings) && !opened.is_settings(&id));
        let mut draft = opened.draft(&settings).unwrap();
        draft.auth = json!({ "type": "bearer", "token": "x" });
        assert_eq!(opened.save(&settings, &draft), Ok(true));
        assert!(read("new-users/folder.yml").contains("request:\n  auth:"));
        assert_eq!(shop.open().around(&id).1.unwrap()["token"], "x");
    }
}
