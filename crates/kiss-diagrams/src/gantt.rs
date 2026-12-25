//! `gantt`: one bar for each task on a common time line.

use crate::Result;
use crate::text::{after_keyword, ellipsis, first_word, padded, split_header, width};
use std::collections::HashMap;

/// A task from day `start` to day `end`, both counted from 1970-01-01.
struct Task<'a> {
    name: &'a str,
    start: i64,
    end: i64,
}

struct Section<'a> {
    name: Option<&'a str>,
    tasks: Vec<Task<'a>>,
}

/// The last day that the calendar has: 262142-12-31.
const LAST_DAY: i64 = 95_026_236;
/// The default format of days.
const MONTH_AND_DAY: &str = "%m-%d";

pub fn draw(source: &str, width: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`gantt`")?;
    if !head.eq_ignore_ascii_case("gantt") {
        refuse!("expected `gantt` header, got {head:?}");
    }
    let mut title = None;
    let mut axis = MONTH_AND_DAY;
    let mut sections: Vec<Section> = Vec::new();
    let mut specs = Vec::new();
    for line in lines {
        if let Some(rest) = after_keyword(line, "title") {
            title = Some(rest);
        } else if let Some(rest) = after_keyword(line, "dateFormat") {
            if rest != "YYYY-MM-DD" {
                refuse!("gantt: only YYYY-MM-DD dateFormat is supported, got {rest:?}");
            }
        } else if let Some(rest) = after_keyword(line, "axisFormat") {
            axis = rest;
        } else if let Some(name) = after_keyword(line, "section") {
            sections.push(Section {
                name: Some(name),
                tasks: Vec::new(),
            });
        } else if !is_ignored(line) {
            let spec = Spec::parse(line)?;
            if sections.is_empty() {
                sections.push(Section {
                    name: None,
                    tasks: Vec::new(),
                });
            }
            specs.push((sections.len() - 1, spec));
        }
    }

    let mut ends = HashMap::new();
    for (section, spec) in &specs {
        let tasks = &mut sections[*section].tasks;
        let start = match spec.start {
            Start::Day(day) => day,
            Start::After(id) => {
                let Some(end) = ends.get(id) else {
                    refuse!("gantt: `after {id}` references unknown or unresolved task id");
                };
                end + 1
            }
            Start::Next => tasks
                .last()
                .map_or_else(today, |before: &Task| before.end + 1),
        };
        let end = start + spec.days - 1;
        if end > LAST_DAY {
            let name = spec.name;
            refuse!("gantt: task {name:?} ends after the last day of the calendar; shorten it");
        }
        if let Some(id) = spec.id
            && ends.insert(id, end).is_some()
        {
            refuse!("gantt: duplicate task id {id:?}");
        }
        tasks.push(Task {
            name: spec.name,
            start,
            end,
        });
    }

    let title = title.map(|title| format!("Gantt: {title}"));
    let title = title.unwrap_or("Gantt".to_owned());
    let tasks = || sections.iter().flat_map(|section| &section.tasks);
    let first = tasks().map(|task| task.start).min();
    let last = tasks().map(|task| task.end).max();
    let (Some(first), Some(last)) = (first, last) else {
        return Ok(format!("{title} (no tasks)"));
    };
    let days = last - first + 1;
    // Bytes, as the crate counts, not cells.
    let names = tasks().map(|task| task.name.len() + 2);
    let name_cells = names.max().unwrap_or(0).max(18);
    let bar = width.saturating_sub(name_cells + 26).max(20);
    let mut out = format!(
        "{title} ({} → {}, {days} days)\n\n{}{}\n",
        date_text(first, "%Y-%m-%d"),
        date_text(last, "%Y-%m-%d"),
        " ".repeat(name_cells),
        axis_line(axis, first, days, bar),
    );
    for section in &sections {
        out.push('\n');
        if let Some(name) = section.name {
            out += &format!("{name}\n");
        }
        for task in &section.tasks {
            out += &name_column(task.name, name_cells);
            for cell in 0..bar {
                let from = cell as f64 * days as f64 / bar as f64;
                let to = (cell + 1) as f64 * days as f64 / bar as f64 - 1.0;
                let is_busy =
                    (task.end - first) as f64 >= from && (task.start - first) as f64 <= to;
                out.push(if is_busy { '█' } else { '░' });
            }
            let (start, end) = (date_text(task.start, axis), date_text(task.end, axis));
            let days = task.end - task.start + 1;
            out += &format!("  [{start} → {end}, {days}d]\n");
        }
    }
    Ok(out)
}

