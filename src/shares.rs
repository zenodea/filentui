//! Read-only share browser. Its rows and folder handles are never personal-drive entries.
use crate::{
    App, Message, Tab,
    browser::visible,
    remote::{
        Remote,
        shares::{Direction, Item, Row},
    },
};
use anyhow::Result;
use crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use tokio::{sync::mpsc::UnboundedSender, task::JoinHandle};

mod view;
pub use view::{HELP, draw};
#[cfg(test)]
mod tests;

#[derive(Default)]
struct Place {
    folder: Option<Row>,
    // A single outgoing UUID may appear once per recipient. Names are never identity.
    selection: Option<(u64, String)>,
    offset: usize,
}

#[derive(Default)]
pub struct Browser {
    parents: Vec<Place>,
    place: Place,
    rows: Vec<Row>,
    pub(super) cursor: usize,
    offset: usize,
    pub(super) details: bool,
    generation: u64,
    request: Option<JoinHandle<()>>,
    error: Option<String>,
}

#[derive(Default)]
pub struct Views {
    incoming: Browser,
    outgoing: Browser,
}
impl Views {
    pub(super) fn rows(&self, direction: Direction) -> &[Row] {
        match direction {
            Direction::Incoming => &self.incoming.rows,
            Direction::Outgoing => &self.outgoing.rows,
        }
    }
    pub fn get(&mut self, direction: Direction) -> &mut Browser {
        match direction {
            Direction::Incoming => &mut self.incoming,
            Direction::Outgoing => &mut self.outgoing,
        }
    }
}

impl Browser {
    fn remember(&mut self) {
        if let Some(row) = self.rows.get(self.cursor) {
            self.place.selection = Some((row.peer_id, row.id.clone()));
            self.place.offset = self.offset;
        }
    }
    fn clear_rows(&mut self) {
        self.rows.clear();
        self.cursor = 0;
        self.offset = 0;
    }
    fn stop(&mut self) {
        if let Some(task) = self.request.take() {
            task.abort();
        }
        self.generation += 1;
        self.details = false;
    }
    fn list(&mut self, remote: &Remote, direction: Direction, tx: &UnboundedSender<Message>) {
        self.stop();
        self.remember();
        self.error = None;
        let parent = self.place.folder.as_ref().map(|row| match &row.item {
            Item::Folder(h) => h.clone(),
            Item::File(_) => unreachable!("only folders can be entered"),
        });
        let (remote, tx, generation) = (remote.clone(), tx.clone(), self.generation);
        self.request = Some(tokio::spawn(async move {
            let result = remote
                .list_shares(direction, parent.as_ref())
                .await
                .map(|mut rows| {
                    rows.sort_by_cached_key(|row| {
                        (
                            matches!(row.item, Item::File(_)),
                            row.name.to_lowercase(),
                            row.email.to_lowercase(),
                            row.peer_id,
                            row.id.clone(),
                        )
                    });
                    rows
                });
            let _ = tx.send(Message::Shares(direction, generation, result));
        }));
    }
    pub fn install(&mut self, generation: u64, result: Result<Vec<Row>>) {
        if generation != self.generation {
            return;
        }
        self.request = None;
        self.remember();
        match result {
            Ok(rows) => {
                self.rows = rows;
                self.cursor = self
                    .place
                    .selection
                    .as_ref()
                    .and_then(|(peer, id)| {
                        self.rows
                            .iter()
                            .position(|r| r.peer_id == *peer && &r.id == id)
                    })
                    .unwrap_or(0);
                self.offset = self.place.offset.min(self.cursor);
                self.error = None;
            }
            Err(e) => {
                self.clear_rows();
                self.error = Some(format!(
                    "Could not list shares: {} · r to retry",
                    visible(&e.to_string())
                ));
            }
        }
    }
    pub(super) fn step(&mut self, n: isize) {
        if self.details {
            return;
        }
        self.cursor = self
            .cursor
            .saturating_add_signed(n)
            .min(self.rows.len().saturating_sub(1));
    }
    /// True if the folder changed or a refresh was requested.
    fn key(&mut self, code: KeyCode, page: isize) -> bool {
        if self.details {
            self.details = false;
            return false;
        }
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::PageDown => self.step(page),
            KeyCode::PageUp => self.step(-page),
            KeyCode::Home | KeyCode::Char('g') => self.step(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.step(isize::MAX),
            KeyCode::Char('i') => self.details = !self.rows.is_empty(),
            KeyCode::Char('r') => return true,
            KeyCode::Enter | KeyCode::Right => {
                let Some(row) = self.rows.get(self.cursor) else {
                    return false;
                };
                if matches!(row.item, Item::File(_)) {
                    self.details = true;
                    return false;
                }
                let place = Place {
                    folder: Some(row.clone()),
                    ..Place::default()
                };
                self.remember();
                self.parents.push(std::mem::replace(&mut self.place, place));
                self.clear_rows();
                return true;
            }
            KeyCode::Backspace | KeyCode::Esc | KeyCode::Left => {
                if let Some(parent) = self.parents.pop() {
                    self.place = parent;
                    self.clear_rows();
                    return true;
                }
            }
            _ => {}
        }
        false
    }
}

impl App {
    pub fn switch_tab(&mut self, tab: Tab) {
        // Selecting the Files tab always returns keyboard focus to its file list.
        self.downloads_focus = false;
        self.filter = None;
        if tab == self.tab {
            return;
        }
        if self.tab == Tab::Notes {
            if !self.notes.can_leave() {
                return;
            }
            self.notes.leave();
        }
        if let Tab::Shares(d) = self.tab {
            self.shares.get(d).stop();
        }
        self.browser.selection = None;
        self.tab = tab;
        self.hit = Default::default();
        if tab == Tab::Notes {
            self.list_notes();
        }
        if let Tab::Shares(d) = tab {
            self.shares.get(d).list(&self.remote, d, &self.tx);
        }
    }
    pub fn share_mouse(&mut self, direction: Direction, kind: MouseEventKind, x: u16, y: u16) {
        let browser = self.shares.get(direction);
        if browser.details {
            return;
        }
        match kind {
            MouseEventKind::ScrollUp => browser.step(-3),
            MouseEventKind::ScrollDown => browser.step(3),
            MouseEventKind::Down(MouseButton::Left) if crate::contains(self.hit.rows, x, y) => {
                let index = browser.offset + usize::from(y - self.hit.rows.y);
                if index < browser.rows.len() {
                    browser.cursor = index;
                }
            }
            _ => {}
        }
    }
    pub fn share_key(&mut self, direction: Direction, code: KeyCode) {
        let page = self.hit.rows.height.max(1) as isize;
        let browser = self.shares.get(direction);
        if browser.key(code, page) {
            browser.list(&self.remote, direction, &self.tx);
        }
    }
}
