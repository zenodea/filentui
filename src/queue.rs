//! Session queue. A blocked job keeps its continuation, but not the transfer slot.
use std::{
    collections::BTreeMap,
    mem,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::remote::{Entry, Remote};
use anyhow::Result;
use futures_util::FutureExt;
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::{
    browser::{size, visible},
    transfer::{self, Checks, Conflict, Decision, Event, Outcome, Status},
};

pub type Id = u64;

#[derive(PartialEq, Eq)]
struct Key {
    upload: bool,
    remote: String, // download revision, or upload destination directory
    local: PathBuf,
}

pub struct Job {
    key: Key,
    worker: transfer::Job,
}

impl Job {
    pub fn download(entry: Entry, local_parent: PathBuf) -> Result<Self> {
        let key = Key {
            upload: false,
            remote: entry.id.clone(),
            local: local_parent.join(&entry.name),
        };
        Ok(Self {
            key,
            worker: transfer::Job::download(entry, local_parent)?,
        })
    }

    pub fn upload(path: PathBuf, parent: Entry) -> Result<Self> {
        let key = Key {
            upload: true,
            remote: parent.id.clone(),
            local: path.clone(),
        };
        Ok(Self {
            key,
            worker: transfer::Job::upload(path, parent)?,
        })
    }
}

enum State {
    Ready(transfer::Job, Option<Decision>),
    Running,
    Cancelling,
    Blocked(transfer::Job, Conflict),
    Finished,
    Cancelled,
    Failed(String),
}

impl State {
    fn unfinished(&self) -> bool {
        !matches!(self, Self::Finished | Self::Cancelled | Self::Failed(_))
    }
}

struct Item {
    id: Id,
    key: Key,
    state: State,
    scanning: bool,
    expanded: bool,
    skipped: bool,
    counts: Option<(usize, usize)>,
    bytes: Option<(u64, u64)>,
    path: PathBuf,
    children: BTreeMap<PathBuf, &'static str>,
}

impl Item {
    fn new(id: Id, job: Job) -> Self {
        Self {
            id,
            path: job.key.local.clone(),
            key: job.key,
            state: State::Ready(job.worker, None),
            scanning: false,
            expanded: false,
            skipped: false,
            counts: None,
            bytes: None,
            children: BTreeMap::new(),
        }
    }

    fn badge(&self, id: &str) -> Option<&'static str> {
        if self.key.upload || self.key.remote != id {
            return None;
        }
        match &self.state {
            State::Ready(..) => Some("Queued"),
            State::Running if self.scanning => Some("Scanning…"),
            State::Running => Some("↓ Downloading"),
            State::Blocked(..) => Some("Conflict"),
            State::Cancelling => Some("Cancelling…"),
            State::Finished | State::Failed(_) | State::Cancelled => None,
        }
    }

    fn title(&self, compact: bool) -> String {
        let name = self
            .key
            .local
            .file_name()
            .unwrap_or(self.key.local.as_os_str());
        format!(
            "{} {}",
            match (self.key.upload, compact) {
                (true, true) => "↑",
                (false, true) => "↓",
                (true, false) => "↑ Upload",
                (false, false) => "↓ Download",
            },
            visible(&name.to_string_lossy())
        )
    }

    fn detail(&self) -> String {
        let mut msg = match &self.state {
            State::Ready(..) => "Queued".to_owned(),
            State::Running if self.scanning => "Scanning…".to_owned(),
            State::Running => "Transferring".to_owned(),
            State::Blocked(..) => "Conflict · needs a decision".to_owned(),
            State::Cancelling => "Cancelling…".to_owned(),
            State::Finished if self.skipped => "Finished with skips".to_owned(),
            State::Finished => "Finished".to_owned(),
            State::Cancelled => "Cancelled".to_owned(),
            State::Failed(err) => format!("Failed: {err}"),
        };
        if let Some((done, total)) = self.counts {
            msg.push_str(&format!(" · {done}/{total} files"));
        }
        if matches!(self.state, State::Running) {
            if self.path != self.key.local {
                let relative = self
                    .path
                    .strip_prefix(&self.key.local)
                    .unwrap_or(&self.path);
                msg.push_str(&format!(" · {}", visible(&relative.to_string_lossy())));
            }
            if let Some((done, total)) = self.bytes {
                msg.push_str(&format!(" · {} / {}", size(done), size(total)));
            }
        }
        msg
    }

    fn event(&mut self, event: Event, tick: &mut Tick) {
        tick.changed = true;
        match event {
            Event::Scanning => self.scanning = true,
            Event::Progress { done, total, path } => {
                self.scanning = false;
                if self.path != path {
                    self.bytes = None;
                    if let Some(status) = self.children.get_mut(&self.path)
                        && *status == "Working"
                    {
                        *status = "Processed";
                    }
                }
                self.counts = Some((done, total));
                if path != self.key.local {
                    self.children.entry(path.clone()).or_insert("Working");
                }
                self.path = path;
            }
            Event::Bytes { transferred, total } => self.bytes = Some((transferred, total)),
            Event::Checked {
                entry,
                path,
                status,
            } => {
                if path != self.key.local {
                    self.children.insert(
                        path.clone(),
                        match &status {
                            Status::Verified => "Verified",
                            Status::Different => "Different",
                            Status::Missing => "Missing",
                            Status::Unverified => "Unverified",
                        },
                    );
                }
                tick.checked.push((entry, path, status));
            }
        }
    }

    fn finish(&mut self, result: Result<RunResult, tokio::task::JoinError>, tick: &mut Tick) {
        self.state = match result {
            // Once the destination acknowledged the commit, cancellation can't undo it.
            Ok((_, Ok(Outcome::Complete))) => State::Finished,
            Ok((_, Ok(Outcome::Blocked(_)))) if matches!(self.state, State::Cancelling) => {
                State::Cancelled
            }
            Ok((job, Ok(Outcome::Blocked(conflict)))) => State::Blocked(job, conflict),
            Ok((_, Ok(Outcome::Cancelled))) => State::Cancelled,
            Ok((_, Err(e))) => State::Failed(visible(&format!("{e:#}"))),
            Err(e) => State::Failed(visible(&format!("worker stopped: {e}"))),
        };
        if let Some(status) = self.children.get_mut(&self.path)
            && *status == "Working"
        {
            *status = match self.state {
                State::Blocked(..) => "Conflict",
                State::Finished => "Processed",
                State::Failed(_) => "Failed",
                _ => "Interrupted",
            };
        }
        if !self.state.unfinished() {
            tick.finished.push((
                self.id,
                matches!(self.state, State::Finished) && !self.skipped,
            ));
        }
        tick.changed = true;
    }

    fn cancel(&mut self, running: Option<&Running>, tick: &mut Tick) {
        if let Some(r) = running.filter(|r| r.id == self.id) {
            r.cancel.cancel();
            self.state = State::Cancelling;
        } else {
            self.state = State::Cancelled;
            tick.finished.push((self.id, false));
        }
        tick.changed = true;
    }

    fn respond(&mut self, decision: Decision) -> bool {
        let State::Blocked(_, conflict) = &self.state else {
            return false;
        };
        match &decision {
            Decision::Replace if !conflict.can_replace => return false,
            Decision::Rename(name)
                if !conflict.can_rename || transfer::safe_name(name).is_err() =>
            {
                return false;
            }
            Decision::Skip => {
                self.skipped = true;
                if conflict.path != self.key.local {
                    self.children.insert(conflict.path.clone(), "Skipped");
                }
            }
            _ => {
                if conflict.path != self.key.local {
                    self.children.insert(conflict.path.clone(), "Working");
                }
            }
        }
        let State::Blocked(job, _) = mem::replace(&mut self.state, State::Running) else {
            unreachable!()
        };
        self.state = State::Ready(job, Some(decision));
        true
    }
}

