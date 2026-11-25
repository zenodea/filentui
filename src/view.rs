mod storage;

use crate::{
    App, Tab,
    browser::{size, visible},
    remote::shares::Direction,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Row, Table, Wrap},
};

const ACCENT: Color = Color::Cyan;
#[derive(Default)]
pub struct Hit {
    pub rows: Rect,
    pub details: Rect,
    pub image: Rect,
    tabs: Vec<(Tab, Rect)>,
}
impl Hit {
    pub fn tab_at(&self, x: u16, y: u16) -> Option<Tab> {
        self.tabs
            .iter()
            .find(|(_, r)| crate::contains(*r, x, y))
            .map(|(tab, _)| *tab)
    }
}
fn caption(s: &str) -> Span<'_> {
    Span::styled(s, Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
}
pub(crate) fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}
pub(crate) fn focused() -> Style {
    Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hit = Hit::default();
    let area = f.area();
    if area.width < 25 || area.height < 7 {
        f.render_widget(Paragraph::new("Enlarge terminal · q quit"), area);
        return;
    }
    let [top, body, status, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let short = area.width < 76;
    let compact = area.width < 40;
    let brand = caption(if compact { "" } else { " FILEN " });
    let mut x = top.x + brand.width() as u16;
    let mut tabs = vec![brand];
    for (tab, label) in [
        (Tab::Files, if compact { "1 Files" } else { " 1 Files " }),
        (Tab::Queue, if compact { " 2 ↓" } else { " 2 Downloads " }),
        (
            Tab::Shares(Direction::Incoming),
            if short {
                " 3 In "
            } else {
                " 3 Shared with me "
            },
        ),
        (
            Tab::Shares(Direction::Outgoing),
            if short {
                " 4 Out "
            } else {
                " 4 Shared with others "
            },
        ),
    ] {
        let span = Span::styled(label, if app.tab == tab { focused() } else { dim() });
        let width = span.width() as u16;
        app.hit.tabs.push((tab, Rect::new(x, top.y, width, 1)));
        x += width;
        tabs.push(span);
    }
    if !matches!(app.tab, Tab::Shares(_)) {
        tabs.extend([
            Span::raw("  "),
            Span::styled(app.browser.breadcrumb(), dim()),
        ]);
    }
    f.render_widget(Line::from(tabs), top);
    if let Tab::Shares(direction) = app.tab {
        crate::shares::draw(f, app, direction, body, status, foot);
        if let Some((title, text)) = app.dialog_text() {
            popup(f, title, &text);
        } else if app.help {
            popup(f, " Shares help ", crate::shares::HELP);
        }
        return;
    }
    let (files, side) = if area.width >= 88 {
        let [left, right] =
            Layout::horizontal([Constraint::Fill(2), Constraint::Fill(1)]).areas(body);
        (left, right)
    } else if app.details {
        (Rect::default(), body)
    } else {
        (body, Rect::default())
    };
    if app.tab == Tab::Queue {
        queue_view(f, app, body);
    } else {
        if files.width > 0 {
            file_list(f, app, files);
        }
        if side.width > 0 {
            let height = match (files.width > 0, side.height) {
                (true, 16..) => 6, // capacity and both breakdown rows
                (true, 12..) => 4,
                _ => 1, // compact summary; keep room for details and preview
            };
            let [selected, quota] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(height)]).areas(side);
            details(f, app, selected);
            storage::draw(f, &app.storage, quota);
        }
    }
    let status_text = if app.browser.loading {
        "Loading folder…"
    } else if app.favourite.is_some() {
        "Saving favourite on Filen…"
    } else if app.status.is_empty() {
        "Ready"
    } else {
        &app.status
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            caption(" › "),
            Span::raw(if app.work.queue.busy() {
                format!("{}  ·  {}", app.work.queue.summary(), status_text)
            } else {
                status_text.to_owned()
            }),
        ])),
        status,
    );
    let [keys, details] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(17)]).areas(foot);
    f.render_widget(
        Paragraph::new(if app.tab == Tab::Queue {
            " ↑↓ move  Enter resolve/expand  x cancel  Tab files  h help"
        } else if app.browser.selection.is_some() {
            " v/Space toggle  d download marked  Esc clear  h help"
        } else {
            " ↑↓ move  v select  d download  u upload  s sort  h help"
        })
        .style(dim()),
        keys,
    );
    f.render_widget(
        Paragraph::new(if app.tab == Tab::Queue {
            "[Tab Files]"
        } else {
            "[i More details]"
        })
        .style(Style::default().fg(ACCENT)),
        details,
    );
    app.hit.details = details;
    if let Some((title, body)) = app.dialog_text() {
        popup(f, title, &body);
    } else if app.help {
        popup(
            f,
            " Help ",
            concat!(
                "↑↓ or j/k     Move cursor · PgUp/PgDn page\n",
                "Enter / ←     Inspect or enter / parent folder\n",
                "v             Enter select mode; v/Space mark, Esc clears\n",
                "d / u         Download cursor or marked set / upload with Yazi\n",
                "i / p / o     More details / preview / open externally\n",
                "r / V         Refresh list and storage / verify file or folder\n",
                "s             Sort by name / most recent\n",
                "f / F         Toggle favourite / filter this folder’s favourites\n",
                "1/2 · Tab     Files / Downloads\n",
                "3/4           Shared with me / Shared with others (browse only)\n",
                "Downloads     Enter resolves conflicts or expands a job\n",
                "              Space expands a job; x cancels/removes\n",
                "q             Quit\n\nPress any key to return.",
            ),
        );
    }
}

