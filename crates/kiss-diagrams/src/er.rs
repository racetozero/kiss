//! `erDiagram`: entities as tables on a grid, with lines between them.

use crate::Result;
use crate::canvas::Canvas;
use crate::glyphs::*;
use crate::text::{split_header, width};
use std::collections::HashMap;

struct Attribute<'a> {
    kind: String,
    name: String,
    /// `PK`, `FK` and `UK`, joined with commas.
    keys: Vec<&'a str>,
}

struct Entity<'a> {
    name: &'a str,
    attributes: Vec<Attribute<'a>>,
}

struct Link<'a> {
    from: usize,
    to: usize,
    /// The signs for how many: `1`, `?`, `+` or `*`.
    from_sign: char,
    to_sign: char,
    dashed: bool,
    label: &'a str,
}

#[derive(Default)]
struct Diagram<'a> {
    entities: Vec<Entity<'a>>,
    names: HashMap<&'a str, usize>,
    links: Vec<Link<'a>>,
}

const KEYS: [&str; 3] = ["PK", "FK", "UK"];

impl<'a> Diagram<'a> {
    fn parse(source: &'a str) -> Result<Diagram<'a>> {
        let (head, lines) = split_header(source, "`erDiagram`")?;
        if !head.eq_ignore_ascii_case("erdiagram") {
            refuse!("expected `erDiagram` header, got {head:?}");
        }
        let mut d = Diagram::default();
        let mut open: Option<usize> = None;
        for line in lines {
            if let Some(entity) = open {
                if line == "}" {
                    open = None;
                } else {
                    let attribute = read_attribute(line)?;
                    d.entities[entity].attributes.push(attribute);
                }
                continue;
            }
            if line == "}" {
                refuse!("stray `}}` outside any entity block");
            }
            if !line.contains("--") && !line.contains("..") {
                if let Some(name) = line.strip_suffix('{').map(str::trim) {
                    if name.is_empty() {
                        refuse!("entity block opener missing entity name");
                    }
                    if is_entity_name(name) {
                        open = Some(d.entity(name));
                        continue;
                    }
                }
                if let Some((name, list)) = line.split_once(" {")
                    && let Some(list) = list.strip_suffix('}')
                    && is_entity_name(name.trim())
                {
                    let entity = d.entity(name.trim());
                    let attributes = read_attribute_list(list.trim());
                    d.entities[entity].attributes.extend(attributes);
                    continue;
                }
            }
            d.read_link(line)?;
        }
        if let Some(open) = open {
            let name = d.entities[open].name;
            refuse!("unclosed entity block for `{name}` (missing `}}`)");
        }
        Ok(d)
    }

    fn entity(&mut self, name: &'a str) -> usize {
        *self.names.entry(name).or_insert_with(|| {
            let attributes = Vec::new();
            self.entities.push(Entity { name, attributes });
            self.entities.len() - 1
        })
    }

    /// Reads `CUSTOMER ||--o{ ORDER : places`.
    fn read_link(&mut self, line: &'a str) -> Result<()> {
        let (head, label) = line.split_once(':').unwrap_or((line, ""));
        let connector = ["--", ".."].iter().filter_map(|c| head.find(c)).min();
        let Some(connector) = connector else {
            refuse!("relationship line missing `--` or `..` connector: {line:?}");
        };
        let (left, right) = (head[..connector].trim(), head[connector + 2..].trim());
        let left_side = left.rsplit_once(char::is_whitespace);
        let Some((from, sign)) = left_side else {
            refuse!("left side missing entity name + cardinality: {line:?}");
        };
        let from_sign = match sign {
            "||" => '1',
            "|o" => '?',
            "}|" => '+',
            "}o" => '*',
            _ => refuse!(
                "invalid left-side cardinality {sign:?} (expected ||, |o, }}|, or }}o) in {line:?}"
            ),
        };
        let Some((sign, to)) = right.split_once(char::is_whitespace) else {
            refuse!("right side missing cardinality + entity name: {line:?}");
        };
        let to_sign = match sign {
            "||" => '1',
            "o|" => '?',
            "|{" => '+',
            "o{" => '*',
            _ => refuse!(
                "invalid right-side cardinality {sign:?} (expected ||, o|, |{{, or o{{) in {line:?}"
            ),
        };
        let (from, to) = (self.entity(from.trim_end()), self.entity(to.trim_start()));
        self.links.push(Link {
            from,
            to,
            from_sign,
            to_sign,
            dashed: head[connector..].starts_with('.'),
            label: label.trim().trim_matches('"'),
        });
        Ok(())
    }
}

fn is_entity_name(name: &str) -> bool {
    let is_part = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    !name.is_empty() && name.chars().all(is_part)
}

/// Reads `type name PK "comment" type name ...` on the line of the entity. Comments are not drawn.
fn read_attribute_list(list: &str) -> Vec<Attribute<'static>> {
    // Each comment becomes a word of its own when white space is around it, and part of a word if
    // not.
    let comment = |number: usize| format!("__COMMENT{number}__");
    let parts: Vec<&str> = list.split('"').collect();
    let count = (parts.len() - 1) / 2;
    let mut plain = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 2 * count {
            // The quote before this part has no other one.
            plain.push('"');
            plain.push_str(part);
        } else if i % 2 == 0 {
            plain.push_str(part);
        } else {
            plain.push_str(&comment(i / 2));
        }
    }
    let is_comment = |word: &&str| {
        let number = word
            .strip_prefix("__COMMENT")
            .and_then(|w| w.strip_suffix("__"));
        number.is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n < count))
    };
    let mut out: Vec<Attribute> = Vec::new();
    let mut kind: Option<&str> = None;
    let mut is_named = false;
    for word in plain.split_whitespace().filter(|word| !is_comment(word)) {
        let key = KEYS.into_iter().find(|key| *key == word);
        match (kind, key, out.last_mut()) {
            (Some(kind), ..) if !is_named => {
                out.push(Attribute {
                    kind: kind.to_owned(),
                    name: word.to_owned(),
                    keys: Vec::new(),
                });
                is_named = true;
            }
            (Some(_), Some(key), Some(attribute)) => attribute.keys.push(key),
            _ => {
                kind = Some(word);
                is_named = false;
            }
        }
    }
    out
}

