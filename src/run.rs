//! Sends many requests of a collection, and says how each of them went

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use pingpong_core::{CheckResult, Tokens, request_paths};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::checks::{self, STATUS, TIME};
use crate::project::{Answer, Opened, Session};
use crate::rows::Row;
use crate::vault::Secrets;

/// Results stay in memory, so there has to be an end
pub const MOST_ROUNDS: usize = 100;
pub const MOST_TOGETHER: usize = 20;
pub const MOST_DELAY: usize = 600_000;
/// Of all responses of one run together
const MOST_KEPT: usize = 100_000_000;
/// Of one collection
const MOST_RUNS: usize = 20;

/// How a collection runs. It is remembered for each collection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setup {
    /// The ids of the requests that don't run
    pub left_out: BTreeSet<String>,
    /// The path of a suite, or nothing for requests that somebody chose
    pub suite: String,
    pub repeat: usize,
    /// Milliseconds before each next request
    pub delay: usize,
    /// How many requests can be on their way at once
    pub together: usize,
    pub stops: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            left_out: BTreeSet::new(),
            suite: String::new(),
            repeat: 1,
            delay: 0,
            together: 1,
            stops: false,
        }
    }
}

/// A request in a run, as it was when the run began
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub method: String,
    /// As it is written in the request, so secret values aren't in it
    pub url: String,
    /// Such as "Orders / Refunds"
    pub folder: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    #[default]
    Waiting,
    Running,
    Passed,
    Failed,
    NotSent,
}

/// How one request went
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub outcome: Outcome,
    pub status: Option<u16>,
    pub time: Option<u64>,
    /// The first thing that went wrong
    pub why: Option<String>,
    /// The same without anything from the response, for the disk
    #[serde(skip)]
    pub plain_why: Option<String>,
    /// How many checks passed, and how many there are
    #[serde(skip)]
    pub checks: (usize, usize),
}

impl Item {
    pub fn not_sent(why: &str) -> Self {
        Item {
            outcome: Outcome::NotSent,
            why: Some(why.into()),
            ..Item::default()
        }
    }
}

/// What stays of a run, without its responses. All rounds are one here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PastRun {
    /// When it began, in microseconds. It is the name of its file too.
    pub id: u64,
    pub collection: String,
    pub environment: Option<String>,
    /// The path of its suite
    pub suite: String,
    /// Milliseconds
    pub took: u64,
    pub rounds: usize,
    pub is_stopped: bool,
    pub targets: Vec<Target>,
    pub items: Vec<Item>,
}

/// What a run sends, and how
pub struct Plan {
    /// The id of the collection
    pub collection: String,
    pub environment: Option<String>,
    pub suite: String,
    pub targets: Vec<Target>,
    /// The values of each round. One without a data file has none.
    pub rounds: Vec<Row>,
    pub delay: usize,
    pub together: usize,
    pub stops: bool,
    /// The requests of a round share values and cookies, and the next round starts without them. They stay for
    /// requests that are sent again.
    pub sessions: Mutex<BTreeMap<usize, Arc<Session>>>,
}

pub enum Event {
    Started(usize),
    /// The response only when it is kept
    Done(usize, Item, Option<Box<Answer>>),
    /// Nothing can run
    Problem(String),
}

/// Between a run and the window that shows it
#[derive(Default)]
pub struct Control {
    pub is_stopped: AtomicBool,
    pub is_paused: AtomicBool,
    /// When everything was over
    pub end: OnceLock<Instant>,
    events: Mutex<Vec<Event>>,
}

fn lock<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Control {
    pub fn tell(&self, event: Event) {
        lock(&self.events).push(event);
    }

    pub fn news(&self) -> Vec<Event> {
        std::mem::take(&mut lock(&self.events))
    }

    pub fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::Relaxed)
    }

    fn wait(&self, milliseconds: usize) {
        const STEP: Duration = Duration::from_millis(50);
        let end = Instant::now() + Duration::from_millis(milliseconds as u64);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let is_paused = self.is_paused.load(Ordering::Relaxed);
            if self.is_stopped() || (left.is_zero() && !is_paused) {
                return;
            }
            std::thread::sleep(if is_paused { STEP } else { left.min(STEP) });
        }
    }
}

impl Plan {
    /// The round of a place in the list of results
    pub fn round(&self, position: usize) -> usize {
        position / self.targets.len().max(1)
    }

    fn session(&self, round: usize) -> Result<Arc<Session>, String> {
        let mut sessions = lock(&self.sessions);
        if let Some(session) = sessions.get(&round) {
            return Ok(session.clone());
        }
        let row = self.rounds.get(round).cloned().unwrap_or_default();
        let place = (self.collection.clone(), self.environment.clone());
        let session = Arc::new(Session::with(place, row)?);
        sessions.insert(round, session.clone());
        Ok(session)
    }

