use super::view::safe_char;
use crossterm::event::{KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers as Mod};
use edtui::{
    EditorEventHandler, EditorMode as Mode, EditorState, EditorTheme, EditorView, Index2, Lines,
    RowIndex,
    actions::{ChangeSelection, DeleteWordForward, SwitchMode},
    clipboard::ClipboardTrait,
    events::{KeyEventRegister, KeyInput},
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    widgets::Clear,
};

use std::{cell::RefCell, rc::Rc};

// edtui uses a leading LF to distinguish a linewise yank. Keep its register note-local.
#[derive(Clone, Default)]
struct Register(Rc<RefCell<String>>);
impl ClipboardTrait for Register {
    fn get_text(&mut self) -> String {
        self.0.borrow().clone()
    }
    fn set_text(&mut self, text: String) {
        *self.0.borrow_mut() = text;
    }
}

/// The editable state, undo history, and Vim register live only for this draft.
pub(super) struct Text {
    state: EditorState,
    events: EditorEventHandler,
    register: Register,
}

impl Text {
    pub fn new(body: &str, insert: bool) -> Self {
        // Lines::from uses str::lines(), which silently strips CR in CRLF notes.
        let lines = Lines::new(
            body.split('\n')
                .map(|row| row.chars().collect())
                .collect::<Vec<_>>(),
        );
        let mut state = EditorState::new(lines);
        let register = Register::default();
        state.set_clipboard(register.clone());
        let mut events = EditorEventHandler::vim_mode();
        events.key_handler.insert(
            KeyEventRegister::n(vec![KeyInput::new('d'), KeyInput::new('w')]),
            DeleteWordForward(1),
        );
        if insert {
            state.execute(SwitchMode(Mode::Insert));
        }
        Self {
            state,
            events,
            register,
        }
    }

    pub fn body(&self) -> String {
        self.state.lines.to_string()
    }

    pub fn matches(&self, body: &str) -> bool {
        let mut rows = body.split('\n');
        self.state.lines.iter_row().all(|line| {
            rows.next()
                .is_some_and(|s| s.chars().eq(line.iter().copied()))
        }) && rows.next().is_none()
    }

    pub fn mode(&self) -> Mode {
        self.state.mode
    }

    pub fn mode_title(&self) -> String {
        if self.mode() == Mode::Search {
            format!(
                "SEARCH /{}",
                super::view::safe(&self.state.search_pattern())
            )
        } else {
            self.mode().name().to_ascii_uppercase()
        }
    }

    pub fn paste(&mut self, text: &str) {
        if text.is_empty() || self.mode() == Mode::Search {
            return;
        }
        // Terminal paste is literal input, not the Vim register's `p` action (which
        // appends *after* the cursor and interprets a leading LF as a linewise yank).
        let replace_selection = self.mode() == Mode::Visual;
        if self.mode() != Mode::Insert {
            self.state.execute(SwitchMode(Mode::Insert));
        }
        if replace_selection {
            self.state.execute(ChangeSelection);
        }
        self.clamp();
        let pos = &mut self.state.cursor;
        let lines = &mut self.state.lines;
        let row = lines.get_mut(RowIndex::new(pos.row)).unwrap();
        let tail = row.split_off(pos.col);
        let normalized = text.replace("\r\n", "\n");
        let mut rows = normalized.split('\n');
        row.extend(rows.next().unwrap().chars());
        pos.col = row.len();
        for s in rows {
            let row: Vec<char> = s.chars().collect();
            pos.row += 1;
            pos.col = row.len();
            lines.insert(RowIndex::new(pos.row), row);
        }
        lines.get_mut(RowIndex::new(pos.row)).unwrap().extend(tail);
    }

    fn clamp(&mut self) {
        // Several native motions keep the old column on shorter rows. Never feed
        // an out-of-range cursor or selection back into a destructive command.
        if self.state.lines.is_empty() {
            self.state.lines.push(Vec::new());
        }
        let lines = &self.state.lines;
        let clamp = |p: &mut Index2, insert: bool| {
            p.row = p.row.min(lines.len() - 1);
            let len = lines.len_col(p.row).unwrap_or_default();
            p.col = p.col.min(if insert { len } else { len.saturating_sub(1) });
        };
        let insert = self.mode() == Mode::Insert;
        clamp(&mut self.state.cursor, insert);
        if let Some(s) = &mut self.state.selection {
            clamp(&mut s.start, false);
            clamp(&mut s.end, false);
        }
    }

