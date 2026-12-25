//! `sequenceDiagram`: participants side by side, messages from top to bottom.

use crate::canvas::Canvas;

use crate::Result;
use crate::glyphs::*;
use crate::text::without_comment;
use crate::text::{after_keyword, first_word, replace_breaks, unquote, widest_line, width};
use std::collections::{HashMap, HashSet};

struct Message {
    from: usize,
    to: usize,
    text: String,
    dashed: bool,
    arrow: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Over,
    /// From one participant to another.
    Across,
}

struct Note {
    side: Side,
    first: String,
    /// For [`Side::Across`].
    second: String,
    text: String,
    /// How many messages come before it.
    after: usize,
}

/// A time in which a participant is active, from one message to another.
struct Activation {
    person: String,
    start: usize,
    end: usize,
    /// For an `activate` statement, the first note after it.
    note: Option<usize>,
}

struct Branch {
    label: String,
    start: usize,
}

struct Block {
    kind: String,
    /// For `rect`, how dark it is.
    shade: Option<char>,
    branches: Vec<Branch>,
    end: usize,
}

/// From message `at` on, numbers start at `next`, or stop.
struct Numbering {
    at: usize,
    next: Option<u32>,
}

struct Team {
    label: String,
    members: Vec<usize>,
}

#[derive(Default)]
struct Sequence {
    /// The labels of the participants.
    people: Vec<String>,
    names: HashMap<String, usize>,
    messages: Vec<Message>,
    notes: Vec<Note>,
    activations: Vec<Activation>,
    blocks: Vec<Block>,
    numbering: Vec<Numbering>,
    teams: Vec<Team>,
}

/// An `activate` or `deactivate` statement, or the mark for one in a message.
struct Change {
    person: String,
    starts: bool,
    /// The message that it belongs to.
    at: usize,
    note: Option<usize>,
}

pub fn draw(source: &str) -> Result<String> {
    let sequence = Sequence::parse(&known_arrows(source))?;
    if sequence.people.is_empty() {
        return Ok(String::new());
    }
    Layout::new(&sequence).draw()
}

/// Mermaid also has cross (`-x`), async (`-)`) and two-way (`<<->>`) arrows, and here they are
/// drawn as arrows with a head, solid or dashed as written. Replaces the first arrow of each
/// message, so text after `:` stays as written.
fn known_arrows(source: &str) -> String {
    // At one place, a longer arrow wins over the start of it.
    const ARROWS: [(&str, &str); 10] = [
        ("<<-->>", "-->>"),
        ("<<->>", "->>"),
        ("-->>", "-->>"),
        ("--x", "-->>"),
        ("--)", "-->>"),
        ("-->", "-->"),
        ("->>", "->>"),
        ("-x", "->>"),
        ("-)", "->>"),
        ("->", "->"),
    ];
    // Lines that start with these words are not messages.
    const KEYWORDS: [&str; 24] = [
        "participant",
        "actor",
        "create",
        "destroy",
        "note",
        "loop",
        "alt",
        "else",
        "opt",
        "par",
        "par_over",
        "and",
        "critical",
        "option",
        "break",
        "rect",
        "box",
        "end",
        "autonumber",
        "activate",
        "deactivate",
        "title",
        "link",
        "links",
    ];
    let lines = source.split('\n').map(|line| {
        let head = line.split(':').next().unwrap_or(line);
        let word = first_word(head);
        if KEYWORDS.iter().any(|k| word.eq_ignore_ascii_case(k)) {
            return line.to_owned();
        }
        let arrow = head.match_indices(['-', '<']).find_map(|(at, _)| {
            let is_here = |(arrow, _): &&(&str, &str)| head[at..].starts_with(arrow);
            ARROWS.iter().find(is_here).map(|(a, by)| (at, *a, *by))
        });
        let Some((at, arrow, by)) = arrow else {
            return line.to_owned();
        };
        let after = at + arrow.len();
        // In `web-xhr->>api` the `-x` is part of a name.
        if !arrow.starts_with('<') && head[after..].contains("->") {
            return line.to_owned();
        }
        [&line[..at], by, &line[after..]].concat()
    });
    lines.collect::<Vec<_>>().join("\n")
}

