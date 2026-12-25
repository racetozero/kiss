//! The kinds that are drawn line by line: `pie`, `journey`, `timeline` and `mindmap`.

use crate::Result;
use crate::text::{
    after_keyword, is_description, padded, shortened, split_header, split_word, width,
    without_comment,
};

struct Slice<'a> {
    label: &'a str,
    value: f64,
}

pub fn draw_pie(source: &str, width: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`pie`")?;
    let (word, rest) = split_word(head);
    if !word.eq_ignore_ascii_case("pie") {
        refuse!("expected `pie` header, got {word:?}");
    }
    let (mut word, mut title) = split_word(rest);
    let show_data = word.eq_ignore_ascii_case("showData");
    if show_data {
        (word, title) = split_word(title);
    }
    if !word.is_empty() && !word.eq_ignore_ascii_case("title") {
        refuse!("unexpected token after `pie` header: {word:?}");
    }
    let slices: Vec<Slice> = lines.into_iter().map(read_slice).collect::<Result<_>>()?;
    if slices.is_empty() {
        refuse!("pie chart must have at least one slice");
    }

    let total: f64 = slices.iter().map(|slice| slice.value).sum();
    let labels = slices.iter().map(|slice| self::width(slice.label));
    let label_cells = labels.max().unwrap_or(0);
    let values = slices.iter().map(|slice| match show_data {
        true => format!("({})", short_number(slice.value)),
        false => String::new(),
    });
    let values: Vec<String> = values.collect();
    let value_cells = values.iter().map(String::len).max().unwrap_or(0);
    let chrome = label_cells + 10 + if show_data { value_cells + 2 } else { 0 };
    let bar = width.saturating_sub(chrome).max(10);
    let mut out = String::new();
    if !title.is_empty() {
        let indent = (chrome + bar).saturating_sub(self::width(title)) / 2;
        out += &format!("{}{title}\n\n", " ".repeat(indent));
    }
    for (slice, value) in slices.iter().zip(&values) {
        let share = slice.value / total;
        let filled = ((share * bar as f64).round() as usize).min(bar);
        out += &padded(slice.label, label_cells);
        out += "  ";
        out += &"█".repeat(filled);
        out += &"░".repeat(bar - filled);
        out += &format!("  {:>5.1}%", share * 100.0);
        if show_data {
            out += &format!("  {value:>value_cells$}");
        }
        out.push('\n');
    }
    Ok(out)
}

/// A value for people: whole, or with up to six digits after the point.
fn short_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{value:.0}");
    }
    let text = format!("{value:.6}");
    let short = text.trim_end_matches('0');
    if short.ends_with('.') {
        format!("{short}0")
    } else {
        short.to_owned()
    }
}

/// Reads `"label" : value`.
fn read_slice(line: &str) -> Result<Slice<'_>> {
    let Some(rest) = line.strip_prefix('"') else {
        refuse!("pie slice must start with a quoted label: {line:?}");
    };
    let Some((label, after)) = rest.split_once('"') else {
        refuse!("pie slice label is missing closing quote: {line:?}");
    };
    let Some(text) = after.trim_start().strip_prefix(':').map(str::trim) else {
        refuse!("pie slice missing `:` between label and value: {line:?}");
    };
    let Ok(value) = text.parse::<f64>() else {
        refuse!("pie slice value is not numeric: {text:?} in {line:?}");
    };
    if !value.is_finite() || value <= 0.0 {
        refuse!("pie slice value must be a positive finite number: {value} in {line:?}");
    }
    Ok(Slice { label, value })
}

/// Tasks under a name, which can be missing.
struct Section<'a, T> {
    name: &'a str,
    items: Vec<T>,
}

/// Adds an item to the last section, or to a first one without a name.
fn push_item<T>(sections: &mut Vec<Section<'_, T>>, item: T) {
    if let Some(section) = sections.last_mut() {
        section.items.push(item);
    } else {
        sections.push(Section {
            name: "",
            items: vec![item],
        });
    }
}

