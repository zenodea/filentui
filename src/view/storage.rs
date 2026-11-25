use super::{caption, dim};
use crate::{StorageState, browser::size};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, LineGauge},
};

pub(super) fn draw(f: &mut Frame, state: &StorageState, area: Rect) {
    let compact = area.height == 1;
    let inner = if compact {
        area
    } else {
        let block = Block::default().borders(Borders::ALL).title(" Storage ");
        let inner = block.inner(area);
        f.render_widget(block, area);
        inner
    };
    let mut rows = inner.rows();
    let Some(first) = rows.next() else { return };
    let mut summary = Line::default();
    if compact {
        summary.push_span(caption("Storage: "));
    }
    let s = match state {
        StorageState::Ready(s) => s,
        state => {
            summary.push_span(Span::styled(
                if matches!(state, StorageState::Loading) {
                    "Loading…"
                } else {
                    "Unavailable · r to retry"
                },
                dim(),
            ));
            f.render_widget(summary, first);
            return;
        }
    };
    let (amount, color) = if s.limit == 0 {
        (
            format!("{} used · limit unknown", size(s.used)),
            Color::Reset,
        )
    } else {
        let color = if s.used >= s.limit {
            Color::Red
        } else if s.used as f64 / s.limit as f64 >= 0.85 {
            Color::Yellow
        } else {
            Color::Green
        };
        (format!("{} / {}", size(s.used), size(s.limit)), color)
    };
    summary.push_span(Span::styled(amount, Style::default().fg(color)));
    f.render_widget(summary, first);

    // Every bar uses the same denominator: the account limit, not the folder size.
    if let Some(row) = rows.next()
        && s.limit != 0
    {
        let label = if s.used > s.limit {
            "Over quota"
        } else {
            "Capacity"
        };
        let percent = u128::from(s.used) * 100 / u128::from(s.limit);
        bar(f, row, label, format!("{percent}%"), s.used, s.limit, color);
    }
    for (row, (label, bytes, color)) in rows.zip([
        ("Versions", s.versions, Color::Cyan),
        ("Unfinished", s.unfinished, Color::Magenta),
    ]) {
        bar(f, row, label, size(bytes), bytes, s.limit, color);
    }
}

fn bar(f: &mut Frame, row: Rect, label: &str, value: String, bytes: u64, limit: u64, color: Color) {
    let label = format!("{label:<10} {value:>7}");
    if limit == 0 {
        f.render_widget(Line::raw(label), row);
    } else {
        f.render_widget(
            LineGauge::default()
                .label(label)
                .ratio(bytes.min(limit) as f64 / limit as f64)
                .filled_symbol("━")
                .unfilled_symbol("─")
                .filled_style(Style::default().fg(color))
                .unfilled_style(dim()),
            row,
        );
    }
}
