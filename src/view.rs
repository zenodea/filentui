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
    pub files: Rect,
    pub rows: Rect,
    pub downloads: Rect,
    pub download_rows: Rect,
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
    let labels = match area.width {
        58.. => [
            " 1 Files ",
            " 2 Notes ",
            " 3 Shared with me ",
            " 4 Shared with others ",
        ],
        26.. => ["1 Files", " 2 Notes", " 3 In", " 4 Out"],
        _ => ["1 F", " 2 Notes", " 3 In", " 4 Out"],
    };
    let brand = caption(if area.width >= 68 { " ◆ FILEN  " } else { "" });
    let mut x = top.x + brand.width() as u16;
    let mut tabs = vec![brand];
    for (tab, label) in [
        Tab::Files,
        Tab::Notes,
        Tab::Shares(Direction::Incoming),
        Tab::Shares(Direction::Outgoing),
    ]
    .into_iter()
    .zip(labels)
    {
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
    if app.filter.is_some() && app.work.dialog.is_none() {
        app.draw_filter(f, body, status, foot);
        return;
    }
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
    let lower_height = match body.height {
        16.. => 6,
        12.. => 4,
        7.. => 3,
        _ if app.downloads_focus => 3,
        _ => 1,
    };
    let [upper, lower] = Layout::vertical([Constraint::Fill(1), Constraint::Length(lower_height)])
        .spacing(u16::from(body.height >= 18))
        .areas(body);
    if body.width >= 88 {
        let columns = Layout::horizontal([Constraint::Fill(2), Constraint::Fill(1)]).spacing(1);
        let [files, selected] = columns.areas(upper);
        let [downloads, quota] = columns.areas(lower);
        file_list(f, app, files);
        details(f, app, selected);
        queue_view(f, app, downloads);
        storage::draw(f, &app.storage, quota);
    } else {
        if app.details && !app.downloads_focus {
            let [selected, quota] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(upper);
            details(f, app, selected);
            storage::draw(f, &app.storage, quota);
        } else {
            file_list(f, app, upper);
        }
        queue_view(f, app, lower);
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
    let detail_hint = if app.downloads_focus {
        ""
    } else if foot.width < 45 {
        "[i]"
    } else {
        "[i More details]"
    };
    let [keys, details] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(detail_hint.len() as u16),
    ])
    .areas(foot);
    let hints: &[(&str, &str)] = if app.downloads_focus {
        &[
            ("Tab", "files"),
            ("Enter", "resolve/expand"),
            ("x", "cancel"),
            ("O", "reveal"),
            ("h", "help"),
        ]
    } else if app.browser.selection.is_some() {
        &[
            ("Tab", "downloads"),
            ("v/Space", "mark"),
            ("d", "download marked"),
            ("Esc", "clear"),
            ("h", "help"),
        ]
    } else {
        &[
            ("Tab", "downloads"),
            ("/", "filter"),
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
        Paragraph::new(detail_hint).style(Style::default().fg(ACCENT)),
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
                "/             Filter names here; Enter opens, Esc cancels\n",
                "v             Enter select mode; v/Space mark, Esc clears\n",
                "d / u         Download cursor or marked set / upload with Yazi\n",
                "i / p / o     More details / preview / open externally\n",
                "O             Reveal local copy (Files or Downloads)\n",
                "r / V         Refresh list and storage / verify file or folder\n",
                "s             Sort by name / most recent\n",
                "f / F         Toggle favourite / filter this folder’s favourites\n",
                "1/2           Files / Notes\n",
                "3/4           Shared with me / Shared with others (browse only)\n",
                "Tab           Focus Downloads / Files\n",
                "Downloads     Enter resolves conflicts or expands a job\n",
                "              Space expands a job; x cancels/removes\n",
                "q             Quit\n\nPress any key to return.",
            ),
        );
    }
}

