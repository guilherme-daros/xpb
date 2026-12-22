//! Draws the screen: a sidebar, two channel cards, a toolbar and three charts.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Axis, Block, BorderType, Chart, Clear, Dataset, GraphType, List, ListState, Paragraph, Wrap};

use crate::app::{App, Status, file_name};
use crate::measure::{Measurements, Reading, connected};

const CHANNELS: [(&str, Color); 2] = [("Channel A", Color::Cyan), ("Channel B", Color::LightMagenta)];
const DIM: Style = Style::new().fg(Color::DarkGray);
const SIDEBAR_WIDTH: u16 = 32;
const CARD_HEIGHT: u16 = 11;
/// Inside width a card needs to show its numbers in fixed columns. The sidebar gives way for it.
const ALIGNED_WIDTH: u16 = 38;
const TOOLBAR_HEIGHT: u16 = 4;
const MIN_CHART_HEIGHT: u16 = 7;
const NO_VALUE: &str = "--";

type Point = (f64, f64);
/// An unbroken stretch of a line.
type Part = Vec<Point>;

struct Quantity {
    name: &'static str,
    unit: &'static str,
    of: fn(&Reading) -> Option<f64>,
    decimals: usize,
    /// Smallest full scale, so that noise around zero does not fill the chart.
    min_scale: f64,
}

const POWER: Quantity = Quantity { name: "Power", unit: "mW", of: milliwatts, decimals: 2, min_scale: 1.0 };
const CURRENT: Quantity = Quantity { name: "Current", unit: "mA", of: milliamps, decimals: 2, min_scale: 1.0 };
const VOLTAGE: Quantity =
    Quantity { name: "Voltage", unit: "V", of: |reading| reading.volts, decimals: 3, min_scale: 1.0 };
const QUANTITIES: [Quantity; 3] = [POWER, CURRENT, VOLTAGE];

fn milliwatts(reading: &Reading) -> Option<f64> {
    reading.watts().map(|watts| watts * 1e3)
}

fn milliamps(reading: &Reading) -> Option<f64> {
    reading.amps.map(|amps| amps * 1e3)
}

fn number(value: Option<f64>, decimals: usize) -> String {
    value.map_or_else(
        || NO_VALUE.into(),
        |value| {
            let text = format!("{value:.decimals$}");
            // Rounding can leave "-0.00".
            if text.trim_start_matches(['-', '0', '.']).is_empty() { text.replace('-', "") } else { text }
        },
    )
}

fn panel(title: &str) -> Block<'_> {
    Block::bordered().border_type(BorderType::Rounded).border_style(DIM).title(format!(" {title} ").bold())
}

pub fn draw(frame: &mut Frame, app: &App) {
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());
    draw_header(frame, header, app);
    draw_footer(frame, footer, app);

    let sidebar_width = if body.width >= SIDEBAR_WIDTH + 2 * (ALIGNED_WIDTH + 2) { SIDEBAR_WIDTH } else { 0 };
    let [sidebar, main] = Layout::horizontal([Constraint::Length(sidebar_width), Constraint::Fill(1)]).areas(body);
    if sidebar_width > 0 {
        draw_sidebar(frame, sidebar, app);
    }
    draw_main(frame, main, app);
    if app.picker.is_some() {
        draw_picker(frame, app);
    }
}

