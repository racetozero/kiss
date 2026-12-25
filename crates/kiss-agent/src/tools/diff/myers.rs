//! The Myers line diff of `similar`: divide and conquer on the middle snake, with the record
//! reduction, the anchors, the exact fallback for a small side and the cost limits, which decide
//! which of several equally good diffs comes out.

use super::ops::{Op, Tag, common_prefix, common_suffix};

/// A pair of line ranges.
#[derive(Clone, Copy)]
struct Area {
    old_from: usize,
    old_to: usize,
    new_from: usize,
    new_to: usize,
}

impl Area {
    fn whole(old: &[u32], new: &[u32]) -> Self {
        Self {
            old_from: 0,
            old_to: old.len(),
            new_from: 0,
            new_to: new.len(),
        }
    }

    fn old_len(&self) -> usize {
        self.old_to - self.old_from
    }

    fn new_len(&self) -> usize {
        self.new_to - self.new_from
    }

    fn old_side<'a>(&self, old: &'a [u32]) -> &'a [u32] {
        &old[self.old_from..self.old_to]
    }

    fn new_side<'a>(&self, new: &'a [u32]) -> &'a [u32] {
        &new[self.new_from..self.new_to]
    }

    /// Emits the equal lines at the start and takes them away.
    fn take_prefix(&mut self, old: &[u32], new: &[u32], out: &mut Vec<Op>) {
        let prefix = common_prefix(self.old_side(old), self.new_side(new));
        if prefix > 0 {
            out.push(Op::equal(self.old_from, self.new_from, prefix));
            self.old_from += prefix;
            self.new_from += prefix;
        }
    }

    /// Takes the equal lines at the end away. The caller emits them last.
    fn take_suffix(&mut self, old: &[u32], new: &[u32]) -> Option<Op> {
        let suffix = common_suffix(self.old_side(old), self.new_side(new));
        self.old_to -= suffix;
        self.new_to -= suffix;
        (suffix > 0).then(|| Op::equal(self.old_to, self.new_to, suffix))
    }
}

/// Whether the cost limits may stop the search early in this part of the problem.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Heuristic,
    Raw,
}

struct Split {
    old_at: usize,
    new_at: usize,
    left: Mode,
    right: Mode,
}

/// A split point that the cost limits propose, relative to the area.
#[derive(Clone, Copy)]
struct Guess {
    old_at: usize,
    new_at: usize,
    progress: usize,
    is_forward: bool,
}

const SMALL_SIDE_MAX: usize = 64;
const SMALL_SIDE_MIN_LARGE: usize = 512;
const SMALL_SIDE_MAX_WORK: usize = 64_000_000;
const MIN_COST: usize = 256;
const MIN_SNAKE: usize = 20;
const PROGRESS_FACTOR: usize = 4;
const ANCHOR_MAX_SKIP: usize = 4;
const ANCHOR_MIN_COMMON: usize = 96;

const SCAN_MIN_LEN: usize = 512;
const SCAN_PROBE: usize = 8;
const RUN_WINDOW: usize = 100;
const RUN_RATIO: usize = 4;
const MAX_FREQUENCY: usize = 1024;

fn cost_bound(a: usize, b: usize) -> usize {
    (a + b).div_ceil(2) + 1
}

/// The furthest-reaching points for each diagonal; diagonal `k` lives at `k + offset`.
struct Work {
    ahead: Vec<usize>,
    back: Vec<usize>,
    offset: isize,
}

pub(super) fn diff(old: &[u32], new: &[u32]) -> Vec<Op> {
    let mut out = Vec::new();
    let mut area = Area::whole(old, new);
    area.take_prefix(old, new, &mut out);
    let suffix = area.take_suffix(old, new);
    if !(is_worth_reducing(old, new, area) && diff_reduced(old, new, area, &mut out)) {
        solve(old, new, area, &mut out);
    }
    out.extend(suffix);
    out
}

