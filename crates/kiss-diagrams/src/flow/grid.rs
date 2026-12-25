//! The character grid that graphs are drawn on, with the shortest-path router for edges.

use super::{Cell, Geom, Shape, Stroke};
use crate::glyphs::*;
use crate::text::char_width;
use crate::{Error, MAX_CELLS, Result, TOO_LARGE};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use unicode_width::UnicodeWidthChar;

/// The directions in which lines leave a cell.
pub const UP: u8 = 1;
pub const DOWN: u8 = 2;
pub const LEFT: u8 = 4;
pub const RIGHT: u8 = 8;

/// Line characters by direction bits, and the same for thick lines.
const LINES: [char; 16] = [
    ' ', '│', '│', '│', '─', '┘', '┐', '┤', '─', '└', '┌', '├', '─', '┴', '┬', '┼',
];
const THICK_LINES: [char; 16] = [
    ' ', '┃', '┃', '┃', '━', '┛', '┓', '┫', '━', '┗', '┏', '┣', '━', '┻', '┳', '╋',
];

/// What the router finds in a cell.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Free,
    Node,
    /// A line in this direction.
    Across,
    Upright,
    /// The area between the nodes.
    Inner,
}

#[derive(Clone, Copy)]
struct Spot {
    glyph: char,
    dirs: u8,
    kind: Kind,
    /// Later lines leave the cell alone.
    protected: bool,
    /// The right half of a wide character.
    continued: bool,
}

const BLANK: Spot = Spot {
    glyph: ' ',
    dirs: 0,
    kind: Kind::Free,
    protected: false,
    continued: false,
};

pub struct Grid {
    width: usize,
    pub height: usize,
    spots: Vec<Spot>,
    /// Combining characters, by cell.
    marks: HashMap<usize, String>,
    /// For each cell the place in `urls` plus one, or nothing before the first link.
    links: Vec<u32>,
    urls: Vec<String>,
    /// The router's cost of each cell; the high half is the search that it belongs to.
    costs: Vec<u64>,
    /// The direction from which the router came to each cell, as a place in [`STEPS`].
    came: Vec<u8>,
    search: u64,
}

/// Right, down, left, up, as the router tries them.
const STEPS: u8 = 4;

impl Grid {
    pub fn new(width: usize, height: usize) -> Result<Grid> {
        let count = width.checked_mul(height).filter(|&n| n <= MAX_CELLS);
        let count = count.ok_or_else(|| Error::Parse(TOO_LARGE.into()))?;
        Ok(Grid {
            width,
            height,
            spots: vec![BLANK; count],
            marks: HashMap::new(),
            links: Vec::new(),
            urls: Vec::new(),
            costs: Vec::new(),
            came: Vec::new(),
            search: 0,
        })
    }

    fn at(&self, col: usize, row: usize) -> Option<usize> {
        (col < self.width && row < self.height).then(|| row * self.width + col)
    }

    fn spot(&mut self, col: usize, row: usize) -> Option<&mut Spot> {
        self.at(col, row).map(|at| &mut self.spots[at])
    }

    pub fn get(&self, col: usize, row: usize) -> char {
        self.at(col, row).map_or(' ', |at| self.spots[at].glyph)
    }

    pub fn set(&mut self, col: usize, row: usize, glyph: char) {
        let Some(at) = self.at(col, row).filter(|&at| !self.spots[at].continued) else {
            return;
        };
        let is_wide = char_width(glyph) == 2;
        if is_wide && col + 1 >= self.width {
            return;
        }
        self.release(col, at);
        if is_wide {
            self.release(col + 1, at + 1);
            let right = &mut self.spots[at + 1];
            right.glyph = ' ';
            right.continued = true;
            right.protected = true;
        }
        self.spots[at].glyph = glyph;
    }

    /// Forgets what belongs to the character of a cell: its combining marks and its right half.
    fn release(&mut self, col: usize, at: usize) {
        if !self.marks.is_empty() {
            self.marks.remove(&at);
        }
        if col + 1 < self.width && self.spots[at + 1].continued {
            self.spots[at + 1].continued = false;
            self.spots[at + 1].protected = false;
        }
    }

    pub fn protect(&mut self, col: usize, row: usize, protected: bool) {
        if let Some(spot) = self.spot(col, row) {
            spot.protected = protected;
        }
    }

    /// Sets a glyph that later lines leave alone.
    pub fn set_fixed(&mut self, col: usize, row: usize, glyph: char) {
        self.set(col, row, glyph);
        self.protect(col, row, true);
    }