    /// Sends the requests at these places, and tells about each. It ends early when somebody stops it.
    pub fn run(&self, opened: &Opened, secrets: &Secrets, positions: &[usize], control: &Control) {
        let savers = savers(opened, &self.collection);
        let (has_failed, kept) = (AtomicBool::new(false), AtomicUsize::new(0));
        let is_over = || control.is_stopped() || has_failed.load(Ordering::Relaxed);
        let rounds = positions.chunk_by(|a, b| self.round(*a) == self.round(*b));
        for (index, own) in rounds.enumerate() {
            if index > 0 {
                control.wait(self.delay);
            }
            if is_over() {
                return;
            }
            let round = self.round(own[0]);
            let session = match self.session(round) {
                Ok(session) => session,
                Err(problem) => return control.tell(Event::Problem(problem)),
            };
            let next = AtomicUsize::new(0);
            let work = || {
                let tokens = Tokens::default();
                for count in 0.. {
                    let is_last = next.load(Ordering::Relaxed) >= own.len();
                    control.wait(if count == 0 || is_last { 0 } else { self.delay });
                    if is_over() {
                        return;
                    }
                    let Some(&position) = own.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        return;
                    };
                    control.tell(Event::Started(position));
                    let target = &self.targets[position % self.targets.len()];
                    let environment = self.environment.clone();
                    let mut answer = opened.send(
                        &target.id,
                        environment,
                        secrets,
                        &session,
                        &tokens,
                        &control.is_stopped,
                    );
                    let item = self.judge(target, &mut answer, &savers);
                    let is_fine = item.outcome == Outcome::Passed;
                    if self.stops && !is_fine {
                        has_failed.store(true, Ordering::Relaxed);
                    }
                    // Of many rounds only those that explain something
                    let size = answer.incoming.as_ref().map_or(0, |it| it.body.len()) * 2;
                    let is_kept = (round == 0 || !is_fine)
                        && kept.fetch_add(size, Ordering::Relaxed) + size <= MOST_KEPT;
                    let answer = is_kept.then(|| Box::new(answer));
                    control.tell(Event::Done(position, item, answer));
                }
            };
            if self.together == 1 {
                work();
            } else {
                std::thread::scope(|scope| {
                    for _ in 0..self.together.min(own.len()) {
                        scope.spawn(work);
                    }
                });
            }
        }
    }

    fn judge(&self, target: &Target, answer: &mut Answer, savers: &Savers) -> Item {
        let result = &mut answer.result;
        // Without a suite nobody said that any status is fine, as in the command line and the web app
        let checks = result.assertions.get_or_insert_default();
        let is_checked = checks.iter().any(|check| check.expression == "res.status");
        if let Some(status) = result.status
            && self.suite.is_empty()
            && !is_checked
            && !(200..300).contains(&status)
        {
            checks.push(CheckResult {
                expression: "res.status".into(),
                operator: "between".into(),
                value: Some(json!("200, 299")),
                passed: false,
                found: Some(json!(status)),
            });
            if result.outcome == pingpong_core::Outcome::Passed {
                result.outcome = pingpong_core::Outcome::Failed;
            }
        }
        let passed = checks.iter().filter(|check| check.passed).count();
        let mut item = Item {
            outcome: Outcome::Failed,
            status: result.status,
            time: result.response_time,
            checks: (passed, checks.len()),
            ..Item::default()
        };
        if let Some(error) = &result.error {
            let name = ["Unknown variable {{", "Secret {{"]
                .iter()
                .find_map(|start| error.strip_prefix(start)?.split_once("}}"))
                .map(|(name, _)| name);
            let saver = name.and_then(|name| savers.get(name));
            item.why = Some(match (name, saver) {
                // Something else is wrong, and this request only shows it
                (Some(name), Some((id, saver))) if *id != target.id => {
                    item.outcome = Outcome::NotSent;
                    if self.targets.iter().any(|target| target.id == *id) {
                        format!("{saver} did not save {name}")
                    } else {
                        format!("{saver} saves {name}, and it isn't in this run")
                    }
                }
                (Some(name), _) => format!("{name} has no value"),
                _ => error.clone(),
            });
        } else if let Some(check) = checks.iter().find(|check| !check.passed) {
            item.why = Some(reason(check, false));
            item.plain_why = Some(reason(check, true));
        } else {
            item.outcome = Outcome::Passed;
        }
        item
    }
}

/// The request that saves each variable: its id and its name
type Savers = HashMap<String, (String, String)>;

