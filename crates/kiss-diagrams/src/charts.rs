//! The kinds that plot numbers: `quadrantChart`, `sankey` and `xychart`.

use crate::Result;
use crate::canvas::Canvas;
use crate::glyphs::{ACROSS, CROSS, ROUND, UPRIGHT};
use crate::text::{
    char_width, ellipsis, first_word, is_description, padded, rising, split_header, unquote, width,
};

struct Point<'a> {
    name: &'a str,
    x: f64,
    y: f64,
}

/// Rows of the plot, without the arrow heads above and below it.
const QUADRANT_ROWS: usize = 20;

pub fn draw_quadrants(source: &str, budget: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`quadrantChart`")?;
    if !head.eq_ignore_ascii_case("quadrantChart") {
        refuse!("expected `quadrantChart` header, got {head:?}");
    }
    let mut title = None;
    // The names at the low and the high end of each axis.
    let mut axes = [None; 2];
    let mut names = [""; 4];
    let mut points = Vec::new();
    for line in lines.into_iter().filter(|line| !is_description(line)) {
        let Some((word, rest)) = line.split_once(' ') else {
            continue;
        };
        let ends = || match rest.split_once(" --> ") {
            Some((low, high)) => (low.trim(), high.trim()),
            None => ("", rest.trim()),
        };
        match word {
            "title" => title = Some(rest.trim()),
            "x-axis" => axes[0] = Some(ends()),
            "y-axis" => axes[1] = Some(ends()),
            "quadrant-1" => names[0] = rest.trim(),
            "quadrant-2" => names[1] = rest.trim(),
            "quadrant-3" => names[2] = rest.trim(),
            "quadrant-4" => names[3] = rest.trim(),
            _ => points.extend(read_point(line)?),
        }
    }

    let width = budget.max(30);
    let center = width / 2;
    let indented = |text: &str| {
        let indent = center.saturating_sub(self::width(text) / 2);
        " ".repeat(indent) + text
    };
    let mut out = String::new();
    if let Some(title) = title {
        out += &format!("{}\n\n", indented(title));
    }
    if let Some((_, high)) = axes[1] {
        out += &format!("{}\n", indented(high));
    }
    let mut c = Canvas::new(width, QUADRANT_ROWS + 2)?;
    let middle = QUADRANT_ROWS / 2 + 1;
    c.put(0, center, '^');
    for row in 1..=QUADRANT_ROWS {
        c.put(row, center, UPRIGHT);
    }
    c.put(QUADRANT_ROWS + 1, center, 'v');
    c.line(middle, 0, width - 1, ACROSS, ACROSS);
    c.put(middle, center, CROSS);
    let left = |name: &str| (center - 2).saturating_sub(self::width(name));
    c.write(1, center + 2, names[0]);
    c.write(1, left(names[1]), names[1]);
    c.write(QUADRANT_ROWS, left(names[2]), names[2]);
    c.write(QUADRANT_ROWS, center + 2, names[3]);

    for point in &points {
        c.put(point.row(), point.col(width), '·');
    }
    // From right to left, so that a label can use the space before its point. The bits of floats
    // that are not negative sort like the floats; adding 0 turns -0 into 0.
    let keys = points.iter().map(|p| !(p.x + 0.0).to_bits() as usize);
    for point in rising(keys).map(|i| &points[i]) {
        let Point { name, x, y } = point;
        let (row, col) = (point.row(), point.col(width));
        let label = format!(" {name} ({x:.2},{y:.2})");
        let cells = self::width(&label);
        if col + 1 + cells <= width && is_plain(&c, row, col + 1, cells) {
            c.write(row, col + 1, &label);
        } else if cells < col && is_plain(&c, row, col - cells, cells) {
            c.write(row, col - cells, &label);
        } else if width > col + 2 {
            c.write(row, col + 1, &ellipsis(&label, width - col - 2));
        }
    }
    if let Some((low, high)) = axes[0] {
        c.write(middle, 0, low);
        c.write(middle, width.saturating_sub(self::width(high)), high);
    }
    out += &c.text();
    if let Some((low, _)) = axes[1] {
        out += &format!("\n{}", indented(low));
    }
    Ok(out)
}

