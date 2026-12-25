//! Draws the edges of a graph on the grid, then moves lines away from nodes that they do not touch.

use super::grid::{DOWN, Grid, Kind, UP};
use super::{Cell, Direction};
use crate::glyphs::{CROSS, TEE_DOWN, TEE_LEFT, TEE_RIGHT, TEE_UP};
use crate::text::rising;

/// An edge as the router sees it.
#[derive(Clone, Copy)]
pub struct Way {
    /// The cell where the edge leaves its first node, and the one where it enters its second.
    pub from: Cell,
    pub to: Cell,
    pub tip: char,
    /// It runs against the direction of the graph.
    pub back: bool,
    pub labeled: bool,
}

#[derive(Clone, Copy)]
pub struct Rect {
    pub col: usize,
    pub row: usize,
    pub width: usize,
    pub height: usize,
}

/// The cells of a line, or none.
type Path = Vec<Cell>;

/// Draws all edges, short ones first. An edge that has no path gets an empty one.
pub fn route_edges(grid: &mut Grid, direction: Direction, ways: &[Way]) -> Vec<Path> {
    let across = direction.is_horizontal();
    let lengths = ways
        .iter()
        .map(|w| w.from.col.abs_diff(w.to.col) + w.from.row.abs_diff(w.to.row));
    let mut paths = vec![Path::new(); ways.len()];
    for e in rising(lengths) {
        let Way {
            from,
            to,
            tip,
            back,
            ..
        } = ways[e];
        let path = if back || straight_is_free(grid, from, to) {
            grid.route(from, to, across, tip, back)
        } else if let Some(across_first) = better_elbow(grid, from, to, across) {
            grid.route(from, to, across_first, tip, false)
        } else if let Some(detour) = path_below(grid, from, to) {
            grid.draw_path(&detour, tip);
            Some(detour)
        } else {
            grid.route(from, to, across, tip, false)
        };
        let Some(path) = path else {
            continue;
        };
        // A vertical diagram whose edge starts sideways keeps its connection to the node.
        if !across && path[0].row == path[1].row {
            let dirs = if direction == Direction::Down {
                UP
            } else {
                DOWN
            };
            grid.add_dirs(path[0].col, path[0].row, dirs);
        }
        paths[e] = path;
    }
    paths
}

/// The cells of the rectangle with two opposite corners.
fn cells_between(a: Cell, b: Cell) -> impl Iterator<Item = Cell> {
    let rows = a.row.min(b.row)..=a.row.max(b.row);
    let cols = a.col.min(b.col)..=a.col.max(b.col);
    cols.flat_map(move |col| rows.clone().map(move |row| Cell { col, row }))
}

fn straight_is_free(grid: &Grid, from: Cell, to: Cell) -> bool {
    (from.col == to.col || from.row == to.row)
        && cells_between(from, to).all(|c| !grid.is_box(c.col, c.row))
}

/// Whether a line with one corner should start sideways, or `None` when no such line is free.
fn better_elbow(grid: &Grid, from: Cell, to: Cell, across_first: bool) -> Option<bool> {
    if from.col == to.col || from.row == to.row {
        return None;
    }
    let corner = |col, row| elbow_cost(grid, from, Cell { col, row }, to);
    match (corner(to.col, from.row), corner(from.col, to.row)) {
        (None, None) => None,
        (sideways, upright) if sideways == upright => Some(across_first),
        (sideways, None) => Some(sideways.is_some()),
        (sideways, Some(upright)) => Some(sideways.is_some_and(|cost| cost < upright)),
    }
}

/// How many other lines the two legs of an elbow use, or `None` when a node is in the way.
fn elbow_cost(grid: &Grid, from: Cell, corner: Cell, to: Cell) -> Option<usize> {
    let mut cost = 0;
    for cell in cells_between(from, corner).chain(cells_between(corner, to)) {
        match grid.kind(cell.col, cell.row) {
            // The end is at the border of its node.
            None | Some(Kind::Node) if cell == to => cost += 0x7fff_ffff,
            None | Some(Kind::Node) => return None,
            Some(Kind::Across | Kind::Upright) => cost += 1,
            Some(Kind::Free | Kind::Inner) => {}
        }
    }
    Some(cost)
}

