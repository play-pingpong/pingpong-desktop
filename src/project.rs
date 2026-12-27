use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use pingpong_core::{
    Certificates, Client, Cookies, Environment, Files, Found, Incoming, Options, Outgoing, Payload,
    Request, Result, Run, StepResult, Tokens, WorkspaceCollection, change_file, read, read_file,
    read_folder, read_project, read_workspace, request_paths, response_value, write_file,
};
use serde_json::{Map, Value};

use crate::draft::Draft;
use crate::json;

const USER_AGENT: &str = concat!("pingpong-desktop/", env!("CARGO_PKG_VERSION"));

/// More than this isn't shown, because an editor needs many times the memory of its text
const MOST_SHOWN: usize = 5_000_000;

/// A project or workspace, as its files were when it was read
pub struct Opened {
    pub folder: PathBuf,
    pub name: String,
    /// A project has only itself, with an empty path
    collections: Vec<WorkspaceCollection>,
    /// The environments of a workspace
    shared: Option<BTreeMap<String, Environment>>,
    /// Everything that can't be read, except requests, and why
    pub problems: Vec<(String, String)>,
    pub files: Files,
}

/// What the sidebar shows
#[derive(Debug, PartialEq)]
pub struct Node {
    /// For a request it finds the request again: the folder of its collection, a colon and its file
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

/// The folder of a collection, and the environment
type Place = (String, Option<String>);
type Saved = HashMap<Place, Map<String, Value>>;

/// Lives as long as the project is open, and only in memory
pub struct Session {
    client: Client,
    /// What requests saved from their answers, for one collection and environment. A login of one environment must
    /// never reach the servers of another.
    saved: Mutex<Saved>,
}

pub struct Answer {
    pub result: StepResult,
    /// None when no answer came
    pub incoming: Option<Incoming>,
    pub shown: Shown,
}

/// The body, ready to read
#[derive(Default)]
pub struct Shown {
    pub text: String,
    pub is_json: bool,
    /// What the text leaves out
    pub note: Option<String>,
}

pub fn open(folder: &Path) -> Result<Opened> {
    let (files, links) = read_folder(folder)?;
    let mut problems: Vec<_> = links.into_iter().collect();
    let folder_name = || {
        folder
            .file_name()
            .unwrap_or(folder.as_os_str())
            .to_string_lossy()
            .into_owned()
    };
    let (name, collections, shared) = if files.contains_key("opencollection.yml") {
        let project = read_project(&files)?;
        let name = project
            .collection
            .info
            .name
            .clone()
            .unwrap_or_else(folder_name);
        (
            name.clone(),
            vec![WorkspaceCollection {
                path: String::new(),
                name,
                project,
            }],
            None,
        )
    } else if files.contains_key("workspace.yml") {
        let workspace = read_workspace(&files)?;
        problems.extend(workspace.problems);
        (
            workspace.name,
            workspace.collections,
            Some(workspace.environments),
        )
    } else {
        return Err(format!(
            "{} is not a PingPong project, because it has no opencollection.yml",
            folder.display()
        ));
    };
    for WorkspaceCollection { path, project, .. } in &collections {
        // The sidebar shows requests that can't be read in their place
        let requests = BTreeSet::from_iter(request_paths(project));
        let others = project
            .problems
            .iter()
            .filter(|(file, _)| !requests.contains(*file));
        problems.extend(others.map(|(file, problem)| (join(path, file), problem.clone())));
    }
    Ok(Opened {
        folder: folder.into(),
        name,
        collections,
        shared,
        problems,
        files,
    })
}

fn join(folder: &str, file: &str) -> String {
    if folder.is_empty() {
        file.into()
    } else {
        format!("{folder}/{file}")
    }
}

impl Opened {
    pub fn nodes(&self) -> Vec<Node> {
        let of_collection = |collection: &WorkspaceCollection| {
            let mut nodes = Vec::new();
            for path in request_paths(&collection.project) {
                add(&mut nodes, collection, 0, &path);
            }
            nodes
        };
        match (&self.shared, &self.collections[..]) {
            (None, [project]) => of_collection(project),
            (_, collections) => collections
                .iter()
                .map(|collection| Node {
                    id: format!("{}:", collection.path),
                    name: collection.name.clone(),
                    kind: Kind::Folder(of_collection(collection)),
                })
                .collect(),
        }
    }

    fn find(&self, id: &str) -> Option<(&WorkspaceCollection, String)> {
        let (folder, path) = id.split_once(':')?;
        let collection = self
            .collections
            .iter()
            .find(|collection| collection.path == folder)?;
        Some((collection, path.into()))
    }

    pub fn request(&self, id: &str) -> Option<&Request> {
        let (collection, path) = self.find(id)?;
        collection.project.requests.get(&path)
    }

    /// The path in the opened folder
    pub fn path(&self, id: &str) -> Option<String> {
        let (collection, path) = self.find(id)?;
        Some(join(&collection.path, &path))
    }

    /// What can be edited of a request that can be read
    pub fn draft(&self, id: &str) -> Option<Draft> {
        self.request(id)?;
        let mut draft = None;
        change_file(self.files.get(&self.path(id)?)?, |file| {
            draft = Some(Draft::read(file))
        })
        .ok()?;
        draft
    }

    /// Saves the changes of a request in its file. False when something else changed the file since it was read, or
    /// took it away. Nothing is written then.
    pub fn save(&self, id: &str, draft: &Draft) -> Result<bool> {
        let gone = || "The file is not there any more".to_string();
        let path = self.path(id).ok_or_else(gone)?;
        let before = self.files.get(&path).ok_or_else(gone)?;
        let text = change_file(before, |file| draft.write(file))?;
        if text == *before {
            return Ok(true);
        }
        write_file(&self.folder, &path, before, &text)
    }