    /// Adds lines to a cell, unless something other than lines is protected there.
    pub fn add_dirs(&mut self, col: usize, row: usize, dirs: u8) {
        if let Some(spot) = self.spot(col, row)
            && !spot.continued
            && (!spot.protected || spot.dirs != 0)
        {
            spot.dirs |= dirs;
            let glyph = LINES[usize::from(spot.dirs)];
            self.set(col, row, glyph);
        }
    }

    pub fn replace_dirs(&mut self, col: usize, row: usize, dirs: u8) {
        if let Some(spot) = self.spot(col, row)
            && (!spot.protected || spot.dirs != 0)
        {
            spot.dirs = dirs;
            self.set(col, row, LINES[usize::from(dirs)]);
        }
    }

    /// Notes lines of a cell without drawing them: later lines join them there.
    pub fn note_dirs(&mut self, col: usize, row: usize, note: impl Fn(u8) -> u8) {
        if let Some(spot) = self.spot(col, row) {
            spot.dirs = note(spot.dirs);
        }
    }

    /// Marks the cells of a box for the router. Only a node replaces another kind.
    pub fn mark(&mut self, col: usize, row: usize, width: usize, height: usize, kind: Kind) {
        for y in row..(row + height).min(self.height) {
            let from = y * self.width;
            let cols = from + col.min(self.width)..from + (col + width).min(self.width);
            for spot in &mut self.spots[cols] {
                if kind == Kind::Node || spot.kind == Kind::Free {
                    spot.kind = kind;
                }
            }
        }
    }

    pub fn kind(&self, col: usize, row: usize) -> Option<Kind> {
        self.at(col, row).map(|at| self.spots[at].kind)
    }

    /// Outside of the grid counts as a node.
    pub fn is_box(&self, col: usize, row: usize) -> bool {
        self.kind(col, row).is_none_or(|kind| kind == Kind::Node)
    }

    /// Whether a line can run through a cell.
    pub fn is_free(&self, cell: Cell) -> bool {
        self.at(cell.col, cell.row).is_some_and(|at| {
            let spot = &self.spots[at];
            spot.kind != Kind::Node && (!spot.protected || spot.dirs != 0)
        })
    }