fn queue_view(f: &mut Frame, app: &mut App, area: Rect) {
    app.hit.downloads = area;
    let rows = app.work.queue.rows();
    app.work.qcursor = app.work.qcursor.min(rows.len().saturating_sub(1));
    if area.height == 1 {
        let [label, data] =
            Layout::horizontal([Constraint::Length(11), Constraint::Fill(1)]).areas(area);
        f.render_widget(Line::from(caption("Downloads: ")), label);
        app.hit.download_rows = data;
        app.work.qoffset = app.work.qcursor;
        if let Some(r) = rows.get(app.work.qcursor) {
            let [name, progress] = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)])
                .spacing(1)
                .areas(data);
            f.render_widget(Line::raw(r.text), name);
            f.render_widget(
                Line::styled(r.detail.as_str(), status_style(&r.detail)),
                progress,
            );
        } else {
            f.render_widget(Line::styled("No transfers yet", dim()), data);
        }
        return;
    }
    let active = app.downloads_focus;
    let mut block = focus_panel(
        if active {
            " › Downloads "
        } else {
            " Downloads "
        },
        area,
        active,
    );
    let inner = block.inner(area);
    let narrow = inner.width < 52;
    let headers = if narrow {
        let detail = rows
            .get(app.work.qcursor)
            .map(|r| {
                if r.detail.is_empty() {
                    "Local path".into()
                } else {
                    r.detail
                }
            })
            .unwrap_or_default();
        // With only one data line, the lower border doubles as the progress line.
        if inner.height == 1 && !detail.is_empty() {
            block = block.title_bottom(format!(" {detail} "));
        }
        [detail, String::new()]
    } else {
        ["↓ Download / ↑ Upload".into(), "Status / progress".into()]
    };
    f.render_widget(block, area);
    let header = inner.height >= 2 && !rows.is_empty();
    let [_, data] =
        Layout::vertical([Constraint::Length(u16::from(header)), Constraint::Fill(1)]).areas(inner);
    app.hit.download_rows = data;
    app.work.qoffset = scroll(app.work.qoffset, app.work.qcursor, data.height as usize);
    if rows.is_empty() {
        f.render_widget(
            Paragraph::new("No transfers yet\nFrom Files, press d to download or u to upload.")
                .style(dim())
                .wrap(Wrap { trim: false }),
            data,
        );
        return;
    }
    let widths = if narrow {
        [Constraint::Fill(1), Constraint::Length(0)]
    } else {
        [Constraint::Percentage(48), Constraint::Fill(1)]
    };
    let lines = rows
        .into_iter()
        .enumerate()
        .skip(app.work.qoffset)
        .take(data.height as usize)
        .map(|(i, r)| {
            let selected = i == app.work.qcursor;
            let style = if selected && active {
                Style::default()
            } else {
                status_style(&r.detail)
            };
            Row::new([Line::raw(r.text), Line::styled(r.detail, style)]).style(
                if selected && active {
                    focused()
                } else {
                    Style::default()
                },
            )
        });
    let mut table = Table::new(lines, widths).column_spacing(if narrow { 0 } else { 2 });
    if header {
        table = table.header(Row::new(headers).style(dim().add_modifier(Modifier::BOLD)));
    }
    f.render_widget(table, inner);
}
fn focus_panel<'a>(title: impl Into<Line<'a>>, area: Rect, active: bool) -> Block<'a> {
    let block = panel(title, area);
    if active {
        block.border_style(Style::default().fg(ACCENT))
    } else {
        block
    }
}
/// Nerd Font icons are display-only; transfers and sorting always use the original name.
pub(crate) fn file_icon(name: &str, folder: bool) -> &'static str {
    if folder {
        return "\u{f07b} ";
    }
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    match ext.to_ascii_lowercase().as_str() {
        "pdf" => "\u{f1c1} ",
        "doc" | "docx" | "odt" | "rtf" => "\u{f1c2} ",
        "csv" | "xls" | "xlsx" | "ods" | "tsv" => "\u{f1c3} ",
        "ppt" | "pptx" | "odp" => "\u{f1c4} ",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "tif" | "tiff" | "avif"
        | "heic" => "\u{f1c5} ",
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "zst" => "\u{f1c6} ",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "opus" => "\u{f1c7} ",
        "mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" => "\u{f1c8} ",
        "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "go" | "sh" | "c" | "h" | "cpp" | "java"
        | "html" | "css" | "json" | "toml" | "yaml" | "yml" => "\u{f1c9} ",
        "md" | "txt" | "log" => "\u{f0f6} ",
        _ => "\u{f15b} ",
    }
}
fn file_list(f: &mut Frame, app: &mut App, area: Rect) {
    app.hit.files = area;
    let active = !app.downloads_focus;
    let mut title = format!(
        " {}{} · {} · {}",
        if active { "› " } else { "" },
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
    let block = focus_panel(title, area, active);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let header = inner.height >= 2;
    let [_, rows_area] =
        Layout::vertical([Constraint::Length(u16::from(header)), Constraint::Fill(1)]).areas(inner);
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
            name.push_span(file_icon(&e.name, e.is_dir));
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
                    if selected == i && active {
                        Style::default()
                    } else {
                        status_style(status)
                    },
                ),
            ])
            .style(if i == selected && active {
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
    let mut table = Table::new(rows, widths).column_spacing(2);
    if header {
        table = table.header(
            Row::new([
                Line::raw("  Name"),
                Line::raw("Size").right_aligned(),
                Line::raw("Local"),
            ])
            .style(dim().add_modifier(Modifier::BOLD)),
        );
    }
    f.render_widget(table, inner);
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
        let reserve = if inner.height >= 5 { 2 } else { 0 };
        let [text, image] = Layout::vertical([
            Constraint::Length(height.min(usize::from(inner.height - reserve)) as u16),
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