/// Reads `name: [x, y]` with numbers from 0 to 1. Other lines are left out.
fn read_point(line: &str) -> Result<Option<Point<'_>>> {
    let Some((name, rest)) = line.split_once(": [") else {
        return Ok(None);
    };
    let name = name.trim();
    if name.is_empty() {
        refuse!("point name is empty in {line:?}");
    }
    let Some((inner, _)) = rest.split_once(']') else {
        refuse!("malformed point syntax — missing `]` in {line:?}");
    };
    let Some((x, y)) = inner.split_once(',') else {
        refuse!("malformed point syntax — expected `x, y` inside brackets in {line:?}");
    };
    let Ok(x_value) = x.trim().parse::<f64>() else {
        refuse!("invalid x coordinate {x:?} in {line:?}");
    };
    let Ok(y_value) = y.trim().parse::<f64>() else {
        refuse!("invalid y coordinate {y:?} in {line:?}");
    };
    for (axis, value) in [("x", x_value), ("y", y_value)] {
        if !(0.0..=1.0).contains(&value) {
            refuse!("{axis} coordinate {value} is outside [0, 1] in {line:?}");
        }
    }
    Ok(Some(Point {
        name,
        x: x_value,
        y: y_value,
    }))
}

impl Point<'_> {
    fn col(&self, width: usize) -> usize {
        let center = width / 2;
        if self.x < 0.5 {
            return (self.x / 0.5 * (center - 1) as f64) as usize;
        }
        let room = width.saturating_sub(center + 3);
        center + 2 + ((self.x - 0.5) / 0.5 * room as f64) as usize
    }

    /// Eight rows above the middle and eight below, with one free row next to the names.
    fn row(&self) -> usize {
        if self.y >= 0.5 {
            2 + ((1.0 - self.y) / 0.5 * 7.0) as usize
        } else {
            12 + ((0.5 - self.y) / 0.5 * 7.0) as usize
        }
    }
}

/// Whether only lines and points are in a part of a row. The letter `v` counts as an arrow head.
fn is_plain(c: &Canvas, row: usize, col: usize, cells: usize) -> bool {
    let is_plain = |glyph| matches!(glyph, ' ' | UPRIGHT | ACROSS | CROSS | '^' | 'v' | '·');
    (col..(col + cells).min(c.width)).all(|col| is_plain(c.get(row, col)))
}

struct Flow<'a> {
    from: &'a str,
    to: &'a str,
    value: f64,
}

pub fn draw_sankey(source: &str, budget: usize) -> Result<String> {
    let lines = source
        .lines()
        .map(|line| sankey_parts(line, "%%")[0].trim());
    let mut lines = lines.filter(|line| !line.is_empty());
    let Some(head) = lines.next() else {
        refuse!("missing `sankey-beta` header line");
    };
    if !matches!(
        &*first_word(head).to_ascii_lowercase(),
        "sankey-beta" | "sankey"
    ) {
        refuse!("expected `sankey-beta` header, got {head:?}");
    }
    let flows = lines.filter(|line| !is_description(line)).map(read_flow);
    let flows: Vec<Flow> = flows.collect::<Result<_>>()?;
    if flows.is_empty() {
        return Ok("(empty sankey diagram)".into());
    }
    let width = budget.max(20);
    let largest = flows.iter().map(|flow| flow.value).fold(0.0, f64::max);
    let digits = flows.iter().map(|flow| format!("{:.1}", flow.value).len());
    let digits = digits.max().unwrap_or(0);
    let room = width.saturating_sub(digits + 8).min(33);
    let mut out = String::new();
    let sources = crate::flow::group_by_key(flows.iter().map(|flow| flow.from));
    for (i, group) in sources.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let total = group.iter().fold(0.0, |total, &i| total + flows[i].value);
        let head = format!("{}  (total: {total:.1})", flows[group[0]].from);
        out += &format!("{}\n", clipped(&head, width));
        for flow in group.iter().map(|&i| &flows[i]) {
            // Blocks can fill a cell in eighths.
            let eighths = (flow.value / largest * (room * 8) as f64) as usize;
            let eighths = eighths.min(room * 8);
            let mut bar = "█".repeat(eighths / 8);
            bar += ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"][eighths % 8];
            let to = clipped(flow.to, width.saturating_sub(room + digits + 8));
            let bar = padded(&bar, room);
            out += &format!("  {bar} [{:>digits$.1}] ► {to}\n", flow.value);
        }
    }
    Ok(out)
}

/// `text` in `cells` cells, with `…` at its end if it was longer. Control characters count nothing
/// here.
fn clipped(text: &str, cells: usize) -> String {
    if cells == 0 {
        return String::new();
    }
    if width(text) <= cells {
        return text.to_owned();
    }
    let mut used = 0;
    let fits = text.chars().take_while(|&c| {
        used += char_width(c);
        used < cells
    });
    fits.chain(['…']).collect()
}

/// The parts of `line` between `mark`s that are not in single or double quotes.
fn sankey_parts<'a>(line: &'a str, mark: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut quote = None;
    let mut from = 0;
    for (at, c) in line.char_indices() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if quote.is_none() && at >= from && line[at..].starts_with(mark) {
            parts.push(&line[from..at]);
            from = at + mark.len();
        }
    }
    parts.push(&line[from..]);
    parts
}

