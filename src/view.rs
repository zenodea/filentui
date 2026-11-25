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
    widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Row, Table, Wrap},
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
    Style::default()
        .fg(Color::White)
        .bg(Color::Blue)
        .add_modifier(Modifier::BOLD)
}
fn tab_style() -> Style {
    Style::default()
        .fg(Color::Black)
        .bg(ACCENT)
        .add_modifier(Modifier::BOLD)
}
pub(crate) fn panel<'a>(title: impl Into<Line<'a>>, area: Rect) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(dim())
        .title_style(
            Style::default()
                .fg(ACCENT)
                .add_modifier(Modifier::BOLD)
                .remove_modifier(Modifier::DIM),
        )
        .title(title)
        .padding(Padding::horizontal(u16::from(area.width >= 32)))
}
fn status_style(text: &str) -> Style {
    let label = text.split(" · ").next().unwrap_or(text);
    match label {
        "✓ Matches" | "Verified" | "Finished" | "Processed" => Style::default().fg(Color::Green),
        "Conflict" | "Different" | "Incomplete" | "Finished with skips" => {
            Style::default().fg(Color::Yellow)
        }
        "Failed" | "Not verified" | "Interrupted" => Style::default().fg(Color::Red),
        "Queued" | "Scanning…" | "Transferring" | "↓ Downloading" | "Working" => {
            Style::default().fg(ACCENT)
        }
        _ if label.starts_with("Failed:") => Style::default().fg(Color::Red),
        _ => dim(),
    }
}
/// Keep the key and its action together when the terminal shrinks.
pub(crate) fn shortcuts<'a>(keys: &[(&'a str, &'a str)], width: u16) -> Line<'a> {
    let mut out = Line::default();
    for &(key, action) in keys {
        let gap = if out.spans.is_empty() { " " } else { "   " };
        let label = Span::raw(action);
        let key = caption(key);
        if out.width() + gap.len() + key.width() + 1 + label.width() > usize::from(width) {
            continue;
        }
        out.push_span(gap);
        out.push_span(key);
        out.push_span(" ");
        out.push_span(label);
    }
    out
}

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hit = Hit::default();
    let area = f.area();
    if area.width < 25 || area.height < 7 {
        f.render_widget(Paragraph::new("Enlarge terminal · q quit"), area);
        return;
    }
    let [top, path, body, status, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(area.height >= 18 && app.tab == Tab::Files)),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let short = area.width < 81;
    let compact = area.width < 44;
    let tiny = area.width < 30;
    let brand = caption(if area.width < 54 { "" } else { " ◆ FILEN  " });
    let mut x = top.x + brand.width() as u16;
    let mut tabs = vec![brand];
    for (tab, label) in [
        (
            Tab::Files,
            if tiny {
                "1 F"
            } else if compact {
                "1 Files"
            } else {
                " 1 Files "
            },
        ),
        (Tab::Queue, if compact { " 2 ↓" } else { " 2 Downloads " }),
        (
            Tab::Shares(Direction::Incoming),
            if compact {
                " 3 In"
            } else if short {
                " 3 In "
            } else {
                " 3 Shared with me "
            },
        ),
        (
            Tab::Shares(Direction::Outgoing),
            if compact {
                " 4 Out"
            } else if short {
                " 4 Out "
            } else {
                " 4 Shared with others "
            },
        ),
        (
            Tab::Notes,
            if tiny {
                " 5 N"
            } else if compact {
                " 5 Notes"
            } else {
                " 5 Notes "
            },
        ),
    ] {
        let span = Span::styled(
            label,
            if app.tab == tab {
                tab_style()
            } else {
                Style::default()
            },
        );
        let width = span.width() as u16;
        app.hit.tabs.push((tab, Rect::new(x, top.y, width, 1)));
        x += width;
        tabs.push(span);
    }
    if path.height > 0 {
        f.render_widget(
            Line::from(vec![
                caption("  › "),
                Span::styled(app.browser.breadcrumb(), dim()),
            ]),
            path,
        );
    } else if app.tab == Tab::Files {
        tabs.extend([
            Span::raw("  "),
            Span::styled(app.browser.breadcrumb(), dim()),
        ]);
    }
    f.render_widget(Line::from(tabs), top);
    if matches!(app.tab, Tab::Notes | Tab::Shares(_)) {
        let (title, help) = if let Tab::Shares(direction) = app.tab {
            crate::shares::draw(f, app, direction, body, status, foot);
            (" Shares help ", crate::shares::HELP)
        } else {
            crate::notes::draw(f, app, body, status, foot);
            (" Notes help ", crate::notes::HELP)
        };
        if let Some((title, text)) = app.dialog_text() {
            popup(f, title, &text);
        } else if app.help {
            popup(f, title, help);
        }
        return;
    }
    let (files, side) = if area.width >= 88 {
        let [left, right] = Layout::horizontal([Constraint::Fill(2), Constraint::Fill(1)])
            .spacing(1)
            .areas(body);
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
                Layout::vertical([Constraint::Fill(1), Constraint::Length(height)])
                    .spacing(u16::from(side.height >= 18))
                    .areas(side);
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
    let hints: &[(&str, &str)] = if app.tab == Tab::Queue {
        &[
            ("Enter", "resolve/expand"),
            ("x", "cancel"),
            ("O", "reveal"),
            ("Tab", "files"),
            ("h", "help"),
        ]
    } else if app.browser.selection.is_some() {
        &[
            ("v/Space", "mark"),
            ("d", "download marked"),
            ("Esc", "clear"),
            ("h", "help"),
        ]
    } else {
        &[
            ("v", "select"),
            ("d", "download"),
            ("u", "upload"),
            ("O", "reveal"),
            ("s", "sort"),
            ("f", "favourite"),
            ("h", "help"),
        ]
    };
    f.render_widget(shortcuts(hints, keys.width), keys);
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
                "Ctrl+U/D      Half a screen up/down in any list\n",
                "Enter / ←     Inspect or enter / parent folder\n",
                "v             Enter select mode; v/Space mark, Esc clears\n",
                "d / u         Download cursor or marked set / upload with Yazi\n",
                "i / p / o     More details / preview / open externally\n",
                "O             Reveal local copy (Files or Downloads)\n",
                "r / V         Refresh list and storage / verify file or folder\n",
                "s             Sort by name / most recent\n",
                "f / F         Toggle favourite / filter this folder’s favourites\n",
                "1/2 · Tab     Files / Downloads\n",
                "3/4           Shared with me / Shared with others (browse only)\n",
                "5             Filen Notes\n",
                "Downloads     Enter resolves conflicts or expands a job\n",
                "              Space expands a job; x cancels/removes\n",
                "q             Quit\n\nPress any key to return.",
            ),
        );
    }
}

