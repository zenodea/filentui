//! Connect the browser's explicit user actions to background verification and transfers.
use crate::{
    App, Message, Tab,
    browser::{size, visible},
    preview::{self, KittyDisplay, PreviewImage, PreviewWorker},
    queue::{Id, Job, Queue},
    remote::{Entry, Remote},
    transfer::{Checks, Decision, Status},
};
use anyhow::Result;
use crossterm::event::KeyCode;
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
};
use tokio::task::JoinHandle;

pub const MATCH: &str = "✓ Matches";
#[derive(Clone, Copy, PartialEq)]
pub enum Intent {
    Open,
    Preview,
}
impl Intent {
    fn label(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Preview => "preview",
        }
    }
}
pub enum FileManager {
    ChooseUploads,
    Reveal(PathBuf),
}
pub enum Dialog {
    Quit,
    Upload(Vec<PathBuf>),
    Download(Intent, Entry, PathBuf),
    Conflict(Id),
    Rename(Id, String),
}
pub struct Work {
    pub home: PathBuf,
    root: PathBuf,
    pub queue: Queue,
    checks: Checks,
    listing_check: Option<JoinHandle<()>>,
    explicit_check: Option<JoinHandle<()>>,
    pub qcursor: usize,
    pub qoffset: usize,
    pub file_manager: Option<FileManager>,
    pub dialog: Option<Dialog>,
    after: HashMap<Id, (Intent, Entry, PathBuf)>,
    preview: PreviewWorker,
    key: Option<(u64, String)>,
    image: Option<PreviewImage>,
    pub preview_note: String,
    pub kitty: bool,
    pub graphics: KittyDisplay,
}
impl Work {
    pub fn new(remote: Remote, home: PathBuf) -> Self {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/state"));
        let checks = Checks::with_state(state.join("filen-tui"));
        Self {
            root: home.join("Filen"),
            home,
            queue: Queue::new(remote, checks.clone()),
            checks,
            listing_check: None,
            explicit_check: None,
            qcursor: 0,
            qoffset: 0,
            file_manager: None,
            dialog: None,
            after: HashMap::new(),
            preview: PreviewWorker::new(),
            key: None,
            image: None,
            preview_note: String::new(),
            kitty: preview::kitty_supported(),
            graphics: KittyDisplay::default(),
        }
    }
    pub fn stop_checks(&mut self) {
        for task in [&mut self.listing_check, &mut self.explicit_check] {
            if let Some(h) = task.take() {
                h.abort()
            }
        }
    }
}
impl App {
    fn local_parent(&self) -> PathBuf {
        self.work.root.join(self.browser.relative())
    }
    pub fn start_checks(&mut self) {
        let parent = self.local_parent();
        let files = self.browser.listing.entries.clone();
        let g = self.browser.generation;
        let (tx, checks) = (self.tx.clone(), self.work.checks.clone());
        self.work.listing_check = Some(tokio::spawn(async move {
            for e in files {
                let result = checks.file(&e, &parent.join(&e.name)).await;
                if tx.send(Message::Checked(g, e.id, result, false)).is_err() {
                    return;
                }
                tokio::task::yield_now().await;
            }
        }));
    }
    pub fn show_check(&mut self, id: String, result: Result<Status>, tree: bool) {
        let label = match result {
            Ok(Status::Verified) => MATCH,
            Ok(Status::Missing) if tree => "Incomplete",
            Ok(Status::Missing) => "Remote only",
            Ok(Status::Different) => "Different",
            Ok(Status::Unverified) => "Unverified",
            Err(e) => {
                self.status = format!("Verification: {}", visible(&e.to_string()));
                "Not verified"
            }
        };
        // A cheap directory existence check must not erase a newer, explicit tree check.
        if tree || label != "Unverified" || self.browser.marks.get(&id) != Some(&MATCH) {
            self.browser.marks.insert(id, label);
        }
    }
    pub fn verify_selected(&mut self) {
        let Some(e) = self.browser.selected().cloned() else {
            return;
        };
        let path = self.local_parent().join(&e.name);
        if let Some(h) = self.work.explicit_check.take() {
            h.abort()
        }
        let (remote, checks, g, tx) = (
            self.remote.clone(),
            self.work.checks.clone(),
            self.browser.generation,
            self.tx.clone(),
        );
        self.status = format!("Checking {}…", visible(&e.name));
        self.work.explicit_check = Some(tokio::spawn(async move {
            let result = checks.tree(&remote, &e, &path).await;
            let _ = tx.send(Message::Inspected(g, e, result));
        }));
    }
    fn enqueue_download(&mut self, e: Entry, parent: PathBuf) -> Option<Id> {
        match Job::download(e, parent) {
            Ok(job) => {
                let (id, added) = self.work.queue.enqueue(job);
                self.status = String::from(if added {
                    "Queued · Tab to view transfers"
                } else {
                    "Already queued"
                });
                Some(id)
            }
            Err(err) => {
                self.status = visible(&err.to_string());
                None
            }
        }
    }
    pub fn queue_selected(&mut self) {
        let parent = self.local_parent();
        let Some(ids) = &self.browser.selection else {
            if let Some(e) = self.browser.selected().cloned() {
                self.enqueue_download(e, parent);
            }
            return;
        };
        if ids.is_empty() {
            self.status = "Nothing marked · v/Space to mark".into();
            return;
        }
        let (mut queued, mut existing) = (0, 0);
        let mut problem = None;
        let mut seen = HashSet::new();
        for e in self.browser.rows() {
            if !ids.contains(&e.id) || !seen.insert(&e.id) {
                continue;
            }
            match Job::download(e.clone(), parent.clone()) {
                Ok(job) => {
                    if self.work.queue.enqueue(job).1 {
                        queued += 1;
                    } else {
                        existing += 1;
                    }
                }
                Err(err) => {
                    problem = Some(format!(
                        "{}: {}",
                        visible(&e.name),
                        visible(&err.to_string())
                    ))
                }
            }
        }
        self.status = format!("Queued {queued} download(s) · {existing} already queued");
        if let Some(problem) = problem {
            self.status.push_str(&format!(" · {problem}"));
        }
    }
    pub fn work_tick(&mut self) -> bool {
        let tick = self.work.queue.tick();
        let current = self.local_parent();
        for (e, path, status) in tick.checked {
            if path.parent() == Some(&current) {
                self.show_check(e.id, Ok(status), e.is_dir);
            }
        }
        let mut relist = false;
        for (id, ok) in tick.finished {
            self.status = if ok {
                "Transfer completed"
            } else {
                "Transfer skipped, failed, or cancelled · Tab for details"
            }
            .into();
            relist |= self.work.queue.is_upload(id); // even a cancelled folder can have completed children
            if let Some((intent, e, path)) = self.work.after.remove(&id) {
                if ok {
                    self.check_use(intent, e, path, false)
                } else {
                    self.status = format!("Did not {}: download was not completed", intent.label());
                }
            }
        }
        if relist {
            self.list();
        }
        tick.changed
    }
    pub fn qstep(&mut self, n: isize) {
        let last = self.work.queue.rows().len().saturating_sub(1);
        self.work.qcursor = self.work.qcursor.saturating_add_signed(n).min(last);
    }
    pub fn queue_key(&mut self, k: KeyCode) {
        let id = self.work.queue.rows().get(self.work.qcursor).map(|r| r.id);
        match k {
            KeyCode::Esc | KeyCode::Left => self.downloads_focus = false,
            KeyCode::Down | KeyCode::Char('j') => self.qstep(1),
            KeyCode::Up | KeyCode::Char('k') => self.qstep(-1),
            KeyCode::PageDown => self.qstep(self.hit.download_rows.height.max(1) as isize),
            KeyCode::PageUp => self.qstep(-(self.hit.download_rows.height.max(1) as isize)),
            KeyCode::Home => self.qstep(isize::MIN),
            KeyCode::End => self.qstep(isize::MAX),
            KeyCode::Char('x') | KeyCode::Delete => {
                if let Some(id) = id {
                    self.work.queue.cancel(id);
                    self.qstep(0)
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(id) = id {
                    if k == KeyCode::Enter && self.work.queue.conflict(id).is_some() {
                        self.work.dialog = Some(Dialog::Conflict(id))
                    } else {
                        self.work.queue.toggle(id);
                    }
                }
            }
            _ => {}
        }
    }
    pub fn ask_quit(&mut self) -> bool {
        if self.tab == Tab::Notes && !self.notes.can_leave() {
            return true;
        }
        if self.work.queue.busy() {
            self.work.dialog = Some(Dialog::Quit);
            true
        } else {
            false
        }
    }
    pub fn reveal_selected(&mut self) {
        let path = match self.tab {
            Tab::Files if self.downloads_focus => {
                match self.work.queue.rows().get(self.work.qcursor) {
                    Some(row) if row.download_path.is_none() => {
                        self.status = "O reveals downloads, not upload sources".into();
                        return;
                    }
                    row => row.and_then(|r| r.download_path).map(Path::to_owned),
                }
            }
            Tab::Files => self
                .browser
                .selected()
                .map(|e| self.local_parent().join(&e.name)),
            Tab::Shares(_) | Tab::Notes => return,
        };
        if let Some(path) = path {
            self.work.file_manager = Some(FileManager::Reveal(path));
        } else {
            self.status = "Select a file or folder to reveal".into();
        }
    }
    pub fn file_manager_done(&mut self, result: io::Result<Option<Vec<PathBuf>>>) {
        if self.tab == Tab::Notes {
            self.notes.status = match result {
                Ok(_) => "Opened local note in file manager".into(),
                Err(e) => format!("File manager: {}", visible(&e.to_string())),
            };
            return;
        }
        match result {
            Ok(Some(v)) if !v.is_empty() => self.work.dialog = Some(Dialog::Upload(v)),
            Ok(Some(_)) => self.status = "Upload cancelled".into(),
            Ok(None) => self.status = "Opened local file manager".into(),
            Err(e) => self.status = format!("File manager: {}", visible(&e.to_string())),
        }
    }
    pub fn dialog_text(&self) -> Option<(&'static str, String)> {
        Some(match self.work.dialog.as_ref()? {
            Dialog::Quit => (" Unfinished transfers ", "Quit and discard unfinished work? Completed files stay.\n\n[Enter/Esc] Keep working    [y] Quit".into()),
            Dialog::Upload(files) => {
                let items = files.iter().take(4).map(|p|visible(&p.to_string_lossy())).collect::<Vec<_>>().join("\n");
                let more = if files.len()>4 {"\n…"} else {""};
                (" Confirm upload ",format!("Upload {} item(s) to {}?\n[y] Upload    [Enter/Esc] Cancel\n\n{items}{more}",files.len(),self.browser.breadcrumb()))
            }
            Dialog::Download(intent,e,_) => (" Local copy required ",format!("Download {} ({}) to ~/Filen/ and {}?\n\n[y] Download    [Enter/Esc] Cancel",visible(&e.name),size(e.size),intent.label())),
            Dialog::Conflict(id) => {
                let c=self.work.queue.conflict(*id)?;
                let keep=if c.can_rename {"[Enter] Skip"} else {"[Enter] Keep local"};
                let replace=if c.can_replace {"    [R] Replace"} else {""};
                let rename=if c.can_rename {"    [n] Another name"} else {""};
                (" Destination conflict ",format!("{keep}{replace}{rename}\n[Esc] Decide later\n\n{}",visible(&c.path.to_string_lossy())))
            }
            Dialog::Rename(_,name) => (" New upload name ",format!("{}▏\n\n[Enter] Use name    [Esc] Cancel",visible(name))),
        })
    }
    pub fn dialog_key(&mut self, k: KeyCode) -> bool {
        let Some(dialog) = self.work.dialog.take() else {
            return true;
        };
        if k == KeyCode::Esc {
            return true;
        }
        match (dialog, k) {
            (Dialog::Quit, KeyCode::Char('y')) => return false,
            (Dialog::Upload(paths), KeyCode::Char('y')) => {
                let parent = self.browser.folder().clone();
                let mut count = 0;
                let mut problem = None;
                for path in paths {
                    match Job::upload(path, parent.clone()) {
                        Ok(job) => count += usize::from(self.work.queue.enqueue(job).1),
                        Err(e) => problem = Some(visible(&e.to_string())),
                    }
                }
                self.status = format!(
                    "Queued {count} upload(s){}",
                    problem.map(|e| format!(" · {e}")).unwrap_or_default()
                );
            }
            (Dialog::Download(intent, e, path), KeyCode::Char('y')) => {
                if let Some(parent) = path.parent()
                    && let Some(id) = self.enqueue_download(e.clone(), parent.to_owned())
                {
                    self.work.after.insert(id, (intent, e, path));
                }
            }
            (Dialog::Conflict(id), KeyCode::Enter | KeyCode::Char('s')) => {
                self.work.queue.respond(id, Decision::Skip);
            }
            (Dialog::Conflict(id), KeyCode::Char('R')) => {
                self.work.queue.respond(id, Decision::Replace);
            }
            (Dialog::Conflict(id), KeyCode::Char('n'))
                if self.work.queue.conflict(id).is_some_and(|c| c.can_rename) =>
            {
                self.work.dialog = Some(Dialog::Rename(id, String::new()))
            }
            (Dialog::Rename(id, name), KeyCode::Enter) => {
                if !self.work.queue.respond(id, Decision::Rename(name.clone())) {
                    self.status = "Invalid upload name".into();
                    self.work.dialog = Some(Dialog::Rename(id, name));
                }
            }
            (Dialog::Rename(id, mut name), KeyCode::Char(c)) => {
                if !c.is_control() && name.len() < 255 {
                    name.push(c)
                }
                self.work.dialog = Some(Dialog::Rename(id, name))
            }
            (Dialog::Rename(id, mut name), KeyCode::Backspace) => {
                name.pop();
                self.work.dialog = Some(Dialog::Rename(id, name))
            }
            (
                Dialog::Quit | Dialog::Download(..) | Dialog::Upload(..),
                KeyCode::Enter | KeyCode::Char('n'),
            ) => {}
            (dialog, _) => self.work.dialog = Some(dialog),
        }
        true
    }
    fn check_use(&mut self, intent: Intent, e: Entry, path: PathBuf, may_download: bool) {
        let (tx, checks) = (self.tx.clone(), self.work.checks.clone());
        tokio::spawn(async move {
            let result = checks.file(&e, &path).await;
            let _ = tx.send(Message::Use(intent, e, path, result, may_download));
        });
    }
    pub fn use_selected(&mut self, intent: Intent) {
        let Some(e) = self.browser.selected().filter(|e| !e.is_dir).cloned() else {
            return;
        };
        let p = self.local_parent().join(&e.name);
        if intent == Intent::Preview {
            self.details = true;
            if !self.work.kitty || !preview::is_previewable(&p) {
                self.status = "No inline preview here · o to open externally".into();
                return;
            }
        }
        self.status = format!("Checking {}…", visible(&e.name));
        self.check_use(intent, e, p, true);
    }
    pub fn use_checked(
        &mut self,
        intent: Intent,
        e: Entry,
        p: PathBuf,
        result: Result<Status>,
        may_download: bool,
    ) {
        if matches!(self.tab, Tab::Shares(_) | Tab::Notes) {
            return;
        }
        let current = self.browser.selected().is_some_and(|x| x.id == e.id)
            && self.tab == Tab::Files
            && !self.downloads_focus;
        if (!current && (may_download || intent == Intent::Preview)) || self.work.dialog.is_some() {
            return;
        }
        match result {
            Ok(Status::Verified) => {
                if current {
                    self.show_check(e.id, Ok(Status::Verified), false);
                }
                self.status = match intent {
                    Intent::Open => match preview::open_external(&p) {
                        Ok(()) => "Opened in external viewer".into(),
                        Err(e) => format!("Open failed: {}", visible(&e.to_string())),
                    },
                    Intent::Preview => {
                        self.details = true;
                        "Viewing verified local copy".into()
                    }
                };
            }
            Ok(_) if may_download => self.work.dialog = Some(Dialog::Download(intent, e, p)),
            Ok(_) => self.status = "Local copy does not match; not opened".into(),
            Err(err) => self.status = visible(&err.to_string()),
        }
    }
    pub fn update_preview(&mut self) -> bool {
        let entry = self.browser.selected().filter(|e| {
            self.details
                && self.filter.is_none()
                && !self.help
                && self.tab == Tab::Files
                && self.work.dialog.is_none()
                && self.work.kitty
                && !e.is_dir
                && self.browser.marks.get(&e.id) == Some(&MATCH)
                && preview::is_previewable(Path::new(&e.name))
        });
        let key = entry.map(|e| (self.browser.generation, e.id.clone()));
        let mut changed = false;
        if key != self.work.key {
            let path = entry.map(|e| self.local_parent().join(&e.name));
            self.work.key = key;
            self.work.preview.request(path);
            self.work.image = None;
            self.work.preview_note = String::new();
            changed = true;
        }
        if let Some(result) = self.work.preview.poll() {
            match result {
                Ok(image) => self.work.image = Some(image),
                Err(e) => self.work.preview_note = visible(&e),
            }
            changed = true;
        }
        changed
    }
    pub fn paint_preview(&mut self) -> io::Result<()> {
        if let Some(image) = &self.work.image
            && self.hit.image.width > 0
            && self.hit.image.height > 0
        {
            self.work
                .graphics
                .draw(&mut io::stdout(), image, self.hit.image)
        } else {
            self.work.graphics.clear(&mut io::stdout())
        }
    }
}