/// Diffs an area whose ends already differ.
fn solve(old: &[u32], new: &[u32], area: Area, out: &mut Vec<Op>) {
    match (area.old_len(), area.new_len()) {
        (0, 0) => {}
        (0, len) => out.push(Op::insert(area.old_from, area.new_from, len)),
        (len, 0) => out.push(Op::delete(area.old_from, len, area.new_from)),
        (old_len, new_len) => {
            let bound = cost_bound(old_len, new_len);
            let mut work = Work {
                ahead: vec![0; bound * 2],
                back: vec![0; bound * 2],
                offset: bound as isize,
            };
            conquer(old, new, area, Mode::Heuristic, &mut work, out);
        }
    }
}

fn conquer(
    old: &[u32],
    new: &[u32],
    mut area: Area,
    mode: Mode,
    work: &mut Work,
    out: &mut Vec<Op>,
) {
    area.take_prefix(old, new, out);
    let suffix = area.take_suffix(old, new);
    while area.old_len() > 0 && area.new_len() > 0 && take_front_anchor(old, new, &mut area, out) {}
    if area.old_len() == 0 || area.new_len() == 0 {
        push_change(area, out);
    } else if is_lopsided(area) {
        solve_exactly(old, new, area, out);
    } else if let Some(split) = middle_snake(old, new, area, mode, work) {
        let left = Area {
            old_to: split.old_at,
            new_to: split.new_at,
            ..area
        };
        let right = Area {
            old_from: split.old_at,
            new_from: split.new_at,
            ..area
        };
        conquer(old, new, left, split.left, work, out);
        conquer(old, new, right, split.right, work, out);
    } else {
        push_change(area, out);
    }
    out.extend(suffix);
}

/// Everything old goes and everything new comes.
fn push_change(area: Area, out: &mut Vec<Op>) {
    if area.old_len() > 0 {
        out.push(Op::delete(area.old_from, area.old_len(), area.new_from));
    }
    if area.new_len() > 0 {
        out.push(Op::insert(area.old_from, area.new_from, area.new_len()));
    }
}

/// When one side is much longer, a few skipped lines at its front may line up a long equal run.
/// Emits the skip and the run, and answers whether it found one.
fn take_front_anchor(old: &[u32], new: &[u32], area: &mut Area, out: &mut Vec<Op>) -> bool {
    let (small, large) = small_and_large(*area);
    if small <= ANCHOR_MIN_COMMON || large < small * 2 {
        return false;
    }
    // Only the longer side skips. Of equally long runs, the shortest skip wins.
    let old_is_longer = area.old_len() > area.new_len();
    let (mut best, mut best_skip) = (0, 0);
    for skip in 1..=ANCHOR_MAX_SKIP {
        let (old_skip, new_skip) = if old_is_longer { (skip, 0) } else { (0, skip) };
        let common = common_prefix(
            &area.old_side(old)[old_skip..],
            &area.new_side(new)[new_skip..],
        );
        if common < ANCHOR_MIN_COMMON {
            continue;
        }
        let is_long = common >= ANCHOR_MIN_COMMON * 8;
        if is_long || common > best {
            (best, best_skip) = (common, skip);
        }
        if is_long {
            break;
        }
    }
    if best == 0 {
        return false;
    }
    if old_is_longer {
        out.push(Op::delete(area.old_from, best_skip, area.new_from));
        area.old_from += best_skip;
    } else {
        out.push(Op::insert(area.old_from, area.new_from, best_skip));
        area.new_from += best_skip;
    }
    out.push(Op::equal(area.old_from, area.new_from, best));
    area.old_from += best;
    area.new_from += best;
    true
}

fn small_and_large(area: Area) -> (usize, usize) {
    let (old, new) = (area.old_len(), area.new_len());
    (old.min(new), old.max(new))
}

fn is_lopsided(area: Area) -> bool {
    let (small, large) = small_and_large(area);
    small <= SMALL_SIDE_MAX && large >= SMALL_SIDE_MIN_LARGE && large <= SMALL_SIDE_MAX_WORK / small
}