/// Reads `source,target,value`, where names can be in quotes.
fn read_flow(line: &str) -> Result<Flow<'_>> {
    let parts = sankey_parts(line, ",");
    let [from, to, value] = parts[..] else {
        let count = parts.len();
        refuse!("expected 3 CSV fields (source,target,value), got {count} in {line:?}");
    };
    let (from, to, value) = (without_quotes(from), without_quotes(to), value.trim());
    if from.is_empty() {
        refuse!("source field is empty in {line:?}");
    }
    if to.is_empty() {
        refuse!("target field is empty in {line:?}");
    }
    let Ok(number) = value.parse::<f64>() else {
        refuse!("invalid numeric value {value:?} in {line:?}");
    };
    if !number.is_finite() {
        refuse!("value must be finite, got {number} in {line:?}");
    }
    if number <= 0.0 {
        refuse!("value must be positive (got {number}) in {line:?}");
    }
    Ok(Flow {
        from,
        to,
        value: number,
    })
}

fn without_quotes(name: &str) -> &str {
    let name = name.trim();
    let mut quotes = ['\'', '"'].into_iter();
    let inner = quotes.find_map(|quote| name.strip_prefix(quote)?.strip_suffix(quote));
    inner.map_or(name, str::trim)
}

/// Rows of an `xychart` above its axis.
const CHART_ROWS: usize = 20;

struct Axis<'a> {
    label: Option<&'a str>,
    low: f64,
    high: f64,
}

pub fn draw_xy(source: &str, budget: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`xychart-beta`")?;
    if !matches!(
        &*first_word(head).to_ascii_lowercase(),
        "xychart-beta" | "xychart"
    ) {
        refuse!("expected `xychart-beta` header, got {head:?}");
    }
    let mut title = None;
    let mut y = Axis {
        label: None,
        low: 0.0,
        high: 0.0,
    };
    let mut x = None;
    let mut names = Vec::new();
    let mut bars = Vec::new();
    let mut points = Vec::new();
    for line in lines.into_iter().filter(|line| !is_description(line)) {
        let Some((word, rest)) = line.split_once(' ') else {
            continue;
        };
        let rest = rest.trim();
        match word {
            "title" => title = Some(unquote(rest).to_owned()),
            "x-axis" if rest.starts_with('[') => {
                let list = list_items(rest)?;
                names = list.map(|name| unquote(name).to_owned()).collect();
                x = None;
            }
            "x-axis" => {
                names.clear();
                x = Some(Axis::parse(rest)?);
            }
            "y-axis" => y = Axis::parse(rest)?,
            "bar" => bars = read_values(rest)?,
            "line" => points = read_values(rest)?,
            _ => {}
        }
    }
    for (kind, count) in [("bar", bars.len()), ("line", points.len())] {
        let labels = names.len();
        if labels > 0 && count > 0 && count != labels {
            refuse!("{kind} series has {count} values but x-axis has {labels} labels");
        }
    }
    if y.low.is_nan() || y.high.is_nan() {
        refuse!("the y-axis range is not a number; write it as `y-axis 0 --> 10`");
    }

    let counts = [bars.len(), points.len(), names.len()];
    let count = counts.into_iter().find(|&count| count > 0).unwrap_or(0);
    // Every fifth row has a number. The ends are exact; the formula can miss them by a rounding
    // error, and the crate gives these room, too.
    let value = |i: usize| y.high - i as f64 * 5.0 / 20.0 * (y.high - y.low);
    let mut ticks = [0, 1, 2, 3, 4].map(|i| tick_text(value(i)));
    let middle = tick_text((y.low + y.high) / 2.0).len();
    let tick_cells = ticks.iter().map(String::len).max().unwrap_or(0).max(middle);
    ticks[0] = tick_text(y.high);
    ticks[4] = tick_text(y.low);
    let tick_cells = tick_cells.max(ticks[0].len()).max(ticks[4].len());
    let room = budget.max(30).saturating_sub(tick_cells + 2);
    let step = match room.checked_div(count) {
        Some(step) if room > 0 => step.max(2),
        _ => 3,
    };
    let mut c = Canvas::new(room.min(count * step) + 1, CHART_ROWS + 1)?;
    for (i, &bar) in bars.iter().enumerate() {
        for row in y.row(bar)..CHART_ROWS {
            for col in i * step..(i + 1) * step - 1 {
                c.put(row, col, '█');
            }
        }
    }
    let places = points.iter().enumerate();
    let places: Vec<(usize, usize)> = places
        .map(|(i, &point)| (y.row(point), i * step + step / 2))
        .collect();
    for pair in places.windows(2) {
        draw_chart_line(&mut c, pair[0], pair[1]);
    }
    for &(row, col) in &places {
        c.put(row, col, '●');
    }

    let mut out = String::new();
    if let Some(title) = title {
        out += &format!("{title}\n\n");
    }
    if let Some(label) = y.label {
        out += &format!("{label}\n");
    }
    for row in 0..=CHART_ROWS {
        let tick = if row % 5 == 0 { &ticks[row / 5] } else { "" };
        out += &format!("{tick:>tick_cells$} ┤{}\n", c.row(row));
    }
    out += &" ".repeat(tick_cells + 1);
    out.push('└');
    out += &vec!["─".repeat(step - 1); count].join("┬");
    if count > 0 {
        out.push('─');
    }
    out.push('\n');
    if let Some(axis) = x {
        // A numeric axis names only its ends.
        names = vec![String::new(); count];
        if let Some(last) = names.last_mut() {
            *last = tick_text(axis.high);
            names[0] = tick_text(axis.low);
        }
    }
    if names.is_empty() {
        return Ok(out);
    }
    out += &" ".repeat(tick_cells + 2);
    let cells = names.iter().map(|name| width(name)).max().unwrap_or(0);
    let free = step.saturating_sub(cells);
    for (i, name) in names.iter().enumerate() {
        out += &" ".repeat(free / 2);
        out += &padded(name, cells);
        if i + 1 < names.len() {
            out += &" ".repeat(free - free / 2);
        }
    }
    Ok(out)
}

