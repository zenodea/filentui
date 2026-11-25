//! A local filename picker. Browsing state is untouched until Enter accepts a match.
use crate::{App, Tab, browser::visible, remote::shares::Item, view};
use crossterm::event::{KeyCode as K, KeyEvent, KeyModifiers as Mod, MouseButton, MouseEvent};
use ratatui::{Frame, layout::Rect, text::Line, widgets::Clear};

struct Row<'a> {
    name: &'a str,
    folder: bool,
    peer: Option<&'a str>,
    key: (u64, &'a str),
}

#[derive(Default)]
pub(crate) struct Filter {
    query: String,
    hits: Vec<usize>, // positions in the current browser's visible, sorted listing
    cursor: usize,
    offset: usize,
}

impl App {
    fn filter_row(&self, i: usize) -> Option<Row<'_>> {
        match self.tab {
            Tab::Files => self.browser.rows().nth(i).map(|e| Row {
                name: &e.name,
                folder: e.is_dir,
                peer: None,
                key: (0, &e.id),
            }),
            Tab::Shares(d) => self.shares.rows(d).get(i).map(|r| Row {
                name: &r.name,
                folder: matches!(r.item, Item::Folder(_)),
                peer: Some(&r.email),
                key: (r.peer_id, &r.id),
            }),
            Tab::Notes => None,
        }
    }

    // An in-flight refresh can reorder matches (including shares with identical filenames).
    pub(crate) fn update_filter_source(&mut self, tab: Tab, update: impl FnOnce(&mut App)) {
        if self.tab != tab || self.filter.is_none() {
            update(self);
            return;
        }
        let keep = self
            .filter
            .as_ref()
            .and_then(|f| f.hits.get(f.cursor))
            .and_then(|&i| self.filter_row(i))
            .map(|r| (r.key.0, r.key.1.to_owned()));
        update(self);
        self.rebuild_filter(keep.as_ref().map(|(peer, id)| (*peer, id.as_str())));
    }

    fn rebuild_filter(&mut self, keep: Option<(u64, &str)>) {
        let Some(mut filter) = self.filter.take() else {
            return;
        };
        let query = filter.query.to_lowercase();
        filter.hits.clear();
        filter.cursor = 0;
        for i in 0.. {
            let Some(row) = self.filter_row(i) else { break };
            if query.is_empty() || row.name.to_lowercase().contains(&query) {
                if Some(row.key) == keep {
                    filter.cursor = filter.hits.len();
                }
                filter.hits.push(i);
            }
        }
        filter.offset = 0;
        self.filter = Some(filter);
    }

    pub(crate) fn start_filter(&mut self) {
        self.filter = Some(Filter::default());
        self.rebuild_filter(None);
        let cursor = match self.tab {
            Tab::Files => self.browser.table.selected().unwrap_or(0),
            Tab::Shares(d) => self.shares.get(d).cursor,
            Tab::Notes => return,
        };
        self.filter.as_mut().unwrap().cursor = cursor;
    }

    pub(crate) fn filter_paste(&mut self, s: &str) {
        let filter = self.filter.as_mut().unwrap();
        filter.query.extend(
            s.chars()
                .take_while(|c| !matches!(c, '\r' | '\n'))
                .filter(|c| !c.is_control())
                .take(256usize.saturating_sub(filter.query.chars().count())),
        );
        self.rebuild_filter(None);
    }

    /// Returns false only when the normal browser Enter action should open the selected item.
    pub(crate) fn filter_key(&mut self, key: KeyEvent) -> bool {
        let f = self.filter.as_mut().unwrap();
        match key.code {
            K::Esc => self.filter = None,
            K::Enter => {
                if let Some(&i) = f.hits.get(f.cursor) {
                    self.filter = None;
                    match self.tab {
                        Tab::Files => self.browser.table.select(Some(i)),
                        Tab::Shares(d) => self.shares.get(d).cursor = i,
                        Tab::Notes => unreachable!(),
                    }
                    return false;
                }
            }
            K::Up | K::Down | K::PageUp | K::PageDown | K::Home | K::End => {
                let page = self.hit.rows.height.max(1) as isize;
                let delta = match key.code {
                    K::Up => -1,
                    K::Down => 1,
                    K::PageUp => -page,
                    K::PageDown => page,
                    K::Home => isize::MIN,
                    _ => isize::MAX,
                };
                f.step(delta);
            }
            K::Char(c @ ('u' | 'd')) if key.modifiers == Mod::CONTROL => {
                let half = (self.hit.rows.height / 2).max(1) as isize;
                f.step(if c == 'u' { -half } else { half });
            }
            K::Backspace => {
                f.query.pop();
                self.rebuild_filter(None);
            }
            K::Char(c)
                if (key.modifiers - Mod::SHIFT).is_empty()
                    && !c.is_control()
                    && f.query.chars().count() < 256 =>
            {
                f.query.push(c);
                self.rebuild_filter(None);
            }
            _ => {}
        }
        true
    }

    pub(crate) fn filter_mouse(&mut self, m: MouseEvent) {
        use crossterm::event::MouseEventKind::*;
        let f = self.filter.as_mut().unwrap();
        if crate::contains(self.hit.rows, m.column, m.row) {
            match m.kind {
                ScrollUp => f.step(-3),
                ScrollDown => f.step(3),
                Down(MouseButton::Left) => {
                    let i = f.offset + usize::from(m.row - self.hit.rows.y);
                    if i < f.hits.len() {
                        f.cursor = i;
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn draw_filter(&mut self, f: &mut Frame, body: Rect, status: Rect, foot: Rect) {
        let filter = self.filter.as_mut().unwrap();
        let block = view::panel(format!(" Filter · {} matches ", filter.hits.len()), body);
        let area = block.inner(body);
        f.render_widget(block, body);
        self.hit.rows = area;
        filter.offset = view::scroll(filter.offset, filter.cursor, area.height.into());
        let filter = self.filter.as_ref().unwrap();
        if filter.hits.is_empty() {
            f.render_widget(Line::styled("No matches", view::dim()), area);
        }
        for (n, row) in area.rows().enumerate() {
            let i = n + filter.offset;
            let Some(Row {
                name, folder, peer, ..
            }) = filter.hits.get(i).and_then(|&idx| self.filter_row(idx))
            else {
                break;
            };
            let mut line = Line::from(if i == filter.cursor { "› " } else { "  " });
            line.push_span(view::file_icon(name, folder));
            line.push_span(visible(name));
            if folder {
                line.push_span("/");
            }
            if let Some(peer) = peer {
                line.push_span(format!(" · {}", visible(peer)));
            }
            if i == filter.cursor {
                line = line.style(view::focused());
            }
            f.render_widget(line, row);
        }
        let query = Line::from(format!("/{}", visible(&filter.query)));
        let col = query
            .width()
            .min(usize::from(status.width.saturating_sub(1))) as u16;
        f.render_widget(Clear, status);
        let field = Rect {
            width: status.width.saturating_sub(1),
            ..status
        };
        if query.width() > usize::from(field.width) {
            f.render_widget(query.right_aligned(), field);
        } else {
            f.render_widget(query, field);
        }
        f.set_cursor_position((status.x + col, status.y));
        f.render_widget(
            view::shortcuts(
                &[("Enter", "open"), ("Esc", "cancel"), ("↑↓", "select")],
                foot.width,
            ),
            foot,
        );
    }
}

impl Filter {
    fn step(&mut self, delta: isize) {
        self.cursor = self
            .cursor
            .saturating_add_signed(delta)
            .min(self.hits.len().saturating_sub(1));
    }
}