fn status_text(status: Status) -> Span<'static> {
    match status {
        Status::Disconnected => Span::styled("● Disconnected", DIM),
        Status::PortMissing => "● Waiting for port".red(),
        Status::Handshake => "● Waiting for device".yellow(),
        Status::Streaming => "● Streaming".green(),
    }
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let mut left = vec![" PowerBread monitor".bold()];
    if app.paused.is_some() {
        left.extend(["  ".into(), " PAUSED ".black().on_yellow()]);
    }
    if let Some(recorder) = &app.recorder {
        left.extend(["  ".into(), format!(" REC {} rows ", recorder.rows()).white().on_red()]);
    }
    frame.render_widget(Line::from(left), area);
    frame.render_widget(Line::from(vec![status_text(app.status), " ".into()]).right_aligned(), area);
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let keys: &[(&str, &str)] = if app.picker.is_some() {
        &[("↑↓", "choose"), ("Enter", "connect"), ("Esc", "close"), ("q", "quit")]
    } else {
        &[
            ("q", "quit"),
            ("c", "connect"),
            ("d", "disconnect"),
            ("p", "pause"),
            ("←→", "inspect"),
            ("w", "window"),
            ("r", "record"),
            ("1/2/3", "graphs"),
            ("Tab", "order"),
            ("a/b", "reset A/B"),
        ]
    };
    let spans =
        keys.iter().flat_map(|(key, action)| [format!(" {key}").bold(), Span::styled(format!(" {action} "), DIM)]);
    frame.render_widget(Line::from_iter(spans), area);
}

fn draw_sidebar(frame: &mut Frame, area: Rect, app: &App) {
    let [connection, device, log] =
        Layout::vertical([Constraint::Length(4), Constraint::Length(6), Constraint::Fill(1)]).areas(area);

    let port = app.port.as_deref().unwrap_or("no port chosen");
    let lines = vec![Line::from(status_text(app.status)), Line::styled(port, DIM)];
    frame.render_widget(Paragraph::new(lines).block(panel("Connection")), connection);

    let shunt = |index: usize| {
        app.device.as_ref().map_or(NO_VALUE.into(), |device| format!("{:.3} Ω", device.shunt_ohm[index]))
    };
    let version = app.device.as_ref().map_or(NO_VALUE.into(), |device| format!("v{}", device.version));
    let width = usize::from(device.width.saturating_sub(2));
    let rows = [
        ("Shunt A", shunt(0)),
        ("Shunt B", shunt(1)),
        ("Protocol", version),
        ("Failed reads", app.shown().failed_reads.to_string()),
    ];
    let lines: Vec<_> = rows.iter().map(|(label, value)| spread(label, value, width)).collect();
    frame.render_widget(Paragraph::new(lines).block(panel("Device")), device);

    // Newest at the bottom. Continued lines are indented, so that the times stand out.
    const TIME_WIDTH: usize = 9;
    let inner = panel("Log").inner(log);
    let width = usize::from(inner.width).saturating_sub(TIME_WIDTH).max(1);
    let mut lines = Vec::new();
    for entry in &app.log {
        let mut time = entry.time.format("%H:%M:%S ").to_string();
        for row in wrap(&entry.text, width) {
            let shown = std::mem::replace(&mut time, " ".repeat(TIME_WIDTH));
            lines.push(Line::from(vec![Span::styled(shown, DIM), row.into()]));
        }
    }
    let visible = lines.split_off(lines.len().saturating_sub(usize::from(inner.height)));
    frame.render_widget(Paragraph::new(visible).block(panel("Log")), log);
}

/// Breaks after spaces, and after `/` and `-` for paths. Only a longer piece than `width` is cut in the middle.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    for piece in text.split_inclusive([' ', '/', '-']) {
        let used = rows.last().map_or(0, |row| row.chars().count());
        if used > 0 && used + piece.trim_end().chars().count() > width {
            rows.push(String::new());
        }
        for character in piece.chars() {
            if rows.last().is_some_and(|row| row.chars().count() >= width) {
                if character == ' ' {
                    continue;
                }
                rows.push(String::new());
            }
            rows.last_mut().unwrap().push(character);
        }
    }
    rows.iter().map(|row| row.trim_end().to_owned()).filter(|row| !row.is_empty()).collect()
}

/// Label on the left, value on the right.
fn spread<'a>(label: &'a str, value: &str, width: usize) -> Line<'a> {
    let space = width.saturating_sub(label.chars().count() + value.chars().count());
    Line::from(vec![Span::styled(label, DIM), " ".repeat(space).into(), value.to_owned().bold()])
}