/// A path that turns down between two nodes, runs below them and comes up to its end: the highest
/// free row, and in it the first free column to turn.
fn path_below(grid: &Grid, from: Cell, to: Cell) -> Option<Path> {
    if from.col >= to.col || grid.is_box(from.col, from.row) {
        return None;
    }
    // The first box below the start row in each column that the start row reaches.
    let reached = (from.col + 1..to.col).take_while(|&col| !grid.is_box(col, from.row));
    let first_box = |col| (from.row..).find(|&row| grid.is_box(col, row));
    let blocked: Vec<usize> = reached.filter_map(first_box).collect();
    let first = from.row.max(to.row) + 1;
    if (to.row..first - 1).any(|row| grid.is_box(to.col, row)) {
        return None;
    }
    for below in first..grid.height {
        if grid.is_box(to.col, below - 1) {
            return None;
        }
        // The bottom run must be free from the turn to the end.
        let free = (from.col + 1..=to.col).rev();
        let free = free.take_while(|&col| !grid.is_box(col, below)).last();
        let turns = free.unwrap_or(to.col + 1)..from.col + 1 + blocked.len();
        let Some(turn) = turns
            .into_iter()
            .find(|t| blocked[t - from.col - 1] > below)
        else {
            continue;
        };
        let mut path = Path::new();
        path.extend((from.col..=turn).map(|col| Cell { col, row: from.row }));
        path.extend((from.row + 1..=below).map(|row| Cell { col: turn, row }));
        path.extend((turn + 1..=to.col).map(|col| Cell { col, row: below }));
        path.extend((to.row..below).rev().map(|row| Cell { col: to.col, row }));
        return Some(path);
    }
    None
}

/// How far a line moves at most.
const MAX_SHIFT: usize = 4;

/// Tidies the drawn paths: joins back edges that run side by side, then moves one line that runs
/// along a foreign node. `fan` adds the steps for plain left to right graphs: lines at the corners
/// of their own nodes, and lines through the ends of others.
pub fn tidy_paths(
    grid: &mut Grid,
    paths: &mut [Path],
    ways: &[Way],
    boxes: &[Rect],
    keep_ends: bool,
    fan: bool,
) {
    join_back_edges(grid, paths, ways, keep_ends);
    move_first(grid, paths, ways, boxes, Nuisance::Halo);
    if fan {
        move_first(grid, paths, ways, boxes, Nuisance::Corner);
        leave_foreign_end(grid, paths, ways);
    }
}

fn replace_path(grid: &mut Grid, old: &mut Path, new: Path, tip: char) {
    grid.erase_path(old);
    if new.len() >= 2 {
        grid.draw_path(&new, tip);
        *old = new;
    }
}

/// A run of cells of one path in one row.
#[derive(Clone, Copy)]
struct Level {
    edge: usize,
    row: usize,
    low: usize,
    high: usize,
    first: usize,
    last: usize,
}

fn join_back_edges(grid: &mut Grid, paths: &mut [Path], ways: &[Way], keep_ends: bool) {
    let mut runs: Vec<Level> = Vec::new();
    for (edge, path) in paths.iter().enumerate().filter(|&(e, _)| ways[e].back) {
        let mut first = 0;
        for i in 1..path.len() {
            // A run ends where the direction changes, or with the path.
            let upright = path[i - 1].col == path[i].col;
            let next = path.get(i + 1);
            if next.is_some_and(|next| (path[i].col == next.col) == upright) {
                continue;
            }
            let (a, b) = (path[first].col, path[i].col);
            let at_end = first == 0 || next.is_none();
            if !upright && a.abs_diff(b) >= 3 && !(keep_ends && at_end) {
                runs.push(Level {
                    edge,
                    row: path[first].row,
                    low: a.min(b),
                    high: a.max(b),
                    first,
                    last: i,
                });
            }
            first = i;
        }
    }
    let mut moves: Vec<(usize, Path)> = Vec::new();
    for (i, a) in runs.iter().enumerate() {
        for b in &runs[i + 1..] {
            let has_moved = moves.iter().any(|(e, _)| *e == a.edge || *e == b.edge);
            let is_near = (1..=3).contains(&a.row.abs_diff(b.row));
            if a.edge == b.edge || has_moved || !is_near || a.high < b.low || b.high < a.low {
                continue;
            }
            let upper = if a.row < b.row { a } else { b };
            let path = with_run_at(&paths[upper.edge], upper, a.row.max(b.row));
            if path_is_free(grid, &path) {
                moves.push((upper.edge, path));
            }
        }
    }
    for (edge, path) in moves {
        replace_path(grid, &mut paths[edge], path, ways[edge].tip);
    }
}