impl Sequence {
    fn parse(source: &str) -> Result<Sequence> {
        let mut s = Sequence::default();
        let mut open: Vec<Block> = Vec::new();
        let mut team: Option<Team> = None;
        let mut changes = Vec::new();
        for line in source.lines() {
            let line = without_comment(line).trim();
            let lower = line.to_lowercase();
            if line.is_empty() || lower.starts_with("sequencediagram") {
                continue;
            }
            let count = s.messages.len();
            let numbers = if line.eq_ignore_ascii_case("autonumber") {
                Some("")
            } else {
                after_keyword(line, "autonumber")
            };
            if let Some(rest) = numbers {
                let next = first_word(rest).parse().unwrap_or(1);
                let next = (!rest.eq_ignore_ascii_case("off")).then_some(next);
                s.numbering.push(Numbering { at: count, next });
                continue;
            }
            if line.eq_ignore_ascii_case("end note") {
                refuse!(
                    "sequence diagrams use `<br>` for multi-line notes, not `end note` (which is a \
                     state-diagram form)"
                );
            }
            if let Some(rest) = after_keyword(line, "note") {
                s.notes.extend(Note::parse(rest, count));
                continue;
            }
            if let Some(person) = after_keyword(line, "activate") {
                changes.push(Change {
                    person: person.to_owned(),
                    starts: true,
                    at: count,
                    note: Some(s.notes.len()),
                });
                continue;
            }
            if let Some(person) = after_keyword(line, "deactivate") {
                changes.push(Change {
                    person: person.to_owned(),
                    starts: false,
                    at: count.saturating_sub(1),
                    note: None,
                });
                continue;
            }
            let head = first_word(&lower);
            let declared =
                after_keyword(line, "participant").or_else(|| after_keyword(line, "actor"));
            if let Some(members) = &mut team {
                if let Some(rest) = declared {
                    members.members.push(s.declare(rest)?);
                } else if head == "end" {
                    s.teams.extend(team.take());
                } else {
                    refuse!(
                        "unexpected line inside `box` group (only `participant`/`actor`/`end` are \
                         valid inside a box): {line:?}"
                    );
                }
                continue;
            }
            let rest = after_keyword(line, head).unwrap_or_default();
            match head {
                "box" if s.messages.is_empty() => {
                    team = Some(Team {
                        label: team_label(rest).to_owned(),
                        members: Vec::new(),
                    });
                }
                "loop" | "alt" | "opt" | "par" | "critical" | "break" | "rect" => {
                    let (shade, kind, label) = if head == "rect" {
                        let (shade, kind) = rect_shade(rest);
                        (Some(shade), kind, "")
                    } else {
                        (None, head.to_owned(), rest)
                    };
                    open.push(Block {
                        kind,
                        shade,
                        branches: vec![Branch {
                            label: label.to_owned(),
                            start: count,
                        }],
                        end: 0,
                    });
                }
                "else" | "and" | "option" => {
                    let Some(block) = open.last_mut() else {
                        refuse!("`{head}` continuation keyword outside any block");
                    };
                    let expected = match block.kind.as_str() {
                        "alt" => "else",
                        "par" => "and",
                        "critical" => "option",
                        _ => "end",
                    };
                    if expected != head {
                        let kind = block.name();
                        refuse!("`{head}` not valid inside `{kind}` block (expected `{expected}`)");
                    }
                    block.branches.push(Branch {
                        label: rest.to_owned(),
                        start: count,
                    });
                }
                "end" => {
                    let Some(mut block) = open.pop() else {
                        refuse!("`end` with no matching block opener");
                    };
                    block.end = count.saturating_sub(1);
                    s.blocks.push(block);
                }
                _ => {
                    if let Some(rest) = declared {
                        s.declare(rest)?;
                    } else if !s.read_message(line, &mut changes) {
                        refuse!("unrecognised sequence diagram line: {line:?}");
                    }
                }
            }
        }
        if !open.is_empty() {
            let kinds = open.iter().map(|block| block.name().to_lowercase());
            let kinds = kinds.collect::<Vec<_>>().join(", ");
            refuse!("unclosed block(s) at end of input: {kinds} (missing `end`)");
        }
        s.pair_activations(changes)?;
        Ok(s)
    }

    fn person(&self, id: &str) -> Option<usize> {
        self.names.get(id).copied()
    }

    fn add_person(&mut self, id: &str, label: String) -> usize {
        let number = self.people.len();
        self.names.insert(id.to_owned(), number);
        self.people.push(label);
        number
    }