fn is_ignored(line: &str) -> bool {
    let words = [
        "excludes",
        "includes",
        "tickinterval",
        "weekday",
        "click",
        "todaymarker",
    ];
    words.contains(&&*first_word(line).to_lowercase())
}

/// An indented name in exactly `cells` cells. One that fills them is cut, too.
fn name_column(name: &str, cells: usize) -> String {
    let mut name = format!("  {name}");
    if width(&name) >= cells {
        name = ellipsis(&name, cells - 1);
    }
    padded(&name, cells)
}

/// Dates along the time line, at least 8 cells apart.
fn axis_line(axis: &str, first: i64, days: i64, bar: usize) -> String {
    let (bar_cells, all_days) = (bar as f64, days as f64);
    let apart = (8.0 / (bar_cells / all_days)).ceil() as i64;
    let steps = [1, 2, 5, 7, 10, 14, 21, 30, 60, 90, 180];
    let step = steps.into_iter().find(|&step| step >= apart).unwrap_or(365);
    let mut line = vec![' '; bar];
    for day in (0..days).step_by(step as usize) {
        // A date can reach into the place of the next one, which overwrites it.
        let at = (day as f64 * bar_cells / all_days) as usize;
        for (cell, c) in line[at..]
            .iter_mut()
            .zip(date_text(first + day, axis).chars())
        {
            *cell = c;
        }
    }
    line.into_iter().collect()
}

#[derive(Clone, Copy)]
enum Start<'a> {
    Day(i64),
    /// After the task with this id.
    After(&'a str),
    /// After the task before, or today.
    Next,
}

struct Spec<'a> {
    name: &'a str,
    id: Option<&'a str>,
    start: Start<'a>,
    days: i64,
}

impl<'a> Spec<'a> {
    /// Reads `name: tags, id, start, duration`, where all but the duration can be missing.
    fn parse(line: &'a str) -> Result<Spec<'a>> {
        let Some((name, list)) = line.split_once(':') else {
            refuse!("gantt: task line has no colon separator: {line:?}");
        };
        let name = name.trim();
        if name.is_empty() {
            refuse!("gantt: task line has an empty name: {line:?}");
        }
        let is_field = |field: &&str| {
            let tags = ["", "done", "active", "crit", "milestone"];
            !tags.contains(&&*field.to_lowercase())
        };
        let fields: Vec<&str> = list.split(',').map(str::trim).filter(is_field).collect();
        let Some((duration, fields)) = fields.split_last() else {
            refuse!("gantt: task {name:?} has no spec fields (duration required)");
        };
        let days = read_days(duration, name)?;
        let (id, start) = match *fields {
            [] => (None, Start::Next),
            // The field before the duration is a start, or an id when it is the only one.
            [field] => match read_start(field, name)? {
                Some(start) => (None, start),
                None => (Some(checked_id(field, name)?), Start::Next),
            },
            [id, start] => {
                let start = match read_start(start, name) {
                    Ok(Some(start)) => start,
                    Ok(None) => refuse!(
                        "gantt: task {name:?} spec field {start:?} is not a date, `after X`, or \
                         duration"
                    ),
                    Err(error) => {
                        checked_id(id, name)?;
                        return Err(error);
                    }
                };
                (Some(checked_id(id, name)?), start)
            }
            _ => refuse!("gantt: task {name:?} has too many spec fields: {fields:?}"),
        };
        Ok(Spec {
            name,
            id,
            start,
            days,
        })
    }
}

fn checked_id<'a>(id: &'a str, name: &str) -> Result<&'a str> {
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        refuse!(
            "gantt: task {name:?} id {id:?} contains invalid characters (alphanumeric + _ only)"
        );
    }
    Ok(id)
}