/// The path with one of its horizontal runs moved to another row.
fn with_run_at(old: &[Cell], run: &Level, row: usize) -> Path {
    let mut path = old[..run.first].to_vec();
    match old[..run.first].last() {
        Some(before) => extend_down(&mut path, old[run.first].col, before.row, row),
        None => push_cell(&mut path, old[0].col, row),
    }
    for cell in &old[run.first..=run.last] {
        push_cell(&mut path, cell.col, row);
    }
    if let Some((next, rest)) = old[run.last + 1..].split_first() {
        let col = old[run.last].col;
        extend_down(&mut path, col, row, next.row);
        extend_across(&mut path, next.row, col, next.col);
        for cell in rest {
            push_cell(&mut path, cell.col, cell.row);
        }
    }
    path
}

fn push_cell(path: &mut Path, col: usize, row: usize) {
    let cell = Cell { col, row };
    if path.last() != Some(&cell) {
        path.push(cell);
    }
}

/// The numbers from `from`, which is not included, to `to`; or `to` alone if they are equal.
fn steps(from: usize, to: usize) -> impl Iterator<Item = usize> {
    let count = from.abs_diff(to).max(1);
    (1..=count).map(move |i| match from.cmp(&to) {
        std::cmp::Ordering::Less => from + i,
        std::cmp::Ordering::Equal => to,
        std::cmp::Ordering::Greater => from - i,
    })
}

fn extend_across(path: &mut Path, row: usize, from: usize, to: usize) {
    steps(from, to).for_each(|col| push_cell(path, col, row));
}

fn extend_down(path: &mut Path, col: usize, from: usize, to: usize) {
    steps(from, to).for_each(|row| push_cell(path, col, row));
}

fn inner_cells(path: &[Cell]) -> &[Cell] {
    path.get(1..path.len().saturating_sub(1))
        .unwrap_or_default()
}

/// Whether a line can run through every cell but the last.
fn path_is_free(grid: &Grid, path: &[Cell]) -> bool {
    path.split_last()
        .is_some_and(|(_, cells)| cells.iter().all(|&cell| grid.is_free(cell)))
}

impl Rect {
    /// Whether `c` is in the rectangle or in the ring around it.
    fn is_near(&self, c: Cell) -> bool {
        c.col + 1 >= self.col
            && c.col <= self.col + self.width
            && c.row + 1 >= self.row
            && c.row <= self.row + self.height
    }

    /// Whether `c` is in the ring around the rectangle, to the side of it and above or below it.
    fn halo(&self, c: Cell) -> (bool, bool) {
        let near = self.is_near(c);
        let beside = c.col < self.col || c.col == self.col + self.width;
        let above = c.row < self.row || c.row == self.row + self.height;
        (near && beside, near && above)
    }

    fn has_in_halo(&self, c: Cell) -> bool {
        let (beside, above) = self.halo(c);
        beside || above
    }

    /// Whether `c` is in the ring next to a corner, but not diagonal to it.
    fn has_beside_corner(&self, c: Cell) -> bool {
        let (beside, above) = self.halo(c);
        beside && (c.row == self.row || c.row + 1 == self.row + self.height)
            || above && (c.col == self.col || c.col + 1 == self.col + self.width)
    }
}

/// Which lines [`move_first`] moves: those along a node that their edge does not touch, or those at
/// the corners of a node that it does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nuisance {
    Halo,
    Corner,
}

