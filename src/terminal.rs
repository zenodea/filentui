use crossterm::{
    cursor::Show,
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io::{self, Stdout};

pub type Screen = Terminal<CrosstermBackend<Stdout>>;

pub struct Session {
    pub screen: Screen,
}
impl Session {
    pub fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let build = || -> io::Result<Self> {
            let mut out = io::stdout();
            execute!(out, EnterAlternateScreen, EnableMouseCapture)?;
            let mut screen = Terminal::new(CrosstermBackend::new(out))?;
            screen.clear()?;
            Ok(Self { screen })
        };
        build().inspect_err(|_| restore())
    }
}
fn restore() {
    let _ = execute!(
        io::stdout(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
    let _ = disable_raw_mode();
}
impl Drop for Session {
    fn drop(&mut self) {
        restore();
    }
}
