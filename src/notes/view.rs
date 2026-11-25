use super::*;
use crate::view::{dim, focused, panel, scroll, shortcuts};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Row, Table, Wrap},
};

pub(crate) const HELP: &str = concat!(
    "Notes\n",
    "↑↓ / PgUp/PgDn   Move through the list or reader\n",
    "n                Name a new note; Enter creates it on Filen\n",
    "Enter / e        Read / edit the selected note\n",
    "D / d            Duplicate on Filen / save a local copy\n",
    "c / O            Copy text to clipboard / reveal local copy\n",
    "r                Refresh the list or reload the open note\n\n",
    "Local differs compares the downloaded file with Filen, not the save result.\n",
    "Reader: c copies the text; Esc returns to the list.\n",
    "Vim editor: i/a insert/append, v select, hjkl move, dd/dw delete.\n",
    "yy/p yank/put in this draft only; u undo, Ctrl+R redo.\n",
    "Ctrl+S saves to Filen; Ctrl+Y copies the draft to the system clipboard.\n",
    "Esc returns to Normal, then back. Edited drafts ask before discarding.\n",
    "Read-only notes can be read and copied, but not edited here.\n\n",
    "Press any key to return."
);

pub(super) fn safe_char(c: char) -> char {
    if c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
    {
        '�'
    } else {
        c
    }
}

pub(super) fn safe(s: &str) -> String {
    s.chars().map(safe_char).collect()
}

/// Belongs to one immutable reader body; resizing reflows it, scrolling only slices it.
#[derive(Default)]
pub(super) struct Wrapped {
    width: u16,
    rows: Vec<String>,
}

impl Wrapped {
    fn reflow(&mut self, body: &str, width: u16) {
        if self.width == width {
            return;
        }
        self.width = width;
        self.rows.clear();
        let width = usize::from(width.max(1));
        for line in body.split('\n') {
            let mut row = String::new();
            let (mut col, mut logical_col) = (0, 0);
            for (i, part) in line.split('\t').enumerate() {
                if i > 0 {
                    for _ in 0..4 - logical_col % 4 {
                        if col == width {
                            self.rows.push(std::mem::take(&mut row));
                            col = 0;
                        }
                        row.push(' ');
                        col += 1;
                        logical_col += 1;
                    }
                }
                let part = Span::raw(safe(part));
                for g in part.styled_graphemes(Style::default()) {
                    let cells = Span::raw(g.symbol).width();
                    let (symbol, cells) = if cells == 0 || cells > width {
                        ("�", 1)
                    } else {
                        (g.symbol, cells)
                    };
                    if col + cells > width {
                        self.rows.push(std::mem::take(&mut row));
                        col = 0;
                    }
                    row.push_str(symbol);
                    col += cells;
                    logical_col += cells;
                }
            }
            self.rows.push(row);
        }
    }
}

fn canvas(f: &mut Frame, body: Rect, title: String) -> Rect {
    let block = panel(title, body);
    let inner = block.inner(body);
    f.render_widget(block, body);
    inner
}