/// Reads `type name PK,FK "comment"`.
fn read_attribute(line: &str) -> Result<Attribute<'_>> {
    let mut quotes = line.rmatch_indices('"').map(|(at, _)| at);
    let comment = quotes.nth(1).unwrap_or(line.len());
    let mut words = line[..comment].split_whitespace();
    let Some(kind) = words.next() else {
        refuse!("attribute row missing type: {line:?}");
    };
    let Some(name) = words.next() else {
        refuse!("attribute row missing name: {line:?}");
    };
    let keys = words.flat_map(|word| word.split(',')).map(str::trim);
    let keys: Vec<&str> = keys.filter(|key| !key.is_empty()).collect();
    if let Some(key) = keys.iter().find(|key| !KEYS.contains(key)) {
        refuse!("unknown attribute key {key:?} (expected PK / FK / UK) in {line:?}");
    }
    Ok(Attribute {
        kind: kind.to_owned(),
        name: name.to_owned(),
        keys,
    })
}

/// The box of an entity.
#[derive(Clone, Copy)]
struct Area {
    col: usize,
    row: usize,
    width: usize,
    height: usize,
    /// The widths of the types and of the names in it.
    columns: [usize; 2],
}

impl Area {
    fn right(&self) -> usize {
        self.col + self.width - 1
    }
}

/// Rows between two rows of entities.
const ROW_GAP: usize = 3;

pub fn draw(source: &str, budget: usize) -> Result<String> {
    let d = Diagram::parse(source)?;
    if d.entities.is_empty() {
        return Ok(String::new());
    }
    let count = d.entities.len();
    let mut areas: Vec<Area> = d.entities.iter().map(Entity::area).collect();
    let single = areas.iter().map(|area| area.width).sum::<usize>() + 4 * (count - 1);
    let mut across = count;
    if single > budget {
        across = (1..).find(|n| n * n >= count).unwrap_or(count);
    }
    let mut widths = vec![0; across];
    for (i, area) in areas.iter().enumerate() {
        widths[i % across] = area.width.max(widths[i % across]);
    }
    // The space after each entity.
    let mut gaps = vec![4; count];
    for link in d.links.iter().filter(|l| l.from / across == l.to / across) {
        for gap in &mut gaps[link.from.min(link.to)..link.from.max(link.to)] {
            *gap = (*gap).max(width(link.label).max(2) + 4);
        }
    }
    let mut row = usize::from(d.links.iter().any(|link| !link.label.is_empty()));
    let mut columns = 0;
    for (areas, gaps) in areas.chunks_mut(across).zip(gaps.chunks(across)) {
        let mut col = 0;
        for ((area, gap), width) in areas.iter_mut().zip(gaps).zip(&widths) {
            (area.col, area.row) = (col, row);
            col += width + gap;
            columns = columns.max(area.right() + 1);
        }
        row += areas.iter().map(|area| area.height).max().unwrap_or(0) + ROW_GAP;
    }
    let is_crossing = |link: &Link| link.from / across != link.to / across;
    if d.links.iter().any(is_crossing) {
        columns += 2;
    }
    let mut c = Canvas::new(columns, row - ROW_GAP)?;
    for (entity, area) in d.entities.iter().zip(&areas) {
        entity.draw(&mut c, area);
    }
    // The places that labels of links between rows take: row, first column, and the one after.
    let mut taken = Vec::new();
    for link in d.links.iter().filter(|link| link.from != link.to) {
        let (from, to) = (&areas[link.from], &areas[link.to]);
        if is_crossing(link) {
            let is_last = |i: usize| i + 1 == count || (i + 1).is_multiple_of(across);
            let from = (from, is_last(link.from));
            link.draw_outside(&mut c, from, (to, is_last(link.to)), &mut taken);
        } else {
            link.draw(&mut c, from, to);
        }
    }
    Ok(c.text())
}

