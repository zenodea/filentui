mod browser;
mod terminal;
mod view;

use anyhow::{Context, Result, bail};
use browser::{Browser, prepare, visible};
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use filen_tui::remote::{self, Entry, Remote};
use ratatui::layout::Rect;
use std::{io::IsTerminal, time::Duration};
use terminal::Session;
use tokio::{
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    task::JoinHandle,
};

const HELP: &str = "filen-tui — browse your Filen drive\n\nUsage: filen-tui\n       filen-tui --help | --version\n\nSign in interactively. No password or token is accepted on the command line.\nDownloads go to ~/Filen/ and preserve the remote folder structure.";

enum Message {
    Listing(u64, Result<Vec<Entry>>),
}
struct App {
    remote: Remote,
    browser: Browser,
    tx: UnboundedSender<Message>,
    rx: UnboundedReceiver<Message>,
    listing: Option<JoinHandle<()>>,
    details: bool,
    help: bool,
    status: String,
    hit: view::Hit,
}
impl App {
    fn new(remote: Remote) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            browser: Browser::new(remote.root()),
            remote,
            tx,
            rx,
            listing: None,
            details: false,
            help: false,
            status: String::new(),
            hit: Default::default(),
        }
    }
    fn list(&mut self) {
        if let Some(old) = self.listing.take() {
            old.abort();
        }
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
    fn messages(&mut self) -> bool {
        let mut dirty = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Message::Listing(g, result) if g == self.browser.generation => {
                    self.browser.loading = false;
                    match result {
                        Ok(files) => {
                            self.browser.install(files);
                            self.status = String::new();
                        }
                        Err(e) => {
                            self.status =
                                format!("List failed: {} · r to retry", visible(&e.to_string()))
                        }
                    }
                    dirty = true;
                }
                _ => {}
            }
        }
        dirty
    }
    fn key(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return true;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        if self.help {
            self.help = false;
            return true;
        }
        match key.code {
            KeyCode::Char('q') => return false,
            KeyCode::Char('?') | KeyCode::Char('h') => self.help = true,
            KeyCode::Char('i') => self.details = !self.details,
            KeyCode::Char('r') => self.list(),
            KeyCode::Up | KeyCode::Char('k') => self.browser.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.browser.step(1),
            KeyCode::PageDown => self.browser.step(self.hit.rows.height.max(1) as isize),
            KeyCode::PageUp => self.browser.step(-(self.hit.rows.height.max(1) as isize)),
            KeyCode::Home | KeyCode::Char('g') => self.browser.step(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.browser.step(isize::MAX),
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
    fn run(&mut self) -> Result<()> {
        let mut session = Session::enter()?;
        self.list();
        let mut dirty = true;
        loop {
            dirty |= self.messages();
            if dirty {
                session.screen.draw(|f| view::draw(f, self))?;
                dirty = false;
            }
            // poll wakes immediately for input; the timeout bounds background result latency only.
            if !event::poll(Duration::from_millis(33))? {
                continue;
            }
            for _ in 0..64 {
                match event::read()? {
                    Event::Key(key) => {
                        if !self.key(key) {
                            return Ok(());
                        }
                        dirty = true;
                    }
                    Event::Resize(_, _) => dirty = true,
                    Event::Mouse(m) if !self.help => {
                        match m.kind {
                            MouseEventKind::ScrollUp => self.browser.step(-3),
                            MouseEventKind::ScrollDown => self.browser.step(3),
                            MouseEventKind::Down(MouseButton::Left)
                                if contains(self.hit.details, m.column, m.row) =>
                            {
                                self.details = !self.details
                            }
                            MouseEventKind::Down(MouseButton::Left)
                                if contains(self.hit.rows, m.column, m.row) =>
                            {
                                let i = self.browser.table.offset()
                                    + (m.row - self.hit.rows.y) as usize;
                                if i < self.browser.files.len() {
                                    self.browser.table.select(Some(i));
                                }
                            }
                            _ => continue,
                        }
                        dirty = true;
                    }
                    _ => {}
                }
                if !event::poll(Duration::ZERO)? {
                    break;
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
            println!("filen-tui {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        bail!("unknown argument; use --help");
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("filen-tui needs an interactive terminal");
    }
    let remote = remote::login().await.context("Filen sign-in failed")?;
    App::new(remote).run()
}
