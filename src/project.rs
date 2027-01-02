use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use pingpong_core::{
    Certificates, Client, Cookies, Environment, Files, Found, Incoming, Options, Outgoing, Payload,
    Project, Request, Result, Run, StepResult, Tokens, WorkspaceCollection, change_file, read,
    read_file, read_folder, read_project, read_workspace, request_paths, response_value,
    write_file,
};
use serde_json::{Map, Value};

use crate::draft::{Draft, Entry, text};
use crate::json;
use crate::vault::Secrets;

const USER_AGENT: &str = concat!("pingpong-desktop/", env!("CARGO_PKG_VERSION"));

/// More than this isn't shown, because an editor needs many times the memory of its text
pub const MOST_SHOWN: usize = 5_000_000;

/// Requests that aren't saved in a collection yet. They are files too, in a folder of the app, so everything works
/// the same with them.
pub const DRAFTS: &str = "drafts";
/// The project itself
pub const HOME: &str = "home";

/// A project, or a folder that somebody added to it, as its files were when it was read
#[derive(Default)]
pub struct Root {
    /// The start of every id in it: `DRAFTS`, `HOME`, or the folder that was added
    pub key: String,
    pub folder: PathBuf,
    pub name: String,
    /// Its collections. One that is nothing but a collection has only itself, with an empty path.
    pub collections: Vec<WorkspaceCollection>,
    /// The environments that all of its collections share
    shared: BTreeMap<String, Environment>,
    /// Everything that can't be read, except requests, and why
    problems: Vec<(String, String)>,
    pub files: Files,
}

/// Everything that one window shows
#[derive(Default)]
pub struct Opened {
    pub roots: Vec<Root>,
}

/// What the sidebar shows
#[derive(Debug, PartialEq)]
pub struct Node {
    /// Finds it again: the key of its root, a line, the folder of its collection, a colon and its path
    pub id: String,
    pub name: String,
    pub kind: Kind,
}

#[derive(Debug, PartialEq)]
pub enum Kind {
    Folder(Vec<Node>),
    Request {
        method: String,
    },
    /// A request that can't be read
    Broken,
}

/// A collection, and the environment
pub type Place = (String, Option<String>);
type Saved = HashMap<Place, Map<String, Value>>;

/// Lives as long as the project is open, and only in memory
pub struct Session {
    client: Client,
    /// What requests saved from their answers, for one collection and environment. A login of one environment must
    /// never reach the servers of another.
    saved: Mutex<Saved>,
    /// Each is asked for again only when it ends, or when a server doesn't take it any more
    tokens: Tokens,
}

pub struct Answer {
    pub result: StepResult,
    /// None when no answer came
    pub incoming: Option<Incoming>,
    pub shown: Shown,
    /// Where the values that are saved from it belong
    pub place: Option<Place>,
}

/// The body, ready to read
#[derive(Default)]
pub struct Shown {
    pub text: String,
    pub is_json: bool,
    /// What the text leaves out
    pub note: Option<String>,
}

impl Root {
    /// What can't be read is one of its problems, so it never stops the others from opening
    pub fn read(key: &str, folder: &Path) -> Self {
        let mut root = Root::planned(key, folder, name_of(folder));
        root.collections.clear();
        if let Err(problem) = root.read_files() {
            root.problems.push((String::new(), problem));
        }
        root
    }

    /// A collection that has no files before something is saved in it
    pub fn planned(key: &str, folder: &Path, name: String) -> Self {
        Root {
            key: key.into(),
            folder: folder.into(),
            name: name.clone(),
            collections: vec![WorkspaceCollection {
                path: String::new(),
                name,
                project: Project::default(),
            }],
            ..Root::default()
        }
    }

    fn read_files(&mut self) -> Result<()> {
        let (files, links) = read_folder(&self.folder)?;
        self.files = files;
        self.problems = links.into_iter().collect();
        if self.files.contains_key("opencollection.yml") {
            let project = read_project(&self.files)?;
            if let Some(name) = &project.collection.info.name {
                self.name = name.clone();
            }
            self.collections = vec![WorkspaceCollection {
                path: String::new(),
                name: self.name.clone(),
                project,
            }];
        } else {
            let workspace = read_workspace(&self.files)?;
            self.problems.extend(workspace.problems);
            self.name = workspace.name;
            self.collections = workspace.collections;
            self.shared = workspace.environments;
        }
        for WorkspaceCollection { path, project, .. } in &self.collections {
            // The sidebar shows requests that can't be read in their place
            let requests = BTreeSet::from_iter(request_paths(project));
            let others = project
                .problems
                .iter()
                .filter(|(file, _)| !requests.contains(*file));
            self.problems
                .extend(others.map(|(file, problem)| (join(path, file), problem.clone())));
        }
        Ok(())
    }