/// Reads `2026-01-31` or `after ID`, if the field is one of these.
fn read_start<'a>(field: &'a str, name: &str) -> Result<Option<Start<'a>>> {
    let after = field
        .strip_prefix("after ")
        .or(field.strip_prefix("After "));
    if let Some(id) = after.map(str::trim).filter(|id| !id.is_empty()) {
        return Ok(Some(Start::After(id)));
    }
    let is_date = field.len() == 10
        && field.bytes().enumerate().all(|(i, byte)| match i {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    if !is_date {
        return Ok(None);
    }
    let part = |digits: std::ops::Range<usize>| field[digits].parse().unwrap_or(0);
    let (year, month, day) = (part(0..4), part(5..7), part(8..10));
    let next = |month| {
        if month < 12 {
            (year, month + 1)
        } else {
            (year + 1, 1)
        }
    };
    let start = day_number(year, month, day);
    let is_valid = (1..=12).contains(&month) && day >= 1 && {
        let (year, month) = next(month);
        start < day_number(year, month, 1)
    };
    if !is_valid {
        refuse!("gantt: task {name:?} date {field:?} is not a valid YYYY-MM-DD date");
    }
    Ok(Some(Start::Day(start)))
}

/// Reads `3d`, `2w` or `36h` as days. Hours round up.
fn read_days(text: &str, name: &str) -> Result<i64> {
    let Some(count) = text.strip_suffix(['d', 'w', 'h']) else {
        refuse!("gantt: task {name:?} duration {text:?} has no unit suffix (expected d/w/h)");
    };
    let Ok(count) = count.parse::<i64>() else {
        refuse!("gantt: task {name:?} duration {text:?} is not an integer + unit");
    };
    if count <= 0 {
        refuse!("gantt: task {name:?} duration must be > 0, got {count}");
    }
    let count = count.min(LAST_DAY + 1);
    Ok(match text.as_bytes()[text.len() - 1] {
        b'w' => count * 7,
        b'h' => (count + 23) / 24,
        _ => count,
    })
}

fn today() -> i64 {
    let today = jiff::ZonedDateTime::now().date();
    day_number(
        today.year().into(),
        today.month().into(),
        today.day().into(),
    )
}

/// Days from 0000-03-01 to 1970-01-01.
const EPOCH: i64 = 719_468;
/// Days in 400 years.
const ERA: i64 = 146_097;

/// Days from 1970-01-01 in the Gregorian calendar. Years start in March here, so that the leap day
/// is the last one.
fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let era = year.div_euclid(400);
    era * ERA + of_era * 365 + of_era / 4 - of_era / 100 + of_year - EPOCH
}

/// A day in one of the known formats; every other one gives month and day.
fn date_text(day: i64, format: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = day + EPOCH;
    let of_era = days.rem_euclid(ERA);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // From March on.
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = (month + 2) % 12 + 1;
    let year = year_of_era + days.div_euclid(ERA) * 400 + i64::from(month <= 2);
    match format {
        "%b %d" => format!("{} {day:02}", MONTHS[month as usize - 1]),
        "%Y-%m-%d" if year > 9999 => format!("+{year}-{month:02}-{day:02}"),
        "%Y-%m-%d" => format!("{year:04}-{month:02}-{day:02}"),
        "%m/%d" => format!("{month:02}/{day:02}"),
        "%d" => format!("{day:02}"),
        _ => format!("{month:02}-{day:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_without_a_start_begins_today() {
        let text = draw("gantt\nx: 3d", 80).expect("the source is valid");
        let (first, last) = (today(), today() + 2);
        let [first, last] = [first, last].map(|day| date_text(day, "%Y-%m-%d"));
        assert!(
            text.starts_with(&format!("Gantt ({first} → {last}, 3 days)")),
            "{text}"
        );
    }

    #[test]
    fn days_become_dates_and_back() {
        for (year, month, day, text) in [
            (1970, 1, 1, "1970-01-01"),
            (2024, 2, 29, "2024-02-29"),
            (0, 3, 1, "0000-03-01"),
            (12_345, 12, 31, "+12345-12-31"),
        ] {
            assert_eq!(date_text(day_number(year, month, day), "%Y-%m-%d"), text);
        }
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(262_142, 12, 31), LAST_DAY);
    }
}
