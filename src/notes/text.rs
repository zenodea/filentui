use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{Frame, layout::Rect, style::Style, text::Span, widgets::Clear};
use std::{cell::Cell, ops::Range};

pub(super) struct Text {
    value: String,
    cursor: usize, // UTF-8 byte offset, independent of terminal cell width.
    preferred_column: Option<usize>,
    viewport: Cell<(usize, usize)>, // first row, first display column
}

impl Text {
    pub fn new(text: String) -> Self {
        Self {
            value: text,
            cursor: 0,
            preferred_column: None,
            viewport: Cell::new((0, 0)),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }

    pub fn paste(&mut self, text: &str) {
        if text.contains("\r\n") {
            self.insert(&text.replace("\r\n", "\n"));
        } else {
            self.insert(text);
        }
    }

    fn insert(&mut self, text: &str) {
        self.value.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.finish_edit();
    }

    fn line(&self, at: usize) -> Range<usize> {
        let start = self.value[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = self.value[at..]
            .find('\n')
            .map_or(self.value.len(), |i| at + i);
        start..end
    }

    fn finish_edit(&mut self) {
        self.preferred_column = None;
        let line = self.line(self.cursor);
        if self.cursor == line.start || self.cursor == line.end {
            return;
        }
        // Joining lines or inserting before a combining mark can form a new grapheme.
        let offset = self.cursor - line.start;
        cells(&self.value[line.clone()], |bytes, _, _| {
            if bytes.start < offset && offset < bytes.end {
                self.cursor = line.start + bytes.end;
            }
        });
    }

    fn neighbour(&self, right: bool) -> usize {
        let line = self.line(self.cursor);
        let mut next = if right {
            (line.end + 1).min(self.value.len())
        } else {
            line.start.saturating_sub(1)
        };
        cells(&self.value[line.clone()], |bytes, _, _| {
            if right && self.cursor < line.start + bytes.end {
                next = next.min(line.start + bytes.end);
            } else if !right && line.start + bytes.start < self.cursor {
                next = line.start + bytes.start;
            }
        });
        next
    }

    fn vertical(&mut self, down: bool) {
        let from = self.line(self.cursor);
        let target = if down && from.end < self.value.len() {
            self.line(from.end + 1)
        } else if !down && from.start > 0 {
            self.line(from.start - 1)
        } else {
            return;
        };
        let wanted = *self
            .preferred_column
            .get_or_insert_with(|| columns(&self.value[from.start..self.cursor]));
        let mut at = target.start;
        cells(&self.value[target.clone()], |bytes, cols, _| {
            if cols.end <= wanted {
                at = target.start + bytes.end;
            }
        });
        self.cursor = at;
    }

    pub fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release
            || key.modifiers.intersects(
                KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::SUPER
                    | KeyModifiers::META
                    | KeyModifiers::HYPER,
            )
        {
            return;
        }
        match key.code {
            KeyCode::Up => self.vertical(false),
            KeyCode::Down => self.vertical(true),
            KeyCode::Char(c) if !c.is_control() => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Enter => self.insert("\n"),
            KeyCode::Tab => self.insert("\t"),
            KeyCode::Backspace | KeyCode::Delete => {
                let other = self.neighbour(key.code == KeyCode::Delete);
                let start = self.cursor.min(other);
                self.value.replace_range(start..self.cursor.max(other), "");
                self.cursor = start;
                self.finish_edit();
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End => {
                self.cursor = match key.code {
                    KeyCode::Home => self.line(self.cursor).start,
                    KeyCode::End => self.line(self.cursor).end,
                    _ => self.neighbour(key.code == KeyCode::Right),
                };
                self.preferred_column = None;
            }
            _ => {}
        }
    }

    pub fn draw(&self, f: &mut Frame, area: Rect) {
        let area = area.intersection(f.area());
        if area.is_empty() {
            return;
        }
        let line = self.line(self.cursor);
        let row = self.value[..line.start]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        let col = columns(&self.value[line.start..self.cursor]);
        let (top, left) = self.viewport.get();
        let top = follow(top, row, area.height);
        let left = follow(left, col, area.width);
        self.viewport.set((top, left));
        f.render_widget(Clear, area);
        for (y, line) in self
            .value
            .split('\n')
            .skip(top)
            .take(area.height.into())
            .enumerate()
        {
            cells(line, |_, cols, symbol| {
                // Omit a partially clipped grapheme rather than painting into a neighbouring pane.
                if cols.start >= left && cols.end - left <= usize::from(area.width) {
                    f.buffer_mut().set_string(
                        area.x + (cols.start - left) as u16,
                        area.y + y as u16,
                        symbol,
                        Style::default(),
                    );
                }
            });
        }
        f.set_cursor_position((area.x + (col - left) as u16, area.y + (row - top) as u16));
    }
}

fn follow(origin: usize, cursor: usize, extent: u16) -> usize {
    origin
        .min(cursor)
        .max(cursor.saturating_sub(usize::from(extent) - 1))
}

fn columns(line: &str) -> usize {
    cells(line, |_, _, _| {})
}

// The same layout drives navigation, clipping, and rendering. Never put untrusted controls in a cell.
fn cells(line: &str, mut visit: impl FnMut(Range<usize>, Range<usize>, &str)) -> usize {
    let special = |c: char| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
    };
    let (mut byte, mut col) = (0, 0);
    for (end, control) in line
        .match_indices(special)
        .chain(std::iter::once((line.len(), "")))
    {
        let span = Span::raw(&line[byte..end]);
        for g in span.styled_graphemes(Style::default()) {
            let width = Span::raw(g.symbol).width();
            let next = byte + g.symbol.len();
            let right = col + width.max(1);
            visit(
                byte..next,
                col..right,
                if width == 0 { "�" } else { g.symbol },
            );
            (byte, col) = (next, right);
        }
        if !control.is_empty() {
            let next = end + control.len();
            let (right, symbol) = if control == "\t" {
                (col + 4 - col % 4, " ")
            } else {
                (col + 1, "�")
            };
            visit(end..next, col..right, symbol);
            (byte, col) = (next, right);
        }
    }
    col
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn keys(text: &mut Text, keys: &[KeyCode]) {
        for &code in keys {
            text.key(KeyEvent::from(code));
        }
    }

    #[test]
    fn edits_graphemes_and_crosses_line_boundaries() {
        use KeyCode::*;
        let mut t = Text::new(String::new());
        keys(
            &mut t,
            &[
                Char('界'),
                Char('e'),
                Char('\u{301}'),
                Char('!'),
                Enter,
                Tab,
                Char('ß'),
            ],
        );
        assert_eq!(t.as_str(), "界e\u{301}!\n\tß");
        keys(
            &mut t,
            &[Home, Left, Backspace, Left, Delete, Right, Backspace],
        );
        assert_eq!(t.as_str(), "界\tß");
        t.key(KeyEvent::new(Char('s'), KeyModifiers::CONTROL));
        t.key(KeyEvent::new(Char('x'), KeyModifiers::ALT));
        t.key(KeyEvent::new_with_kind(
            Char('y'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        keys(&mut t, &[Esc, End, Delete]);
        assert_eq!(t.as_str(), "界\tß");
    }

    #[test]
    fn vertical_movement_remembers_a_visual_column_across_short_lines() {
        use KeyCode::*;
        let mut t = Text::new("a界bc\nx\n1234567".into());
        keys(&mut t, &[End, Down, Down, Char('!')]);
        assert_eq!(t.as_str(), "a界bc\nx\n12345!67");
        keys(&mut t, &[Up, Home, Up, Char('>')]);
        assert!(t.as_str().starts_with(">a界"));
    }

    #[test]
    fn scrolled_view_clips_clusters_and_keeps_cursor_in_its_own_pane() {
        let mut t = Text::new("zero\none\n界e\u{301}\t!".into());
        keys(&mut t, &[KeyCode::Down, KeyCode::Down, KeyCode::End]);
        let mut term = Terminal::new(TestBackend::new(7, 4)).unwrap();
        let area = Rect::new(1, 1, 4, 2);
        term.draw(|f| t.draw(f, area)).unwrap();
        let buf = term.backend().buffer();
        assert_eq!(buf[(1, 2)].symbol(), "e\u{301}");
        assert_eq!(buf[(3, 2)].symbol(), "!");
        assert_eq!(buf[(5, 2)].symbol(), " ");
        assert_eq!(term.backend().cursor_position(), (4, 2).into());
        keys(&mut t, &[KeyCode::Home, KeyCode::Up, KeyCode::Up]);
        term.draw(|f| t.draw(f, area)).unwrap();
        assert_eq!(term.backend().cursor_position(), (1, 1).into());
        assert_eq!(term.backend().buffer()[(1, 1)].symbol(), "z");
    }

    #[test]
    fn paste_normalizes_crlf_but_controls_and_bidi_never_reach_the_terminal() {
        let mut t = Text::new(String::new());
        t.paste("α\r\n\t\x1b[2J\u{85}\u{202e}\u{061c}\u{200f}!\n");
        assert_eq!(t.as_str(), "α\n\t\x1b[2J\u{85}\u{202e}\u{061c}\u{200f}!\n");
        let mut term = Terminal::new(TestBackend::new(16, 3)).unwrap();
        term.draw(|f| t.draw(f, f.area())).unwrap();
        let line: String = (0..16)
            .map(|x| term.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert_eq!(line.trim_end(), "    �[2J����!");
        assert_eq!(term.backend().cursor_position(), (0, 2).into());
    }
}