fn queue_view(f: &mut Frame, app: &mut App, area: Rect) {
    let block = panel(" Downloads ", area);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [heading, data] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
    app.hit.rows = data;
    let rows = app.work.queue.rows();
    app.work.qcursor = app.work.qcursor.min(rows.len().saturating_sub(1));
    app.work.qoffset = scroll(app.work.qoffset, app.work.qcursor, data.height as usize);
    if rows.is_empty() {
        f.render_widget(Line::from(caption("No transfers yet")), heading);
        f.render_widget(
            Paragraph::new("From Files, press d to download or u to upload.")
                .wrap(Wrap { trim: false })
                .style(dim()),
            data,
        );
        return;
    }
    let narrow = inner.width < 52;
    // On narrow terminals, put the cursor's status above the list instead of clipping filenames.
    let (widths, headers) = if narrow {
        let detail = rows
            .get(app.work.qcursor)
            .map(|r| r.detail)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Local path".into());
        (
            [Constraint::Fill(1), Constraint::Length(0)],
            [detail, String::new()],
        )
    } else {
        (
            [Constraint::Percentage(48), Constraint::Fill(1)],
            ["↓ Download / ↑ Upload".into(), "Status / progress".into()],
        )
    };
    let lines = rows
        .into_iter()
        .enumerate()
        .skip(app.work.qoffset)
        .take(data.height as usize)
        .map(|(i, r)| {
            let selected = i == app.work.qcursor;
            let style = if selected {
                Style::default()
            } else {
                status_style(&r.detail)
            };
            Row::new([Line::raw(r.text), Line::styled(r.detail, style)]).style(if selected {
                focused()
            } else {
                Style::default()
            })
        });
    f.render_widget(
        Table::new(lines, widths)
            .column_spacing(if narrow { 0 } else { 2 })
            .header(Row::new(headers).style(dim().add_modifier(Modifier::BOLD))),
        inner,
    );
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
    let block = panel(title, area);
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
                name.push_span(if ids.contains(&e.id) {
                    Span::styled(
                        "[*] ",
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled("[ ] ", dim())
                });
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
                })
                .right_aligned(),
                Line::styled(
                    status,
                    if selected == i {
                        Style::default()
                    } else {
                        status_style(status)
                    },
                ),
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
        Table::new(rows, widths).column_spacing(2).header(
            Row::new([
                Line::raw("  Name"),
                Line::raw("Size").right_aligned(),
                Line::raw("Local"),
            ])
            .style(dim().add_modifier(Modifier::BOLD)),
        ),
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
    let block = panel(
        if app.details {
            " More details "
        } else {
            " Selected "
        },
        area,
    );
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
    let padding = u16::from(width >= 32);
    let wrapped = body
        .lines()
        .map(|s| {
            Line::raw(s)
                .width()
                .div_ceil(usize::from(width.saturating_sub(2 + 2 * padding).max(1)))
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
            .block(panel(title, r).border_style(Style::default().fg(ACCENT)))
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