struct Visit<'a> {
    title: &'a str,
    score: usize,
    actors: String,
}

pub fn draw_journey(source: &str) -> Result<String> {
    let (head, lines) = split_header(source, "`journey`")?;
    if !head.eq_ignore_ascii_case("journey") {
        refuse!("expected `journey` header, got {head:?}");
    }
    let mut out = String::new();
    let mut sections = Vec::new();
    for line in lines {
        if let Some(title) = after_keyword(line, "title") {
            out = format!("Journey: {title}\n");
        } else if let Some(name) = after_keyword(line, "section") {
            sections.push(Section {
                name,
                items: Vec::new(),
            });
        } else {
            push_item(&mut sections, read_visit(line)?);
        }
    }
    for section in &sections {
        out.push('\n');
        if !section.name.is_empty() {
            out += &format!("  {}\n", section.name);
        }
        let titles = section.items.iter().map(|visit| width(visit.title));
        let cells = titles.max().unwrap_or(0);
        for (i, visit) in section.items.iter().enumerate() {
            let is_last = i + 1 == section.items.len();
            let Visit {
                title,
                score,
                actors,
            } = visit;
            out += if is_last { "   └─ " } else { "   ├─ " };
            out += &padded(title, cells);
            let stars = "★".repeat(*score) + &"☆".repeat(5 - score);
            out += &format!("    [{stars}] ({score}/5) — {actors}\n");
        }
    }
    Ok(out)
}

/// Reads `title: score: actor, actor`.
fn read_visit(line: &str) -> Result<Visit<'_>> {
    let (title, rest) = line
        .split_once(':')
        .map_or((line, None), |(title, rest)| (title, Some(rest)));
    let title = title.trim();
    if title.is_empty() {
        refuse!("task line missing title: {line:?}");
    }
    let Some(rest) = rest else {
        refuse!("task line missing score: {line:?}");
    };
    let (score, actors) = rest
        .split_once(':')
        .map_or((rest, None), |(score, actors)| (score, Some(actors)));
    let score = score.trim();
    let Ok(score) = score.parse::<i32>() else {
        refuse!("task score is not an integer: {score:?} in {line:?}");
    };
    if !(1..=5).contains(&score) {
        refuse!("task score must be between 1 and 5, got {score} in {line:?}");
    }
    let Some(actors) = actors else {
        refuse!("task line missing actors: {line:?}");
    };
    let actors = actors.split(',').map(str::trim);
    let actors: Vec<&str> = actors.filter(|actor| !actor.is_empty()).collect();
    if actors.is_empty() {
        refuse!("task line has no actors: {line:?}");
    }
    Ok(Visit {
        title,
        score: score as usize,
        actors: actors.join(", "),
    })
}

pub fn draw_timeline(source: &str, width: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`timeline`")?;
    if !head.eq_ignore_ascii_case("timeline") {
        refuse!("expected `timeline` header, got {head:?}");
    }
    let mut title = "";
    // The items are a period and the events of it.
    let mut sections = Vec::new();
    for line in lines.into_iter().filter(|line| !is_description(line)) {
        if let Some(rest) = after_keyword(line, "title") {
            title = rest;
        } else if let Some(name) = after_keyword(line, "section") {
            sections.push(Section {
                name,
                items: Vec::new(),
            });
        } else if let Some((period, events)) = line.split_once(':')
            && !period.is_empty()
        {
            push_item(&mut sections, (period.trim(), events));
        }
    }
    let mut out = String::new();
    if !title.is_empty() {
        out += &format!("Timeline: {title}\n");
    }
    for Section { name, items } in &sections {
        out.push('\n');
        if !name.is_empty() {
            let line = "─".repeat(46_usize.saturating_sub(self::width(name)).max(4));
            out += &format!("── {name} {line}\n");
        }
        let periods = items.iter().map(|(period, _)| self::width(period));
        let cells = periods.max().unwrap_or(0);
        for (period, events) in items {
            out += &format!("  {} ●── ", padded(period, cells));
            let events = events.split(':').map(str::trim);
            let events = events.filter(|event| !event.is_empty());
            let events = events.map(|event| shortened(event, width.saturating_sub(cells + 7)));
            let between = format!("\n{} └── ", " ".repeat(cells + 2));
            out += &events.collect::<Vec<_>>().join(&between);
            out.push('\n');
        }
    }
    Ok(out)
}