impl Nuisance {
    fn is_at(self, rect: &Rect, cell: Cell) -> bool {
        match self {
            Nuisance::Halo => rect.has_in_halo(cell),
            Nuisance::Corner => rect.has_beside_corner(cell),
        }
    }

    fn count(self, path: &[Cell], boxes: &[Rect]) -> usize {
        let inner = inner_cells(path);
        let is_nuisance = |cell: &&Cell| boxes.iter().any(|rect| self.is_at(rect, **cell));
        inner.iter().filter(is_nuisance).count()
    }
}

/// Part of a path along one side of a node.
#[derive(Clone, Copy)]
struct Run {
    upright: bool,
    first: usize,
    last: usize,
    /// The column of an upright run or the row of a horizontal one.
    line: usize,
    /// Moving away from the node makes `line` larger.
    outward: bool,
}

/// Moves the first line that is a nuisance and has a better place. At most one line moves.
fn move_first(grid: &mut Grid, paths: &mut [Path], ways: &[Way], boxes: &[Rect], kind: Nuisance) {
    let mut crossings = None;
    for (path, way) in paths.iter_mut().zip(ways) {
        if way.labeled || path.len() < 4 {
            continue;
        }
        let (start, end) = (path[0], path[path.len() - 1]);
        let (own, foreign): (Vec<Rect>, Vec<Rect>) = boxes
            .iter()
            .partition(|rect| rect.is_near(start) || rect.is_near(end));
        let watched = if kind == Nuisance::Halo { foreign } else { own };
        let before = kind.count(path, &watched);
        if before == 0 {
            continue;
        }
        let crossings = *crossings.get_or_insert_with(|| grid.crossings());
        for rect in &watched {
            for run in halo_runs(path, rect) {
                let cells = &path[run.first..=run.last];
                let is_worse = match kind {
                    Nuisance::Halo => {
                        run.first > 1
                            && run.last + 2 < path.len()
                            && cells.iter().any(|&c| is_junction(grid.get(c.col, c.row)))
                    }
                    Nuisance::Corner => cells.iter().any(|&c| rect.has_beside_corner(c)),
                };
                if !is_worse {
                    continue;
                }
                for shift in 1..=MAX_SHIFT {
                    let line = if run.outward {
                        run.line + shift
                    } else if shift <= run.line {
                        run.line - shift
                    } else {
                        break;
                    };
                    let new = with_run_moved(path, run, line);
                    if !path_is_free(grid, &new) || kind.count(&new, &watched) >= before {
                        continue;
                    }
                    let after = grid.crossings_with(crossings, path, &new);
                    let is_first_crossing = crossings == 0 && after == 1;
                    if after <= crossings || kind == Nuisance::Halo && is_first_crossing {
                        replace_path(grid, path, new, way.tip);
                        return;
                    }
                }
            }
        }
    }
}

fn is_junction(glyph: char) -> bool {
    matches!(glyph, TEE_DOWN | TEE_UP | TEE_RIGHT | TEE_LEFT | CROSS)
}

/// The parts of a path in the ring around a node that lie along one of its sides.
fn halo_runs(path: &[Cell], rect: &Rect) -> Vec<Run> {
    let mut out = Vec::new();
    let mut i = 1;
    while i + 1 < path.len() {
        if !rect.has_in_halo(path[i]) {
            i += 1;
            continue;
        }
        let first = i;
        while i + 1 < path.len() && rect.has_in_halo(path[i + 1]) {
            i += 1;
        }
        let last = i;
        i += 1;
        if i == path.len() {
            break;
        }
        let (before, c) = (path[first - 1], path[first]);
        let mut upright = c.col == path[last].col;
        if first == last {
            // One cell: the line must pass straight through it.
            upright = before.col == c.col;
            if (c.col == path[first + 1].col) != upright {
                continue;
            }
        } else if !upright && c.row != path[last].row {
            continue;
        }
        let (line, low, size, from) = if upright {
            (c.col, rect.col, rect.width, before.col)
        } else {
            (c.row, rect.row, rect.height, before.row)
        };
        let outward = if line < low {
            false
        } else if line >= low + size {
            true
        } else if last > first || from == line {
            continue;
        } else {
            from < line
        };
        out.push(Run {
            upright,
            first,
            last,
            line,
            outward,
        });
    }
    out
}