/// A returned id always addresses a whole job, including on its expanded child rows.
pub struct Row<'a> {
    pub id: Id,
    pub download_path: Option<&'a std::path::Path>,
    pub text: String,
    pub detail: String,
}

/// Lightweight view: navigation and viewport clipping don't format hidden rows.
pub struct Rows<'a>(&'a [Item]);

impl<'a> Rows<'a> {
    pub fn len(&self) -> usize {
        self.0
            .iter()
            .map(|i| 1 + if i.expanded { 1 + i.children.len() } else { 0 })
            .sum()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn get(&self, index: usize) -> Option<Row<'a>> {
        Rows(self.0).into_iter().nth(index)
    }
}

impl<'a> IntoIterator for Rows<'a> {
    type Item = Row<'a>;
    type IntoIter = Box<dyn Iterator<Item = Self::Item> + 'a>;

    fn into_iter(self) -> Self::IntoIter {
        enum Line<'a> {
            Title,
            Local,
            Child(&'a std::path::Path, &'static str),
        }
        let lines = self.0.iter().flat_map(|i| {
            let children = i.expanded.then(|| i.children.iter()).into_iter().flatten();
            std::iter::once(Line::Title)
                .chain(i.expanded.then_some(Line::Local))
                .chain(children.map(|(p, status)| Line::Child(p, status)))
                .map(move |line| (i, line))
        });
        Box::new(lines.map(|(i, line)| {
            let path = match line {
                Line::Child(path, _) => path,
                _ => i.key.local.as_path(),
            };
            let (text, detail) = match line {
                Line::Title => (
                    format!("{} {}", if i.expanded { "▾" } else { "▸" }, i.title(true)),
                    i.detail(),
                ),
                Line::Local => (
                    format!("    {}", visible(&i.key.local.to_string_lossy())),
                    String::new(),
                ),
                Line::Child(path, status) => {
                    let relative = path.strip_prefix(&i.key.local).unwrap_or(path);
                    (
                        format!("    {}", visible(&relative.to_string_lossy())),
                        status.to_owned(),
                    )
                }
            };
            Row {
                id: i.id,
                download_path: (!i.key.upload).then_some(path),
                text,
                detail,
            }
        }))
    }
}

