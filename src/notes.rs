//! Filen Notes use their own IDs, permissions and encryption, not drive paths.
mod clipboard;
mod local;
#[cfg(test)]
mod tests;
mod text;
mod view;
pub(crate) use view::{HELP, draw};

use crate::{App, Message, browser::visible, remote::notes::Note, work::FileManager};
use anyhow::Result;
use crossterm::event::{KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers as Mod};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};
use tokio::{sync::mpsc::UnboundedSender, task::JoinHandle};

#[derive(Default)]
enum Page {
    #[default]
    List,
    Title(String),
    Read {
        note: Note,
        body: String,
        top: usize,
        wrapped: view::Wrapped,
    },
    Edit {
        note: Note,
        original: String,
        text: Box<text::Text>,
        discard: bool,
    },
}
#[derive(Clone, Copy, PartialEq)]
enum Request {
    List,
    Open,
    Action,
}
pub(crate) enum Reply {
    Listed(Vec<Note>),
    Open(Note, String, bool, &'static str),
    Created(Note),
    Saved(Note, String, &'static str),
    Duplicate(Note),
    Local(String, &'static str, PathBuf),
    Copied,
}
#[derive(Default)]
pub(crate) struct Notes {
    rows: Vec<Note>,
    cursor: usize,
    offset: usize,
    page: Page,
    reader_max: usize,
    pub(crate) status: String,
    generation: u64,
    request: Option<(Request, JoinHandle<()>)>,
    marks: HashMap<String, &'static str>,
    scan: Option<JoinHandle<()>>,
    scan_generation: u64,
}
impl Notes {
    pub(crate) fn typing(&self) -> bool {
        matches!(self.page, Page::Edit { .. } | Page::Title(_))
    }
    fn busy(&self) -> bool {
        matches!(self.request, Some((Request::Action, _)))
    }
    pub(crate) fn can_leave(&mut self) -> bool {
        if self.busy() {
            self.status = "Please wait for the note operation to finish".into();
            false
        } else if self.typing() {
            self.status = "Finish editing or press Esc before leaving Notes".into();
            false
        } else {
            true
        }
    }
    fn cancel_read(&mut self) {
        if let Some((_, task)) = self.request.take() {
            task.abort();
        }
        self.generation += 1;
    }
    pub(crate) fn leave(&mut self) {
        debug_assert!(!self.busy());
        self.cancel_read();
        self.stop_scan();
        self.page = Page::List;
    }
    fn stop_scan(&mut self) {
        if let Some(t) = self.scan.take() {
            t.abort();
        }
        self.scan_generation += 1;
    }
    fn start(
        &mut self,
        tx: &UnboundedSender<Message>,
        kind: Request,
        status: &str,
        f: impl Future<Output = Result<Reply>> + Send + 'static,
    ) {
        debug_assert!(!self.busy());
        self.cancel_read();
        let g = self.generation;
        let tx = tx.clone();
        self.status = status.into();
        self.request = Some((
            kind,
            tokio::spawn(async move {
                let _ = tx.send(Message::Notes(g, f.await));
            }),
        ));
    }
    fn selected(&self) -> Option<&Note> {
        match &self.page {
            Page::Read { note, .. } | Page::Edit { note, .. } => Some(note),
            Page::List => self.rows.get(self.cursor),
            _ => None,
        }
    }
    fn put_first(&mut self, n: &Note) {
        self.rows.retain(|r| r.id != n.id);
        self.rows.insert(0, n.clone());
        self.cursor = 0;
        self.offset = 0;
    }
    fn edit(&mut self, note: Note, body: String, insert: bool) {
        // A late reader refresh must never replace a draft after the user starts typing.
        self.cancel_read();
        self.page = Page::Edit {
            note,
            text: Box::new(text::Text::new(&body, insert)),
            original: body,
            discard: false,
        };
    }
    fn back_to_read(&mut self) {
        if let Page::Edit { note, original, .. } = std::mem::take(&mut self.page) {
            self.page = Page::Read {
                note,
                body: original,
                top: 0,
                wrapped: Default::default(),
            };
        }
    }
    pub(crate) fn step(&mut self, delta: isize) {
        match &mut self.page {
            Page::List => {
                let next = self
                    .cursor
                    .saturating_add_signed(delta)
                    .min(self.rows.len().saturating_sub(1));
                if next != self.cursor {
                    self.cursor = next;
                    if matches!(self.request, Some((Request::Open, _))) {
                        self.cancel_read();
                        self.status.clear();
                    }
                }
            }
            Page::Read { top, .. } => *top = top.saturating_add_signed(delta).min(self.reader_max),
            _ => {}
        }
    }
    pub(crate) fn click(&mut self, row: usize) {
        if matches!(self.page, Page::List) {
            let index = self.offset + row;
            if index < self.rows.len() {
                self.step(index as isize - self.cursor as isize);
            }
        }
    }
    pub(crate) fn paste(&mut self, s: &str) {
        if self.busy() {
            return;
        }
        match &mut self.page {
            Page::Edit {
                text,
                discard: false,
                ..
            } => text.paste(s),
            Page::Title(title) => title.extend(
                s.chars()
                    .take_while(|c| !matches!(c, '\r' | '\n'))
                    .filter(|c| !c.is_control())
                    .take(256usize.saturating_sub(title.chars().count())),
            ),
            _ => {}
        }
    }
    pub(crate) fn checked(&mut self, g: u64, id: String, label: &'static str) {
        if self.scan_generation == g {
            self.marks.entry(id).or_insert(label);
        }
    }
}
const LOCAL_DIFFERS: &str = "Local differs";

fn label(m: local::Mark) -> &'static str {
    match m {
        local::Mark::Matches => crate::work::MATCH,
        local::Mark::Different => LOCAL_DIFFERS,
        local::Mark::Missing => "Remote only",
    }
}
// A failed disk comparison must not turn a successful cloud save into a reported failure.
async fn checked_body(home: PathBuf, id: String, body: String) -> Result<(String, &'static str)> {
    Ok(tokio::task::spawn_blocking(move || {
        let mark = local::compare(&home, &id, &body)
            .map(label)
            .unwrap_or("Not verified");
        (body, mark)
    })
    .await?)
}
async fn copy_to_clipboard(body: String) -> Result<Reply> {
    tokio::task::spawn_blocking(move || clipboard::copy(&body)).await??;
    Ok(Reply::Copied)
}
impl App {
    pub(crate) fn list_notes(&mut self) {
        let r = self.remote.clone();
        self.notes
            .start(&self.tx, Request::List, "Loading notes…", async move {
                Ok(Reply::Listed(r.list_notes().await?))
            });
    }
    fn check_local_notes(&mut self) {
        self.notes.stop_scan();
        self.notes.marks.clear();
        let g = self.notes.scan_generation;
        let ids: Vec<_> = self.notes.rows.iter().map(|r| r.id.clone()).collect();
        let (remote, home, tx) = (self.remote.clone(), self.work.home.clone(), self.tx.clone());
        self.notes.scan = Some(tokio::spawn(async move {
            let h = home.clone();
            let report = tx.clone();
            let Ok(wanted) = tokio::task::spawn_blocking(move || {
                let mut wanted = HashSet::new();
                for id in ids {
                    match local::present(&h, &id) {
                        Ok(true) => {
                            wanted.insert(id);
                        }
                        Ok(false) => {}
                        Err(_) => {
                            let _ = report.send(Message::NoteCheck(g, id, "Not verified"));
                        }
                    }
                }
                wanted
            })
            .await
            else {
                return;
            };
            if wanted.is_empty() {
                return;
            }
            let mut unseen = wanted.clone();
            let _ = remote
                .read_note_bodies(&wanted, async |id, body| {
                    unseen.remove(&id);
                    let mark = match body {
                        Ok(body) => checked_body(home.clone(), id.clone(), body)
                            .await
                            .map(|(_, mark)| mark)
                            .unwrap_or("Not verified"),
                        Err(_) => "Not verified",
                    };
                    let _ = tx.send(Message::NoteCheck(g, id, mark));
                })
                .await;
            // Listing failed, or a locally saved note disappeared between listing and verification.
            for id in unseen {
                let _ = tx.send(Message::NoteCheck(g, id, "Not verified"));
            }
        }));
    }
    pub(crate) fn note_reply(&mut self, g: u64, result: Result<Reply>) {
        if g != self.notes.generation {
            return;
        }
        self.notes.request = None;
        self.notes.status.clear();
        let reply = match result {
            Ok(r) => r,
            Err(e) => {
                self.notes.status = visible(&e.to_string());
                return;
            }
        };
        let s = &mut self.notes;
        match reply {
            Reply::Listed(rows) => {
                let id = s.rows.get(s.cursor).map(|n| &n.id);
                s.cursor = rows.iter().position(|n| Some(&n.id) == id).unwrap_or(0);
                s.rows = rows;
                self.check_local_notes();
            }
            Reply::Open(n, body, edit, mark) => {
                s.marks.insert(n.id.clone(), mark);
                if edit {
                    s.edit(n, body, false);
                } else {
                    s.page = Page::Read {
                        note: n,
                        body,
                        top: 0,
                        wrapped: Default::default(),
                    };
                }
            }
            Reply::Created(n) => {
                s.put_first(&n);
                s.edit(n, String::new(), true);
                s.status = "Created on Filen · Ctrl+S saves the body".into();
            }
            Reply::Saved(n, body, mark) => {
                s.marks.insert(n.id.clone(), mark);
                s.put_first(&n);
                s.page = Page::Read {
                    note: n,
                    body,
                    top: 0,
                    wrapped: Default::default(),
                };
                s.status = match mark {
                    LOCAL_DIFFERS => "Saved to Filen · local copy differs and was kept",
                    "Not verified" => "Saved to Filen · local copy could not be checked",
                    _ => "Saved to Filen",
                }
                .into();
            }
            Reply::Duplicate(n) => {
                s.put_first(&n);
                s.page = Page::List;
                s.status = "Duplicated on Filen · new copy selected".into();
            }
            Reply::Copied => s.status = "Copied note text to the system clipboard".into(),
            Reply::Local(id, mark, path) => {
                s.marks.insert(id, mark);
                s.status = if mark == LOCAL_DIFFERS {
                    "Local copy differs · move it aside, then press d for a fresh copy".into()
                } else {
                    format!("{mark} · {}", visible(&path.to_string_lossy()))
                };
            }
        }
    }
    fn copy_body(&mut self, body: String) {
        self.notes.start(
            &self.tx,
            Request::Action,
            "Copying to clipboard…",
            copy_to_clipboard(body),
        );
    }
    pub(crate) fn note_key(&mut self, key: KeyEvent) {
        if self.notes.busy() {
            return;
        }
        let ctrl = key.modifiers.contains(Mod::CONTROL);
        let remote = self.remote.clone();
        let home = self.work.home.clone();
        match &mut self.notes.page {
            Page::Title(title) => {
                match key.code {
                    K::Esc => {
                        self.notes.page = Page::List;
                        self.notes.status.clear();
                    }
                    K::Enter if !title.trim().is_empty() => {
                        let title = title.trim().to_owned();
                        self.notes
                            .start(&self.tx, Request::Action, "Creating note…", async move {
                                Ok(Reply::Created(remote.create_note(&title).await?))
                            });
                    }
                    K::Backspace => {
                        title.pop();
                    }
                    K::Char(c)
                        if !ctrl
                            && !key.modifiers.contains(Mod::ALT)
                            && !c.is_control()
                            && title.chars().count() < 256 =>
                    {
                        title.push(c)
                    }
                    _ => {}
                }
                return;
            }
            Page::Edit {
                note,
                original,
                text,
                discard,
            } => {
                if *discard {
                    match key.code {
                        K::Char('y') => {
                            self.notes.back_to_read();
                            self.notes.status = "Discarded unsaved changes".into();
                        }
                        K::Esc | K::Char('n') => *discard = false,
                        _ => {}
                    }
                    return;
                }
                match key.code {
                    K::Esc if text.mode() != edtui::EditorMode::Normal => text.key(key),
                    K::Esc if text.matches(original) => {
                        self.notes.back_to_read();
                        self.notes.status.clear();
                    }
                    K::Esc => *discard = true,
                    K::Char('s' | 'S') if key.modifiers - Mod::SHIFT == Mod::CONTROL => {
                        let (n, expected, body) = (note.clone(), original.clone(), text.body());
                        self.notes.marks.insert(n.id.clone(), "Not verified");
                        self.notes.start(
                            &self.tx,
                            Request::Action,
                            "Saving to Filen…",
                            async move {
                                remote.save_note(&n.id, &expected, &body).await?;
                                let (body, mark) = checked_body(home, n.id.clone(), body).await?;
                                Ok(Reply::Saved(n, body, mark))
                            },
                        );
                    }
                    K::Char('y' | 'Y') if key.modifiers - Mod::SHIFT == Mod::CONTROL => {
                        let body = text.body();
                        self.copy_body(body);
                    }
                    _ => text.key(key),
                }
                return;
            }
            _ => {}
        }
        let page = self.hit.rows.height.max(1) as isize;
        match key.code {
            K::Up | K::Char('k') => self.notes.step(-1),
            K::Down | K::Char('j') => self.notes.step(1),
            K::PageUp => self.notes.step(-page),
            K::PageDown => self.notes.step(page),
            K::Home | K::Char('g') => self.notes.step(isize::MIN),
            K::End | K::Char('G') => self.notes.step(isize::MAX),
            K::Esc | K::Left | K::Backspace => {
                self.notes.cancel_read();
                self.notes.page = Page::List;
                self.notes.status.clear();
            }
            K::Char('n') => {
                self.notes.cancel_read();
                self.notes.page = Page::Title(String::new());
                self.notes.status = "Enter creates an empty note on Filen · Esc cancels".into();
            }
            K::Char('r') if matches!(self.notes.page, Page::List) => self.list_notes(),
            K::Char('c' | 'y') if let Page::Read { body, .. } = &self.notes.page => {
                self.copy_body(body.clone())
            }
            _ => {
                let Some(n) = self.notes.selected().cloned() else {
                    return;
                };
                match key.code {
                    K::Char('c' | 'y') => self.notes.start(
                        &self.tx,
                        Request::Action,
                        "Copying to clipboard…",
                        async move { copy_to_clipboard(remote.read_note(&n.id).await?).await },
                    ),
                    K::Char('e') if !n.editable => {
                        self.notes.status = "Read-only note · Enter to read".into()
                    }
                    K::Char('e') if let Page::Read { body, .. } = &self.notes.page => {
                        self.notes.edit(n, body.clone(), false)
                    }
                    K::Enter | K::Right | K::Char('e' | 'r') => {
                        let edit = key.code == K::Char('e');
                        self.notes
                            .start(&self.tx, Request::Open, "Reading note…", async move {
                                let body = remote.read_note(&n.id).await?;
                                let (body, mark) = checked_body(home, n.id.clone(), body).await?;
                                Ok(Reply::Open(n, body, edit, mark))
                            });
                    }
                    K::Char('D') if key.kind == KeyEventKind::Press => self.notes.start(
                        &self.tx,
                        Request::Action,
                        "Duplicating note…",
                        async move { Ok(Reply::Duplicate(remote.duplicate_note(&n.id).await?)) },
                    ),
                    K::Char('d') => {
                        self.notes.marks.insert(n.id.clone(), "Not verified");
                        let shown = if let Page::Read { body, .. } = &self.notes.page {
                            Some(body.clone())
                        } else {
                            None
                        };
                        self.notes.start(
                            &self.tx,
                            Request::Action,
                            "Adding local copy…",
                            async move {
                                let body = remote.read_note(&n.id).await?;
                                anyhow::ensure!(
                                    shown.as_ref().is_none_or(|s| s == &body),
                                    "Note changed on Filen · r to reload before saving locally"
                                );
                                tokio::task::spawn_blocking(move || {
                                    let mark = local::add(&home, &n.id, &body)?;
                                    let path = local::path(&home, &n.id)?;
                                    Ok(Reply::Local(n.id, label(mark), path))
                                })
                                .await?
                            },
                        )
                    }
                    K::Char('O') => match local::path(&home, &n.id) {
                        Ok(p) => self.work.file_manager = Some(FileManager::Reveal(p)),
                        Err(_) => self.notes.status = "Invalid local note path".into(),
                    },
                    _ => {}
                }
            }
        }
    }
}