/// A longest common subsequence by table. The short side has at most 64 lines, so a cell is a byte.
fn solve_exactly(old: &[u32], new: &[u32], area: Area, out: &mut Vec<Op>) {
    let old_is_short = area.old_len() <= area.new_len();
    let (rows, cols) = if old_is_short {
        (area.old_side(old), area.new_side(new))
    } else {
        (area.new_side(new), area.old_side(old))
    };
    let (n, m) = (rows.len(), cols.len());
    let width = m + 1;
    let mut table = vec![0u8; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i * width + j] = if rows[i] == cols[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let is_on_path = |i: usize, j: usize| {
        rows[i] == cols[j] && table[i * width + j] == table[(i + 1) * width + j + 1] + 1
    };
    let goes_down = |i: usize, j: usize| table[(i + 1) * width + j] >= table[i * width + j + 1];
    // Emits the step from one point of the table to another.
    let mut emit = |from: (usize, usize), to: (usize, usize)| {
        let (row_run, col_run) = (to.0 - from.0, to.1 - from.1);
        let ((old_at, old_run), (new_at, new_run)) = if old_is_short {
            ((from.0, row_run), (from.1, col_run))
        } else {
            ((from.1, col_run), (from.0, row_run))
        };
        let (old_at, new_at) = (area.old_from + old_at, area.new_from + new_at);
        match (old_run, new_run) {
            (0, 0) => {}
            (0, len) => out.push(Op::insert(old_at, new_at, len)),
            (len, 0) => out.push(Op::delete(old_at, len, new_at)),
            (len, _) => out.push(Op::equal(old_at, new_at, len)),
        }
    };
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        let from = (i, j);
        if is_on_path(i, j) {
            while i < n && j < m && is_on_path(i, j) {
                i += 1;
                j += 1;
            }
        } else if goes_down(i, j) {
            while i < n && !is_on_path(i, j) && goes_down(i, j) {
                i += 1;
            }
        } else {
            while j < m && !is_on_path(i, j) && !goes_down(i, j) {
                j += 1;
            }
        }
        emit(from, (i, j));
    }
    // The loop ends at the end of one side, so at most one of these is not empty.
    emit((i, j), (n, j));
    emit((i, j), (i, m));
}

/// Whether a point relative to the area is neither its first nor its last corner.
fn is_interior(old_at: usize, new_at: usize, n: usize, m: usize) -> bool {
    old_at <= n && new_at <= m && (old_at, new_at) != (0, 0) && (old_at, new_at) != (n, m)
}

/// Pulls a point on diagonal `k` back into the area.
fn clamp_point(x: usize, k: isize, n: usize, m: usize) -> Option<(usize, usize)> {
    let low = k.max(0) as usize;
    let high = n.min(usize::try_from(m as isize + k).ok()?);
    if low > high {
        return None;
    }
    let at = x.clamp(low, high);
    Some((at, (at as isize - k) as usize))
}

fn keep_better(have: &mut Option<Guess>, new: Guess) {
    if have.is_none_or(|have| have.progress < new.progress) {
        *have = Some(new);
    }
}

