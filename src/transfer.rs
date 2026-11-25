//! One resumable transfer, not a scheduler. A blocked job owns **no** I/O task:
//! park it, run other jobs, and call `run` again with an explicit decision.
use crate::remote::{Collision, Entry, Progress, Remote};
use anyhow::{Context, Result, ensure};
use filen_tui::remote::name_key;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

mod checks;
mod evidence;
mod io;
mod local;
#[cfg(test)]
mod tests;
pub use checks::{Checks, Status};
use local::{Kind, Place, Stamp};

pub fn safe_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.contains(['/', '\\', '\0'])
            && !name.chars().any(char::is_control),
        "unsafe filename in transfer"
    );
    Ok(())
}

#[derive(Debug, Clone)]
pub enum Event {
    Scanning,
    Progress {
        done: usize,
        total: usize,
        path: PathBuf,
    },
    Bytes {
        transferred: u64,
        total: u64,
    },
    Checked {
        entry: Entry,
        path: PathBuf,
        status: Status,
    },
}
#[derive(Debug, Clone)]
pub struct Conflict {
    pub path: PathBuf,
    pub can_replace: bool,
    pub can_rename: bool,
}
#[derive(Debug, Clone)]
pub enum Decision {
    Skip,
    Replace,
    Rename(String),
}
#[derive(Debug)]
pub enum Outcome {
    Complete,
    Cancelled,
    Blocked(Conflict),
}

type Events = Arc<dyn Fn(Event) + Send + Sync>;