    /// Adds a declared participant, or gives a known one another label.
    fn declare(&mut self, rest: &str) -> Result<usize> {
        let bytes = rest.as_bytes();
        let is_as = |w: &[u8]| w[0] == b' ' && w[1..3].eq_ignore_ascii_case(b"as") && w[3] == b' ';
        let split = bytes.windows(4).position(is_as);
        let id = rest[..split.unwrap_or(rest.len())].trim();
        if id.is_empty() {
            refuse!("participant declaration has an empty ID");
        }
        let label = match split {
            Some(split) => replace_breaks(rest[split + 4..].trim(), " "),
            None => id.to_owned(),
        };
        if let Some(known) = self.person(id) {
            self.people[known] = label;
            return Ok(known);
        }
        Ok(self.add_person(id, label))
    }

    /// Reads a message, and returns whether the line is one.
    fn read_message(&mut self, line: &str, changes: &mut Vec<Change>) -> bool {
        for (token, dashed, arrow) in [
            ("-->>", true, true),
            ("-->", true, false),
            ("->>", false, true),
            ("->", false, false),
        ] {
            let Some((from, rest)) = line.split_once(token) else {
                continue;
            };
            let (to, text) = rest.split_once(':').unwrap_or((rest, ""));
            let (from, to) = (from.trim(), to.trim());
            let starts = to.starts_with('+');
            let marked = starts || to.starts_with('-');
            let to = if marked { to[1..].trim() } else { to };
            if from.is_empty() || to.is_empty() {
                continue;
            }
            if marked {
                changes.push(Change {
                    person: if starts { to } else { from }.to_owned(),
                    starts,
                    at: self.messages.len(),
                    note: None,
                });
            }
            let mut end = |id: &str| match self.person(id) {
                Some(known) => known,
                None => self.add_person(id, id.to_owned()),
            };
            let (from, to) = (end(from), end(to));
            self.messages.push(Message {
                from,
                to,
                text: replace_breaks(text.trim(), " "),
                dashed,
                arrow,
            });
            return true;
        }
        false
    }

    /// Joins each end with the last open start of the same participant. Starts that never end last
    /// until the last message.
    fn pair_activations(&mut self, changes: Vec<Change>) -> Result<()> {
        let mut open: Vec<Change> = Vec::new();
        for change in changes {
            if change.starts {
                open.push(change);
                continue;
            }
            let Some(start) = open.iter().rposition(|o| o.person == change.person) else {
                refuse!("deactivate `{}` with no matching activate", change.person);
            };
            let start = open.remove(start);
            self.activations.push(start.until(change.at));
        }
        let last = self.messages.len().saturating_sub(1);
        let rest = open.into_iter().rev().map(|start| start.until(last));
        self.activations.extend(rest);
        Ok(())
    }
}

impl Change {
    fn until(self, end: usize) -> Activation {
        Activation {
            person: self.person,
            start: self.at,
            end,
            note: self.note,
        }
    }
}

impl Block {
    /// The name in error messages: that of the crate's type.
    fn name(&self) -> &str {
        match self.kind.as_str() {
            "loop" => "Loop",
            "alt" => "Alt",
            "opt" => "Opt",
            "par" => "Par",
            "critical" => "Critical",
            "break" => "Break",
            kind => kind,
        }
    }
}

impl Note {
    /// Reads `left of X: text`, `right of X: text`, `over X: text` or `over X,Y: text`.
    fn parse(rest: &str, after: usize) -> Option<Note> {
        let (anchor, text) = rest.split_once(':')?;
        let anchor = anchor.trim();
        let sides = [
            ("left of ", Side::Left),
            ("right of ", Side::Right),
            ("over ", Side::Over),
        ];
        let find = |(word, side)| Some((side, anchor.strip_prefix(word)?.trim()));
        let (side, ids) = sides.into_iter().find_map(find)?;
        let (side, first, second) = match ids.split_once(',') {
            Some((first, second)) if side == Side::Over => (Side::Across, first, second.trim()),
            _ => (side, ids, ""),
        };
        let first = first.trim();
        if first.is_empty() || side == Side::Across && second.is_empty() {
            return None;
        }
        Some(Note {
            side,
            first: first.to_owned(),
            second: second.to_owned(),
            text: text.trim().replace("<br/>", "\n").replace("<br>", "\n"),
            after,
        })
    }
}

/// The label of a `box` after its color, which KISS does not show.
fn team_label(rest: &str) -> &str {
    let lower = rest.to_lowercase();
    let label = if lower.starts_with("rgba(") || lower.starts_with("rgb(") {
        rest.split_once(')').map_or(rest, |(_, label)| label)
    } else {
        let end = rest.find(|c: char| c.is_ascii_whitespace());
        let (color, label) = rest.split_at(end.unwrap_or(rest.len()));
        if parse_hex_color(color).is_some() {
            label
        } else {
            rest
        }
    };
    unquote(label.trim())
}