    pub fn key(&mut self, mut key: KeyEvent) {
        if key.kind == KeyEventKind::Release
            || key
                .modifiers
                .intersects(Mod::SUPER | Mod::META | Mod::HYPER)
        {
            return;
        }
        // edtui 0.11.2's crossterm conversion panics on unsupported keys (e.g. F1/BackTab).
        match key.code {
            K::Char(c) if !c.is_control() => {
                if self.mode() != Mode::Insert && key.modifiers.intersection(!Mod::SHIFT).is_empty()
                {
                    // Legacy terminals send `G`/`$` without reporting a Shift modifier.
                    key.modifiers.set(
                        Mod::SHIFT,
                        c.is_ascii_uppercase() && self.mode() != Mode::Search,
                    );
                }
            }
            K::Esc
            | K::Enter
            | K::Tab
            | K::Backspace
            | K::Delete
            | K::Left
            | K::Right
            | K::Up
            | K::Down
            | K::Home
            | K::End
            | K::PageUp
            | K::PageDown => (),
            _ => return,
        }
        let rows_before = self.state.lines.len();
        let linewise_at_end = self.mode() == Mode::Normal
            && key.code == K::Char('p')
            && self.state.cursor.row + 1 == rows_before
            && self.register.0.borrow().starts_with('\n');
        self.events.on_key_event(key, &mut self.state);
        if linewise_at_end && self.state.lines.len() > rows_before {
            // edtui 0.11.2 puts linewise text *above* the final row; p means below.
            let old_last = self
                .state
                .lines
                .remove(RowIndex::new(self.state.lines.len() - 1));
            if rows_before != 1 || !old_last.is_empty() {
                self.state
                    .lines
                    .insert(RowIndex::new(rows_before - 1), old_last);
                self.state.cursor.row += 1;
            }
        }
        // A partial multi-key operator (e.g. `vi`) can consume Esc without changing mode.
        if key.code == K::Esc && self.mode() != Mode::Normal {
            self.state.execute(SwitchMode(Mode::Normal));
        }
        self.clamp();
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let area = area.intersection(f.area());
        if area.is_empty() {
            return;
        }
        let (left, top) = self.state.viewport_offset();
        let row = self.state.cursor.row;
        let top = top
            .min(row)
            .max(row.saturating_sub(usize::from(area.height) - 1));
        // Render only visible rows, with a one-scalar-for-one-scalar display projection.
        // Raw controls/CR/bidi never reach the terminal or get replaced in the draft.
        let rows: Vec<_> = self
            .state
            .lines
            .iter_row()
            .skip(top)
            .take(area.height.into())
            .map(|row| {
                row.iter()
                    .map(|&c| if c == '\t' { c } else { safe_char(c) })
                    .collect()
            })
            .collect();
        let mut view = EditorState::new(Lines::new(rows));
        view.mode = self.mode();
        view.cursor = Index2::new(row - top, self.state.cursor.col);
        if let Some(s) = &self.state.selection
            && s.end().row >= top
            && s.start().row < top + usize::from(area.height)
        {
            let mut visible = s.clone();
            visible.start = if s.start().row < top {
                Index2::new(0, 0)
            } else {
                Index2::new(s.start().row - top, s.start().col)
            };
            visible.end = Index2::new(s.end().row - top, s.end().col);
            view.selection = Some(visible);
        }
        view.set_viewport_offset(left, 0);
        let theme = EditorTheme::default()
            .base(Style::default())
            .hide_status_line()
            .hide_cursor()
            .selection_style(Style::default().add_modifier(Modifier::REVERSED));
        f.render_widget(Clear, area);
        f.render_widget(
            EditorView::new(&mut view)
                .wrap(false)
                .tab_width(4)
                .theme(theme),
            area,
        );
        if let Some(pos) = view.cursor_screen_position() {
            f.set_cursor_position((
                pos.x.clamp(area.x, area.right() - 1),
                pos.y.clamp(area.y, area.bottom() - 1),
            ));
        }
        self.state
            .set_viewport_offset(view.viewport_offset().0, top);
        self.state.set_viewport_height(area.height.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn keys(t: &mut Text, seq: &str) {
        for c in seq.chars() {
            t.key(KeyEvent::from(K::Char(c)));
        }
    }

    #[test]
    fn normal_visual_register_undo_and_redo() {
        let mut t = Text::new("界語\nmore", false);
        keys(&mut t, "vly");
        assert_eq!(t.mode(), Mode::Normal);
        keys(&mut t, "$p");
        assert_eq!(t.body(), "界語界語\nmore");
        keys(&mut t, "u");
        assert!(t.matches("界語\nmore"));
        t.key(KeyEvent::new(K::Char('r'), Mod::CONTROL));
        assert!(t.matches("界語界語\nmore"));
        keys(&mut t, "gg0dd");
        assert_eq!(t.body(), "more");
        keys(&mut t, "p");
        assert_eq!(t.body(), "more\n界語界語");
        keys(&mut t, "u");
        keys(&mut t, "iα!");
        t.key(KeyEvent::from(K::Esc));
        assert_eq!(t.body(), "α!more");
    }

    #[test]
    fn vim_modes_use_terminal_default_colors() {
        use ratatui::style::Color;
        let mut t = Text::new("some text", false);
        let mut term = Terminal::new(TestBackend::new(16, 2)).unwrap();
        for keys_to_press in ["", "i", "v", "/"] {
            keys(&mut t, keys_to_press);
            term.draw(|f| t.draw(f, f.area())).unwrap();
            assert!(
                term.backend()
                    .buffer()
                    .content
                    .iter()
                    .all(|cell| cell.bg == Color::Reset && cell.fg == Color::Reset)
            );
            t.key(KeyEvent::from(K::Esc));
        }
    }

    #[test]
    fn raw_mixed_line_endings_safe_render_and_unsupported_keys() {
        let original = "x\r\n\t\x1b[2J\u{85}\u{202e}\u{061c}\u{200f}界e\u{301}\n";
        let mut t = Text::new(original, false);
        for key in [K::F(1), K::Null, K::BackTab, K::Insert] {
            t.key(KeyEvent::from(key));
        }
        keys(&mut t, "jv$");
        let mut term = Terminal::new(TestBackend::new(24, 4)).unwrap();
        term.draw(|f| t.draw(f, f.area())).unwrap();
        let cells = &term.backend().buffer().content;
        assert!(cells.iter().any(|c| c.symbol() == "�"));
        assert!(
            cells
                .iter()
                .any(|c| c.modifier.contains(Modifier::REVERSED))
        );
        assert!(
            cells
                .iter()
                .all(|cell| cell.symbol().chars().all(|c| c == safe_char(c)))
        );
        assert_eq!(t.body(), original);
        t.key(KeyEvent::from(K::Esc));
        keys(&mut t, "Gix");
        t.paste("\r\n🌱\n");
        keys(&mut t, "z");
        assert_eq!(t.body(), format!("{original}x\n🌱\nz"));
    }
}