/// The path with a run moved to another column or row.
fn with_run_moved(old: &[Cell], run: Run, line: usize) -> Path {
    let (before, after) = (old[run.first - 1], old[run.last + 1]);
    let (first, last) = (old[run.first], old[run.last]);
    let cells = &old[run.first..=run.last];
    let mut path = old[..run.first].to_vec();
    if run.upright {
        extend_across(&mut path, before.row, before.col, line);
        extend_down(&mut path, line, before.row, first.row);
        cells.iter().for_each(|c| push_cell(&mut path, line, c.row));
        extend_down(&mut path, line, last.row, after.row);
        extend_across(&mut path, after.row, line, after.col);
    } else {
        extend_down(&mut path, before.col, before.row, line);
        extend_across(&mut path, line, before.col, first.col);
        cells.iter().for_each(|c| push_cell(&mut path, c.col, line));
        extend_across(&mut path, line, last.col, after.col);
        extend_down(&mut path, after.col, line, after.row);
    }
    let rest = &old[run.last + 2..];
    rest.iter().for_each(|c| push_cell(&mut path, c.col, c.row));
    path
}

/// Moves the last turn of the first line that reaches its node through the end of another edge.
fn leave_foreign_end(grid: &mut Grid, paths: &mut [Path], ways: &[Way]) {
    let mut crossings = None;
    for e in 0..paths.len() {
        let path = &paths[e];
        let [.., before, tip] = path[..] else {
            continue;
        };
        if ways[e].labeled || path.len() < 4 {
            continue;
        }
        let others = paths.iter().enumerate().filter(|&(other, _)| other != e);
        let ends: Vec<Cell> = others
            .filter_map(|(_, path)| path.last().copied())
            .collect();
        let upright = before.col == tip.col;
        if !ends.contains(&before) || !upright && before.row != tip.row {
            continue;
        }
        let count_ends = |path: &[Cell]| {
            let inner = inner_cells(path).iter();
            inner.filter(|&cell| ends.contains(cell)).count()
        };
        let used = count_ends(path);
        let crossings = *crossings.get_or_insert_with(|| grid.crossings());
        let line = if upright { before.col } else { before.row };
        // Towards the start of the grid first.
        let down = (1..=MAX_SHIFT).filter_map(|shift| line.checked_sub(shift));
        let lines = down.chain((1..=MAX_SHIFT).map(|shift| line + shift));
        let better = lines
            .filter_map(|line| with_last_turn(path, upright, line))
            .find(|new| {
                path_is_free(grid, new)
                    && count_ends(new) < used
                    && grid.crossings_with(crossings, path, new) <= crossings
            });
        if let Some(new) = better {
            replace_path(grid, &mut paths[e], new, ways[e].tip);
            return;
        }
    }
}

/// The path with its last part moved to column (or row) `line`, unless it has no cell on that side
/// to turn from.
fn with_last_turn(old: &[Cell], upright: bool, line: usize) -> Option<Path> {
    let (before, tip) = (old[old.len() - 2], old[old.len() - 1]);
    let mut kept = None;
    for (i, c) in old[..old.len() - 1].iter().enumerate() {
        let (on_line, at, turn) = if upright {
            (c.row == before.row, c.col, before.col)
        } else {
            (c.col == before.col, c.row, before.row)
        };
        if !on_line {
            continue;
        }
        if line < turn && at < line || line > turn && at > line {
            kept = Some(i);
        } else {
            break;
        }
    }
    let kept = kept?;
    let mut path = old[..=kept].to_vec();
    if upright {
        extend_across(&mut path, before.row, old[kept].col, line);
        extend_down(&mut path, line, before.row, tip.row);
        extend_across(&mut path, tip.row, line, tip.col);
    } else {
        extend_down(&mut path, before.col, old[kept].row, line);
        extend_across(&mut path, line, before.col, tip.col);
        extend_down(&mut path, tip.col, line, tip.row);
    }
    Some(path)
}