/// A number on an axis: whole, or with one digit after the point.
fn tick_text(value: f64) -> String {
    if value.fract() == 0.0 {
        (value as i64).to_string()
    } else {
        format!("{value:.1}")
    }
}

/// The line from one point to the next: across in the upper of the two rows, then down or up.
fn draw_chart_line(c: &mut Canvas, (from, left): (usize, usize), (to, right): (usize, usize)) {
    let top = from.min(to);
    let mut line = |row, col, glyph| {
        if c.get(row, col) == ' ' {
            c.put(row, col, glyph);
        }
    };
    for col in left + 1..right {
        line(top, col, ACROSS);
    }
    if from == to {
        return;
    }
    let (col, start, end) = if from < to {
        (right, ROUND[1], ROUND[2])
    } else {
        (left, ROUND[0], ROUND[3])
    };
    for row in top + 1..from.max(to) {
        line(row, col, UPRIGHT);
    }
    c.put(top, col, start);
    c.put(from.max(to), col, end);
}

impl<'a> Axis<'a> {
    /// Reads `"label" low --> high`, where the label can be missing.
    fn parse(text: &'a str) -> Result<Axis<'a>> {
        let mut label = None;
        let mut rest = text;
        if let Some(quoted) = text.strip_prefix('"') {
            let Some((name, after)) = quoted.split_once('"') else {
                refuse!("unclosed quote in axis definition {text:?}");
            };
            label = Some(name);
            rest = after.trim();
        }
        let Some((low, high)) = rest.split_once(" --> ") else {
            refuse!("expected `<min> --> <max>` in axis definition, got {rest:?}");
        };
        let Ok(low_value) = low.trim().parse::<f64>() else {
            refuse!("invalid axis min value {low:?}");
        };
        let Ok(high_value) = high.trim().parse::<f64>() else {
            refuse!("invalid axis max value {high:?}");
        };
        if low_value >= high_value {
            refuse!("axis min ({low_value}) must be less than max ({high_value})");
        }
        Ok(Axis {
            label,
            low: low_value,
            high: high_value,
        })
    }

    fn row(&self, value: f64) -> usize {
        if self.high <= self.low {
            return CHART_ROWS;
        }
        let share = (self.high - value.clamp(self.low, self.high)) / (self.high - self.low);
        (share * CHART_ROWS as f64).round() as usize
    }
}

/// The trimmed items of `[a, b, c]`.
fn list_items(text: &str) -> Result<impl Iterator<Item = &str>> {
    let Some(open) = text.find('[') else {
        refuse!("expected `[` in list {text:?}");
    };
    let Some(close) = text.rfind(']') else {
        refuse!("expected `]` in list {text:?}");
    };
    if close <= open {
        refuse!("malformed bracket list {text:?}");
    }
    let list = &text[open + 1..close];
    let is_empty = list.trim().is_empty();
    Ok(list.split(',').map(str::trim).filter(move |_| !is_empty))
}

fn read_values(text: &str) -> Result<Vec<f64>> {
    let read = |(i, item): (usize, &str)| -> Result<f64> {
        let Ok(value) = item.parse() else {
            refuse!("invalid numeric value at index {i}: {item:?}");
        };
        Ok(value)
    };
    list_items(text)?.enumerate().map(read).collect()
}