fn draw_main(frame: &mut Frame, area: Rect, app: &App) {
    // On a short screen the charts matter more than the toolbar.
    let toolbar_height =
        if area.height >= CARD_HEIGHT + TOOLBAR_HEIGHT + MIN_CHART_HEIGHT { TOOLBAR_HEIGHT } else { 0 };
    let [cards, toolbar, charts] =
        Layout::vertical([Constraint::Length(CARD_HEIGHT), Constraint::Length(toolbar_height), Constraint::Fill(1)])
            .areas(area);
    let readings = app.readings();
    for (index, card) in Layout::horizontal([Constraint::Fill(1); 2]).areas::<2>(cards).into_iter().enumerate() {
        draw_card(frame, card, app, index, &readings[index]);
    }
    if toolbar_height > 0 {
        draw_toolbar(frame, toolbar, app);
    }

    let mut visible: Vec<_> = QUANTITIES.iter().zip(app.charts).filter(|(_, show)| *show).map(|(it, _)| it).collect();
    if visible.is_empty() {
        let hint = Line::styled("Graphs hidden: 1 shows power, 2 current, 3 voltage", DIM).centered();
        frame.render_widget(hint, charts.centered_vertically(Constraint::Length(1)));
        return;
    }
    let first = app.first_chart % visible.len();
    visible.rotate_left(first);
    visible.truncate(usize::from(charts.height / MIN_CHART_HEIGHT).max(1));
    let areas = Layout::vertical(vec![Constraint::Fill(1); visible.len()]).split(charts);
    for (quantity, area) in visible.into_iter().zip(areas.iter()) {
        draw_chart(frame, *area, app, quantity);
    }
}

fn draw_card(frame: &mut Frame, area: Rect, app: &App, index: usize, reading: &Reading) {
    let (name, color) = CHANNELS[index];
    let samples = Line::styled(format!(" {} samples ", app.shown().count), DIM).right_aligned();
    let totals = &app.shown().totals[index];
    let elapsed = Line::styled(format!(" over {} ", duration(totals.seconds)), DIM).right_aligned();
    let block = panel(name).border_style(color).title(samples).title_bottom(elapsed);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [power, table, charge] =
        Layout::vertical([Constraint::Length(3), Constraint::Length(5), Constraint::Length(1)])
            .horizontal_margin(1)
            .areas(inner);

    // Fixed widths keep the decimal points still while the number of digits changes. A narrow card has no room for that.
    let pad = |text: String, width: usize| if inner.width >= ALIGNED_WIDTH { format!("{text:>width$}") } else { text };
    let digits = big(&pad(number(milliwatts(reading), 2), 8));
    let width = digits[0].chars().count() as u16;
    let [number_area, unit] = Layout::horizontal([Constraint::Length(width + 1), Constraint::Fill(1)]).areas(power);
    let style = Style::new().fg(color).add_modifier(Modifier::BOLD);
    frame.render_widget(Paragraph::new(digits.map(|row| Line::styled(row, style)).to_vec()), number_area);
    frame.render_widget(Paragraph::new(vec![Line::default(), Line::default(), Line::styled("mW", DIM)]), unit);

    let grid = Grid::new(usize::from(table.width));
    frame.render_widget(Paragraph::new(value_table(app, index, reading, &grid)), table);
    // "mAh" is one wider than the units above it, and may use the margin.
    let charge = Rect { width: inner.right().saturating_sub(charge.x), ..charge };
    frame.render_widget(totals_line(totals.milliamp_hours(), totals.milliwatt_hours(), &grid), charge);
}

/// The columns of the table in a card. Each cell is a right-aligned number, a space and its unit.
struct Grid {
    cell: usize,
    /// How many quantities fit. A number that is cut off would look like a different number.
    columns: usize,
}

