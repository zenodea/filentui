mod browser;
#[cfg(test)]
mod browser_tests;
mod filter;
mod notes;
mod preview;
mod queue;
mod shares;
mod terminal;
mod transfer;
mod view;
mod work;

use anyhow::{Context, Result, bail};
use browser::{Browser, prepare, visible};
#[cfg(test)]
use browser_tests::offline as remote;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
#[cfg(not(test))]
use filen_tui::remote;
use ratatui::layout::Rect;
use remote::{
    Entry, Remote,
    shares::{Direction, Row as ShareRow},
};
use std::{io::IsTerminal, time::Duration};
use terminal::Session;
use tokio::{
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    task::JoinHandle,
};

const HELP: &str = "filentui — browse your Filen drive\n\nUsage: filentui\n       filentui --forget-login\n       filentui --help | --version\n\nUse --forget-login to remove the remembered login from your desktop keyring.\nSign in interactively. No password or token is accepted on the command line.\nDownloads go to ~/Filen/ and preserve the remote folder structure.";

enum StorageState {
    Loading,
    Unavailable,
    Ready(remote::Storage),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Files,
    Notes,
    Shares(Direction),
}

enum Message {
    Storage(Result<remote::Storage>),
    Listing(u64, Result<browser::Listing>),
    Favourite(u64, String, Entry, Result<bool>),
    Shares(Direction, u64, Result<Vec<ShareRow>>),
    Notes(u64, Result<notes::Reply>),
    NoteCheck(u64, String, &'static str),
    Checked(u64, String, Result<transfer::Status>, bool),
    Inspected(u64, Entry, Result<transfer::Status>),
    Use(
        work::Intent,
        Entry,
        std::path::PathBuf,
        Result<transfer::Status>,
        bool,
    ),
}
struct App {
    remote: Remote,
    tab: Tab,
    downloads_focus: bool,
    shares: shares::Views,
    filter: Option<filter::Filter>,
    notes: notes::Notes,
    browser: Browser,
    tx: UnboundedSender<Message>,
    rx: UnboundedReceiver<Message>,
    listing: Option<JoinHandle<()>>,
    storage: StorageState,
    favourite: Option<JoinHandle<()>>,
    details: bool,
    help: bool,
    status: String,
    hit: view::Hit,
    work: work::Work,
}
impl App {
    fn new(remote: Remote, home: std::path::PathBuf) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            work: work::Work::new(remote.clone(), home),
            tab: Tab::Files,
            downloads_focus: false,
            shares: Default::default(),
            filter: None,
            notes: Default::default(),
            browser: Browser::new(remote.root()),
            remote,
            tx,
            rx,
            listing: None,
            storage: StorageState::Unavailable,
            favourite: None,
            details: false,
            help: false,
            status: String::new(),
            hit: Default::default(),
        }
    }
    // Storage is account-wide: only startup and an explicit refresh request it.
    fn refresh(&mut self) {
        self.list();
        if !matches!(self.storage, StorageState::Loading) {
            self.storage = StorageState::Loading;
            let (remote, tx) = (self.remote.clone(), self.tx.clone());
            tokio::spawn(async move {
                let _ = tx.send(Message::Storage(remote.storage().await));
            });
        }
    }
    fn list(&mut self) {
        if let Some(old) = self.listing.take() {
            old.abort();
        }
        self.work.stop_checks();
        let generation = self.browser.refresh();
        let (remote, folder, tx) = (
            self.remote.clone(),
            self.browser.folder().clone(),
            self.tx.clone(),
        );
        self.listing = Some(tokio::spawn(async move {
            let result = remote.list(&folder).await.and_then(prepare);
            let _ = tx.send(Message::Listing(generation, result));
        }));
    }
    fn toggle_favourite(&mut self) {
        if self.favourite.is_some() || self.browser.loading {
            return;
        }
        let Some(entry) = self.browser.selected().cloned() else {
            self.status = "Select a file or folder to change its favourite".into();
            return;
        };
        let parent = self.browser.folder().id.clone();
        let g = self.browser.generation;
        let (remote, tx) = (self.remote.clone(), self.tx.clone());
        self.favourite = Some(tokio::spawn(async move {
            let result = remote
                .set_favourite(&entry, &parent, !entry.favourite)
                .await;
            let _ = tx.send(Message::Favourite(g, parent, entry, result));
        }));
    }
    fn messages(&mut self) -> bool {
        let mut dirty = false;
        for _ in 0..256 {
            let Ok(msg) = self.rx.try_recv() else {
                break;
            };
            match msg {
                Message::Storage(result) => {
                    self.storage = match result {
                        Ok(storage) => StorageState::Ready(storage),
                        Err(_) => StorageState::Unavailable,
                    };
                }
                Message::Notes(g, reply) => self.note_reply(g, reply),
                Message::NoteCheck(g, id, label) => self.notes.checked(g, id, label),
                Message::Shares(direction, generation, result) => {
                    self.update_filter_source(Tab::Shares(direction), |app| {
                        app.shares.get(direction).install(generation, result)
                    });
                }
                Message::Listing(g, result) if g == self.browser.generation => {
                    self.browser.loading = false;
                    match result {
                        Ok(files) => {
                            self.update_filter_source(Tab::Files, |app| app.browser.install(files));
                            if self.status.starts_with("List failed:") {
                                self.status.clear();
                            }
                            self.start_checks();
                        }
                        Err(e) => {
                            self.status =
                                format!("List failed: {} · r to retry", visible(&e.to_string()))
                        }
                    }
                }
                Message::Favourite(g, parent, entry, result) => {
                    self.favourite = None;
                    if parent == self.browser.folder().id {
                        if g != self.browser.generation {
                            // A refresh or round trip may have read this folder before the write.
                            self.list();
                        } else {
                            self.status = match result {
                                Ok(value) => {
                                    self.update_filter_source(Tab::Files, |app| {
                                        app.browser.set_favourite(&entry.id, value)
                                    });
                                    format!(
                                        "{} · Filen favourite: {}",
                                        visible(&entry.name),
                                        if value { "on" } else { "off" }
                                    )
                                }
                                Err(e) => format!(
                                    "Favourite update failed: {} · r to refresh",
                                    visible(&e.to_string())
                                ),
                            };
                        }
                    }
                }
                Message::Checked(g, id, result, tree) if g == self.browser.generation => {
                    self.show_check(id, result, tree)
                }
                Message::Inspected(g, entry, result) if g == self.browser.generation => {
                    let ok = result.is_ok();
                    self.show_check(entry.id.clone(), result, entry.is_dir);
                    if ok {
                        self.status = format!(
                            "{}: {}",
                            visible(&entry.name),
                            self.browser.marks[&entry.id]
                        );
                    }
                }
                Message::Use(intent, entry, path, result, may_download) => {
                    self.use_checked(intent, entry, path, result, may_download)
                }
                _ => continue,
            }
            dirty = true;
        }
        dirty | self.work_tick()
    }
    fn key(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return true;
        }
        if self.filter.is_some() && !self.help && self.work.dialog.is_none() && self.filter_key(key)
        {
            return true;
        }
        if self.tab == Tab::Notes && self.notes.typing() && !self.help && self.work.dialog.is_none()
        {
            self.note_key(key);
            return true;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && let KeyCode::Char(c @ ('u' | 'd' | 'U' | 'D')) = key.code
        {
            // Consume the chord before plain u/d can open Yazi, enqueue, or edit a dialog.
            if self.help {
                self.help = false;
            } else if self.work.dialog.is_none() {
                let viewport = if self.downloads_focus {
                    self.hit.download_rows
                } else {
                    self.hit.rows
                };
                let half = (viewport.height / 2).max(1) as isize;
                let delta = if c.eq_ignore_ascii_case(&'u') {
                    -half
                } else {
                    half
                };
                match self.tab {
                    Tab::Files if self.downloads_focus => self.qstep(delta),
                    Tab::Files => self.browser.step(delta),
                    Tab::Shares(d) => self.shares.get(d).step(delta),
                    Tab::Notes => self.notes.step(delta),
                }
            }
            return true;
        }
        if self.work.dialog.is_some() {
            return self.dialog_key(key.code);
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.ask_quit();
        }
        if self.help {
            self.help = false;
            return true;
        }
        match key.code {
            KeyCode::Char('q') => return self.ask_quit(),
            KeyCode::Tab | KeyCode::BackTab if self.tab == Tab::Files => {
                self.downloads_focus = !self.downloads_focus;
            }
            KeyCode::Tab | KeyCode::BackTab => self.switch_tab(Tab::Files),
            KeyCode::Char('1') => self.switch_tab(Tab::Files),
            KeyCode::Char('2') => self.switch_tab(Tab::Notes),
            KeyCode::Char('3') => self.switch_tab(Tab::Shares(Direction::Incoming)),
            KeyCode::Char('4') => self.switch_tab(Tab::Shares(Direction::Outgoing)),
            KeyCode::Char('h' | '?') => self.help = true,
            _ if self.tab == Tab::Notes => self.note_key(key),
            KeyCode::Char('/')
                if !self.downloads_focus
                    && key.modifiers.difference(KeyModifiers::SHIFT).is_empty()
                    && match self.tab {
                        Tab::Files => true,
                        Tab::Shares(d) => !self.shares.get(d).details,
                        Tab::Notes => false,
                    } =>
            {
                self.start_filter()
            }
            KeyCode::Char('O') => self.reveal_selected(),
            code if self.downloads_focus => self.queue_key(code),
            code if let Tab::Shares(direction) = self.tab => self.share_key(direction, code),
            KeyCode::Char('u') => self.work.file_manager = Some(work::FileManager::ChooseUploads),
            KeyCode::Char('d') => self.queue_selected(),
            KeyCode::Char('v') => self.browser.toggle_mark(),
            KeyCode::Char(' ') if self.browser.selection.is_some() => self.browser.toggle_mark(),
            KeyCode::Char('V') => self.verify_selected(),
            KeyCode::Char('o') => self.use_selected(work::Intent::Open),
            KeyCode::Char('p') => self.use_selected(work::Intent::Preview),
            KeyCode::Char('i') => self.details = !self.details,
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Char('s') => self.browser.toggle_sort(),
            KeyCode::Char('f') => self.toggle_favourite(),
            KeyCode::Char('F') => self.browser.toggle_filter(),
            KeyCode::Up | KeyCode::Char('k') => self.browser.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.browser.step(1),
            KeyCode::PageDown => self.browser.step(self.hit.rows.height.max(1) as isize),
            KeyCode::PageUp => self.browser.step(-(self.hit.rows.height.max(1) as isize)),
            KeyCode::Home | KeyCode::Char('g') => self.browser.step(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.browser.step(isize::MAX),
            KeyCode::Esc if self.browser.selection.is_some() => self.browser.selection = None,
            KeyCode::Esc if self.details => self.details = false,
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left => {
                if self.browser.back() {
                    self.details = false;
                    self.list();
                }
            }
            KeyCode::Enter | KeyCode::Right => {
                if self.browser.enter() {
                    self.details = false;
                    self.list();
                } else {
                    self.details = true;
                }
            }
            _ => {}
        }
        true
    }
    fn files_mouse(&mut self, m: MouseEvent) {
        let inside = |r| contains(r, m.column, m.row);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) if inside(self.hit.downloads) => {
                self.downloads_focus = true;
                if inside(self.hit.download_rows) {
                    let i = self.work.qoffset + usize::from(m.row - self.hit.download_rows.y);
                    if i < self.work.queue.rows().len() {
                        self.work.qcursor = i;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) if inside(self.hit.files) => {
                self.downloads_focus = false;
                if inside(self.hit.rows) {
                    let i = self.browser.table.offset() + usize::from(m.row - self.hit.rows.y);
                    if i < self.browser.rows().len() {
                        self.browser.table.select(Some(i));
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) if inside(self.hit.details) => {
                if self.downloads_focus {
                    self.downloads_focus = false;
                } else {
                    self.details = !self.details;
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let n = if m.kind == MouseEventKind::ScrollUp {
                    -3
                } else {
                    3
                };
                if inside(self.hit.downloads) {
                    self.downloads_focus = true;
                    self.qstep(n);
                } else if inside(self.hit.files) {
                    self.downloads_focus = false;
                    self.browser.step(n);
                }
            }
            _ => {}
        }
    }
    fn run(&mut self) -> Result<()> {
        let mut session = Session::enter()?;
        self.refresh();
        let mut dirty = true;
        loop {
            if let Some(action) = self.work.file_manager.take() {
                self.work.graphics.clear(&mut std::io::stdout())?;
                drop(session);
                // Yazi owns the terminal, not the transfer scheduler. Keep servicing completions.
                let (tx, rx) = std::sync::mpsc::channel();
                let start = self.work.home.clone();
                std::thread::spawn(move || {
                    let result = match action {
                        work::FileManager::ChooseUploads => preview::pick_yazi(&start).map(Some),
                        work::FileManager::Reveal(path) => {
                            preview::reveal_local(&path).map(|()| None)
                        }
                    };
                    let _ = tx.send(result);
                });
                let result = loop {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(result) => break result,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            self.work_tick();
                        }
                        Err(_) => break Err(std::io::Error::other("file manager stopped")),
                    }
                };
                session = Session::enter()?;
                self.file_manager_done(result);
                dirty = true;
            }
            dirty |= self.messages();
            dirty |= self.update_preview();
            if dirty {
                session.screen.draw(|f| view::draw(f, self))?;
                self.paint_preview()?;
                dirty = false;
            }
            // poll wakes immediately for input; the timeout bounds background result latency only.
            if !event::poll(Duration::from_millis(33))? {
                continue;
            }
            for index in 0..64 {
                if self.work.file_manager.is_some() || (index > 0 && !event::poll(Duration::ZERO)?)
                {
                    break;
                }
                match event::read()? {
                    Event::Key(key) => {
                        if !self.key(key) {
                            self.work.graphics.clear(&mut std::io::stdout())?;
                            return Ok(());
                        }
                        dirty = true;
                    }
                    Event::Resize(_, _) => dirty = true,
                    Event::Paste(s)
                        if self.filter.is_some() && !self.help && self.work.dialog.is_none() =>
                    {
                        self.filter_paste(&s);
                        dirty = true;
                    }
                    Event::Paste(s)
                        if self.tab == Tab::Notes && !self.help && self.work.dialog.is_none() =>
                    {
                        self.notes.paste(&s);
                        dirty = true;
                    }
                    Event::Mouse(m) if !self.help && self.work.dialog.is_none() => {
                        match m.kind {
                            MouseEventKind::Down(MouseButton::Left)
                                if let Some(tab) = self.hit.tab_at(m.column, m.row) =>
                            {
                                self.switch_tab(tab)
                            }
                            _ if self.filter.is_some() => self.filter_mouse(m),
                            kind if self.tab == Tab::Notes => match kind {
                                MouseEventKind::ScrollUp => self.notes.step(-3),
                                MouseEventKind::ScrollDown => self.notes.step(3),
                                MouseEventKind::Down(MouseButton::Left)
                                    if contains(self.hit.rows, m.column, m.row) =>
                                {
                                    self.notes.click((m.row - self.hit.rows.y) as usize)
                                }
                                _ => {}
                            },
                            kind if let Tab::Shares(d) = self.tab => {
                                self.share_mouse(d, kind, m.column, m.row)
                            }
                            _ => self.files_mouse(m),
                        }
                        dirty = true;
                    }
                    _ => {}
                }
            }
        }
    }
}
fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.is_empty() {
        if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
            println!("{HELP}");
            return Ok(());
        }
        if args.len() == 1 && (args[0] == "--version" || args[0] == "-V") {
            println!("filentui {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        if args.len() == 1 && args[0] == "--forget-login" {
            filen_tui::remote::forget_login()?;
            println!("No remembered filentui login remains in this desktop keyring.");
            return Ok(());
        }
        bail!("unknown argument; use --help");
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("filentui needs an interactive terminal");
    }
    let home = std::env::home_dir().context("no home directory for downloads")?;
    let remote = remote::login().await.context("Filen sign-in failed")?;
    let mut app = App::new(remote, home);
    let result = app.run();
    app.work.queue.shutdown().await;
    if let Some(write) = app.favourite {
        write.await?;
    }
    app.remote.shutdown().await;
    result
}