fn queue_view(f: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Downloads ");
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hit.rows = inner;
    let rows = app.work.queue.rows();
    app.work.qcursor = app.work.qcursor.min(rows.len().saturating_sub(1));
    app.work.qoffset = scroll(app.work.qoffset, app.work.qcursor, inner.height as usize);
    if rows.is_empty() {
        f.render_widget(
            Paragraph::new(" No transfers yet. Press Tab, then d to download or u to upload.")
                .wrap(Wrap { trim: false })
                .style(dim()),
            inner,
        );
        return;
    }
    let lines = rows
        .into_iter()
        .enumerate()
        .skip(app.work.qoffset)
        .take(inner.height as usize)
        .map(|(i, r)| {
            Line::styled(
                r.text,
                if i == app.work.qcursor {
                    focused()
                } else {
                    Style::default()
                },
            )
        })
        .collect::<Vec<_>>();
    f.render_widget(Paragraph::new(lines), inner);
}
fn file_list(f: &mut Frame, app: &mut App, area: Rect) {
    let mut title = format!(
        " {} · {} · {}",
        if app.browser.favourites_only() {
            "Favourites"
        } else {
            "Files"
        },
        app.browser.rows().len(),
        if app.browser.recent { "Recent" } else { "Name" }
    );
    if let Some(ids) = &app.browser.selection {
        title.push_str(&format!(" · {} marked", ids.len()));
    }
    title.push(' ');
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    let rows_area = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
    app.hit.rows = rows_area;
    let selected = app.browser.table.selected().unwrap_or(0);
    let offset = scroll(
        app.browser.table.offset(),
        selected,
        rows_area.height as usize,
    );
    *app.browser.table.offset_mut() = offset;
    // Format only the visible rows, even in a folder with thousands of entries.
    let rows = app
        .browser
        .rows()
        .enumerate()
        .skip(offset)
        .take(rows_area.height as usize)
        .map(|(i, e)| {
            let mut name = Line::from(if selected == i { "› " } else { "  " });
            if let Some(ids) = &app.browser.selection {
                name.push_span(if ids.contains(&e.id) { "[*] " } else { "[ ] " });
            }
            if e.favourite {
                name.push_span(Span::styled(
                    "♥ ",
                    Style::default()
                        .fg(Color::Red)
                        .remove_modifier(Modifier::REVERSED),
                ));
            }
            name.push_span(visible(&e.name));
            if e.is_dir {
                name.push_span("/");
            }
            let status = app
                .work
                .queue
                .badge(&e.id)
                .or_else(|| app.browser.marks.get(&e.id).copied())
                .unwrap_or("…");
            Row::new([
                name,
                Line::raw(if e.is_dir {
                    String::new()
                } else {
                    size(e.size)
                }),
                Line::raw(status),
            ])
            .style(if i == selected {
                focused()
            } else if e.is_dir {
                Style::default().fg(ACCENT)
            } else {
                Style::default()
            })
        });
    let widths = if inner.width >= 46 {
        [
            Constraint::Fill(1),
            Constraint::Length(10),
            Constraint::Length(14),
        ]
    } else {
        [
            Constraint::Fill(1),
            Constraint::Length(0),
            Constraint::Length(7),
        ]
    };
    f.render_widget(
        Table::new(rows, widths).header(Row::new(["  Name", "Size", "Local"]).style(dim())),
        inner,
    );
    if app.browser.rows().len() == 0 && !app.browser.loading {
        f.render_widget(
            Paragraph::new(if app.status.starts_with("List failed:") {
                "  Folder unavailable"
            } else if app.browser.favourites_only() {
                "  No favourites here · F to show all"
            } else {
                "  Empty folder"
            })
            .style(dim()),
            rows_area,
        );
    }
}
pub(crate) fn scroll(offset: usize, selected: usize, height: usize) -> usize {
    offset
        .min(selected)
        .max(selected.saturating_sub(height.saturating_sub(1)))
}
fn details(f: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(if app.details {
            " More details "
        } else {
            " Selected "
        });
    let inner = block.inner(area);
    f.render_widget(block, area);
    if let Some(e) = app.browser.selected() {
        let mut info = vec![
            Line::styled(
                visible(&e.name),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Line::raw(if e.is_dir {
                String::from("Folder")
            } else {
                format!("File · {}", size(e.size))
            }),
            Line::raw(""),
            Line::raw(format!(
                "Local: {}",
                app.browser
                    .marks
                    .get(&e.id)
                    .copied()
                    .unwrap_or("Not checked")
            )),
        ];
        if app.details {
            let path = app.browser.relative().join(&e.name);
            info.push(Line::raw(format!(
                "Path: ~/Filen/{}",
                visible(&path.to_string_lossy())
            )));
            if !e.is_dir {
                info.push(Line::raw(format!("Revision: {}", visible(&e.id))));
            }
            if let Some(hash) = &e.hash {
                info.push(Line::raw(format!("BLAKE3: {}", visible(hash))));
            }
        }
        let height = info
            .iter()
            .map(|line| {
                line.width()
                    .div_ceil(usize::from(inner.width.max(1)))
                    .max(1)
            })
            .sum::<usize>()
            + 1;
        let [text, image] = Layout::vertical([
            Constraint::Length(height.min(usize::from(inner.height.saturating_sub(2))) as u16),
            Constraint::Fill(1),
        ])
        .areas(inner);
        f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), text);
        if app.details && !e.is_dir {
            app.hit.image = image;
            let text = if !app.work.preview_note.is_empty() {
                app.work.preview_note.as_str()
            } else if !app.work.kitty
                || !crate::preview::is_previewable(std::path::Path::new(&e.name))
            {
                "o Open externally"
            } else if app.browser.marks.get(&e.id) != Some(&crate::work::MATCH) {
                "p Download & preview  ·  o Open"
            } else {
                ""
            };
            f.render_widget(
                Paragraph::new(text).wrap(Wrap { trim: false }).style(dim()),
                image,
            );
        } else {
            let text = app.work.queue.detail(&e.id).unwrap_or_else(|| {
                if e.is_dir {
                    "V Verify entire folder".into()
                } else {
                    "i More details   o Open".into()
                }
            });
            f.render_widget(
                Paragraph::new(text).wrap(Wrap { trim: false }).style(dim()),
                image,
            );
        }
    }
}
pub fn popup(f: &mut Frame, title: &str, body: &str) {
    let area = f.area();
    let width = area.width.saturating_sub(2).min(68);
    let wrapped = body
        .lines()
        .map(|s| {
            Line::raw(s)
                .width()
                .div_ceil(usize::from(width.saturating_sub(2).max(1)))
                .max(1)
        })
        .sum::<usize>();
    let height = (wrapped + 4).min(usize::from(area.height)) as u16;
    let r = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(visible_text(body))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(ACCENT))
                    .title(title),
            )
            .wrap(Wrap { trim: false }),
        r,
    );
}
fn visible_text(s: &str) -> String {
    s.split('\n').map(visible).collect::<Vec<_>>().join("\n")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_row_stays_in_view() {
        assert_eq!(scroll(3, 18, 6), 13);
        assert_eq!(scroll(13, 12, 6), 12);
        assert_eq!(scroll(1, 4, 9), 1);
    }
}