impl Grid {
    /// Power is last: its large values fill the cell, and "V" leaves a space before them.
    const QUANTITIES: [&Quantity; 3] = [&CURRENT, &VOLTAGE, &POWER];
    const LABEL: usize = 6;
    const MIN_CELL: usize = 10;
    /// The unit and the space before it.
    const UNIT: usize = 3;

    fn new(width: usize) -> Self {
        let count = Self::QUANTITIES.len();
        let room = width.saturating_sub(Self::LABEL);
        let cell = (room / count).clamp(Self::MIN_CELL, 16);
        Self { cell, columns: (room / cell).min(count) }
    }

    fn number_width(&self) -> usize {
        self.cell - Self::UNIT
    }

    /// Where the numbers of a column end.
    fn number_end(&self, column: usize) -> usize {
        Self::LABEL + column * self.cell + self.number_width()
    }

    fn row(&self, label: &'static str, values: [Option<f64>; 3]) -> Line<'static> {
        let mut spans = vec![Span::styled(format!("{label:<width$}", width = Self::LABEL), DIM)];
        for (quantity, value) in Self::QUANTITIES.iter().zip(values).take(self.columns) {
            let roomy = quantity.unit == "V" || self.cell > Self::MIN_CELL;
            let text = number(value, if roomy { quantity.decimals } else { 1 });
            spans.push(format!("{text:>width$}", width = self.number_width()).into());
            spans.push(Span::styled(format!(" {:<2}", quantity.unit), DIM));
        }
        Line::from(spans)
    }
}

/// Now, mean, minimum and maximum of each quantity. All but the first cover the time window of the charts.
fn value_table(app: &App, channel: usize, reading: &Reading, grid: &Grid) -> Vec<Line<'static>> {
    let data = app.shown();
    let latest = data.latest().map_or(0.0, |latest| latest.at);
    // Moving in steps keeps the digits readable, like the averaging of the current value.
    let end = if app.paused.is_some() { latest } else { (latest / 0.2).floor() * 0.2 };
    let summaries = Grid::QUANTITIES.map(|quantity| data.summary(channel, quantity.of, end - app.window_s(), end));

    let mut header = " ".repeat(Grid::LABEL);
    for quantity in &Grid::QUANTITIES[..grid.columns] {
        header += &format!("{:>width$}   ", quantity.name, width = grid.number_width());
    }
    vec![
        Line::styled(header, DIM),
        grid.row("now", Grid::QUANTITIES.map(|quantity| (quantity.of)(reading))).bold(),
        grid.row("mean", summaries.map(|summary| summary.map(|s| s.mean))),
        grid.row("min", summaries.map(|summary| summary.map(|s| s.min))),
        grid.row("max", summaries.map(|summary| summary.map(|s| s.max))),
    ]
}

/// Charge in the column of current and energy in that of power.
fn totals_line(milliamp_hours: f64, milliwatt_hours: f64, grid: &Grid) -> Line<'static> {
    let (charge, energy) = (four_decimals(milliamp_hours), four_decimals(milliwatt_hours));
    if grid.columns < Grid::QUANTITIES.len() {
        return Line::from(vec![charge.bold(), Span::styled(" mAh  ", DIM), energy.bold(), Span::styled(" mWh", DIM)]);
    }
    let room = grid.number_end(0).saturating_sub(charge.len() + 1);
    let mut line =
        Line::from(vec![Span::styled(format!("{:<room$} ", "Charge"), DIM), charge.bold(), Span::styled(" mAh", DIM)]);
    let room = grid.number_end(2).saturating_sub(line.width() + energy.len() + 1);
    line.push_span(Span::styled(format!("{:>room$} ", "Energy"), DIM));
    line.push_span(energy.bold());
    line.push_span(Span::styled(" mWh", DIM));
    line
}

/// Up to four decimals, fewer for large values so that the width stays the same up to 9999.
fn four_decimals(value: f64) -> String {
    let decimals = match value.abs() {
        ..10.0 => 4,
        ..100.0 => 3,
        ..1000.0 => 2,
        _ => 1,
    };
    number(Some(value), decimals)
}