    pub fn is_broken(&self, path: &str) -> bool {
        self.problems.iter().any(|(broken, _)| broken == path)
    }

    /// Whether another collection can be in it
    pub fn can_grow(&self) -> bool {
        !self.files.contains_key("opencollection.yml")
    }

    fn id(&self, collection: &WorkspaceCollection, path: &str) -> String {
        format!("{}|{}:{path}", self.key, collection.path)
    }
}

pub fn name_of(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    name.to_string_lossy().into_owned()
}

pub fn join(folder: &str, file: &str) -> String {
    match (folder, file) {
        ("", path) | (path, "") => path.into(),
        _ => format!("{folder}/{file}"),
    }
}

/// The file with the settings of a collection or folder
pub fn settings_of(id: &str) -> String {
    match id.ends_with(':') {
        true => format!("{id}opencollection.yml"),
        false => format!("{id}/folder.yml"),
    }
}

/// The other way around
pub fn owner_of(settings: &str) -> &str {
    settings
        .strip_suffix("opencollection.yml")
        .or(settings.strip_suffix("/folder.yml"))
        .or(settings.strip_suffix(RUN).filter(|_| is_run(settings)))
        .unwrap_or(settings)
}

/// The tab that runs a collection, after the id of that collection
const RUN: &str = ":run";

pub fn run_of(collection: &str) -> String {
    format!("{collection}{RUN}")
}

pub fn is_run(id: &str) -> bool {
    id.strip_suffix(RUN).is_some_and(|id| id.ends_with(':'))
}

/// Whether an id belongs to a request that isn't saved in a collection yet
pub fn is_draft(id: &str) -> bool {
    id.strip_prefix(DRAFTS)
        .is_some_and(|rest| rest.starts_with('|'))
}

impl Opened {
    /// The requests that aren't saved yet, and then every collection with what is in it
    pub fn nodes(&self) -> Vec<Node> {
        let mut nodes = Vec::new();
        for root in &self.roots {
            for collection in &root.collections {
                let mut inside = Vec::new();
                for path in request_paths(&collection.project) {
                    add(&mut inside, root, collection, 0, &path);
                }
                // One without requests is there too
                for path in collection.project.folders.keys() {
                    if let Some(folder) = path.strip_suffix("folder.yml") {
                        add(&mut inside, root, collection, 0, folder);
                    }
                }
                if root.key == DRAFTS {
                    for node in &mut inside {
                        let url = self
                            .request(&node.id)
                            .map(|request| method_and_url(request).1);
                        node.name = short(&url.unwrap_or_default());
                    }
                    nodes.extend(inside);
                } else {
                    nodes.push(Node {
                        id: root.id(collection, ""),
                        name: collection.name.clone(),
                        kind: Kind::Folder(inside),
                    });
                }
            }
            // An added folder that is gone stays, so that somebody can take it out of the list
            if root.collections.is_empty() && root.key != DRAFTS && root.key != HOME {
                nodes.push(Node {
                    id: format!("{}|:", root.key),
                    name: root.name.clone(),
                    kind: Kind::Folder(Vec::new()),
                });
            }
        }
        nodes
    }

    /// Where a request can be saved: the ids of the collections and their folders, and what to call them
    pub fn places(&self) -> Vec<(String, String)> {
        fn list(nodes: &[Node], around: &str, places: &mut Vec<(String, String)>) {
            for Node { id, name, kind } in nodes {
                if let Kind::Folder(inside) = kind {
                    let label = format!("{around}{name}");
                    places.push((id.clone(), label.clone()));
                    list(inside, &format!("{label} / "), places);
                }
            }
        }
        let mut places = Vec::new();
        list(&self.nodes(), "", &mut places);
        places.retain(|(id, _)| self.find(id).is_some());
        places
    }

    pub fn root(&self, key: &str) -> Option<&Root> {
        self.roots.iter().find(|root| root.key == key)
    }

    pub fn find(&self, id: &str) -> Option<(&Root, &WorkspaceCollection, String)> {
        self.roots.iter().find_map(|root| {
            let rest = id.strip_prefix(root.key.as_str())?.strip_prefix('|')?;
            let (folder, path) = rest.split_once(':')?;
            let collection = root.collections.iter().find(|it| it.path == folder)?;
            Some((root, collection, path.into()))
        })
    }