/// `#rgb` or `#rrggbb`.
fn parse_hex_color(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    let (size, factor) = match digits.len() {
        3 => (1, 17),
        6 => (2, 1),
        _ => return None,
    };
    let mut out = [0; 3];
    for (i, channel) in out.iter_mut().enumerate() {
        let digits = digits.get(i * size..(i + 1) * size)?;
        *channel = u8::from_str_radix(digits, 16).ok()? * factor;
    }
    Some(out)
}

/// The shade for a `rect` of some color, and the block's name in messages.
fn rect_shade(color: &str) -> (char, String) {
    let ([r, g, b], alpha) = parse_color(color).unwrap_or(([128; 3], None));
    let luminance = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
    let opacity = alpha.map_or(1.0, |alpha| f32::from(alpha) / 255.0);
    let shade = match (255.0 - luminance) * opacity {
        intensity if intensity < 60.0 => '░',
        intensity if intensity < 130.0 => '▒',
        _ => '▓',
    };
    let name = format!("Rect {{ rgb: Rgb({r}, {g}, {b}), alpha: {alpha:?} }}");
    (shade, name)
}

/// `rgb(1, 2, 3)`, `rgba(1, 2, 3, 0.5)` or a hexadecimal color.
fn parse_color(color: &str) -> Option<([u8; 3], Option<u8>)> {
    let color = color.trim();
    let lower = color.to_lowercase();
    let list = lower.strip_suffix(')').and_then(|rest| {
        let (list, has_alpha) = match rest.strip_prefix("rgba(") {
            Some(list) => (list, true),
            None => (rest.strip_prefix("rgb(")?, false),
        };
        Some((list.split(',').map(str::trim), has_alpha))
    });
    let Some((mut list, has_alpha)) = list else {
        return parse_hex_color(color).map(|rgb| (rgb, None));
    };
    let mut channel = || list.next()?.parse().ok();
    let rgb = [channel()?, channel()?, channel()?];
    let alpha = if has_alpha {
        Some(parse_alpha(list.next()?)?)
    } else {
        None
    };
    list.next().is_none().then_some((rgb, alpha))
}

/// The opacity `50%`, `127` or `0.5` as a byte.
fn parse_alpha(text: &str) -> Option<u8> {
    if let Some(percent) = text.strip_suffix('%') {
        let percent: f32 = percent.trim().parse().ok()?;
        return Some((percent / 100.0 * 255.0) as u8);
    }
    let fraction = || Some((text.parse::<f32>().ok()? * 255.0) as u8);
    text.parse().ok().or_else(fraction)
}

/// Where a participant stands.
#[derive(Clone, Copy)]
struct Column {
    center: usize,
    box_width: usize,
    /// The width of its activation bars.
    lanes: usize,
}

/// The columns that an activation bar takes, and the distance to one inside of it.
const BAR: usize = 2;
const BAR_STEP: usize = 3;

const DOTTED_ACROSS: char = '┄';
const DOTTED_UPRIGHT: char = '┆';

/// A frame from its left and top border to its right and bottom one.
#[derive(Clone, Copy)]
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

/// The columns and rows of a sequence diagram.
struct Layout<'a> {
    sequence: &'a Sequence,
    columns: Vec<Column>,
    /// How many activations of the same participant contain each one.
    depths: Vec<usize>,
    /// The texts of the messages with their numbers, and those of the notes, wrapped.
    labels: Vec<String>,
    notes: Vec<String>,
    /// The next free row.
    next: usize,
    message_rows: Vec<usize>,
    note_rows: Vec<Option<usize>>,
    /// For each block the rows of its top, its bottom and its branches, while they are known.
    tops: Vec<Option<usize>>,
    bottoms: Vec<Option<usize>>,
    dividers: Vec<Vec<Option<usize>>>,
}

impl<'a> Layout<'a> {
    fn new(sequence: &'a Sequence) -> Self {
        let blocks = &sequence.blocks;
        let dividers = blocks.iter().map(|block| vec![None; block.branches.len()]);
        let mut layout = Layout {
            sequence,
            columns: Vec::new(),
            depths: activation_depths(&sequence.activations),
            labels: message_labels(sequence),
            notes: Vec::new(),
            next: 0,
            message_rows: Vec::new(),
            note_rows: vec![None; sequence.notes.len()],
            tops: vec![None; blocks.len()],
            bottoms: vec![None; blocks.len()],
            dividers: dividers.collect(),
        };
        layout.place_people();
        let notes = sequence.notes.iter();
        layout.notes = notes
            .map(|note| wrap_note(&note.text, layout.note_budget(note)))
            .collect();
        layout
    }

