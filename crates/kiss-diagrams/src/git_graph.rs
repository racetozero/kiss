//! `gitGraph`: one row for each commit, one column for each branch.

use crate::glyphs::{ACROSS, ROUND, UPRIGHT};
use crate::text::{first_word, split_header};
use crate::{Error, MAX_CELLS, Result, TOO_LARGE};

struct Lane<'a> {
    name: &'a str,
    /// The lane of the last commit on it. A new branch has none.
    head: Option<usize>,
}

/// A row of the drawing.
enum Row {
    /// A commit in the lane `at`, whose label is its id and tag.
    Commit {
        at: usize,
        glyph: char,
        label: String,
    },
    /// A line from the lane `from` to the lane `to`, with a corner at each end.
    Arc {
        from: usize,
        to: usize,
        corners: [char; 2],
    },
}

struct History<'a> {
    lanes: Vec<Lane<'a>>,
    /// The lane of the checked out branch.
    current: usize,
    ids: Vec<String>,
    rows: Vec<Row>,
}

impl<'a> History<'a> {
    fn parse(source: &'a str) -> Result<History<'a>> {
        let (head, lines) = split_header(source, "`gitGraph`")?;
        if !head.starts_with("gitGraph") {
            refuse!("expected `gitGraph` header, got {head:?}");
        }
        let main = Lane {
            name: "main",
            head: None,
        };
        let mut h = History {
            lanes: vec![main],
            current: 0,
            ids: Vec::new(),
            rows: Vec::new(),
        };
        for line in lines {
            let word = first_word(line);
            let rest = &line[word.len()..];
            let is_name = rest.starts_with(|c: char| c.is_ascii_whitespace());
            let name = if is_name { rest.trim() } else { "" };
            if matches!(word, "branch" | "checkout" | "merge") && name.is_empty() {
                refuse!("{word}: missing branch name");
            }
            let lane = h.lanes.iter().position(|lane| lane.name == name);
            match (word, lane) {
                ("commit", _) => h.commit_as_written(line, '*'),
                ("branch" | "checkout", Some(lane)) => h.current = lane,
                ("branch", None) => {
                    let from = h.lanes[h.current].head.unwrap_or(0);
                    h.current = h.lanes.len();
                    h.lanes.push(Lane { name, head: None });
                    h.rows.push(Row::Arc {
                        from,
                        to: h.current,
                        corners: [ROUND[0], ROUND[1]],
                    });
                }
                ("checkout" | "merge", None) => refuse!("{word}: branch {name:?} does not exist"),
                ("merge", Some(lane)) => {
                    if h.lanes[lane].head.is_none() {
                        refuse!("merge: branch {name:?} has no commits to merge");
                    }
                    if lane != h.current {
                        h.rows.push(Row::Arc {
                            from: h.current,
                            to: lane,
                            corners: [ROUND[2], ROUND[3]],
                        });
                    }
                    h.commit_as_written(line, 'M');
                }
                ("cherry-pick", _) => {
                    let Some(id) = quoted_attribute(line, "id:") else {
                        refuse!("cherry-pick: missing id attribute");
                    };
                    if !h.ids.iter().any(|known| known == id) {
                        refuse!("cherry-pick: commit id {id:?} not found");
                    }
                    h.commit(None, None, 'C');
                }
                _ => {}
            }
        }
        Ok(h)
    }

    fn commit_as_written(&mut self, line: &str, glyph: char) {
        let id = quoted_attribute(line, "id:");
        self.commit(id, quoted_attribute(line, "tag:"), glyph);
    }

    /// Adds a commit to the current branch.
    fn commit(&mut self, id: Option<&str>, tag: Option<&str>, glyph: char) {
        let at = self.current;
        let id = id.map_or_else(|| format!("c{}", self.ids.len()), str::to_owned);
        let label = match tag {
            Some(tag) => format!("{id} [{tag}]"),
            None => id.clone(),
        };
        self.lanes[at].head = Some(at);
        self.ids.push(id);
        self.rows.push(Row::Commit { at, glyph, label });
    }
}

/// The text between the first quotes after `key`.
fn quoted_attribute<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let (_, after) = line.split_once(key)?;
    let (_, quoted) = after.split_once('"')?;
    Some(quoted.split_once('"')?.0)
}

pub fn draw(source: &str, width: usize) -> Result<String> {
    let h = History::parse(source)?;
    let count = h.lanes.len();
    if count * h.rows.len() > MAX_CELLS {
        return Err(Error::Parse(TOO_LARGE.into()));
    }
    let room = width.saturating_sub(2 * count + 1);
    // A lane shows from the row of its first arc on.
    let mut shown = vec![false; count];
    shown[0] = true;
    let mut out = String::new();
    for row in &h.rows {
        match row {
            Row::Commit { at, glyph, label } => {
                for (lane, &is_shown) in shown.iter().enumerate() {
                    out.push(match lane {
                        _ if lane == *at => *glyph,
                        _ if is_shown => UPRIGHT,
                        _ => ' ',
                    });
                    out.push(' ');
                }
                out.push(' ');
                if label.len() <= room {
                    out.push_str(label);
                } else if room > 0 {
                    out.extend(label.chars().take(room - 1));
                    out.push('…');
                }
            }
            Row::Arc { from, to, corners } => {
                shown[*to] = true;
                let (low, high) = (*from.min(to), *from.max(to));
                for (lane, &is_shown) in shown.iter().enumerate() {
                    if lane > 0 {
                        let is_line = lane > low && lane <= high;
                        out.push(if is_line { ACROSS } else { ' ' });
                    }
                    out.push(match lane {
                        _ if lane == *from => corners[0],
                        _ if lane == *to => corners[1],
                        _ if lane > low && lane < high => ACROSS,
                        _ if is_shown => UPRIGHT,
                        _ => ' ',
                    });
                }
            }
        }
        out.push('\n');
    }
    // The names below their lanes, as far as they fit. The crate counts bytes.
    let mut names = String::new();
    for (i, lane) in h.lanes.iter().enumerate() {
        let free = (2 * i).saturating_sub(names.len());
        let crowded = names.len() > 2 * i && i > 0;
        names += &" ".repeat(free + usize::from(crowded));
        names += lane.name;
    }
    Ok(out + &names)
}