    /// What can't be read, and why
    pub fn problems(&self) -> Vec<(String, String)> {
        let of = |root: &Root| {
            let name = if root.key == HOME { "" } else { &root.name };
            let problems = root.problems.iter();
            problems
                .map(|(path, why)| (join(name, path), why.clone()))
                .collect::<Vec<_>>()
        };
        self.roots.iter().flat_map(of).collect()
    }

    pub fn is_same(&self, other: &Opened) -> bool {
        let same = |(a, b): (&Root, &Root)| {
            (&a.key, &a.name, &a.files, &a.problems) == (&b.key, &b.name, &b.files, &b.problems)
                && a.collections.len() == b.collections.len()
        };
        self.roots.len() == other.roots.len() && self.roots.iter().zip(&other.roots).all(same)
    }

    pub fn request(&self, id: &str) -> Option<&Request> {
        let (_, collection, path) = self.find(id)?;
        collection.project.requests.get(&path)
    }

    /// The path in its root
    pub fn path(&self, id: &str) -> Option<String> {
        let (_, collection, path) = self.find(id)?;
        Some(join(&collection.path, &path))
    }

    pub fn text(&self, id: &str) -> Option<&String> {
        self.find(id)?.0.files.get(&self.path(id)?)
    }

    /// The environments that a request can use from around its collection. An added folder has only its own, so that it
    /// does the same for everybody who has it.
    fn shared(&self, root: &Root) -> &BTreeMap<String, Environment> {
        static NONE: BTreeMap<String, Environment> = BTreeMap::new();
        let key = if root.key == DRAFTS { HOME } else { &root.key };
        let Some(around) = self.root(key) else {
            return &NONE;
        };
        match &around.collections[..] {
            // What isn't saved yet can use the environments of a project that is nothing but a collection
            [only] if root.key == DRAFTS && only.path.is_empty() => &only.project.environments,
            _ => &around.shared,
        }
    }

    /// Whether it is the file with what a collection or folder gives to its requests
    pub fn is_settings(&self, id: &str) -> bool {
        let name = id.rsplit([':', '/']).next();
        matches!(name, Some("opencollection.yml" | "folder.yml")) && self.text(id).is_some()
    }

    /// The headers and the login that a request gets from around it
    pub fn around(&self, id: &str) -> (Vec<Entry>, Option<Value>) {
        let Some((_, collection, path)) = self.find(id) else {
            return Default::default();
        };
        let project = &collection.project;
        let folders = path.match_indices('/').filter_map(|(end, _)| {
            let folder = project.folders.get(&format!("{}/folder.yml", &path[..end]));
            folder.map(|folder| &folder.request)
        });
        let (mut headers, mut auth) = (Vec::<Entry>::new(), None);
        for layer in std::iter::once(&project.collection.request).chain(folders) {
            for header in layer
                .headers
                .iter()
                .flatten()
                .filter(|header| !header.disabled)
            {
                headers.retain(|other| !text(other, "name").eq_ignore_ascii_case(&header.name));
                headers.push(Entry::from_iter([
                    ("name".into(), header.name.clone().into()),
                    ("value".into(), header.value.clone().into()),
                ]));
            }
            let own = layer.auth.as_ref();
            auth = own
                .filter(|auth| !auth.is_null() && **auth != "inherit")
                .or(auth);
        }
        (headers, auth.cloned())
    }

    /// What can be edited of a request that can be read
    pub fn draft(&self, id: &str) -> Option<Draft> {
        let is_settings = self.is_settings(id);
        if !is_settings {
            self.request(id)?;
        }
        let mut draft = None;
        let read = |file: &mut Map<String, Value>| {
            draft = Some(if is_settings {
                Draft::read_part(file, "request")
            } else {
                Draft::read(file)
            });
        };
        change_file(self.text(id)?, read).ok()?;
        draft
    }

    /// Saves the changes of a request in its file. False when something else changed the file since it was read, or
    /// took it away. Nothing is written then.
    pub fn save(&self, id: &str, draft: &Draft) -> Result<bool> {
        let gone = || "The file is not there any more".to_string();
        let (root, ..) = self.find(id).ok_or_else(gone)?;
        let before = self.text(id).ok_or_else(gone)?;
        let text = change_file(before, |file| draft.write(file))?;
        if text == *before {
            return Ok(true);
        }
        write_file(
            &root.folder,
            &self.path(id).ok_or_else(gone)?,
            before,
            &text,
        )
    }