#[derive(Default)]
pub struct Tick {
    pub changed: bool,
    pub checked: Vec<(Entry, PathBuf, Status)>,
    /// Success is not a local verification: recheck before opening a path.
    pub finished: Vec<(Id, bool)>,
}

type RunResult = (transfer::Job, Result<Outcome>);
struct Running {
    id: Id,
    cancel: CancellationToken,
    task: JoinHandle<RunResult>,
    events: mpsc::UnboundedReceiver<Event>,
}

impl Running {
    fn poll(&mut self, item: &mut Item, tick: &mut Tick) -> bool {
        // Observe completion before draining, so even the last check reaches the UI.
        let finished = self.task.is_finished();
        for _ in 0..256 {
            if let Ok(event) = self.events.try_recv() {
                item.event(event, tick);
                continue;
            }
            if !finished {
                return false;
            }
            // The synchronous input loop doesn't yield a Tokio cooperative budget.
            let Some(result) = tokio::task::unconstrained(&mut self.task).now_or_never() else {
                return false;
            };
            item.finish(result, tick);
            return true;
        }
        false
    }
}

pub struct Queue {
    remote: Remote,
    checks: Checks,
    next: Id,
    items: Vec<Item>,
    running: Option<Running>,
    pending: Tick,
}

fn enqueue(items: &mut Vec<Item>, next: &mut Id, job: Job) -> (Id, bool) {
    if let Some(existing) = items
        .iter()
        .find(|i| i.key == job.key && i.state.unfinished())
    {
        return (existing.id, false);
    }
    let id = *next;
    *next += 1;
    items.push(Item::new(id, job));
    (id, true)
}

fn next_ready(items: &mut [Item]) -> Option<(Id, transfer::Job, Option<Decision>)> {
    let item = items
        .iter_mut()
        .find(|i| matches!(i.state, State::Ready(..)))?;
    let State::Ready(worker, decision) = mem::replace(&mut item.state, State::Running) else {
        unreachable!()
    };
    Some((item.id, worker, decision))
}

impl Queue {
    pub fn new(remote: Remote, checks: Checks) -> Self {
        Self {
            remote,
            checks,
            next: 1,
            items: vec![],
            running: None,
            pending: Tick::default(),
        }
    }

    pub fn enqueue(&mut self, job: Job) -> (Id, bool) {
        let result = enqueue(&mut self.items, &mut self.next, job);
        self.pending.changed |= result.1;
        result
    }

    pub fn tick(&mut self) -> Tick {
        if let Some(running) = &mut self.running {
            let item = self.items.iter_mut().find(|i| i.id == running.id).unwrap();
            if running.poll(item, &mut self.pending) {
                self.running = None;
            }
        }
        if self.running.is_none()
            && let Some((id, mut worker, decision)) = next_ready(&mut self.items)
        {
            let (remote, checks) = (self.remote.clone(), self.checks.clone());
            let (tx, events) = mpsc::unbounded_channel();
            let cancel = CancellationToken::new();
            let token = cancel.clone();
            let task = tokio::spawn(async move {
                // SDK byte callbacks can be much faster than the UI (or a suspended picker).
                // Throttle only intermediate byte counts; never drop file/check events.
                let next_report = Mutex::new(Instant::now());
                let report = move |e| {
                    if let Event::Bytes { transferred, total } = e
                        && transferred < total
                    {
                        let mut deadline = next_report.lock().unwrap();
                        let now = Instant::now();
                        if now < *deadline {
                            return;
                        }
                        *deadline = now + Duration::from_millis(50);
                    }
                    let _ = tx.send(e);
                };
                let outcome = worker.run(&remote, &checks, decision, &token, report).await;
                (worker, outcome)
            });
            self.running = Some(Running {
                id,
                cancel,
                task,
                events,
            });
            self.pending.changed = true;
        }
        mem::take(&mut self.pending)
    }