pub(crate) fn draw(f: &mut Frame, app: &mut App, body: Rect, status: Rect, foot: Rect) {
    let notes = &mut app.notes;
    let mut hints: Vec<(&str, &str)>;
    match &mut notes.page {
        Page::List => {
            let inner = canvas(f, body, format!(" Notes · {} ", notes.rows.len()));
            let [_, data] =
                Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
            app.hit.rows = data;
            let height = usize::from(data.height);
            notes.cursor = notes.cursor.min(notes.rows.len().saturating_sub(1));
            notes.offset = scroll(notes.offset, notes.cursor, height);
            let rows = notes
                .rows
                .iter()
                .enumerate()
                .skip(notes.offset)
                .take(height)
                .map(|(i, note)| {
                    let selected = i == notes.cursor;
                    let mark = notes.marks.get(&note.id).copied().unwrap_or("—");
                    let color = match mark {
                        "✓ Matches" => Color::Green,
                        LOCAL_DIFFERS => Color::Yellow,
                        "Checking…" => Color::Cyan,
                        _ => Color::Reset,
                    };
                    let name = format!(
                        "{}{}",
                        if selected { "› " } else { "  " },
                        safe(&note.title)
                    );
                    let kind = format!(
                        "{}{}",
                        safe(&note.kind),
                        if note.editable { "" } else { " · read-only" }
                    );
                    Row::new([
                        Line::raw(name),
                        Line::raw(kind),
                        Line::styled(
                            if inner.width < 52 && mark == LOCAL_DIFFERS {
                                "Differs"
                            } else {
                                mark
                            },
                            if selected {
                                Style::default()
                            } else {
                                Style::default().fg(color)
                            },
                        ),
                    ])
                    .style(if selected {
                        focused()
                    } else {
                        Style::default()
                    })
                });
            f.render_widget(
                Table::new(
                    rows,
                    [
                        Constraint::Fill(1),
                        Constraint::Length(if inner.width >= 52 { 20 } else { 0 }),
                        Constraint::Length(if inner.width >= 52 { 13 } else { 10 }),
                    ],
                )
                .header(Row::new(["  Title", "Type", "Local copy"]).style(dim())),
                inner,
            );
            if notes.rows.is_empty() && notes.status.is_empty() {
                f.render_widget(Line::styled("No notes · n to create", dim()), data);
            }
            hints = vec![("n", "new"), ("Enter", "read")];
            if notes.rows.get(notes.cursor).is_some_and(|n| n.editable) {
                hints.push(("e", "edit"));
            }
            hints.extend([
                ("c", "copy text"),
                ("D", "duplicate"),
                ("d", "save local"),
                ("O", "reveal"),
                ("r", "refresh"),
                ("h", "help"),
            ]);
        }
        Page::Title(title) => {
            let inner = canvas(f, body, " New note · title ".into());
            let [field, explain] =
                Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
            f.render_widget(
                Paragraph::new("Enter creates an empty note on Filen and opens its editor.")
                    .style(dim())
                    .wrap(Wrap { trim: false }),
                explain,
            );
            if !field.is_empty() {
                let line = Line::raw(safe(title));
                let available = field.width - 1; // leave a cell for the insertion point
                let cursor = line.width().min(usize::from(available)) as u16;
                let line = if line.width() > usize::from(available) {
                    line.right_aligned()
                } else {
                    line
                };
                f.render_widget(
                    line,
                    Rect {
                        width: available,
                        ..field
                    },
                );
                f.set_cursor_position((field.x + cursor, field.y));
            }
            hints = vec![("Enter", "create on Filen"), ("Esc", "cancel")];
        }
        Page::Read {
            note,
            body: content,
            top,
            wrapped,
        } => {
            let mode = if note.editable { "Read" } else { "Read-only" };
            let inner = canvas(
                f,
                body,
                format!(" {mode} · {} · {} ", safe(&note.title), safe(&note.kind)),
            );
            app.hit.rows = inner;
            wrapped.reflow(content, inner.width);
            notes.reader_max = wrapped.rows.len().saturating_sub(usize::from(inner.height));
            *top = (*top).min(notes.reader_max);
            for (row, line) in inner.rows().zip(wrapped.rows.iter().skip(*top)) {
                f.render_widget(Line::raw(line.as_str()), row);
            }
            if content.is_empty() {
                f.render_widget(Line::styled("Empty note", dim()), inner);
            }
            hints = vec![("Esc", "back"), ("c", "copy text")];
            if note.editable {
                hints.push(("e", "edit"));
            }
            hints.extend([("D", "duplicate"), ("d", "save local"), ("↑↓", "scroll")]);
        }
        Page::Edit {
            note,
            text,
            original,
            discard,
        } => {
            let mode = if *discard {
                "Discard draft?".into()
            } else {
                text.mode_title()
            };
            let changed = if text.matches(original) {
                ""
            } else {
                " · unsaved"
            };
            let inner = canvas(
                f,
                body,
                format!(" {mode}{changed} · {} ", safe(&note.title)),
            );
            text.draw(f, inner);
            hints = if *discard {
                vec![("y", "discard"), ("Esc", "keep editing")]
            } else if text.mode() == edtui::EditorMode::Normal {
                vec![
                    ("i/a", "insert/append"),
                    ("v", "select"),
                    ("Ctrl+S", "save"),
                    ("Esc", "back"),
                    ("Ctrl+Y", "copy draft"),
                ]
            } else {
                vec![
                    ("Esc", "Normal"),
                    ("Ctrl+S", "save"),
                    ("Ctrl+Y", "copy draft"),
                ]
            };
        }
    }
    if !notes.status.is_empty() {
        f.render_widget(
            Line::styled(
                format!(" › {}", safe(&notes.status)),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            status,
        );
    } else if matches!(notes.page, Page::List)
        && let Some(note) = notes.rows.get(notes.cursor)
    {
        let access = if note.editable {
            "Editable"
        } else {
            "Read-only"
        };
        f.render_widget(
            Line::styled(format!(" {access} · {}", safe(&note.kind)), dim()),
            status,
        );
    }
    f.render_widget(shortcuts(&hints, foot.width), foot);
}