    /// Why a request can't be read
    pub fn problem(&self, id: &str) -> Option<&String> {
        let (_, collection, path) = self.find(id)?;
        collection.project.problems.get(&path)
    }

    /// The environments that count for a request, by file name
    pub fn environments(&self, id: &str) -> Vec<String> {
        let Some((root, collection, _)) = self.find(id) else {
            return Vec::new();
        };
        let own = collection.project.environments.keys();
        let names = own.chain(self.shared(root).keys()).cloned();
        BTreeSet::from_iter(names).into_iter().collect()
    }

    /// The variables that every collection of the project can use, and whether they are secret
    pub fn variables(&self) -> BTreeMap<String, bool> {
        let shared = self
            .root(HOME)
            .into_iter()
            .flat_map(|home| home.shared.values());
        let mut all = BTreeMap::new();
        for variable in shared.flat_map(|environment| environment.variables.iter().flatten()) {
            *all.entry(variable.name.clone()).or_default() |= variable.secret;
        }
        all
    }

    /// The files of an environment that count for a request: the one of its collection, and the one that all share
    pub fn environment_files(&self, id: &str, name: &str) -> Vec<(&Root, String)> {
        let Some((root, collection, _)) = self.find(id) else {
            return Vec::new();
        };
        let path = format!("environments/{name}.yml");
        let own = join(&collection.path, &path);
        let around = self.root(if root.key == DRAFTS { HOME } else { &root.key });
        let shared = around.filter(|around| around.key != root.key || own != path);
        let files = [Some((root, own)), shared.map(|around| (around, path))];
        let mut files: Vec<_> = files.into_iter().flatten().collect();
        files.retain(|(root, path)| root.files.contains_key(path));
        files
    }

    /// Sends one request and waits for its answer
    pub fn send(
        &self,
        id: &str,
        environment: Option<String>,
        secrets: &Secrets,
        session: &Session,
        is_cancelled: &AtomicBool,
    ) -> Answer {
        let last = RefCell::new(None);
        let ran = self
            .find(id)
            .ok_or("The request is not there any more".to_string())
            .and_then(|(root, collection, path)| {
                let place = (root.id(collection, ""), environment.clone());
                let saved = session.saved().get(&place).cloned();
                let options = Options {
                    environment,
                    workspace: Some(self.shared(root)),
                    secret: &|name| secrets.get(name).cloned(),
                    send: &|outgoing| {
                        let check = || match is_cancelled.load(Ordering::Relaxed) {
                            true => Err("It was cancelled".to_string()),
                            false => Ok(()),
                        };
                        last.take();
                        // One can need a token first, and nobody wants the answer that comes too late
                        check()?;
                        let incoming = session.client.send(outgoing)?;
                        check()?;
                        last.replace(Some((asks_for_token(outgoing), copy(&incoming))));
                        Ok(incoming)
                    },
                    read_file: &|file| read_file(&root.folder.join(&collection.path), file),
                    row: saved.as_ref(),
                    tokens: &session.tokens,
                };
                let result = Run::new(&collection.project, options)?.request(&path);
                Ok((collection, path, place, result))
            });
        let (collection, path, place, result) = match ran {
            Ok(ran) => ran,
            Err(problem) => return Answer::without(id, problem),
        };
        if result.status == Some(401) {
            session.tokens.clear();
        }
        // An error can come after the answer, or before the request was sent at all, when only its token arrived
        let incoming = last
            .take()
            .filter(|(is_token, _)| result.status.is_some() || !is_token)
            .map(|(_, it)| it);
        if let (Some(incoming), Some(request)) = (&incoming, collection.project.requests.get(&path))
        {
            session.save(place.clone(), request, &result, incoming);
        }
        let shown = incoming.as_ref().map(show).unwrap_or_default();
        Answer {
            result,
            incoming,
            shown,
            place: Some(place),
        }
    }
}

