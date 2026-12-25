//! `block`: tiles in rows, with arrows between neighbors and a list of the other links.

use crate::text::{centered, first_word, is_description, shortened, split_header, width};
use crate::{Error, Result, TOO_LARGE};
use std::collections::HashMap;

struct Tile<'a> {
    id: &'a str,
    text: &'a str,
    span: usize,
}

impl Tile<'_> {
    fn label(&self) -> &str {
        if self.text.is_empty() {
            self.id
        } else {
            self.text
        }
    }
}

struct Link<'a> {
    from: &'a str,
    to: &'a str,
    label: Option<&'a str>,
}

/// Where a tile stands: the columns `start..end` of a row.
#[derive(Clone, Copy)]
struct Place {
    row: usize,
    start: usize,
    end: usize,
}

/// How the second tile of a link stands to the first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Neighbor {
    After,
    Before,
    Below,
    Above,
    Apart,
}

/// Columns that a drawing can have.
const MAX_COLUMNS: usize = 1_000_000;

pub fn draw(source: &str, budget: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`block-beta` or `block`")?;
    if !matches!(
        &*first_word(head).to_ascii_lowercase(),
        "block-beta" | "block"
    ) {
        refuse!("expected `block-beta` or `block` header, got {head:?}");
    }
    let mut columns = 1;
    let mut tiles = Vec::new();
    let mut links = Vec::new();
    // Nested blocks are not drawn.
    let mut depth: usize = 0;
    for line in lines.into_iter().filter(|line| !is_description(line)) {
        let after = line.strip_prefix("columns");
        if line.eq_ignore_ascii_case("end") {
            depth = depth.saturating_sub(1);
        } else if let Some(count) = after.filter(|after| after.starts_with([' ', '\t'])) {
            if depth == 0 {
                columns = read_columns(count.trim())?;
            }
        } else if first_word(line).eq_ignore_ascii_case("block") {
            depth += 1;
        } else if depth == 0 && line.contains("-->") {
            links.push(read_link(line)?);
        } else if depth == 0 {
            read_tiles(line, &mut tiles);
        }
    }
    let mut out = String::new();
    if tiles.is_empty() {
        push_links(&mut out, links.iter());
        return Ok(out);
    }

    let places = place_tiles(&tiles, columns)?;
    let ids = tiles.iter().map(|tile| tile.id);
    let named: HashMap<&str, Place> = ids.zip(places.iter().copied()).collect();
    let links: Vec<(&Link, Neighbor)> = links
        .iter()
        .map(|link| (link, neighbor(&named, link)))
        .collect();
    let widths = tile_widths(&tiles, &places, columns, budget);
    let last_row = places[places.len() - 1].row;
    for row in 0..=last_row {
        let mut lines = [String::new(), String::new(), String::new()];
        // The cell after the tile that ends at a column, and the middle of the one that starts
        // there.
        let mut gaps = HashMap::new();
        let mut centers = HashMap::new();
        let mut x = 0;
        for (tile, place) in tiles.iter().zip(&places).filter(|(_, p)| p.row == row) {
            let inner = widths[place.start..place.end].iter().sum::<usize>()
                + 3 * (place.end - place.start - 1);
            let line = "─".repeat(inner + 2);
            let label = match inner {
                0 => String::new(),
                _ => centered(&shortened(tile.label(), inner), inner),
            };
            if x > 0 {
                lines.iter_mut().for_each(|line| line.push(' '));
            }
            lines[0] += &format!("┌{line}┐");
            lines[1] += &format!("│ {label} │");
            lines[2] += &format!("└{line}┘");
            centers.insert(place.start, x + 2 + inner / 2);
            x += inner + 4;
            gaps.insert(place.end, x);
            x += 1;
        }
        let from_row = links.iter().filter_map(|(link, kind)| {
            let from = named.get(link.from).filter(|from| from.row == row)?;
            match kind {
                Neighbor::After => Some((*gaps.get(&from.end)?, '►')),
                Neighbor::Before => Some((*gaps.get(&from.start)?, '◄')),
                _ => None,
            }
        });
        let below = links.iter().filter_map(|(link, kind)| {
            let (upper, glyph) = match kind {
                Neighbor::Below => (link.from, '▼'),
                Neighbor::Above => (link.to, '▲'),
                _ => return None,
            };
            let upper = named.get(upper).filter(|upper| upper.row == row)?;
            Some((*centers.get(&upper.start)?, glyph))
        });
        out += &format!("{}\n", lines[0]);
        // By character, not by cell: with wide characters the crate misses the gap.
        let count = lines[1].chars().count();
        let from_row = from_row.filter(|(at, _)| *at <= count);
        out += with_glyphs(&lines[1], from_row).trim_end_matches(' ');
        out += &format!("\n{}\n", lines[2]);
        if row < last_row {
            out += &with_glyphs("", below);
            out.push('\n');
        }
    }
    let apart = links.iter().filter(|(_, kind)| *kind == Neighbor::Apart);
    let mut apart = apart.map(|(link, _)| *link).peekable();
    if apart.peek().is_some() {
        out.push('\n');
    }
    push_links(&mut out, apart);
    Ok(out)
}