impl Entity<'_> {
    fn area(&self) -> Area {
        let attributes = self.attributes.iter();
        let kinds = attributes.clone().map(|a| width(&a.kind)).max();
        let names = attributes.clone().map(|a| width(&a.name)).max();
        let keys = attributes
            .map(|a| (3 * a.keys.len()).saturating_sub(1))
            .max();
        let columns = [kinds.unwrap_or(0), names.unwrap_or(0)];
        let table = keys.map_or(0, |keys| columns[0] + columns[1] + keys + 8);
        Area {
            col: 0,
            row: 0,
            width: table.max(width(self.name) + 6),
            height: match self.attributes.len() {
                0 => 3,
                rows => rows + 4,
            },
            columns,
        }
    }

    fn draw(&self, c: &mut Canvas, area: &Area) {
        let (left, right) = (area.col, area.right());
        c.line(area.row, left, right, CORNER_TL, CORNER_TR);
        c.title(area.row + 1, left, right, self.name);
        if !self.attributes.is_empty() {
            c.line(area.row + 2, left, right, TEE_RIGHT, TEE_LEFT);
        }
        let names = left + 4 + area.columns[0];
        for (row, a) in (area.row + 3..).zip(&self.attributes) {
            c.put(row, left, UPRIGHT);
            c.write(row, left + 3, &a.kind);
            c.write(row, names, &a.name);
            c.write(row, names + 1 + area.columns[1], &a.keys.join(","));
            c.put(row, right, UPRIGHT);
        }
        c.line(
            area.row + area.height - 1,
            left,
            right,
            CORNER_BL,
            CORNER_BR,
        );
    }
}

impl Link<'_> {
    fn across(&self) -> char {
        if self.dashed { '┄' } else { ACROSS }
    }

    /// Draws a link between two entities of one row.
    fn draw(&self, c: &mut Canvas, a: &Area, b: &Area) {
        let (left, right, signs) = if a.right() < b.col {
            (a, b, [self.from_sign, self.to_sign])
        } else {
            (b, a, [self.to_sign, self.from_sign])
        };
        let (low, high) = (left.right() + 1, right.col.saturating_sub(1));
        if high <= low {
            return;
        }
        let row = a.row + 1;
        if !self.dashed {
            c.stamp(row, low - 1, TEE_LEFT);
            c.stamp(row, right.col, TEE_RIGHT);
        }
        for col in low + 1..high {
            c.stamp(row, col, self.across());
        }
        c.stamp(row, low, signs[0]);
        c.stamp(row, high, signs[1]);
        if !self.label.is_empty() {
            let free = (high - low + 1).saturating_sub(width(self.label));
            c.write(a.row - 1, low + free / 2, self.label);
        }
    }

    /// Draws a link between two rows, which runs along the right edge of the canvas. Only the last
    /// entity of a row gets a line all the way there.
    fn draw_outside(
        &self,
        c: &mut Canvas,
        (a, a_is_last): (&Area, bool),
        (b, b_is_last): (&Area, bool),
        taken: &mut Vec<(usize, usize, usize)>,
    ) {
        let spine = c.width - 1;
        let down = a.row < b.row;
        let (upper, lower) = if down { (a, b) } else { (b, a) };
        let (start, end) = if down {
            (CORNER_TR, CORNER_BR)
        } else {
            (CORNER_BR, CORNER_TR)
        };
        self.draw_end(c, a, self.from_sign, TEE_LEFT, a_is_last);
        c.stamp(a.row + 1, spine, start);
        for row in upper.row + 2..=lower.row {
            c.stamp(row, spine, if self.dashed { '┆' } else { UPRIGHT });
        }
        c.stamp(b.row + 1, spine, end);
        self.draw_end(c, b, self.to_sign, TEE_RIGHT, b_is_last);
        if self.label.is_empty() {
            return;
        }
        let width = width(self.label);
        let col = spine.saturating_sub(width + 1);
        // The first of the rows between where the label meets no other one.
        let first = upper.row + upper.height;
        let is_free = |row: &usize| {
            let mut taken = taken.iter();
            !taken.any(|&(r, from, end)| r == *row && from < col + width && col < end)
        };
        let row = (first..first + ROW_GAP).find(is_free).unwrap_or(first);
        taken.push((row, col, col + width));
        c.write(row, col, self.label);
    }

    fn draw_end(&self, c: &mut Canvas, area: &Area, sign: char, tee: char, is_last: bool) {
        let row = area.row + 1;
        if !self.dashed {
            c.stamp(row, area.right(), tee);
        }
        c.stamp(row, area.right() + 1, sign);
        if is_last {
            for col in area.right() + 2..c.width - 1 {
                c.stamp(row, col, self.across());
            }
        }
    }
}