/// Puts a request in its folders, which are made when the first one needs them
fn add(
    nodes: &mut Vec<Node>,
    root: &Root,
    collection: &WorkspaceCollection,
    start: usize,
    path: &str,
) {
    let project = &collection.project;
    if let Some(end) = path[start..].find('/').map(|end| start + end) {
        let id = root.id(collection, &path[..end]);
        let index = nodes
            .iter()
            .position(|node| node.id == id)
            .unwrap_or_else(|| {
                let file = project.folders.get(&format!("{}/folder.yml", &path[..end]));
                let name = file
                    .and_then(|folder| folder.info.name.as_deref())
                    .unwrap_or(&path[start..end]);
                nodes.push(Node {
                    id,
                    name: name.into(),
                    kind: Kind::Folder(Vec::new()),
                });
                nodes.len() - 1
            });
        if let Kind::Folder(children) = &mut nodes[index].kind {
            add(children, root, collection, end + 1, path);
        }
        return;
    }
    if path.len() == start {
        return;
    }
    let request = project.requests.get(path);
    let name = request
        .and_then(|request| request.info.name.as_deref())
        .unwrap_or(&path[start..]);
    let kind = request.map_or(Kind::Broken, |request| Kind::Request {
        method: method_and_url(request).0,
    });
    nodes.push(Node {
        id: root.id(collection, path),
        name: name.into(),
        kind,
    });
}

/// What to call a request that has no name yet
pub fn short(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default().trim();
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    let url = url.trim_end_matches('/');
    if url.is_empty() {
        "New request".into()
    } else {
        url.into()
    }
}

/// Without the server, as in the web app
pub fn short_path(url: &str) -> String {
    let url = url.trim();
    let rest = match (url.split_once("://"), url.starts_with("{{")) {
        (Some((_, rest)), _) => rest
            .find(['/', '?', '#'])
            .map_or("", |start| &rest[start..]),
        (None, true) => url.split_once("}}").map_or(url, |(_, rest)| rest),
        _ => url,
    };
    match (rest, url) {
        ("" | "/", "") => "New request".into(),
        ("" | "/", _) => url.into(),
        _ => rest.into(),
    }
}

/// As they are written in the file. Only GraphQL works without a method.
pub fn method_and_url(request: &Request) -> (String, String) {
    let (method, url, usual) = match (&request.http, &request.graphql) {
        (Some(http), _) => (&http.method, http.url.as_str(), ""),
        (_, Some(graphql)) => (&graphql.method, graphql.url.as_str(), "POST"),
        _ => (&None, "", ""),
    };
    (
        method.as_deref().unwrap_or(usual).to_uppercase(),
        url.into(),
    )
}

fn asks_for_token(outgoing: &Outgoing) -> bool {
    matches!(&outgoing.body, Some(Payload::Text(text)) if text.contains("grant_type="))
}

fn copy(incoming: &Incoming) -> Incoming {
    Incoming {
        status: incoming.status,
        status_text: incoming.status_text.clone(),
        headers: incoming.headers.clone(),
        body: incoming.body.clone(),
    }
}

impl Session {
    pub fn new() -> Result<Self> {
        Session::with(Place::default(), Map::new())
    }

    /// One that knows some values already
    pub fn with(place: Place, values: Map<String, Value>) -> Result<Self> {
        let client = Client::new(
            USER_AGENT,
            None,
            Some(Cookies::default()),
            false,
            &Certificates::default(),
        )?;
        Ok(Session {
            client,
            saved: Mutex::new(Saved::from([(place, values)])),
            tokens: Tokens::default(),
        })
    }

    fn saved(&self) -> MutexGuard<'_, Saved> {
        self.saved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn values(&self, place: &Place) -> Map<String, Value> {
        self.saved().get(place).cloned().unwrap_or_default()
    }

    /// Keeps one value for the requests that are sent after this
    pub fn keep(&self, place: Place, name: String, value: Value) {
        self.saved().entry(place).or_default().insert(name, value);
    }

    /// Keeps the values that the request took from its answer, for the requests after it
    fn save(&self, place: Place, request: &Request, result: &StepResult, incoming: &Incoming) {
        let Incoming {
            status,
            status_text,
            headers,
            ..
        } = incoming;
        let time = result.response_time.unwrap_or_default();
        let response = response_value(*status, status_text, headers, &incoming.text(), time);
        let mut saved = self.saved();
        let values = saved.entry(place).or_default();
        for action in request
            .runtime
            .actions
            .iter()
            .flatten()
            .filter(|action| !action.disabled)
        {
            // The engine stops at the first that is missing too
            let Ok(Found::Value(value)) = read(&action.selector.expression, &response) else {
                break;
            };
            values.insert(action.variable.name.clone(), value.into_owned());
        }
    }
}