    fn place_people(&mut self) {
        let s = self.sequence;
        let mut gaps = vec![2; s.people.len()];
        for (message, label) in s.messages.iter().zip(&self.labels) {
            let low = message.from.min(message.to);
            let high = message.from.max(message.to);
            let mut need = width(label) + 2;
            // A label over several gaps can share them, but not with bars in between.
            if s.activations.is_empty() && low < high {
                need = need.div_ceil(high - low);
            }
            for gap in &mut gaps[low..high] {
                *gap = need.max(*gap);
            }
        }
        let mut lanes = vec![0; s.people.len()];
        for (activation, depth) in s.activations.iter().zip(&self.depths) {
            if let Some(person) = s.person(&activation.person) {
                lanes[person] = lanes[person].max(depth * BAR_STEP + BAR);
            }
        }
        // The free columns after the box before.
        let mut free = 1;
        for (person, (gap, lanes)) in s.people.iter().zip(gaps.into_iter().zip(lanes)) {
            let box_width = (width(person) + 6).max(8);
            let center = free + box_width / 2;
            self.columns.push(Column {
                center,
                box_width,
                lanes,
            });
            free = center + box_width / 2 + gap + lanes;
        }
    }

    fn draw(mut self) -> Result<String> {
        let s = self.sequence;
        let last = s.people.len() - 1;
        let mut body = if s.messages.is_empty() { 2 } else { 1 };
        for message in &s.messages {
            body += if message.from == message.to { 4 } else { 2 };
        }
        for note in &self.notes {
            body += note_height(note);
        }
        for block in &s.blocks {
            body += 4 + 2 * (block.branches.len() - 1);
        }
        let frame = usize::from(!s.teams.is_empty());
        let height = 2 * frame + 6 + body;
        let messages = s.messages.iter().zip(&self.labels);
        let loops = messages.filter(|(m, _)| m.from == last && m.to == last);
        let loops = loops.map(|(_, label)| width(label) + 6).max().unwrap_or(0);
        let column = self.columns[last];
        let mut width = column.center + column.box_width / 2 + 2 + loops + column.lanes;
        for (note, text) in s.notes.iter().zip(&self.notes) {
            if let Some((_, right)) = self.note_columns(note, widest_line(text)) {
                width = width.max(right + 2);
            }
        }

        let mut c = Canvas::new(width, height)?;
        let footer = height - 3 - frame;
        for (person, column) in s.people.iter().zip(&self.columns) {
            draw_person(&mut c, frame, column, person);
            draw_person(&mut c, footer, column, person);
        }
        for team in &s.teams {
            self.draw_team(&mut c, team, footer + 3);
        }
        let first_row = frame + 3;
        for column in &self.columns {
            for row in first_row..footer {
                if c.get(row, column.center) == ' ' {
                    c.put(row, column.center, DOTTED_UPRIGHT);
                }
            }
        }

        let widths = self.active_widths();
        self.next = first_row + 1;
        self.draw_notes(&mut c, 0);
        self.place_blocks(0);
        for (i, message) in s.messages.iter().enumerate() {
            if i > 0 {
                self.place_blocks(i);
            }
            let row = self.next;
            self.message_rows.push(row);
            let end = |person: usize, right: bool| {
                let center = self.columns[person].center;
                match widths[person][i] {
                    0 => center,
                    bars if right => center + bars,
                    _ => center.saturating_sub(1),
                }
            };
            let (from, to) = (message.from, message.to);
            let start = end(from, from <= to);
            if from == to {
                draw_self_message(&mut c, start, row, &self.labels[i], message);
                self.next += 4;
            } else {
                draw_message(
                    &mut c,
                    start,
                    end(to, to < from),
                    row,
                    &self.labels[i],
                    message,
                );
                self.next += 2;
            }
            self.draw_notes(&mut c, i + 1);
        }
        self.place_blocks(s.messages.len());
        self.draw_activations(&mut c, first_row, footer - 1);
        self.draw_blocks(&mut c);
        // Again, because bars and frames cover them.
        for (i, row) in self.note_rows.iter().enumerate() {
            if let Some(row) = *row {
                self.draw_note(&mut c, i, row);
            }
        }
        Ok(c.text())
    }