fn duration(seconds: f64) -> String {
    let seconds = seconds as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes:02}:{seconds:02}") }
}

/// Digits three rows tall.
fn big(text: &str) -> [String; 3] {
    let mut rows = [const { String::new() }; 3];
    for (position, character) in text.chars().enumerate() {
        let glyph = match character {
            '0' => ["█▀█", "█ █", "▀▀▀"],
            '1' => ["▀█ ", " █ ", "▀▀▀"],
            '2' => ["▀▀█", "█▀▀", "▀▀▀"],
            '3' => ["▀▀█", " ▀█", "▀▀▀"],
            '4' => ["█ █", "▀▀█", "  ▀"],
            '5' => ["█▀▀", "▀▀█", "▀▀▀"],
            '6' => ["█▀▀", "█▀█", "▀▀▀"],
            '7' => ["▀▀█", "  █", "  ▀"],
            '8' => ["█▀█", "█▀█", "▀▀▀"],
            '9' => ["█▀█", "▀▀█", "▀▀▀"],
            '-' => ["   ", "▀▀▀", "   "],
            '.' => [" ", " ", "▀"],
            ' ' => ["   "; 3],
            _ => ["?", "?", "?"],
        };
        for (row, part) in rows.iter_mut().zip(glyph) {
            if position > 0 {
                row.push(' ');
            }
            row.push_str(part);
        }
    }
    rows
}

fn draw_toolbar(frame: &mut Frame, area: Rect, app: &App) {
    let mut block = panel("Capture");
    if let Some(recorder) = &app.recorder {
        let name = format!(" {} ", file_name(recorder.path()));
        block = block.title_bottom(Line::styled(name, Color::Red).right_aligned());
    }
    let inner = block.inner(area).inner(Margin::new(1, 0));
    frame.render_widget(block, area);

    let view = match (&app.paused, app.cursor_sample()) {
        (Some(paused), Some(sample)) => {
            let latest = paused.measurements.latest().map_or(sample.at, |latest| latest.at);
            format!("paused {:>6.2} s", sample.at - latest).yellow()
        }
        _ => "live".bold(),
    };
    let age = match app.since_last_sample() {
        Some(age) => format!("{:>7} ms ago", age.as_millis()),
        None => format!("{NO_VALUE:>7}"),
    };
    let errors = format!("{:>5}", app.crc_errors());
    let recording = match &app.recorder {
        Some(recorder) => format!("{:>7} rows", recorder.rows()).red(),
        None => format!("{:>7}", "off").bold(),
    };
    // Column width, label width, and the two rows. Fixed, so that nothing moves when a value changes.
    let columns = [
        (26, 8, [("Window", format!("{} s", app.window_s()).bold()), ("View", view)]),
        (
            24,
            12,
            [
                ("Rate", format!("{:>5.1} Hz", app.rate()).bold()),
                ("CRC errors", if app.crc_errors() == 0 { errors.bold() } else { errors.yellow() }),
            ],
        ),
        (26, 12, [("Last sample", age.bold()), ("Recording", recording)]),
    ];
    let mut x = inner.x;
    for (width, label_width, rows) in columns {
        if x + width > inner.right() {
            break;
        }
        let lines =
            rows.map(|(label, value)| Line::from(vec![Span::styled(format!("{label:<label_width$}"), DIM), value]));
        frame.render_widget(Paragraph::new(lines.to_vec()), Rect { x, width, ..inner });
        x += width;
    }
}