impl Answer {
    pub fn with(result: StepResult, incoming: Incoming) -> Self {
        Answer {
            result,
            shown: show(&incoming),
            incoming: Some(incoming),
            place: None,
        }
    }

    /// The type of the body, without its charset
    pub fn kind(&self) -> String {
        let headers = self.incoming.iter().flat_map(|incoming| &incoming.headers);
        let kind = headers.filter(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        let mut kind = kind.map(|(_, kind)| kind.split(';').next().unwrap_or_default());
        kind.next_back().unwrap_or_default().trim().to_lowercase()
    }

    /// The names and values of the cookies that came with it
    pub fn cookies(&self) -> Vec<(String, String)> {
        let headers = self.incoming.iter().flat_map(|incoming| &incoming.headers);
        let cookies = headers.filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"));
        let split = |(_, cookie): &(String, String)| {
            let (name, value) = cookie.split_once('=').unwrap_or((cookie, ""));
            (name.trim().to_string(), value.trim().to_string())
        };
        cookies.map(split).collect()
    }

    /// The body as it arrived, without making it nicer to read
    pub fn received(&self) -> String {
        let mut text = self
            .incoming
            .as_ref()
            .map(Incoming::text)
            .unwrap_or_default();
        text.truncate(text.floor_char_boundary(MOST_SHOWN));
        text
    }

    pub fn charset(&self) -> String {
        let headers = self.incoming.iter().flat_map(|incoming| &incoming.headers);
        let kind = headers.filter(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        let mut charset = kind.filter_map(|(_, value)| {
            value
                .to_uppercase()
                .split_once("CHARSET=")
                .map(|(_, it)| it.to_string())
        });
        let charset = charset.next_back().unwrap_or("UTF-8".into());
        let charset = charset.split(';').next().unwrap_or_default();
        charset.trim_matches(['"', '\'', ' ']).into()
    }

    pub fn without(id: &str, problem: String) -> Self {
        let result = StepResult {
            request: id.into(),
            outcome: pingpong_core::Outcome::Error,
            error: Some(problem),
            status: None,
            response_time: None,
            assertions: None,
            extracted: None,
        };
        Answer {
            result,
            incoming: None,
            shown: Shown::default(),
            place: None,
        }
    }
}

fn show(incoming: &Incoming) -> Shown {
    let kind = incoming
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    let kind = kind.map_or("", |(_, value)| value.as_str());
    if str::from_utf8(&incoming.body).is_err() && !kind.starts_with("text/") {
        let kind = if kind.is_empty() { "This body" } else { kind };
        let note = format!("{kind} can't be shown as text. Save it to open it with another app.");
        return Shown {
            note: Some(note),
            ..Shown::default()
        };
    }
    if incoming.body.is_empty() {
        return Shown {
            note: Some("The response has no body.".into()),
            ..Shown::default()
        };
    }
    let received = incoming.text();
    // One byte more tells whether something is left out
    let formatted = json::format(&received, MOST_SHOWN + 1);
    let is_json = formatted.is_some();
    let mut text = formatted.unwrap_or(received);
    let is_cut = text.len() > MOST_SHOWN;
    if is_cut {
        text.truncate(text.floor_char_boundary(MOST_SHOWN));
    }
    let note = is_cut.then(|| {
        format!(
            "Only the first {} are shown. Save it to see everything.",
            size(MOST_SHOWN)
        )
    });
    Shown {
        text,
        is_json,
        note,
    }
}

pub fn size(bytes: usize) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.1} KB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

#[cfg(test)]
pub mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// A folder with these files, removed when the test is over
    pub struct TestFolder(pub PathBuf);

    impl TestFolder {
        pub fn new(files: &[(&str, &str)]) -> Self {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "pingpong-desktop-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            );
            let folder = TestFolder(std::env::temp_dir().join(name));
            for (path, text) in files {
                folder.write(path, text);
            }
            folder
        }