/// Finds a point on a shortest edit path, or a good guess once the search costs too much.
fn middle_snake(
    old: &[u32],
    new: &[u32],
    area: Area,
    mode: Mode,
    work: &mut Work,
) -> Option<Split> {
    let (n, m) = (area.old_len(), area.new_len());
    let (old, new) = (area.old_side(old), area.new_side(new));
    let delta = n as isize - m as isize;
    let is_odd = delta & 1 == 1;
    let offset = work.offset;
    let index = |k: isize| (k + offset) as usize;
    work.ahead[index(1)] = 0;
    work.back[index(1)] = 0;
    let limit = (n + m).isqrt().max(MIN_COST);
    let at_guess = |guess: Guess| {
        let (left, right) = if guess.is_forward {
            (Mode::Raw, Mode::Heuristic)
        } else {
            (Mode::Heuristic, Mode::Raw)
        };
        Some(Split {
            old_at: area.old_from + guess.old_at,
            new_at: area.new_from + guess.new_at,
            left,
            right,
        })
    };
    let exact = |old_at: usize, new_at: usize| {
        Some(Split {
            old_at: area.old_from + old_at,
            new_at: area.new_from + new_at,
            left: Mode::Raw,
            right: Mode::Raw,
        })
    };
    for cost in 0..cost_bound(n, m) {
        let d = cost as isize;
        let (mut good, mut ahead, mut behind) = (None, None, None);
        let is_over = mode == Mode::Heuristic && cost >= limit;
        let is_long = mode == Mode::Heuristic && cost > MIN_COST;
        // The start of the snake on a diagonal, from its neighbours.
        let start = |points: &[usize], k: isize| {
            let at = index(k);
            let x = if k == -d || (k != d && points[at - 1] < points[at + 1]) {
                points[at + 1]
            } else {
                points[at - 1] + 1
            };
            (x, (x as isize - k) as usize)
        };
        for k in (-d..=d).rev().step_by(2) {
            let (x0, y0) = start(&work.ahead, k);
            let snake = if x0 < n && y0 < m {
                common_prefix(&old[x0..], &new[y0..])
            } else {
                0
            };
            let (x, y) = (x0 + snake, y0 + snake);
            work.ahead[index(k)] = x;
            let other = k - delta;
            if is_odd && other < d && other > -d && x + work.back[index(-other)] >= n {
                return exact(x0, y0);
            }
            if is_over
                && let Some((old_at, new_at)) = clamp_point(x, k, n, m)
                && is_interior(old_at, new_at, n, m)
            {
                let progress = old_at + new_at;
                keep_better(
                    &mut ahead,
                    Guess {
                        old_at,
                        new_at,
                        progress,
                        is_forward: true,
                    },
                );
            }
            if is_long && snake >= MIN_SNAKE && x < n && y < m && is_interior(x0, y0, n, m) {
                let progress = (x + y).saturating_sub(k.unsigned_abs());
                if progress > PROGRESS_FACTOR * cost {
                    let guess = Guess {
                        old_at: x0,
                        new_at: y0,
                        progress,
                        is_forward: true,
                    };
                    keep_better(&mut good, guess);
                }
            }
        }
        for k in (-d..=d).rev().step_by(2) {
            let (x0, y0) = start(&work.back, k);
            let snake = if x0 < n && y0 < m {
                common_suffix(&old[..n - x0], &new[..m - y0])
            } else {
                0
            };
            let (x, y) = (x0 + snake, y0 + snake);
            work.back[index(k)] = x;
            let other = k - delta;
            if !is_odd && other <= d && other >= -d && x + work.ahead[index(-other)] >= n {
                return exact(n - x, m - y);
            }
            if is_over
                && let Some((x, y)) = clamp_point(x, k, n, m)
                && is_interior(n - x, m - y, n, m)
            {
                let guess = Guess {
                    old_at: n - x,
                    new_at: m - y,
                    progress: x + y,
                    is_forward: false,
                };
                keep_better(&mut behind, guess);
            }
            if is_long && snake >= MIN_SNAKE && x < n && y < m {
                let progress = (x + y).saturating_sub(k.unsigned_abs());
                if progress > PROGRESS_FACTOR * cost {
                    let guess = Guess {
                        old_at: n - x,
                        new_at: m - y,
                        progress,
                        is_forward: false,
                    };
                    keep_better(&mut good, guess);
                }
            }
        }
        if let Some(good) = good {
            return at_guess(good);
        }
        if is_over {
            return match (ahead, behind) {
                (Some(ahead), Some(behind)) if ahead.progress <= behind.progress => {
                    at_guess(behind)
                }
                (ahead, behind) => ahead.or(behind).and_then(at_guess),
            };
        }
    }
    None
}

