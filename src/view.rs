use crate::{
    App,
    browser::{size, visible},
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
}
fn caption(s: &str) -> Span<'_> {
    Span::styled(s, Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
}
fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}
fn focused() -> Style {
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
    f.render_widget(
        Line::from(vec![
            caption(" FILEN "),
            Span::raw("  Files   "),
            Span::styled(app.browser.breadcrumb(), dim()),
        ]),
        top,
    );
    let (files, side) = if area.width >= 88 {
        let [left, right] =
            Layout::horizontal([Constraint::Fill(2), Constraint::Fill(1)]).areas(body);
        (left, right)
    } else if app.details {
        (Rect::default(), body)
    } else {
        (body, Rect::default())
    };
    if files.width > 0 {
        file_list(f, app, files);
    }
    if side.width > 0 {
        details(f, app, side);
    }
    let status_text = if app.browser.loading {
        "Loading folder…"
    } else if app.status.is_empty() {
        "Ready"
    } else {
        &app.status
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![caption(" › "), Span::raw(status_text)])),
        status,
    );
    let [keys, details] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(17)]).areas(foot);
    f.render_widget(
        Paragraph::new(" ↑↓ move  Enter open  ← back  r refresh  h help  q quit").style(dim()),
        keys,
    );
    f.render_widget(
        Paragraph::new("[i More details]").style(Style::default().fg(ACCENT)),
        details,
    );
    app.hit.details = details;
    if app.help {
        popup(
            f,
            " Help ",
            "↑/↓ or j/k   Move selection\nEnter/→       Enter folder or inspect file\n←/Backspace   Parent folder\ni             More details\nr             Refresh folder\nq             Quit\n\nPress any key to return.",
        );
    }
}

fn file_list(f: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" Files · {} ", app.browser.files.len()));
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
        .files
        .iter()
        .enumerate()
        .skip(offset)
        .take(rows_area.height as usize)
        .map(|(i, e)| {
            let name = format!(
                "{}{}{}",
                if selected == i { "› " } else { "  " },
                visible(&e.name),
                if e.is_dir { "/" } else { "" }
            );
            let status = app.browser.marks.get(&e.id).copied().unwrap_or("");
            Row::new([
                name,
                if e.is_dir {
                    String::new()
                } else {
                    size(e.size)
                },
                status.to_string(),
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
    if app.browser.files.is_empty() && !app.browser.loading {
        f.render_widget(
            Paragraph::new(if app.status.starts_with("List failed:") {
                "  Folder unavailable"
            } else {
                "  Empty folder"
            })
            .style(dim()),
            rows_area,
        );
    }
}
fn scroll(offset: usize, selected: usize, height: usize) -> usize {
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
        let info = vec![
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
        let [text, image] =
            Layout::vertical([Constraint::Length(6), Constraint::Fill(1)]).areas(inner);
        f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), text);
        if app.details {
            app.hit.image = image;
        }
    }
}
pub fn popup(f: &mut Frame, title: &str, body: &str) {
    let area = f.area();
    let width = area.width.saturating_sub(2).min(68);
    let height = (body.lines().count() as u16 + 5).min(area.height);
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