        pub fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    impl Drop for TestFolder {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    /// Answers every request with what `answer` makes from its first line and headers. Returns its address, and
    /// everything it was asked.
    pub fn serve(answer: fn(&str) -> (&'static str, Vec<u8>)) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") && reader.read_line(&mut head).unwrap() > 0 {}
                let length = head.lines().find_map(|line| {
                    line.to_lowercase()
                        .strip_prefix("content-length: ")?
                        .parse()
                        .ok()
                });
                let mut body = vec![0; length.unwrap_or(0)];
                reader.read_exact(&mut body).unwrap();
                log.lock().unwrap().push(head.clone());
                let (kind, body) = answer(&head);
                let status = if head.contains(" /401 ") { 401 } else { 200 };
                write!(stream, "HTTP/1.1 {status} OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        (address, asked)
    }

    pub fn open(folder: &Path) -> Opened {
        Opened {
            roots: vec![Root::read("p", folder)],
        }
    }

    pub const COLLECTION: (&str, &str) = (
        "opencollection.yml",
        "opencollection: \"1.0.0\"\ninfo:\n  name: Shop\n",
    );
    const LOGIN: &str = "info:\n  name: Log in\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{{baseUrl}}/login\"\nruntime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.token\n        method: jsonq\n      variable:\n        name: token\n        scope: runtime\n";
    const PROFILE: &str = "info:\n  name: Profile\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{{baseUrl}}/me\"\n  headers:\n    - name: x-token\n      value: \"{{token}}\"\n";

    fn environment(address: &str) -> String {
        format!("name: x\nvariables:\n  - name: baseUrl\n    value: {address}\n")
    }

    #[test]
    fn lists_requests_in_their_folders() {
        let folder = TestFolder::new(&[
            COLLECTION,
            ("users/folder.yml", "info:\n  name: Users\n  type: folder\n"),
            ("users/login.yml", LOGIN),
            ("users/broken.yml", "info: ["),
            (
                "health.yml",
                "info:\n  type: http\nhttp:\n  method: get\n  url: http://localhost\n",
            ),
            ("environments/bad.yml", "variables: 1"),
        ]);
        let opened = open(&folder.0);
        let nodes = opened.nodes();
        assert_eq!((&*nodes[0].id, &*nodes[0].name), ("p|:", "Shop"));
        let Kind::Folder(inside) = &nodes[0].kind else {
            panic!()
        };
        let [health, users] = &inside[..] else {
            panic!("{inside:?}")
        };
        assert_eq!(
            (&*health.id, &*health.name),
            ("p|:health.yml", "health.yml")
        );
        assert_eq!(
            health.kind,
            Kind::Request {
                method: "GET".into()
            }
        );
        assert_eq!(users.name, "Users");
        let Kind::Folder(children) = &users.kind else {
            panic!()
        };
        assert_eq!(
            children.iter().map(|node| &*node.name).collect::<Vec<_>>(),
            ["Log in", "broken.yml"]
        );
        assert_eq!(children[1].kind, Kind::Broken);
        assert!(opened.problem("p|:users/broken.yml").is_some());
        assert_eq!(opened.problems().len(), 1);
        assert_eq!(opened.problems()[0].0, "Shop/environments/bad.yml");
        let places: Vec<_> = opened.places().into_iter().map(|(_, name)| name).collect();
        assert_eq!(places, ["Shop", "Shop / Users"]);
    }

    #[test]
    fn opens_a_workspace() {
        let folder = TestFolder::new(&[
            (
                "workspace.yml",
                "opencollection: \"1.0.0\"\ninfo:\n  name: Work\n  type: workspace\ncollections:\n  - name: Shop\n    path: apis/shop\n",
            ),
            ("environments/dev.yml", &environment("http://localhost")),
            ("apis/shop/opencollection.yml", COLLECTION.1),
            ("apis/shop/users/login.yml", LOGIN),
        ]);
        let opened = open(&folder.0);
        let id = "p|apis/shop:users/login.yml";
        assert_eq!(
            (&*opened.roots[0].name, &*opened.nodes()[0].name),
            ("Work", "Shop")
        );
        assert_eq!(opened.path(id).unwrap(), "apis/shop/users/login.yml");
        assert_eq!(opened.environments(id), ["dev"]);
        // What is gone stays in the list, with its reason
        let gone = open(&folder.0.join("gone"));
        assert_eq!((&*gone.nodes()[0].name, gone.problems().len()), ("gone", 1));
    }

    #[test]
    fn keeps_a_saved_value_in_its_environment() {
        let (address, asked) =
            serve(|_| ("application/json", br#"{"token":"{{baseUrl}}"}"#.to_vec()));
        let folder = TestFolder::new(&[
            COLLECTION,
            ("login.yml", LOGIN),
            ("me.yml", PROFILE),
            ("environments/dev.yml", &environment(&address)),
            ("environments/live.yml", &environment(&address)),
        ]);
        let (opened, session) = (open(&folder.0), Session::new().unwrap());
        let send = |id: &str, environment: &str| {
            let environment = Some(environment.into());
            opened.send(
                id,
                environment,
                &Secrets::new(),
                &session,
                &AtomicBool::default(),
            )
        };
        assert_eq!(send("p|:login.yml", "dev").result.error, None);
        assert_eq!(send("p|:me.yml", "dev").result.error, None);
        // What a server says is never filled in
        assert!(asked.lock().unwrap()[1].contains("x-token: {{baseUrl}}\r\n"));
        let live = send("p|:me.yml", "live");
        assert!(live.result.error.unwrap().contains("token") && live.incoming.is_none());
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn drops_what_was_cancelled() {
        static IS_CANCELLED: AtomicBool = AtomicBool::new(false);
        // Somebody cancels while the server is still thinking
        let (address, asked) = serve(|_| {
            IS_CANCELLED.store(true, Ordering::Relaxed);
            ("application/json", br#"{"token":"late"}"#.to_vec())
        });
        let folder = TestFolder::new(&[
            COLLECTION,
            ("login.yml", LOGIN),
            ("environments/dev.yml", &environment(&address)),
        ]);
        let (opened, session) = (open(&folder.0), Session::new().unwrap());
        for _ in 0..2 {
            let secrets = Secrets::new();
            let answer = opened.send(
                "p|:login.yml",
                Some("dev".into()),
                &secrets,
                &session,
                &IS_CANCELLED,
            );
            assert!(answer.incoming.is_none());
        }
        let place = ("p|:".to_string(), Some("dev".to_string()));
        assert!(session.values(&place).is_empty());
        assert_eq!(asked.lock().unwrap().len(), 1);
    }

    #[test]
    fn asks_for_a_token_only_when_it_needs_one() {
        let (address, asked) = serve(|_| {
            let token = br#"{"access_token":"t","expires_in":3600}"#;
            ("application/json", token.to_vec())
        });
        let request = |path: &str| {
            format!(
                "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: {address}/{path}\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: {address}/token\n    credentials:\n      clientId: me\n      clientSecret: secret\n"
            )
        };
        let folder = TestFolder::new(&[
            COLLECTION,
            ("a.yml", &request("a")),
            ("b.yml", &request("401")),
        ]);
        let (opened, session) = (open(&folder.0), Session::new().unwrap());
        for name in ["a", "a", "b", "a"] {
            let (id, never) = (format!("p|:{name}.yml"), AtomicBool::default());
            opened.send(&id, None, &Secrets::new(), &session, &never);
        }
        let asked = asked.lock().unwrap();
        let asked: Vec<_> = asked.iter().map(|it| it.split(' ').nth(1)).collect();
        // The server didn't take it any more the third time
        let expected = ["/token", "/a", "/a", "/401", "/token", "/a"];
        assert_eq!(asked, expected.map(Some));
    }

    #[test]
    fn never_shows_the_answer_of_a_login_server() {
        let (address, asked) =
            serve(|_| ("application/json", br#"{"note":"no token here"}"#.to_vec()));
        let request = format!(
            "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: {address}/a\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: {address}/token\n    credentials:\n      clientId: me\n      clientSecret: secret\n"
        );
        let folder = TestFolder::new(&[COLLECTION, ("a.yml", &request)]);
        let answer = open(&folder.0).send(
            "p|:a.yml",
            None,
            &Secrets::new(),
            &Session::new().unwrap(),
            &AtomicBool::default(),
        );
        let asked = asked.lock().unwrap();
        assert!(
            asked.len() == 1 && asked[0].starts_with("POST /token"),
            "{asked:?} {:?}",
            answer.result.error
        );
        assert!(answer.result.error.is_some() && answer.incoming.is_none());
    }

    #[test]
    fn shows_only_what_an_editor_can_take() {
        let incoming = |kind: &str, body: Vec<u8>| Incoming {
            status: 200,
            status_text: String::new(),
            headers: vec![("Content-Type".into(), kind.into())],
            body,
        };
        let large = show(&incoming("text/plain", "ü".repeat(MOST_SHOWN).into()));
        assert!(large.text.len() <= MOST_SHOWN && large.note.is_some());
        let image = show(&incoming("image/png", vec![0x89, 0xff]));
        assert!(image.text.is_empty() && image.note.unwrap().starts_with("image/png"));
        let small = show(&incoming("text/html", b"[1]".to_vec()));
        assert_eq!(
            (&*small.text, small.is_json, small.note),
            ("[\n  1\n]", true, None)
        );
    }
}