fn draw_chart(frame: &mut Frame, area: Rect, app: &App, quantity: &Quantity) {
    let data = app.shown();
    let end = data.latest().map_or(0.0, |latest| latest.at);
    let start = end - app.window_s();
    let columns = usize::from(area.width) * 2; // Braille has two dots per cell.

    let lines: Vec<(Color, Vec<Part>)> = CHANNELS
        .iter()
        .enumerate()
        .map(|(index, (_, color))| (*color, trace(data, index, quantity.of, start, end, columns)))
        .collect();
    let values = || lines.iter().flat_map(|(_, parts)| parts.iter().flatten().map(|point| point.1));
    let (low, high) = scale(values().fold(0.0, f64::min), values().fold(0.0, f64::max), quantity.min_scale);

    // At the cursor, say what the values are.
    let sample = app.cursor_sample();
    let legend = CHANNELS.iter().enumerate().flat_map(|(index, (name, color))| {
        let value = sample.map_or(String::new(), |sample| {
            format!(" {}", number((quantity.of)(&sample.channels[index]), quantity.decimals))
        });
        [Span::styled(format!(" ● {}{value}", &name[8..]), *color)]
    });
    let legend = Line::from_iter(legend.chain([" ".into()])).right_aligned();

    let mut datasets: Vec<_> = lines
        .iter()
        .flat_map(|(color, parts)| {
            parts.iter().map(|part| {
                Dataset::default().marker(Marker::Braille).graph_type(GraphType::Line).style(*color).data(part)
            })
        })
        .collect();
    let cursor = app.paused.as_ref().map(|paused| [(paused.cursor, low), (paused.cursor, high)]);
    if let Some(cursor) = &cursor {
        datasets
            .insert(0, Dataset::default().marker(Marker::Braille).graph_type(GraphType::Line).style(DIM).data(cursor));
    }

    let axis_decimals = if high - low >= 100.0 {
        0
    } else if high - low >= 10.0 {
        1
    } else {
        2
    };
    let y_labels = [low, (low + high) / 2.0, high].map(|value| format!("{:>7}", number(Some(value), axis_decimals)));
    let window = app.window_s();
    let x_labels = [format!("-{window} s"), format!("-{} s", window / 2.0), "now".into()];
    let title = format!("{} ({})", quantity.name, quantity.unit);
    let chart = Chart::new(datasets)
        .block(panel(&title).title(legend))
        .x_axis(Axis::default().bounds([start, end]).labels(x_labels).style(DIM).labels_alignment(Alignment::Center))
        .y_axis(Axis::default().bounds([low, high]).labels(y_labels).style(DIM))
        .legend_position(None);
    frame.render_widget(chart, area);
}

/// One channel's line, in pieces where data is missing. Keeps the lowest and highest value of every column, so a
/// single-sample spike is always visible.
fn trace(
    data: &Measurements,
    channel: usize,
    of: fn(&Reading) -> Option<f64>,
    start: f64,
    end: f64,
    columns: usize,
) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut previous = None;
    let mut column = usize::MAX;
    let mut extremes: Option<[Point; 2]> = None;
    let put = |parts: &mut Vec<Part>, extremes: &mut Option<[Point; 2]>| {
        if let (Some(mut points), Some(part)) = (extremes.take(), parts.last_mut()) {
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            part.extend(points);
        }
    };
    for sample in data.between(start, end) {
        // A failed read is only one missing point; the line continues across it.
        let Some(value) = of(&sample.channels[channel]) else { continue };
        let broken = previous.is_none_or(|previous| !connected(previous, sample));
        previous = Some(sample);
        let this_column = ((sample.at - start) / (end - start) * columns as f64) as usize;
        if broken || this_column != column {
            put(&mut parts, &mut extremes);
            column = this_column;
        }
        if broken {
            parts.push(Vec::new());
        }
        let point = (sample.at, value);
        extremes = Some(match extremes {
            None => [point, point],
            Some([low, high]) => [if value < low.1 { point } else { low }, if value > high.1 { point } else { high }],
        });
    }
    put(&mut parts, &mut extremes);
    parts
}