    fn item(&self, id: Id) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn rows(&self) -> Rows<'_> {
        Rows(&self.items)
    }

    pub fn badge(&self, id: &str) -> Option<&'static str> {
        self.items.iter().rev().find_map(|item| item.badge(id))
    }

    pub fn detail(&self, remote_entry_id: &str) -> Option<String> {
        self.items
            .iter()
            .rev()
            .find(|i| !i.key.upload && i.key.remote == remote_entry_id)
            .map(Item::detail)
    }

    pub fn summary(&self) -> String {
        let active = self.running.as_ref().and_then(|r| self.item(r.id));
        let unfinished = self.items.iter().filter(|i| i.state.unfinished()).count();
        let blocked = self
            .items
            .iter()
            .filter(|i| matches!(i.state, State::Blocked(..)))
            .count();
        let item = active
            .or_else(|| self.items.iter().find(|i| i.state.unfinished()))
            .or_else(|| self.items.last());
        let Some(item) = item else {
            return "Queue empty".into();
        };
        let conflicts = if blocked > 0 {
            format!(" · {blocked} conflicts")
        } else {
            String::new()
        };
        format!(
            "{unfinished} pending{conflicts} · {} · {}",
            item.title(false),
            item.detail()
        )
    }

    pub fn toggle(&mut self, id: Id) -> bool {
        let Some(i) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        i.expanded = !i.expanded;
        self.pending.changed = true;
        true
    }

    pub fn conflict(&self, id: Id) -> Option<&Conflict> {
        match &self.item(id)?.state {
            State::Blocked(_, conflict) => Some(conflict),
            _ => None,
        }
    }

    pub fn is_upload(&self, id: Id) -> bool {
        self.item(id).is_some_and(|i| i.key.upload)
    }

    pub fn respond(&mut self, id: Id, answer: Decision) -> bool {
        let accepted = self
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .is_some_and(|i| i.respond(answer));
        self.pending.changed |= accepted;
        accepted
    }

    pub fn busy(&self) -> bool {
        self.items.iter().any(|i| i.state.unfinished())
    }

    pub fn cancel(&mut self, id: Id) -> bool {
        let Some(index) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        let item = &mut self.items[index];
        if item.state.unfinished() {
            item.cancel(self.running.as_ref(), &mut self.pending);
        } else {
            self.items.remove(index);
            self.pending.changed = true;
        }
        true
    }

    pub async fn shutdown(&mut self) {
        for item in &mut self.items {
            if item.state.unfinished() {
                item.cancel(self.running.as_ref(), &mut self.pending);
            }
        }
        if let Some(mut r) = self.running.take() {
            // The worker owns staging files; don't detach its cleanup on confirmed quit.
            let result = r.task.await;
            let item = self.items.iter_mut().find(|item| item.id == r.id).unwrap();
            while let Ok(event) = r.events.try_recv() {
                item.event(event, &mut self.pending);
            }
            item.finish(result, &mut self.pending);
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        if let Some(r) = &self.running {
            r.cancel.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        Entry {
            id: name.into(),
            name: name.into(),
            is_dir: false,
            size: 0,
            recent_ms: 0,
            favourite: false,
            hash: None,
        }
    }
    fn download(name: &str) -> Job {
        Job::download(entry(name), "/mirror".into()).unwrap()
    }

    #[test]
    fn blocked_job_keeps_its_place_without_holding_the_slot() {
        let (mut items, mut next) = (vec![], 1);
        assert_eq!(enqueue(&mut items, &mut next, download("one")), (1, true));
        enqueue(&mut items, &mut next, download("two"));
        enqueue(&mut items, &mut next, download("three"));
        let (id, worker, _) = next_ready(&mut items).unwrap();
        assert_eq!(id, 1);
        items[0].state = State::Blocked(
            worker,
            Conflict {
                path: "/mirror/one".into(),
                can_replace: true,
                can_rename: false,
            },
        );
        assert_eq!(enqueue(&mut items, &mut next, download("one")), (1, false));
        assert_eq!(next_ready(&mut items).unwrap().0, 2);
        assert!(!items[0].respond(Decision::Rename("elsewhere".into())));
        assert!(items[0].respond(Decision::Replace));
        let (id, _, decision) = next_ready(&mut items).unwrap();
        assert_eq!(id, 1);
        assert!(matches!(decision, Some(Decision::Replace)));
        assert_eq!(next_ready(&mut items).unwrap().0, 3);
        items[0].state = State::Cancelled;
        assert_eq!(enqueue(&mut items, &mut next, download("one")), (4, true));
    }

    #[test]
    fn late_cancel_preserves_a_commit_but_does_not_requeue_a_conflict() {
        let mut tick = Tick::default();
        let mut item = Item::new(1, download("one"));
        item.state = State::Cancelling;
        item.finish(
            Ok((download("one").worker, Ok(Outcome::Complete))),
            &mut tick,
        );
        assert!(matches!(item.state, State::Finished));
        item.state = State::Cancelling;
        let conflict = Conflict {
            path: "/mirror/one".into(),
            can_replace: true,
            can_rename: false,
        };
        item.finish(
            Ok((download("one").worker, Ok(Outcome::Blocked(conflict)))),
            &mut tick,
        );
        assert!(matches!(item.state, State::Cancelled));
        assert_eq!(tick.finished, [(1, true), (1, false)]);
    }

    #[test]
    fn file_badge_only_reflects_unfinished_downloads_of_that_revision() {
        let mut i = Item::new(1, download("one"));
        assert_eq!(i.badge("two"), None);
        assert_eq!(i.badge("one"), Some("Queued"));
        i.key.upload = true;
        assert_eq!(i.badge("one"), None);
        i.key.upload = false;
        i.state = State::Running;
        i.scanning = true;
        assert_eq!(i.badge("one"), Some("Scanning…"));
        i.scanning = false;
        assert_eq!(i.badge("one"), Some("↓ Downloading"));
        i.state = State::Cancelling;
        assert_eq!(i.badge("one"), Some("Cancelling…"));
        i.state = State::Finished;
        assert_eq!(i.badge("one"), None);
    }

    #[test]
    fn expanded_rows_address_their_parent_and_collapse_cleanly() {
        let mut items = [
            Item::new(1, download("folder")),
            Item::new(2, download("other")),
        ];
        items[0]
            .children
            .insert("/mirror/folder/child".into(), "Verified");
        assert_eq!(Rows(&items).len(), 2);
        items[0].expanded = true;
        let rows = Rows(&items);
        assert_eq!(rows.len(), 4);
        let child = rows.get(2).unwrap();
        assert_eq!(child.text, "    child");
        assert_eq!(child.detail, "Verified");
        assert_eq!(
            child.download_path,
            Some(std::path::Path::new("/mirror/folder/child"))
        );
        assert_eq!(rows.get(2).unwrap().id, 1);
        assert_eq!(rows.into_iter().nth(3).unwrap().id, 2);
        items[0].expanded = false;
        assert!(Rows(&items).get(2).is_none());
    }

    #[tokio::test]
    async fn poll_drains_last_checks_before_reporting_cancellation() {
        let mut items = [Item::new(7, download("folder"))];
        let (id, worker, _) = next_ready(&mut items).unwrap();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let (tx, events) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            token.cancelled().await;
            for n in 0..300 {
                tx.send(Event::Bytes {
                    transferred: n,
                    total: 300,
                })
                .unwrap();
            }
            tx.send(Event::Checked {
                entry: entry("done"),
                path: "/mirror/folder/done".into(),
                status: Status::Verified,
            })
            .unwrap();
            (worker, Ok(Outcome::Cancelled))
        });
        let mut running = Running {
            id,
            cancel,
            task,
            events,
        };
        let tick = &mut Tick::default();
        assert!(!running.poll(&mut items[0], tick));
        items[0].cancel(Some(&running), tick);
        assert!(matches!(items[0].state, State::Cancelling));
        while !running.task.is_finished() {
            tokio::task::yield_now().await;
        }
        assert!(!running.poll(&mut items[0], tick), "bounded UI work");
        assert!(tick.finished.is_empty());
        assert!(running.poll(&mut items[0], tick));
        assert_eq!(tick.checked.len(), 1);
        assert_eq!(tick.finished, [(7, false)]);
        assert_eq!(
            items[0].children[&PathBuf::from("/mirror/folder/done")],
            "Verified"
        );
        assert!(matches!(items[0].state, State::Cancelled));
    }
}