fn savers(opened: &Opened, id: &str) -> Savers {
    let mut savers = Savers::new();
    let Some((_, collection, _)) = opened.find(id) else {
        return savers;
    };
    for path in request_paths(&collection.project) {
        let Some(request) = collection.project.requests.get(&path) else {
            continue;
        };
        let actions = request.runtime.actions.iter().flatten();
        for action in actions.filter(|action| !action.disabled) {
            let name = request.info.name.as_ref().unwrap_or(&path);
            let saver = (format!("{id}{path}"), name.clone());
            savers.entry(action.variable.name.clone()).or_insert(saver);
        }
    }
    savers
}

/// Says in words why a check failed. Only the status and the time are known to have nothing private in them.
fn reason(check: &CheckResult, is_plain: bool) -> String {
    let text = |value: &Value| value.as_str().map_or(value.to_string(), String::from);
    let kind = checks::kind_of(&check.expression);
    let place = checks::place(&check.expression);
    let subject = match kind {
        Some(kind @ (STATUS | TIME)) => kind.to_string(),
        Some(kind) => format!("{kind} {place}").trim_end().to_string(),
        None => check.expression.clone(),
    };
    let value = check.value.as_ref().map(text).unwrap_or_default();
    let wanted = format!("{subject} {} {value}", checks::words(&check.operator));
    let wanted = format!("Expected: {}", wanted.trim_end());
    let is_shown = !is_plain || matches!(kind, Some(STATUS | TIME));
    match check.found.as_ref().filter(|_| is_shown) {
        Some(found) => {
            let found: String = text(found).chars().take(100).collect();
            format!("{wanted}. It was {found}")
        }
        None => wanted,
    }
}

impl PastRun {
    /// A request that was sent in several rounds failed when it failed once
    pub fn new(id: u64, plan: &Plan, items: &[Item], took: Duration, is_stopped: bool) -> Self {
        let count = plan.targets.len();
        let of = |index: usize| {
            let all = || items.iter().skip(index).step_by(count.max(1));
            let failed = all().find(|item| item.outcome == Outcome::Failed);
            let other = || all().find(|item| item.outcome != Outcome::Passed);
            let worst = failed.or_else(other).or_else(|| all().next());
            let mut item = worst.cloned().unwrap_or_default();
            item.why = item.plain_why.take().or(item.why);
            let times: Vec<_> = all().filter_map(|item| item.time).collect();
            item.time = (!times.is_empty()).then(|| times.iter().sum::<u64>() / times.len() as u64);
            item
        };
        PastRun {
            id,
            collection: plan.collection.clone(),
            environment: plan.environment.clone(),
            suite: plan.suite.clone(),
            took: took.as_millis() as u64,
            rounds: plan.rounds.len(),
            is_stopped,
            targets: plan.targets.clone(),
            items: (0..count).map(of).collect(),
        }
    }

    pub fn count(&self, outcome: Outcome) -> usize {
        self.items.iter().filter(|it| it.outcome == outcome).count()
    }

    /// What an outcome means next to this run, which was before it
    pub fn compare(&self, target: &Target, outcome: Outcome) -> Option<&'static str> {
        let index = self.targets.iter().position(|it| it.id == target.id)?;
        match (self.items.get(index)?.outcome, outcome) {
            (Outcome::Passed, Outcome::Failed) => Some("New failure"),
            (Outcome::Failed, Outcome::Passed) => Some("Fixed"),
            _ => None,
        }
    }
}

/// The last run before this one that did the same. The newest are first.
pub fn before<'a>(
    runs: &'a [PastRun],
    id: u64,
    collection: &str,
    suite: &str,
    environment: Option<&str>,
) -> Option<&'a PastRun> {
    runs.iter().find(|run| {
        run.id < id
            && run.collection == collection
            && run.suite == suite
            && run.environment.as_deref() == environment
    })
}