/// Round axis limits that include zero.
fn scale(low: f64, high: f64, min_scale: f64) -> (f64, f64) {
    let round = |value: f64| {
        let magnitude = 10f64.powf(value.log10().floor());
        [1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 15.0]
            .map(|step| step * magnitude)
            .into_iter()
            .find(|limit| *limit >= value * 1.02)
            .unwrap_or(value * 1.1)
    };
    let top = round(high.max(min_scale));
    (if low < -min_scale { -round(-low) } else { 0.0 }, top)
}

fn draw_picker(frame: &mut Frame, app: &App) {
    let Some(picker) = &app.picker else { return };
    let height = picker.ports.len().clamp(2, 10) as u16 + 2;
    let area = frame.area().centered(Constraint::Length(60), Constraint::Length(height));
    frame.render_widget(Clear, area);
    let block = panel("Choose a serial port").border_style(Color::Cyan);
    if picker.ports.is_empty() {
        let text = "No serial ports found. Plug the board in; this list updates itself.";
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }).block(block), area);
        return;
    }
    let items = picker
        .ports
        .iter()
        .map(|port| Line::from(vec![format!(" {}  ", port.path).bold(), Span::styled(port.description.as_str(), DIM)]));
    let list = List::new(items).block(block).highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    frame.render_stateful_widget(list, area, &mut ListState::default().with_selected(Some(picker.selected)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Update;
    use crate::protocol::RawSample;
    use crate::session::Event;
    use ratatui::crossterm::event::KeyCode;
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::Instant;

    fn measurements(samples: impl Iterator<Item = (u32, f32)>) -> Measurements {
        let mut data = Measurements::default();
        data.start([0.05; 2]);
        for (device_ms, amps) in samples {
            let raw = RawSample { bus_v: [5.0; 2], shunt_v: [amps * 0.05; 2], device_ms };
            data.add(raw, Instant::now());
        }
        data
    }

    #[test]
    fn a_single_sample_spike_survives_downsampling() {
        let data = measurements((0..3000).map(|n| (n * 10, if n == 1234 { 0.5 } else { 0.05 })));
        let parts = trace(&data, 0, milliamps, 0.0, 29.99, 100);
        assert_eq!(parts.len(), 1);
        assert!(parts[0].len() <= 202);
        assert!(parts[0].iter().any(|point| (point.1 - 500.0).abs() < 0.1));
        assert!(parts[0].is_sorted_by(|a, b| a.0 <= b.0));
    }

    #[test]
    fn a_gap_splits_the_line() {
        let data = measurements((0..300).filter(|n| !(100..170).contains(n)).map(|n| (n * 10, 0.05)));
        assert_eq!(trace(&data, 0, milliamps, 0.0, 2.99, 100).len(), 2);
    }

    #[test]
    fn scales_are_round_and_contain_the_data() {
        assert_eq!(scale(0.0, 250.0, 1.0), (0.0, 300.0));
        assert_eq!(scale(0.0, 0.0, 1.0), (0.0, 1.5));
        assert_eq!(scale(-100.0, 3200.0, 1.0), (-150.0, 4000.0));
        assert_eq!(scale(-0.8, 30.0, 1.0), (0.0, 40.0));
        assert_eq!(scale(-99.9, 0.0, 1.0), (-150.0, 1.5));
    }

    #[test]
    fn numbers_never_show_negative_zero() {
        assert_eq!(number(Some(-0.001), 2), "0.00");
        assert_eq!(number(Some(-0.8), 2), "-0.80");
        assert_eq!(number(None, 2), "--");
    }

    #[test]
    fn decimal_points_stay_in_place() {
        // Where each row's text ends must not depend on the values.
        let ends = |amps: f64| {
            let app = App::new(None, std::env::temp_dir());
            let reading = Reading { volts: Some(5.0), amps: Some(amps) };
            let mut terminal = Terminal::new(TestBackend::new(40, CARD_HEIGHT)).unwrap();
            terminal.draw(|frame| draw_card(frame, frame.area(), &app, 0, &reading)).unwrap();
            let buffer = terminal.backend().buffer();
            // The big number, then current and power in the "now" row of the table.
            [(3, 39), (5, 19), (5, 39)]
                .map(|(y, right)| (1..right).rev().find(|x| buffer[(*x, y)].symbol() != " ").unwrap())
        };
        for amps in [0.0, 0.0199, 0.0201, 0.199, 0.201, 1.99, 2.01, 3.2, -0.1] {
            assert_eq!(ends(amps), ends(0.05), "{amps} A");
        }
    }

    #[test]
    fn wraps_between_words_and_path_parts() {
        assert_eq!(wrap("Connecting to ttyACM0", 21), ["Connecting to ttyACM0"]);
        assert_eq!(
            wrap("Saved 1401 rows to powerbread-20261222-175909.csv", 21),
            ["Saved 1401 rows to", "powerbread-20261222-", "175909.csv"]
        );
        assert_eq!(wrap("abcdefgh ij", 5), ["abcde", "fgh", "ij"]);
        assert_eq!(wrap("abcde fg", 5), ["abcde", "fg"]);
    }

    #[test]
    fn charge_and_energy_line_up_with_the_table() {
        for width in [36, 39, 50, 80] {
            let grid = Grid::new(width);
            for (charge, energy) in [(0.0, 0.0), (12.5, 8000.0)] {
                let line = totals_line(charge, energy, &grid).to_string();
                assert!(line[grid.number_end(0)..].starts_with(" mAh"), "{width}: {line}");
                assert!(line[grid.number_end(2)..].starts_with(" mWh"), "{width}: {line}");
                assert!(line.starts_with("Charge ") && line.contains(" Energy ") && line.len() <= width + 1, "{line}");
            }
        }
    }

    #[test]
    fn the_last_column_of_the_toolbar_fits_80_columns() {
        let app = App::new(None, std::env::temp_dir());
        let mut terminal = Terminal::new(TestBackend::new(80, TOOLBAR_HEIGHT)).unwrap();
        terminal.draw(|frame| draw_toolbar(frame, frame.area(), &app)).unwrap();
        assert!(terminal.backend().to_string().contains("Recording"));
    }

    #[test]
    fn number_keys_toggle_their_graph() {
        let mut app = App::new(None, std::env::temp_dir());
        app.picker = None;
        let mut titles_after = |keys: &str| {
            keys.chars().for_each(|key| app.key(KeyCode::Char(key).into()));
            let mut terminal = Terminal::new(TestBackend::new(100, 50)).unwrap();
            terminal.draw(|frame| draw(frame, &app)).unwrap();
            let screen = terminal.backend().to_string();
            ["Power (mW)", "Current (mA)", "Voltage (V)"].map(|title| screen.contains(title))
        };
        assert_eq!(titles_after(""), [true, true, true]);
        assert_eq!(titles_after("1"), [false, true, true]);
        assert_eq!(titles_after("2"), [false, false, true]);
        assert_eq!(titles_after("3"), [false, false, false]);
        assert_eq!(titles_after("2"), [false, true, false]);
        assert_eq!(titles_after("13"), [true, true, true]);
    }

    #[test]
    fn draws_at_any_size() {
        let mut app = App::new(None, std::env::temp_dir());
        for step in 0..3 {
            for (width, height) in [(1, 1), (20, 5), (40, 12), (80, 24), (120, 40), (250, 80)] {
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal.draw(|frame| draw(frame, &app)).unwrap();
            }
            if step == 0 {
                app.picker = None;
                app.apply(Update::Session(Event::Started { shunt_ohm: [0.05; 2], version: 1 }, Instant::now()));
                for n in 0..500 {
                    let raw = RawSample { bus_v: [5.0, 65.528], shunt_v: [0.0025; 2], device_ms: n * 10 };
                    app.apply(Update::Session(Event::Sample(raw), Instant::now()));
                }
            } else {
                app.key(KeyCode::Left.into());
            }
        }
    }
}