    /// For each participant, the width of its bars at each message.
    fn active_widths(&self) -> Vec<Vec<usize>> {
        let s = self.sequence;
        let widths = (0..s.people.len()).map(|person| {
            let mut widths = vec![0; s.messages.len()];
            for (a, depth) in s.activations.iter().zip(&self.depths) {
                let messages = widths.get_mut(a.start..=a.end);
                if s.person(&a.person) == Some(person) {
                    let messages = messages.into_iter().flatten();
                    messages.for_each(|width| *width = (*width).max(depth * BAR_STEP + BAR));
                }
            }
            widths
        });
        widths.collect()
    }

    /// The columns just outside of the boxes of the participants `low` to `high`.
    fn span(&self, low: usize, high: usize) -> (usize, usize) {
        let (low, high) = (self.columns[low], self.columns[high]);
        let left = low.center.saturating_sub(low.box_width / 2 + 1);
        (left, high.center + high.box_width / 2 + 1)
    }

    /// The frame around the participants of a `box`.
    fn draw_team(&self, c: &mut Canvas, team: &Team, bottom: usize) {
        let members = team.members.iter().copied();
        let (Some(low), Some(high)) = (members.clone().min(), members.max()) else {
            return;
        };
        let (left, right) = self.span(low, high);
        c.line(0, left, right, CORNER_TL, CORNER_TR);
        write_tag(c, 0, left + 2, &team.label);
        c.line(bottom, left, right, CORNER_BL, CORNER_BR);
    }

    /// Gives rows to the borders of blocks before message `at`: ends, then starts, then dividers.
    fn place_blocks(&mut self, at: usize) {
        let blocks = &self.sequence.blocks;
        let mut take_row = || {
            self.next += 2;
            Some(self.next - 2)
        };
        for (block, bottom) in blocks.iter().zip(&mut self.bottoms) {
            if at > 0 && block.end + 1 == at {
                *bottom = take_row();
            }
        }
        for (block, top) in blocks.iter().zip(&mut self.tops).rev() {
            if block.branches[0].start == at {
                *top = take_row();
            }
        }
        for (block, dividers) in blocks.iter().zip(&mut self.dividers) {
            for (branch, divider) in block.branches.iter().zip(dividers).skip(1) {
                if branch.start == at {
                    *divider = take_row();
                }
            }
        }
    }

    fn draw_notes(&mut self, c: &mut Canvas, after: usize) {
        for (i, note) in self.sequence.notes.iter().enumerate() {
            if note.after == after && self.note_columns(note, 0).is_some() {
                self.note_rows[i] = Some(self.next);
                self.draw_note(c, i, self.next);
                self.next += note_height(&self.notes[i]);
            }
        }
    }

    /// The first and last column of a note, unless its participant is not known.
    fn note_columns(&self, note: &Note, text: usize) -> Option<(usize, usize)> {
        let width = text + 4;
        let a = self.columns[self.sequence.person(&note.first)?];
        let (left, width) = match note.side {
            Side::Left => {
                let right = a.center.saturating_sub(2);
                return Some((right.saturating_sub(width - 1), right));
            }
            Side::Right => (a.center + a.lanes + 2, width),
            Side::Over => (a.center.saturating_sub(width / 2), width),
            Side::Across => {
                let b = self.columns[self.sequence.person(&note.second)?];
                let width = width.max(a.center.abs_diff(b.center) + 3);
                let left = ((a.center + b.center) / 2).saturating_sub(width / 2);
                (left, width)
            }
        };
        Some((left, left + width - 1))
    }

    /// The width at which the text of a note wraps. 0 means never.
    fn note_budget(&self, note: &Note) -> usize {
        let center = |id| Some(self.columns[self.sequence.person(id)?].center);
        match (note.side, center(&note.first), center(&note.second)) {
            (Side::Left, Some(a), _) => a.saturating_sub(6),
            (Side::Right, ..) => 30,
            (Side::Across, Some(a), Some(b)) => (a.abs_diff(b) + 1).saturating_sub(4).max(40),
            _ => 40,
        }
    }

    fn draw_note(&self, c: &mut Canvas, i: usize, row: usize) {
        let text = &self.notes[i];
        let columns = self.note_columns(&self.sequence.notes[i], widest_line(text));
        let Some((left, right)) = columns else {
            return;
        };
        c.line(row, left, right, ROUND[0], ROUND[1]);
        let mut row = row + 1;
        for line in text.lines() {
            c.put(row, left, UPRIGHT);
            for col in left + 1..right {
                c.put(row, col, ' ');
            }
            c.put(row, right, UPRIGHT);
            c.write(row, left + 2, line);
            row += 1;
        }
        c.line(row, left, right, ROUND[2], ROUND[3]);
    }