/// Puts a run in front, and returns the ones that there is no place for any more
pub fn add(runs: &mut Vec<PastRun>, run: PastRun) -> Vec<u64> {
    runs.retain(|other| other.id != run.id);
    let collection = run.collection.clone();
    runs.push(run);
    runs.sort_by_key(|run| std::cmp::Reverse(run.id));
    let own = runs.iter().filter(|run| run.collection == collection);
    let gone: Vec<_> = own.skip(MOST_RUNS).map(|run| run.id).collect();
    runs.retain(|run| !gone.contains(&run.id));
    gone
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::{COLLECTION, TestFolder, open, serve};

    fn request(name: &str, url: &str, rest: &str) -> String {
        format!(
            "info:\n  name: {name}\n  type: http\nhttp:\n  method: GET\n  url: \"{url}\"\nruntime:\n{rest}"
        )
    }
    const SAVES: &str = "  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.token\n        method: jsonq\n      variable:\n        name: token\n        scope: runtime\n";
    const CHECKS: &str =
        "  assertions:\n    - expression: res.body.token\n      operator: eq\n      value: \"8\"\n";

    fn plan(ids: &[&str], rounds: Vec<Row>) -> Plan {
        let target = |id: &&str| Target {
            id: format!("p|:{id}.yml"),
            name: id.to_uppercase(),
            ..Target::default()
        };
        Plan {
            collection: "p|:".into(),
            environment: None,
            suite: String::new(),
            targets: ids.iter().map(target).collect(),
            rounds,
            delay: 0,
            together: 1,
            stops: false,
            sessions: Mutex::default(),
        }
    }

    fn results(plan: &Plan, opened: &Opened, positions: &[usize]) -> Vec<(usize, Item)> {
        let control = Control::default();
        plan.run(opened, &Secrets::new(), positions, &control);
        let done = control.news().into_iter().filter_map(|event| match event {
            Event::Done(position, item, _) => Some((position, item)),
            _ => None,
        });
        let mut done: Vec<_> = done.collect();
        done.sort_by_key(|(position, _)| *position);
        done
    }

    #[test]
    fn runs_rounds_that_know_nothing_of_each_other() {
        let (address, asked) = serve(|_| ("application/json", br#"{"token":7}"#.to_vec()));
        let folder = TestFolder::new(&[
            COLLECTION,
            (
                "a.yml",
                &request("A", &format!("{address}/a/{{{{row}}}}"), SAVES),
            ),
            (
                "b.yml",
                &request("B", &format!("{address}/b/{{{{token}}}}"), CHECKS),
            ),
        ]);
        let opened = open(&folder.0);
        let row = |value: &str| Row::from_iter([("row".to_string(), json!(value))]);

        // The second one needs what the first one saves
        let two = plan(&["b", "a"], vec![row("x"), row("y")]);
        let done = results(&two, &opened, &[0, 1, 2, 3]);
        let outcomes: Vec<_> = done.iter().map(|(_, item)| item.outcome).collect();
        use Outcome::{Failed, NotSent, Passed};
        assert_eq!(outcomes, [NotSent, Passed, NotSent, Passed]);
        assert_eq!(done[2].1.why.as_deref(), Some("A did not save token"));
        assert!(asked.lock().unwrap()[1].starts_with("GET /a/y "));

        // Sent again, it still has the value of its round
        let (_, again) = &results(&two, &opened, &[2])[0];
        assert_eq!((again.outcome, again.checks), (Failed, (0, 1)));
        let why = "Expected: Body $.token equals 8";
        assert_eq!(again.plain_why.as_deref(), Some(why));
        assert_eq!(again.why.as_deref(), Some(&*format!("{why}. It was 7")));

        let alone = &results(&plan(&["b"], vec![Row::new()]), &opened, &[0])[0].1;
        let why = "A saves token, and it isn't in this run";
        assert_eq!(alone.why.as_deref(), Some(why));

        // It stops after the first that didn't pass, and can send several at once
        let mut stops = plan(&["b", "a"], vec![Row::new()]);
        stops.stops = true;
        assert_eq!(results(&stops, &opened, &[0, 1]).len(), 1);
        let mut many = plan(&["a"; 30], vec![row("z")]);
        many.together = 8;
        let all: Vec<_> = (0..30).collect();
        let done = results(&many, &opened, &all);
        assert_eq!(done.iter().map(|(at, _)| *at).collect::<Vec<_>>(), all);
        assert!(done.iter().all(|(_, item)| item.outcome == Passed));
    }

    #[test]
    fn keeps_and_compares_runs() {
        let plan = plan(&["a", "b"], vec![Row::new(), Row::new()]);
        let item = |outcome, time| Item {
            outcome,
            time: Some(time),
            ..Item::default()
        };
        use Outcome::{Failed, Passed};
        let items = [
            item(Passed, 1),
            item(Failed, 1),
            item(Passed, 3),
            item(Passed, 5),
        ];
        let past = |id| PastRun::new(id, &plan, &items, Duration::ZERO, false);
        let first = past(1);
        assert_eq!(first.items, [item(Passed, 2), item(Failed, 3)]);
        assert_eq!(first.compare(&plan.targets[0], Failed), Some("New failure"));
        assert_eq!(first.compare(&plan.targets[1], Passed), Some("Fixed"));
        let mut runs = Vec::new();
        let gone: Vec<_> = (1..=22).flat_map(|id| add(&mut runs, past(id))).collect();
        assert_eq!((runs.len(), gone), (MOST_RUNS, vec![1, 2]));
        assert_eq!(before(&runs, 9, "p|:", "", None).unwrap().id, 8);
        assert!(before(&runs, 9, "p|:", "", Some("dev")).is_none());
        let text = serde_json::to_string(&runs[0]).unwrap();
        assert_eq!(serde_json::from_str::<PastRun>(&text).unwrap(), runs[0]);
    }
}
