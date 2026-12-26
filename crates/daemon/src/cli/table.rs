use anyhow::Result;
use dialoguer::console::{Alignment, Term, measure_text_width, pad_str, style};
use std::time::Duration;

// Measure display cells rather than UTF-8 bytes. On small terminals keep addresses copyable.
pub(super) fn table<const N: usize>(
    headings: [&str; N],
    rows: impl Iterator<Item = ([String; N], String)>,
    empty: &str,
) -> String {
    let rows: Vec<_> = rows.collect();
    if rows.is_empty() {
        return empty.to_owned();
    }
    let mut widths = headings.map(measure_text_width);
    for (row, _) in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(measure_text_width(cell));
        }
    }
    let width = widths.iter().sum::<usize>() + 2 * (N - 1);
    let compact_width = Term::stdout()
        .size_checked()
        .map(|(_, cols)| usize::from(cols))
        .filter(|&cols| width > cols);
    widths[N - 1] = 0;
    let format_row = |cells: [&str; N]| {
        cells
            .iter()
            .zip(widths)
            .map(|(cell, width)| pad_str(cell, width, Alignment::Left, None).into_owned())
            .collect::<Vec<_>>()
            .join("  ")
    };
    let mut lines = Vec::new();
    if compact_width.is_none() {
        lines.push(style(format_row(headings)).bold().to_string());
    }
    for (row, extra) in rows {
        if let Some(cols) = compact_width {
            let cells = row.each_ref().map(String::as_str);
            let (title, data) = cells.split_at(N.min(2));
            compact_lines(&mut lines, title, cols, "");
            compact_lines(&mut lines, data, cols, "  ");
        } else {
            lines.push(format_row(row.each_ref().map(String::as_str)));
        }
        if !extra.is_empty() {
            lines.push(extra);
        }
    }
    lines.join("\n")
}

fn compact_lines(lines: &mut Vec<String>, cells: &[&str], cols: usize, indent: &str) {
    let Some((first, rest)) = cells.split_first() else {
        return;
    };
    let mut line = format!("{indent}{first}");
    for cell in rest {
        let joined = format!("{line} · {cell}");
        if measure_text_width(&joined) <= cols {
            line = joined;
        } else {
            lines.push(line);
            line = format!("  {cell}");
        }
    }
    lines.push(line);
}

pub(super) async fn refresh<Fut: Future<Output = Result<String>> + Send>(
    watch: bool,
    json: bool,
    render: impl Fn() -> Fut + Send,
) -> Result<()> {
    let terminal = Term::buffered_stdout();
    let updates = async {
        let mut previous = 0;
        loop {
            let mut text = render().await?;
            if watch && !json && terminal.is_term() {
                text.push('\n');
                text.push_str(&style(tr!("list.watch")).dim().to_string());
                if previous > 0 {
                    terminal.clear_last_lines(previous)?;
                }
                let columns = usize::from(terminal.size().1).max(1);
                previous = text
                    .lines()
                    .map(|line| measure_text_width(line).div_ceil(columns))
                    .sum();
            }
            terminal.write_line(&text)?;
            terminal.flush()?;
            if !watch {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };
    tokio::select! {
        result = updates => result,
        signal = tokio::signal::ctrl_c(), if watch => Ok(signal?),
    }
}