    fn draw_activations(&self, c: &mut Canvas, first: usize, last: usize) {
        let s = self.sequence;
        for (a, depth) in s.activations.iter().zip(&self.depths) {
            let rows = &self.message_rows;
            let (Some(person), Some(&start), Some(&end)) =
                (s.person(&a.person), rows.get(a.start), rows.get(a.end))
            else {
                continue;
            };
            let mut top = start;
            for i in a.note.unwrap_or(s.notes.len())..s.notes.len() {
                if s.notes[i].after == a.start {
                    top = top.min(self.note_rows[i].unwrap_or(top));
                }
            }
            let message = &s.messages[a.end];
            let is_loop = message.from == message.to;
            let bottom = (end + if is_loop { 2 } else { 0 }).min(last);
            let left = self.columns[person].center + depth * BAR_STEP;
            for row in (top - 1).max(first)..=bottom {
                for col in left..left + BAR {
                    c.put(row, col, '█');
                }
            }
        }
    }

    fn draw_blocks(&self, c: &mut Canvas) {
        let mut frames = Vec::new();
        let mut shades = Vec::new();
        let mut border_rows = HashSet::new();
        for (i, block) in self.sequence.blocks.iter().enumerate() {
            let Some(area) = self.block_area(i) else {
                continue;
            };
            if let Some(shade) = block.shade {
                shades.push((area, shade));
                continue;
            }
            border_rows.extend([area.top, area.bottom]);
            border_rows.extend(self.dividers[i].iter().flatten());
            draw_block_frame(c, area, block, &self.dividers[i]);
            frames.push(area);
        }
        for area in frames {
            for row in (area.top + 1..area.bottom).filter(|row| !border_rows.contains(row)) {
                for col in area.left + 1..area.right {
                    if c.get(row, col) == ' ' {
                        c.put(row, col, '░');
                    }
                }
            }
        }
        for (area, shade) in shades {
            for row in area.top + 1..area.bottom {
                for col in area.left + 1..area.right {
                    // A darker shade covers a lighter one.
                    let under = c.get(row, col);
                    if under == ' ' || matches!(under, '░' | '▒') && under < shade {
                        c.put(row, col, shade);
                    }
                }
            }
        }
    }

    fn block_area(&self, number: usize) -> Option<Area> {
        let blocks = &self.sequence.blocks;
        let range = |block: &Block| (block.branches[0].start, block.end);
        let (start, end) = range(&blocks[number]);
        let (top, bottom) = (self.tops[number]?, self.bottoms[number]?);
        let messages = self.sequence.messages.get(start..=end)?;
        let ends = messages.iter().flat_map(|m| [m.from, m.to]);
        let (left, right) = self.span(ends.clone().min()?, ends.max()?);
        // Inner blocks are a little narrower.
        let contains = |block: &&Block| {
            let (from, to) = range(block);
            from <= start && to >= end && (from, to) != (start, end)
        };
        let depth = blocks.iter().filter(contains).count();
        let depth = depth.min((right - left) / 4);
        (top < bottom).then_some(Area {
            left: left + depth,
            top,
            right: right - depth,
            bottom,
        })
    }
}

fn activation_depths(activations: &[Activation]) -> Vec<usize> {
    let depth = |(i, a): (usize, &Activation)| {
        let contains = |&(j, b): &(usize, &Activation)| {
            let is_same = b.start == a.start && b.end == a.end;
            // Of two equal ones the later is the outer one.
            i != j
                && b.person == a.person
                && b.start <= a.start
                && b.end >= a.end
                && (!is_same || j > i)
        };
        activations.iter().enumerate().filter(contains).count()
    };
    activations.iter().enumerate().map(depth).collect()
}

fn message_labels(s: &Sequence) -> Vec<String> {
    let mut changes = s.numbering.iter().peekable();
    let mut next = None;
    let labels = s.messages.iter().enumerate().map(|(i, message)| {
        while let Some(change) = changes.next_if(|change| change.at <= i) {
            next = change.next;
        }
        let Some(number) = &mut next else {
            return message.text.clone();
        };
        let label = match message.text.as_str() {
            "" => format!("[{number}]"),
            text => format!("[{number}] {text}"),
        };
        *number = number.saturating_add(1);
        label
    });
    labels.collect()
}

fn draw_person(c: &mut Canvas, top: usize, column: &Column, label: &str) {
    let left = column.center.saturating_sub(column.box_width / 2);
    let right = left + column.box_width - 1;
    c.line(top, left, right, CORNER_TL, CORNER_TR);
    c.title(top + 1, left, right, label);
    c.line(top + 2, left, right, CORNER_BL, CORNER_BR);
}