pub fn draw_mindmap(source: &str, width: usize) -> Result<String> {
    let lines = source
        .lines()
        .map(|line| (line, without_comment(line).trim()));
    let mut lines = lines.filter(|(_, text)| !text.is_empty());
    let Some((_, head)) = lines.next() else {
        refuse!("missing `mindmap` header line");
    };
    if !head.eq_ignore_ascii_case("mindmap") {
        refuse!("expected `mindmap` header, got {head:?}");
    }
    let is_ignored = |text: &str| is_description(text) || text.starts_with("::icon(");
    let mut topics: Vec<(usize, &str)> = Vec::new();
    for (line, text) in lines.filter(|(_, text)| !is_ignored(text)) {
        let blanks = line.chars().take_while(|c| matches!(c, ' ' | '\t'));
        let indent: usize = blanks.map(|c| if c == ' ' { 1 } else { 4 }).sum();
        // Only the first tree is drawn; everything after another root belongs to that.
        if topics.first().is_some_and(|(root, _)| indent <= *root) {
            break;
        }
        topics.push((indent, without_shape(text)));
    }
    let Some(&(_, root)) = topics.first() else {
        refuse!("mindmap has no nodes (at least a root node is required)");
    };

    let root = shortened(root, width.saturating_sub(4));
    let cells = self::width(&root);
    let trunk = cells / 2 + 1;
    let line = "─".repeat(cells + 2);
    let (left, right) = ("─".repeat(trunk), "─".repeat(cells + 1 - trunk));
    let mut out = format!("╭{line}╮\n│ {root} │\n╰{left}┬{right}╯\n");
    let indent = " ".repeat(trunk + 1);
    if !root.is_empty() {
        out += &format!("{indent}│\n");
    }
    let mut last_child = vec![0; topics.len()];
    let mut parents = vec![0];
    let mut path = vec![0];
    for i in 1..topics.len() {
        path.retain(|&at: &usize| topics[at].0 < topics[i].0);
        let parent = path[path.len() - 1];
        parents.push(parent);
        last_child[parent] = i;
        path.push(i);
    }
    // What the lines of the children of each topic start with.
    let mut prefixes = vec![indent];
    for (i, (_, text)) in topics.iter().enumerate().skip(1) {
        let prefix = &prefixes[parents[i]];
        let is_last = last_child[parents[i]] == i;
        let (branch, below) = if is_last {
            ("└── ", "    ")
        } else {
            ("├── ", "│   ")
        };
        let text = shortened(text, width.saturating_sub(self::width(prefix) + 4));
        out += &format!("{prefix}{branch}{text}\n");
        prefixes.push(format!("{prefix}{below}"));
    }
    Ok(out)
}

/// The text of a mindmap node inside of its brackets. A name before them is dropped.
fn without_shape(text: &str) -> &str {
    const BRACKETS: [(&str, &str); 6] = [
        ("((", "))"),
        ("))", "(("),
        (")", "("),
        ("(", ")"),
        ("{{", "}}"),
        ("[", "]"),
    ];
    let bracket = text.find(['[', '(', '{', ')']);
    let body = match bracket {
        Some(at) if !text[..at].contains(char::is_whitespace) => &text[at..],
        _ => text,
    };
    let inner = |(open, close)| body.strip_prefix(open)?.strip_suffix(close);
    let inner = BRACKETS.into_iter().find_map(inner);
    inner.map_or(body, str::trim)
}