    /// Why a request can't be read
    pub fn problem(&self, id: &str) -> Option<&String> {
        let (collection, path) = self.find(id)?;
        collection.project.problems.get(&path)
    }

    /// The environments that count for a request, by file name
    pub fn environments(&self, id: &str) -> Vec<String> {
        let own = self
            .find(id)
            .into_iter()
            .flat_map(|(collection, _)| collection.project.environments.keys());
        let names = own.chain(self.shared.iter().flat_map(BTreeMap::keys));
        BTreeSet::from_iter(names.cloned()).into_iter().collect()
    }

    /// Sends one request and waits for its answer
    pub fn send(&self, id: &str, environment: Option<String>, session: &Session) -> Answer {
        let last = RefCell::new(None);
        let ran = self
            .find(id)
            .ok_or("The request is not there any more".to_string())
            .and_then(|(collection, path)| {
                let place = (collection.path.clone(), environment.clone());
                let saved = session.saved().get(&place).cloned();
                let options = Options {
                    environment,
                    workspace: self.shared.as_ref(),
                    secret: &|_| None,
                    send: &|outgoing| {
                        last.take();
                        let incoming = session.client.send(outgoing)?;
                        last.replace(Some((asks_for_token(outgoing), copy(&incoming))));
                        Ok(incoming)
                    },
                    read_file: &|file| read_file(&self.folder.join(&collection.path), file),
                    row: saved.as_ref(),
                    tokens: &Tokens::default(),
                };
                let result = Run::new(&collection.project, options)?.request(&path);
                Ok((collection, path, place, result))
            });
        let (collection, path, place, result) = match ran {
            Ok(ran) => ran,
            Err(problem) => return Answer::without(id, problem),
        };
        // An error can come after the answer, or before the request was sent at all, when only its token arrived
        let incoming = last
            .take()
            .filter(|(is_token, _)| result.status.is_some() || !is_token)
            .map(|(_, it)| it);
        if let (Some(incoming), Some(request)) = (&incoming, collection.project.requests.get(&path))
        {
            session.save(place, request, &result, incoming);
        }
        let shown = incoming.as_ref().map(show).unwrap_or_default();
        Answer {
            result,
            incoming,
            shown,
        }
    }
}

/// Puts a request in its folders, which are made when the first one needs them
fn add(nodes: &mut Vec<Node>, collection: &WorkspaceCollection, start: usize, path: &str) {
    let project = &collection.project;
    if let Some(end) = path[start..].find('/').map(|end| start + end) {
        let id = format!("{}:{}", collection.path, &path[..end]);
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
            add(children, collection, end + 1, path);
        }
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
        id: format!("{}:{path}", collection.path),
        name: name.into(),
        kind,
    });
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
        let client = Client::new(
            USER_AGENT,
            None,
            Some(Cookies::default()),
            false,
            &Certificates::default(),
        )?;
        Ok(Session {
            client,
            saved: Mutex::default(),
        })
    }

    fn saved(&self) -> MutexGuard<'_, Saved> {
        self.saved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the values that the request took from its answer, for the requests after it
    fn save(&self, place: Place, request: &Request, result: &StepResult, incoming: &Incoming) {
        let names = result.extracted.as_deref().unwrap_or_default();
        if names.is_empty() {
            return;
        }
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
            if let Ok(Found::Value(value)) = read(&action.selector.expression, &response) {
                values.insert(action.variable.name.clone(), value.into_owned());
            }
        }
    }
}

impl Answer {
    fn without(id: &str, problem: String) -> Self {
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
    use std::sync::atomic::{AtomicUsize, Ordering};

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
                write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        (address, asked)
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
        let opened = open(&folder.0).unwrap();
        let [health, users] = &opened.nodes()[..] else {
            panic!("{:?}", opened.nodes())
        };
        assert_eq!((&*health.id, &*health.name), (":health.yml", "health.yml"));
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
        assert!(opened.problem(":users/broken.yml").is_some());
        assert_eq!(opened.problems.len(), 1);
        assert_eq!(opened.problems[0].0, "environments/bad.yml");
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
        let opened = open(&folder.0).unwrap();
        let id = "apis/shop:users/login.yml";
        assert_eq!((&*opened.name, &*opened.nodes()[0].name), ("Work", "Shop"));
        assert_eq!(opened.path(id).unwrap(), "apis/shop/users/login.yml");
        assert_eq!(opened.environments(id), ["dev"]);
        assert!(
            open(&folder.0.join("apis"))
                .err()
                .unwrap()
                .contains("not a PingPong project")
        );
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
        let (opened, session) = (open(&folder.0).unwrap(), Session::new().unwrap());
        let send =
            |id: &str, environment: &str| opened.send(id, Some(environment.into()), &session);
        assert_eq!(send(":login.yml", "dev").result.error, None);
        assert_eq!(send(":me.yml", "dev").result.error, None);
        // What a server says is never filled in
        assert!(asked.lock().unwrap()[1].contains("x-token: {{baseUrl}}\r\n"));
        let live = send(":me.yml", "live");
        assert!(live.result.error.unwrap().contains("token") && live.incoming.is_none());
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn never_shows_the_answer_of_a_login_server() {
        let (address, asked) =
            serve(|_| ("application/json", br#"{"note":"no token here"}"#.to_vec()));
        let request = format!(
            "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: {address}/a\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: {address}/token\n    credentials:\n      clientId: me\n      clientSecret: secret\n"
        );
        let folder = TestFolder::new(&[COLLECTION, ("a.yml", &request)]);
        let answer = open(&folder.0)
            .unwrap()
            .send(":a.yml", None, &Session::new().unwrap());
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