/// The rows that a note takes with its border and a free row.
fn note_height(text: &str) -> usize {
    text.lines().count().max(1) + 3
}

/// Breaks long lines between words that ASCII white space separates.
fn wrap_note(text: &str, budget: usize) -> String {
    let mut out = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut words = line.split_ascii_whitespace();
        let first = words.next();
        let Some(first) = first.filter(|_| budget > 0 && width(line) > budget) else {
            out.push_str(line);
            continue;
        };
        out.push_str(first);
        let mut used = width(first);
        for word in words {
            let needed = width(word);
            if used + 1 + needed <= budget {
                out.push(' ');
                used += 1 + needed;
            } else {
                out.push('\n');
                used = needed;
            }
            out.push_str(word);
        }
    }
    out
}

fn draw_message(c: &mut Canvas, from: usize, to: usize, row: usize, label: &str, m: &Message) {
    let left = from.min(to);
    let dash = if m.dashed { DOTTED_ACROSS } else { ACROSS };
    for col in left..=from.max(to) {
        c.put(row, col, dash);
    }
    if m.arrow {
        c.put(row, to, if to > from { HEAD_RIGHT } else { HEAD_LEFT });
    }
    c.write(row - 1, left + 2, label);
}

fn draw_self_message(c: &mut Canvas, center: usize, row: usize, label: &str, m: &Message) {
    let dash = if m.dashed { DOTTED_ACROSS } else { ACROSS };
    let right = center + width(label).max(4) + 3;
    for (row, corner) in [(row, CORNER_TR), (row + 2, CORNER_BR)] {
        c.put(row, center, TEE_RIGHT);
        for col in center + 1..right {
            c.put(row, col, dash);
        }
        c.put(row, right, corner);
    }
    c.put(row + 1, right, UPRIGHT);

    if m.arrow {
        c.put(row + 2, center + 1, HEAD_LEFT);
    }
    c.write(row + 1, center + 1, label);
}

/// Puts a border character over a blank, a lifeline or an activation bar.
fn put_border(c: &mut Canvas, row: usize, col: usize, glyph: char) {
    if matches!(c.get(row, col), ' ' | DOTTED_UPRIGHT | '█') {
        c.put(row, col, glyph);
    }
}

/// The double frame of a block.
fn draw_block_frame(c: &mut Canvas, area: Area, block: &Block, dividers: &[Option<usize>]) {
    let Area {
        left,
        top,
        right,
        bottom,
    } = area;
    if right <= left {
        return;
    }
    for (row, start, end) in [(top, '╔', '╗'), (bottom, '╚', '╝')] {
        put_border(c, row, left, start);
        for col in left + 1..right {
            put_border(c, row, col, '═');
        }
        put_border(c, row, right, end);
        if row == top {
            write_tag(c, top, left + 2, &block.kind);
            write_tag(
                c,
                top,
                left + 6 + block.kind.len(),
                &block.branches[0].label,
            );
        }
    }
    for (branch, row) in block.branches.iter().zip(dividers).skip(1) {
        let Some(row) = row.filter(|&row| row > top && row < bottom) else {
            continue;
        };
        c.put(row, left, '╠');
        c.put(row, right, '╣');
        for col in left + 1..right {
            put_border(c, row, col, DOTTED_ACROSS);
        }
        write_tag(c, row, left + 2, &branch.label);
    }
    for row in top + 1..bottom {
        if !dividers.contains(&Some(row)) {
            put_border(c, row, left, '║');
            put_border(c, row, right, '║');
        }
    }
}

fn write_tag(c: &mut Canvas, row: usize, col: usize, label: &str) {
    if !label.is_empty() {
        c.write(row, col, &format!("[{label}]"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_without_a_drawing_become_arrows_with_one() {
        let source = "sequenceDiagram\n  A-)B: async -) stays\n  B--)A: dashed async\n  \
                      A-xB: cross\n  B--xA: dashed cross\n  A<<->>B: both ways\n  \
                      Note over A: -x stays\n  A->>B: plain\n  web-xhr->>A: name with -x";
        assert_eq!(
            known_arrows(source),
            "sequenceDiagram\n  A->>B: async -) stays\n  B-->>A: dashed async\n  \
             A->>B: cross\n  B-->>A: dashed cross\n  A->>B: both ways\n  \
             Note over A: -x stays\n  A->>B: plain\n  web-xhr->>A: name with -x"
        );
        assert!(draw(source).is_ok_and(|text| text.contains("async -) stays")));
    }
}
