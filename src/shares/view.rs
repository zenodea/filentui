use super::*;
use crate::{
    browser::size,
    view::{dim, file_icon, focused, panel, popup, scroll, shortcuts},
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    widgets::{Paragraph, Row as TableRow, Table, Wrap},
};

pub const HELP: &str = "↑/↓ or j/k    Move selection · PgUp/PgDn page\nCtrl+U/D      Half a screen up/down\n/             Filter names here; Enter opens, Esc cancels\nEnter/→       Browse folder or inspect file\n←/Backspace   Parent folder\ni / r         Item details / refresh\n1/2           Files / Notes\n3/4           Shared with me / Shared with others\n\nBoth share views are read-only. Downloads, uploads, previews and changes to sharing are unavailable here.\n\nPress any key to return.";

pub fn draw(
    f: &mut Frame,
    app: &mut App,
    direction: Direction,
    body: Rect,
    status: Rect,
    foot: Rect,
) {
    let (title, peer_label) = match direction {
        Direction::Incoming => ("Shared with me", "Owner"),
        Direction::Outgoing => ("Shared with others", "Recipient"),
    };
    let browser = app.shares.get(direction);
    let block = panel(format!(" {title} · read-only "), body);
    let inner = block.inner(body);
    f.render_widget(block, body);
    let [path, table] = Layout::vertical([
        Constraint::Length(u16::from(inner.height >= 3)),
        Constraint::Fill(1),
    ])
    .areas(inner);
    let mut breadcrumb = String::from(" /");
    for p in browser.parents.iter().chain([&browser.place]) {
        if let Some(row) = &p.folder {
            breadcrumb.push_str(&format!(" {} /", visible(&row.name)));
        }
    }
    f.render_widget(Paragraph::new(breadcrumb).style(dim()), path);
    app.hit.rows = Rect::new(
        table.x,
        table.y + 1,
        table.width,
        table.height.saturating_sub(1),
    );
    let height = usize::from(app.hit.rows.height);
    browser.offset = scroll(browser.offset, browser.cursor, height);
    let rows = browser
        .rows
        .iter()
        .enumerate()
        .skip(browser.offset)
        .take(height)
        .map(|(i, row)| {
            let prefix = if i == browser.cursor { "› " } else { "  " };
            let (suffix, bytes) = match row.item {
                Item::Folder(_) => ("/", String::new()),
                Item::File(n) => ("", size(n)),
            };
            let icon = file_icon(&row.name, matches!(row.item, Item::Folder(_)));
            let row = TableRow::new([
                format!("{prefix}{icon}{}{suffix}", visible(&row.name)),
                visible(&row.email),
                bytes,
            ]);
            if i == browser.cursor {
                row.style(focused())
            } else {
                row
            }
        });
    let widths = [
        Constraint::Fill(1),
        Constraint::Percentage(37),
        Constraint::Length(if table.width >= 60 { 10 } else { 0 }),
    ];
    f.render_widget(
        Table::new(rows, widths).header(TableRow::new(["  Name", peer_label, "Size"]).style(dim())),
        table,
    );
    if browser.rows.is_empty() {
        let text = if let Some(error) = &browser.error {
            error
        } else if browser.request.is_some() {
            "Loading shares…"
        } else if browser.place.folder.is_some() {
            "Empty shared folder"
        } else {
            "No shares"
        };
        f.render_widget(
            Paragraph::new(text).wrap(Wrap { trim: false }),
            app.hit.rows,
        );
    }
    let status_text = if browser.request.is_some() {
        " Loading shares…".to_owned()
    } else if let Some(row) = browser
        .rows
        .get(browser.cursor)
        .or(browser.place.folder.as_ref())
    {
        format!(
            " Browse only; no transfers · {peer_label}: {} (#{})",
            visible(&row.email),
            row.peer_id
        )
    } else {
        " Browse only; no transfers".into()
    };
    f.render_widget(Paragraph::new(status_text), status);
    f.render_widget(
        shortcuts(
            &[
                ("↑↓", "move"),
                ("/", "filter"),
                ("Enter", "browse/info"),
                ("←", "back"),
                ("r", "refresh"),
                ("h", "help"),
            ],
            foot.width,
        ),
        foot,
    );
    if browser.details
        && !app.help
        && app.work.dialog.is_none()
        && let Some(row) = browser.rows.get(browser.cursor)
    {
        let kind = match row.item {
            Item::File(n) => format!("File · {}", size(n)),
            Item::Folder(_) => "Folder".into(),
        };
        popup(
            f,
            " Share details · read-only ",
            &format!(
                "{}\n{kind}\n{peer_label}: {} (#{})\nID: {}\n\nBrowse only; no transfers or sharing changes.\nEsc to return.",
                visible(&row.name),
                visible(&row.email),
                row.peer_id,
                visible(&row.id)
            ),
        );
    }
}