// A narrow port lets tests exercise the real job, including failed streams,
// without SDK credentials, a live service, or a second worker implementation.
trait Storage {
    async fn list(&self, dir: &Entry) -> Result<Vec<Entry>>;
    async fn mkdir(&self, dir: &Entry, name: &str, cancel: &CancellationToken) -> Result<Entry>;
    async fn download(
        &self,
        file: &Entry,
        path: &Path,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<()>;
    async fn upload(
        &self,
        parent: &Entry,
        name: &str,
        path: &Path,
        collision: Collision,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<Entry>;
}
impl Storage for Remote {
    async fn list(&self, dir: &Entry) -> Result<Vec<Entry>> {
        Remote::list(self, dir).await
    }
    async fn mkdir(&self, dir: &Entry, name: &str, cancel: &CancellationToken) -> Result<Entry> {
        Remote::mkdir(self, dir, name, cancel).await
    }
    async fn download(
        &self,
        file: &Entry,
        path: &Path,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<()> {
        Remote::download(self, file, path, progress, cancel).await
    }
    async fn upload(
        &self,
        parent: &Entry,
        name: &str,
        path: &Path,
        collision: Collision,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<Entry> {
        Remote::upload(self, parent, name, path, collision, progress, cancel).await
    }
}

async fn listing(r: &impl Storage, dir: &Entry) -> Result<Vec<Entry>> {
    let mut entries = r.list(dir).await?;
    let mut names = HashSet::new();
    for e in &entries {
        safe_name(&e.name)?;
        ensure!(names.insert(name_key(&e.name)), "ambiguous Filen filenames");
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

enum Direction {
    Down(Entry),
    Up(Entry),
}
#[derive(Clone)]
struct Item {
    path: PathBuf,
    remote: Option<Entry>,
    dir: bool,
}
#[derive(Clone, PartialEq)]
enum Observed {
    Local(Stamp),
    Remote(String),
}
struct Waiting {
    observed: Observed,
    conflict: Conflict,
    target_name: Option<String>,
}

pub struct Job {
    direction: Direction,
    path: PathBuf,
    work: VecDeque<Item>,
    scanned: bool,
    dirs: HashMap<PathBuf, Entry>,
    waiting: Option<Waiting>,
    total: usize,
    done: usize,
}
impl Job {
    pub fn download(entry: Entry, local_parent: PathBuf) -> Result<Self> {
        local::validate(&local_parent)?;
        safe_name(&entry.name)?;
        let path = local_parent.join(&entry.name);
        Ok(Self::new(Direction::Down(entry), path))
    }
    pub fn upload(path: PathBuf, parent: Entry) -> Result<Self> {
        local::validate(&path)?;
        safe_name(name(&path)?)?;
        ensure!(parent.is_dir, "not a destination folder");
        Ok(Self::new(Direction::Up(parent), path))
    }
    fn new(direction: Direction, path: PathBuf) -> Self {
        Self {
            direction,
            path,
            work: VecDeque::new(),
            scanned: false,
            dirs: HashMap::new(),
            waiting: None,
            total: 0,
            done: 0,
        }
    }

    pub async fn run(
        &mut self,
        remote: &Remote,
        checks: &Checks,
        decision: Option<Decision>,
        cancel: &CancellationToken,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Outcome> {
        self.drive(remote, checks, decision, cancel, Arc::new(events))
            .await
    }
    async fn drive(
        &mut self,
        r: &impl Storage,
        checks: &Checks,
        decision: Option<Decision>,
        cancel: &CancellationToken,
        events: Events,
    ) -> Result<Outcome> {
        // Do not drop an upload/done request in flight: the SDK waits for
        // acknowledgement once remote finalization has started.
        let result = self.process(r, checks, decision, cancel, &events).await;
        match result {
            Ok(Outcome::Complete) => Ok(Outcome::Complete),
            _ if cancel.is_cancelled() => Ok(Outcome::Cancelled),
            other => other,
        }
    }
    async fn scan(&mut self, r: &impl Storage, cancel: &CancellationToken) -> Result<()> {
        // Scan into a temporary plan: a bad/cyclic tree makes no destination changes.
        let (root, dir) = match &self.direction {
            Direction::Down(e) => (Some(e.clone()), e.is_dir),
            Direction::Up(parent) => {
                let s = Place::resolve(&self.path, false)?
                    .stamp()?
                    .context("upload source disappeared")?;
                ensure!(
                    s.kind != Kind::Other,
                    "refusing symlink or special upload source"
                );
                self.dirs
                    .insert(self.path.parent().unwrap().to_owned(), parent.clone());
                (None, s.kind == Kind::Dir)
            }
        };
        let mut pending = VecDeque::from([Item {
            path: self.path.clone(),
            remote: root,
            dir,
        }]);
        let mut planned = VecDeque::new();
        let mut seen = HashSet::new();
        let mut seen_local = HashSet::new();
        let mut files = 0;
        while let Some(item) = pending.pop_front() {
            tokio::task::yield_now().await;
            if item.dir {
                if let Some(dir) = &item.remote {
                    ensure!(
                        seen.insert(dir.id.clone()),
                        "cycle or repeated Filen directory"
                    );
                    for e in listing(r, dir).await? {
                        pending.push_back(Item {
                            path: item.path.join(&e.name),
                            dir: e.is_dir,
                            remote: Some(e),
                        });
                    }
                } else {
                    let path = item.path.clone();
                    let stop = cancel.clone();
                    let children = tokio::task::spawn_blocking(move || {
                        Place::resolve(&path, false)?.children(&stop)
                    })
                    .await??;
                    ensure!(
                        seen_local.insert(children.dir_id),
                        "cycle or repeated local directory"
                    );
                    let mut names = HashSet::new();
                    for (n, dir) in children.entries {
                        safe_name(&n)?;
                        ensure!(
                            names.insert(name_key(&n)),
                            "ambiguous local filenames for Filen"
                        );
                        pending.push_back(Item {
                            path: item.path.join(n),
                            dir,
                            remote: None,
                        });
                    }
                }
            } else {
                files += 1;
            }
            planned.push_back(item);
        }
        self.total = files;
        self.work = planned;
        self.scanned = true;
        Ok(())
    }
    async fn process(
        &mut self,
        r: &impl Storage,
        checks: &Checks,
        mut decision: Option<Decision>,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<Outcome> {
        if !self.scanned {
            events(Event::Scanning);
            interrupt(cancel, self.scan(r, cancel)).await?;
        }
        while let Some(item) = self.work.front().cloned() {
            tokio::task::yield_now().await;
            ensure!(!cancel.is_cancelled(), "transfer cancelled");
            events(Event::Progress {
                done: self.done,
                total: self.total,
                path: item.path.clone(),
            });
            let waiting = self.waiting.take();
            let answer = decision.take();
            if let Some(w) = &waiting {
                match &answer {
                    None => {
                        let c = w.conflict.clone();
                        self.waiting = waiting;
                        return Ok(Outcome::Blocked(c));
                    }
                    Some(Decision::Skip) => {
                        // Keeping a conflicting directory skips its entire subtree.
                        self.work.retain(|i| {
                            if i.path.starts_with(&item.path) {
                                self.done += usize::from(!i.dir);
                                false
                            } else {
                                true
                            }
                        });
                        continue;
                    }
                    Some(Decision::Replace) => ensure!(
                        w.conflict.can_replace,
                        "cannot replace this type of destination"
                    ),
                    Some(Decision::Rename(n)) => {
                        ensure!(w.conflict.can_rename, "cannot rename a download");
                        safe_name(n)?;
                    }
                }
            } else {
                ensure!(answer.is_none(), "no pending conflict");
            }
            let approved = waiting
                .as_ref()
                .filter(|_| matches!(answer, Some(Decision::Replace)))
                .map(|w| &w.observed);
            let target_name = match &answer {
                Some(Decision::Rename(n)) => Some(n.clone()),
                _ => waiting.as_ref().and_then(|w| w.target_name.clone()),
            };
            let step = if let Some(remote) = &item.remote {
                io::download(r, checks, remote, &item.path, approved, cancel, events).await?
            } else {
                let parent = self
                    .dirs
                    .get(item.path.parent().unwrap())
                    .context("missing remote upload parent")?;
                let name = target_name.as_deref().unwrap_or(name(&item.path)?);
                io::upload(r, checks, &item, (parent, name), approved, cancel, events).await?
            };
            match step {
                Step::Blocked(observed, can_replace) => {
                    let path = target_name
                        .as_ref()
                        .map_or_else(|| item.path.clone(), |n| item.path.with_file_name(n));
                    let conflict = Conflict {
                        path,
                        can_replace,
                        can_rename: item.remote.is_none(),
                    };
                    self.waiting = Some(Waiting {
                        observed,
                        conflict: conflict.clone(),
                        target_name,
                    });
                    return Ok(Outcome::Blocked(conflict));
                }
                Step::Dir(dir) => {
                    self.dirs.insert(item.path.clone(), dir);
                }
                Step::Done => {}
            }
            self.work.pop_front();
            self.done += usize::from(!item.dir);
            if cancel.is_cancelled() && !self.work.is_empty() {
                events(Event::Progress {
                    done: self.done,
                    total: self.total,
                    path: item.path,
                });
                return Ok(Outcome::Cancelled);
            }
        }
        if let Direction::Down(e) = &self.direction
            && e.is_dir
        {
            let status = interrupt(cancel, checks.verify_tree(r, e, &self.path)).await?;
            events(Event::Checked {
                entry: e.clone(),
                path: self.path.clone(),
                status,
            });
        }
        events(Event::Progress {
            done: self.done,
            total: self.total,
            path: self.path.clone(),
        });
        Ok(Outcome::Complete)
    }
}
async fn interrupt<T>(
    cancel: &CancellationToken,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {biased; _=cancel.cancelled()=>anyhow::bail!("transfer cancelled"), r=work=>r}
}
enum Step {
    Done,
    Dir(Entry),
    Blocked(Observed, bool),
}
fn name(p: &Path) -> Result<&str> {
    p.file_name()
        .and_then(|s| s.to_str())
        .context("expected a UTF-8 filename")
}
fn progress(events: &Events, total: u64) -> Progress {
    let events = events.clone();
    Arc::new(move |transferred| events(Event::Bytes { transferred, total }))
}