/// Whether the two sides look unrelated at both ends, so that lines with no partner are likely.
fn is_worth_reducing(old: &[u32], new: &[u32], area: Area) -> bool {
    if small_and_large(area).0 < SCAN_MIN_LEN {
        return false;
    }
    let (old, new) = (area.old_side(old), area.new_side(new));
    let (old_end, new_end) = (old.len() - 1, new.len() - 1);
    (0..=SCAN_PROBE).all(|skip| {
        new[skip] != old[0]
            && old[skip] != new[0]
            && new[new_end - skip] != old[old_end]
            && old[old_end - skip] != new[new_end]
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fate {
    Discard,
    Keep,
    Investigate,
}

/// Decides for each line of `ids` whether it can help the diff, from how often it is in `other`.
fn fates_of(ids: &[u32], other: &[u32], names: usize) -> Vec<Fate> {
    let mut seen = vec![0usize; names];
    for id in other {
        seen[*id as usize] += 1;
    }
    let limit = ids.len().isqrt().clamp(1, MAX_FREQUENCY);
    ids.iter()
        .map(|id| match seen[*id as usize] {
            0 => Fate::Discard,
            count if count < limit => Fate::Keep,
            _ => Fate::Investigate,
        })
        .collect()
}

/// A frequent line is dropped only when lines without a partner surround it.
fn is_kept(fates: &[Fate], at: usize) -> bool {
    if fates[at] != Fate::Investigate {
        return fates[at] == Fate::Keep;
    }
    let (mut discards, mut investigates) = (0, 1);
    let mut look = |side: &mut dyn Iterator<Item = &Fate>| {
        let mut found = 0;
        for fate in side
            .take(RUN_WINDOW)
            .take_while(|fate| **fate != Fate::Keep)
        {
            if *fate == Fate::Discard {
                found += 1;
            } else {
                investigates += 1;
            }
        }
        discards += found;
        found > 0
    };
    if !look(&mut fates[..at].iter().rev()) || !look(&mut fates[at + 1..].iter()) {
        return true;
    }
    investigates * RUN_RATIO >= investigates + discards
}

/// Diffs the area without the lines that cannot help. Answers `false`, and emits nothing, when
/// every line can.
fn diff_reduced(old: &[u32], new: &[u32], area: Area, out: &mut Vec<Op>) -> bool {
    let names = old
        .iter()
        .chain(new)
        .max()
        .map_or(0, |most| *most as usize + 1);
    let (old_part, new_part) = (area.old_side(old), area.new_side(new));
    let kept = |part: &[u32], other: &[u32], from: usize| -> Vec<usize> {
        let fates = fates_of(part, other, names);
        (0..part.len())
            .filter(|at| is_kept(&fates, *at))
            .map(|at| from + at)
            .collect()
    };
    let old_at = kept(old_part, new_part, area.old_from);
    let new_at = kept(new_part, old_part, area.new_from);
    if old_at.len() == old_part.len() && new_at.len() == new_part.len() {
        return false;
    }
    let old_kept: Vec<u32> = old_at.iter().map(|at| old[*at]).collect();
    let new_kept: Vec<u32> = new_at.iter().map(|at| new[*at]).collect();

    let mut found = Vec::new();
    let mut reduced = Area::whole(&old_kept, &new_kept);
    reduced.take_prefix(&old_kept, &new_kept, &mut found);
    let suffix = reduced.take_suffix(&old_kept, &new_kept);
    solve(&old_kept, &new_kept, reduced, &mut found);
    found.extend(suffix);

    // Only equal runs carry over; every gap between them is a change in the full text.
    let mut gap = area;
    let fill = |gap: Area, out: &mut Vec<Op>| {
        push_change(
            Area {
                new_to: gap.new_from,
                ..gap
            },
            out,
        );
        push_change(
            Area {
                old_from: gap.old_to,
                ..gap
            },
            out,
        );
    };
    for op in found.iter().filter(|op| op.tag == Tag::Equal) {
        let mut pairs = old_at[op.old_range()]
            .iter()
            .copied()
            .zip(new_at[op.new_range()].iter().copied())
            .peekable();
        while let Some((old_line, new_line)) = pairs.next() {
            let mut run = 1;
            while pairs
                .next_if_eq(&(old_line + run, new_line + run))
                .is_some()
            {
                run += 1;
            }
            fill(
                Area {
                    old_to: old_line,
                    new_to: new_line,
                    ..gap
                },
                out,
            );
            out.push(Op::equal(old_line, new_line, run));
            gap.old_from = old_line + run;
            gap.new_from = new_line + run;
        }
    }
    fill(gap, out);
    true
}