    /// The drawing without blank lines around it.
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.width * self.height + self.height);
        let mut blank = 0;
        let mut line = String::new();
        for (row, spots) in self.spots.chunks(self.width).enumerate() {
            line.clear();
            let mut link = 0;
            for (col, spot) in spots.iter().enumerate() {
                let at = row * self.width + col;
                if spot.continued {
                    continue;
                }
                let next = self.links.get(at).copied().unwrap_or(0);
                if next != link {
                    if link != 0 {
                        line.push_str(LINK_END);
                    }
                    if next != 0 {
                        line.push_str("\x1b]8;;");
                        line.push_str(&self.urls[next as usize - 1]);
                        line.push_str("\x1b\\");
                    }
                    link = next;
                }
                line.push(spot.glyph);
                if let Some(marks) = self.marks.get(&at) {
                    line.push_str(marks);
                }
            }
            if link != 0 {
                line.push_str(LINK_END);
            }
            let shown = if self.links.is_empty() {
                line.trim_end()
            } else {
                line.trim_end_matches(' ')
            };
            if shown.is_empty() {
                blank += 1;
                continue;
            }
            if !out.is_empty() {
                out.extend(std::iter::repeat_n('\n', blank + 1));
            }
            blank = 0;
            out.push_str(shown);
        }
        out
    }

    /// Writes one line of text. Characters that do not fit are dropped.
    pub fn write(&mut self, col: usize, row: usize, text: &str, protect: bool) {
        if row >= self.height {
            return;
        }
        let mut col = col;
        let mut last = None;
        for c in text.chars() {
            let width = c.width().unwrap_or(1);
            if width == 0 {
                if let Some(last) = last {
                    self.marks.entry(last).or_default().push(c);
                }
                continue;
            }
            if col + width > self.width {
                break;
            }
            last = None;
            let at = row * self.width + col;
            if !self.spots[at].continued {
                self.set(col, row, c);
                self.spots[at].protected |= protect;
                last = Some(at);
            }
            col += width;
        }
    }

    pub fn link(&mut self, col: usize, row: usize, width: usize, url: &str) {
        self.links.resize(self.spots.len(), 0);
        let known = self.urls.iter().position(|known| known == url);
        let known = known.unwrap_or_else(|| {
            self.urls.push(url.to_owned());
            self.urls.len() - 1
        });
        for col in col..col + width {
            if let Some(at) = self.at(col, row) {
                self.links[at] = known as u32 + 1;
            }
        }
    }

    pub fn frame(&mut self, cell: Cell, width: usize, height: usize, corners: Corners) {
        if width < 2 || height < 2 {
            return;
        }
        let (left, top) = (cell.col, cell.row);
        let (right, bottom) = (left + width - 1, top + height - 1);
        self.corners(left, top, right, bottom, corners);
        let mut line = |col, row, glyph| {
            if let Some(spot) = self.spot(col, row)
                && !spot.protected
            {
                self.set(col, row, glyph);
            }
        };
        for col in left + 1..right {
            line(col, top, ACROSS);
            line(col, bottom, ACROSS);
        }
        for row in top + 1..bottom {
            line(left, row, UPRIGHT);
            line(right, row, UPRIGHT);
        }
    }

    fn corners(&mut self, left: usize, top: usize, right: usize, bottom: usize, corners: Corners) {
        self.set(left, top, corners[0]);
        self.set(right, top, corners[1]);
        self.set(left, bottom, corners[2]);
        self.set(right, bottom, corners[3]);
    }

    pub(super) fn shape(&mut self, shape: Shape, cell: Cell, geom: Geom) {
        const SLASH: char = '╱';
        const BACKSLASH: char = '╲';
        let Geom { width, height, .. } = geom;
        let (left, top) = (cell.col, cell.row);
        let (right, bottom) = (left + width - 1, top + height - 1);
        let middle = top + height / 2;
        if matches!(shape, Shape::BarAcross | Shape::BarUpright) {
            for row in top..=bottom {
                for col in left..=right {
                    self.set(col, row, '█');
                }
            }
            return;
        }
        let corners = match shape {
            Shape::Rounded
            | Shape::Note
            | Shape::Circle
            | Shape::Stadium
            | Shape::Cylinder
            | Shape::DoubleCircle => ROUND,
            _ => SQUARE,
        };
        self.frame(cell, width, height, corners);
        match shape {
            Shape::Circle => {
                self.set(left, middle, '(');
                self.set(right, middle, ')');
            }
            Shape::Stadium => {
                self.set_fixed(left, middle, '(');
                self.set_fixed(right, middle, ')');
            }
            Shape::Subroutine => {
                for row in top + 1..bottom {
                    self.set(left + 1, row, UPRIGHT);
                    self.set(right - 1, row, UPRIGHT);
                }
            }
            Shape::Cylinder => {
                for col in left + 2..right - 1 {
                    self.set(col, top + 1, ACROSS);
                }
            }
            Shape::Hexagon | Shape::Diamond => {
                let corners = [SLASH, BACKSLASH, BACKSLASH, SLASH];
                self.corners(left, top, right, bottom, corners);
                if shape == Shape::Hexagon {
                    self.set_fixed(left, middle, '<');
                    self.set_fixed(right, middle, '>');
                }
            }
            Shape::Asymmetric => self.set_fixed(right, middle, '⟩'),
            Shape::Parallelogram => self.corners(left, top, right, bottom, [SLASH; 4]),
            Shape::ParallelogramBackslash => {
                self.corners(left, top, right, bottom, [BACKSLASH; 4]);
            }
            Shape::Trapezoid => {
                self.set_fixed(left, top, SLASH);
                self.set_fixed(right, top, BACKSLASH);
            }
            Shape::TrapezoidInverted => {
                self.set_fixed(left, top, BACKSLASH);
                self.set_fixed(right, top, SLASH);
            }
            Shape::DoubleCircle => {
                let inner = Cell {
                    col: left + 1,
                    row: top + 1,
                };
                self.frame(inner, width - 2, height - 2, ROUND);
            }
            _ => {}
        }
    }
}

const LINK_END: &str = "\x1b]8;;\x1b\\";

/// A step of the router. The smallest `total` is the greatest step, and equal ones are equal, so
/// that [`BinaryHeap`] takes them in the same order as in the crate: it decides how edges run.
struct Step {
    /// The cost so far plus the distance to the end. The crate's costs are halves; these are
    /// doubled.
    total: u32,
    cost: u32,
    at: usize,
    dir: u8,
}

impl Ord for Step {
    fn cmp(&self, other: &Self) -> Ordering {
        other.total.cmp(&self.total)
    }
}