fn read_columns(text: &str) -> Result<usize> {
    let Ok(columns) = text.parse() else {
        refuse!("invalid `columns` value {text:?}: must be a positive integer");
    };
    if columns == 0 {
        refuse!("`columns 0` is invalid — column count must be ≥ 1");
    }
    Ok(columns)
}

/// Fills the rows with the tiles in order.
fn place_tiles(tiles: &[Tile], columns: usize) -> Result<Vec<Place>> {
    let (mut row, mut col) = (0, 0);
    let place = |tile: &Tile| {
        let span = tile.span.min(columns);
        if col > 0 && col + span > columns {
            row += 1;
            col = 0;
        }
        let place = Place {
            row,
            start: col,
            end: col + span,
        };
        col += span;
        if col > MAX_COLUMNS {
            return Err(Error::Parse(TOO_LARGE.into()));
        }
        if col >= columns {
            row += 1;
            col = 0;
        }
        Ok(place)
    };
    tiles.iter().map(place).collect()
}

fn neighbor(named: &HashMap<&str, Place>, link: &Link) -> Neighbor {
    let (Some(a), Some(b)) = (named.get(link.from), named.get(link.to)) else {
        return Neighbor::Apart;
    };
    if a.row == b.row && a.end == b.start {
        Neighbor::After
    } else if a.row == b.row && b.end == a.start {
        Neighbor::Before
    } else if a.start >= b.end || b.start >= a.end {
        Neighbor::Apart
    } else if a.row + 1 == b.row {
        Neighbor::Below
    } else if b.row + 1 == a.row {
        Neighbor::Above
    } else {
        Neighbor::Apart
    }
}

/// The inner width of each used column. While the row is too wide, the widest column shrinks.
fn tile_widths(tiles: &[Tile], places: &[Place], columns: usize, budget: usize) -> Vec<usize> {
    let used = places.iter().map(|place| place.end).max().unwrap_or(0);
    let mut widths = vec![1; used];
    for (tile, place) in tiles.iter().zip(places) {
        let span = place.end - place.start;
        let each = width(tile.label()).saturating_sub(3 * (span - 1));
        for column in &mut widths[place.start..place.end] {
            *column = each.div_ceil(span).max(*column);
        }
    }
    // Columns without a tile count, too.
    let total = columns.saturating_mul(3).saturating_sub(1);
    let total = total.saturating_add(columns - used.min(columns));
    let total = total.saturating_add(widths.iter().sum());
    for _ in 0..total.saturating_sub(budget).min(100) {
        let widest = (0..used).rev().max_by_key(|&i| widths[i]);
        match widest.map(|i| &mut widths[i]) {
            Some(widest) if *widest > 1 => *widest -= 1,
            _ => break,
        }
    }
    widths
}

/// `line` with characters replaced, and longer if needed.
fn with_glyphs(line: &str, glyphs: impl Iterator<Item = (usize, char)>) -> String {
    let mut chars: Vec<char> = line.chars().collect();
    for (at, glyph) in glyphs {
        if at >= chars.len() {
            chars.resize(at + 1, ' ');
        }
        chars[at] = glyph;
    }
    chars.into_iter().collect()
}

fn push_links<'a>(out: &mut String, links: impl Iterator<Item = &'a Link<'a>>) {
    for (i, link) in links.enumerate() {
        if i == 0 {
            *out += "Edges:\n";
        }
        *out += &format!("  {} ──► {}", link.from, link.to);
        if let Some(label) = link.label {
            *out += &format!(" [{label}]");
        }
        out.push('\n');
    }
}

/// Reads `a --> b` or `a -->|label| b`.
fn read_link(line: &str) -> Result<Link<'_>> {
    let (from, to) = line.split_once("-->").unwrap_or((line, ""));
    let (from, mut to) = (from.trim(), to.trim());
    if from.is_empty() {
        refuse!("edge has empty source in {line:?}");
    }
    let mut label = None;
    if let Some((text, rest)) = to.strip_prefix('|').and_then(|to| to.rsplit_once('|')) {
        label = Some(text.trim());
        to = rest.trim();
    }
    if to.is_empty() {
        refuse!("edge has empty target in {line:?}");
    }
    Ok(Link { from, to, label })
}

/// Reads `id`, `id[text]`, `id["text"]` and `id:2`, separated by white space.
fn read_tiles<'a>(line: &'a str, tiles: &mut Vec<Tile<'a>>) {
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let end = rest.find(|c: char| c == '[' || c == ':' || c.is_whitespace());
        let (id, after) = rest.split_at(end.unwrap_or(rest.len()));
        if id.is_empty() {
            return;
        }
        rest = after;
        let mut text = "";
        if let Some(after) = rest.strip_prefix('[') {
            let (close, after) = match after.strip_prefix('"') {
                Some(after) => ('"', after),
                None => (']', after),
            };
            (text, rest) = after.split_once(close).unwrap_or((after, ""));
            if close == '"' {
                rest = rest.strip_prefix(']').unwrap_or(rest);
            }
        }
        let mut span = 1;
        if let Some(after) = rest.strip_prefix(':') {
            rest = after.trim_start_matches(|c: char| c.is_ascii_digit());
            let digits = &after[..after.len() - rest.len()];
            span = digits.parse().unwrap_or(1).max(1);
        }
        tiles.push(Tile { id, text, span });
        rest = rest.trim_start();
    }
}