impl PartialOrd for Step {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Step {
    fn eq(&self, other: &Self) -> bool {
        self.total == other.total
    }
}

impl Eq for Step {}

impl Grid {
    /// Draws the cheapest line between two cells. Turns, other lines and, for `back` edges, the
    /// area between the nodes cost more. Returns the cells of the line, unless there is nothing to
    /// draw.
    pub fn route(
        &mut self,
        from: Cell,
        to: Cell,
        across_first: bool,
        tip: char,
        back: bool,
    ) -> Option<Vec<Cell>> {
        let start = self.at(from.col, from.row)?;
        let goal = self.at(to.col, to.row)?;
        if start == goal {
            return None;
        }
        if !self.search(start, goal, u8::from(!across_first), back) {
            self.draw_elbow(from, to, across_first, tip);
            return Some(vec![from, to]);
        }
        let mut path = vec![to];
        let mut at = goal;
        while at != start {
            at = match self.came[at] {
                0 => at - 1,
                1 => at - self.width,
                2 => at + 1,
                _ => at + self.width,
            };
            path.push(Cell {
                col: at % self.width,
                row: at / self.width,
            });
        }
        path.reverse();
        self.draw_path(&path, tip);
        Some(path)
    }

    /// Finds the way and leaves it in `came`. Returns whether there is one.
    fn search(&mut self, start: usize, goal: usize, dir: u8, back: bool) -> bool {
        let width = self.width;
        self.costs.resize(self.spots.len(), 0);
        self.came.resize(self.spots.len(), 0);
        self.search += 1;
        let search = self.search << 32;
        self.costs[start] = search;
        let mut heap = BinaryHeap::from([Step {
            total: 0,
            cost: 0,
            at: start,
            dir,
        }]);
        while let Some(Step { cost, at, dir, .. }) = heap.pop() {
            if u64::from(cost) > self.costs[at] & 0xffff_ffff {
                continue;
            }
            if at == goal {
                return true;
            }
            let (col, row) = (at % width, at / width);
            for step in 0..STEPS {
                let next = match step {
                    0 if col + 1 < width => at + 1,
                    1 if row + 1 < self.height => at + width,
                    2 if col > 0 => at - 1,
                    3 if row > 0 => at - width,
                    _ => continue,
                };
                let is_across = step % 2 == 0;
                let mut cost = cost + 2;
                match self.spots[next].kind {
                    Kind::Node if next != goal => continue,
                    Kind::Across => cost += if is_across { 20 } else { 6 },
                    Kind::Upright => cost += if is_across { 6 } else { 20 },
                    Kind::Inner if back => cost += 16,
                    _ => {}
                }
                cost += u32::from(step != dir);
                let known = self.costs[next];
                if known >= search && u64::from(cost) >= known & 0xffff_ffff {
                    continue;
                }
                self.costs[next] = search | u64::from(cost);
                self.came[next] = step;
                let left =
                    (next % width).abs_diff(goal % width) + (next / width).abs_diff(goal / width);
                heap.push(Step {
                    total: cost + 2 * left as u32,
                    cost,
                    at: next,
                    dir: step,
                });
            }
        }
        false
    }

    /// A line with at most one corner, drawn over everything. For ends that no path connects.
    fn draw_elbow(&mut self, from: Cell, to: Cell, across_first: bool, tip: char) {
        let cols = from.col.min(to.col)..from.col.max(to.col);
        let rows = from.row.min(to.row)..from.row.max(to.row);
        let sideways = if to.col > from.col { RIGHT } else { LEFT };
        let upright = if to.row > from.row { DOWN } else { UP };
        if across_first {
            for col in cols {
                self.add_dirs(col, from.row, LEFT | RIGHT);
            }
            if from.row != to.row {
                self.add_dirs(to.col, from.row, (LEFT | RIGHT) & !sideways | upright);
                for row in rows.skip(1) {
                    self.add_dirs(to.col, row, UP | DOWN);
                }
            }
        } else {
            for row in rows {
                self.add_dirs(from.col, row, UP | DOWN);
            }
            if from.col != to.col {
                self.add_dirs(from.col, to.row, (UP | DOWN) & !upright | sideways);
                for col in cols.skip(1) {
                    self.add_dirs(col, to.row, LEFT | RIGHT);
                }
            }
        }
        self.set_fixed(to.col, to.row, tip);
    }

    /// Draws a path of two or more cells and marks them as taken by an edge.
    pub fn draw_path(&mut self, path: &[Cell], tip: char) {
        for (i, &cell) in path.iter().enumerate().filter(|_| path.len() >= 2) {
            let is_last = i + 1 == path.len();
            let other = if is_last { path[i - 1] } else { path[i + 1] };
            if let Some(spot) = self.spot(cell.col, cell.row)
                && matches!(spot.kind, Kind::Free | Kind::Inner)
            {
                if other.col != cell.col {
                    spot.kind = Kind::Across;
                } else if other.row != cell.row || is_last {
                    spot.kind = Kind::Upright;
                }
            }
            if is_last {
                self.set_fixed(cell.col, cell.row, tip);
            } else {
                self.add_dirs(cell.col, cell.row, path_dirs(path, i));
            }
        }
    }

    /// Takes the lines of a path back out. Its cells stay marked as taken.
    pub fn erase_path(&mut self, path: &[Cell]) {
        for (i, &cell) in path.iter().enumerate().filter(|_| path.len() >= 2) {
            let Some(spot) = self.spot(cell.col, cell.row).filter(|s| !s.continued) else {
                continue;
            };
            if i + 1 == path.len() {
                spot.protected = false;
            } else {
                let dirs = path_dirs(path, i);
                if dirs == 0 || spot.dirs & dirs != dirs {
                    continue;
                }
                spot.dirs &= !dirs;
            }
            if !spot.protected {
                let glyph = LINES[usize::from(spot.dirs)];
                self.set(cell.col, cell.row, glyph);
            }
        }
    }

    /// Draws a path again as a dotted or thick line.
    pub fn restroke(&mut self, path: &[Cell], stroke: Stroke) {
        if stroke == Stroke::Solid {
            return;
        }
        for cell in path {
            let Some(spot) = self.spot(cell.col, cell.row) else {
                continue;
            };
            if spot.continued || spot.protected {
                continue;
            }
            let glyph = match spot.dirs {
                dirs if stroke == Stroke::Thick => THICK_LINES[usize::from(dirs)],
                1..=3 => '┆',
                4 | 8 | 12 => '┄',
                dirs => LINES[usize::from(dirs)],
            };
            self.set(cell.col, cell.row, glyph);
        }
    }

    pub fn crossings(&self) -> usize {
        self.spots.iter().filter(|s| is_cross(s.glyph)).count()
    }

    /// How many crossings the grid would have with the path `old` replaced by `new`.
    pub fn crossings_with(&mut self, crossings: usize, old: &[Cell], new: &[Cell]) -> usize {
        // Only cells on the paths can change, and the ones to their right.
        let cells = old.iter().chain(new);
        let places = cells.flat_map(|c| [self.at(c.col, c.row), self.at(c.col + 1, c.row)]);
        let mut places: Vec<usize> = places.flatten().collect();
        places.sort_unstable();
        places.dedup();
        let saved: Vec<(usize, Spot, Option<String>)> = places
            .into_iter()
            .map(|at| (at, self.spots[at], self.marks.get(&at).cloned()))
            .collect();
        let before = saved.iter().filter(|(_, s, _)| is_cross(s.glyph)).count();
        let end = old[old.len() - 1];
        let tip = self.get(end.col, end.row);
        self.erase_path(old);
        self.draw_path(new, tip);
        let is_cross_now =
            |(at, ..): &&(usize, Spot, Option<String>)| is_cross(self.spots[*at].glyph);
        let after = saved.iter().filter(is_cross_now).count();
        for (at, spot, marks) in saved {
            self.spots[at] = spot;
            if let Some(marks) = marks {
                self.marks.insert(at, marks);
            }
        }
        crossings - before + after
    }
}

fn is_cross(glyph: char) -> bool {
    glyph == CROSS || glyph == THICK_LINES[15]
}

/// The direction from `a` towards `b`.
fn towards(a: Cell, b: Cell) -> u8 {
    match (b.col.cmp(&a.col), b.row.cmp(&a.row)) {
        (Ordering::Less, _) => LEFT,
        (Ordering::Greater, _) => RIGHT,
        (_, Ordering::Less) => UP,
        (_, Ordering::Greater) => DOWN,
        _ => 0,
    }
}

/// The lines that a path has in its cell `i`.
pub fn path_dirs(path: &[Cell], i: usize) -> u8 {
    let before = i.checked_sub(1).map_or(0, |b| towards(path[i], path[b]));
    let after = path.get(i + 1).map_or(0, |&next| towards(path[i], next));
    before | after
}
