//! Layered graph layout ("Sugiyama" layout), as the crate `ascii-dag` does it for `mermaid-text`.
//!
//! Cycles are cut depth first, each node goes one level below its deepest parent, edges that skip
//! levels get a place in each, and passes of median ordering and neighbor exchange reduce
//! crossings. All of it works from top to bottom; the caller swaps the axes.

use crate::text::rising;

pub struct Dag {
    pub widths: Vec<usize>,
    pub heights: Vec<usize>,
    pub edges: Vec<(usize, usize)>,
    /// Some edge has a label, which adds rows between levels.
    pub labeled: bool,
    /// The cluster of each node.
    pub owner: Vec<Option<usize>>,
    pub clusters: Vec<Cluster>,
}

/// A subgraph.
#[derive(Clone, Copy)]
pub struct Cluster {
    pub parent: Option<usize>,
    /// Bytes, as the crate counts, not cells.
    pub label_len: usize,
}

#[derive(Clone, Copy)]
pub struct Placed {
    pub node: usize,
    pub x: usize,
    pub y: usize,
    pub level: usize,
}

/// What takes a place in a level.
#[derive(Clone, Copy)]
enum Item {
    Node(usize),
    /// An edge that passes through.
    Edge(usize),
}

#[derive(Default)]
struct Level {
    items: Vec<Item>,
    /// For each item its width, its cluster and its first column.
    widths: Vec<usize>,
    owners: Vec<Option<usize>>,
    xs: Vec<usize>,
}

const CLUSTER_PAD: usize = 2;
const CLUSTER_PAD_TOP: usize = 3;
const CLUSTER_GAP: usize = 5;
const ITEM_GAP: usize = 3;
const EDGE_WIDTH: usize = 3;

/// Places every node, level by level and from left to right.
pub fn layer_nodes(dag: &Dag) -> Vec<Placed> {
    let back = back_edges(dag);
    let level_of = node_levels(dag, &back);
    let depth = level_of.iter().max().map_or(1, |level| level + 1);
    let mut levels: Vec<Level> = (0..depth).map(|_| Level::default()).collect();
    for (node, &level) in level_of.iter().enumerate() {
        levels[level].items.push(Item::Node(node));
    }
    for (e, &(from, to)) in dag.edges.iter().enumerate() {
        let (upper, lower) = if back[e] { (to, from) } else { (from, to) };
        let passed = levels.iter_mut().take(level_of[lower]);
        for level in passed.skip(level_of[upper] + 1) {
            level.items.push(Item::Edge(e));
        }
    }
    let mut links = Links::new(dag);
    reduce_crossings(&mut links, &mut levels);
    finish_levels(&mut links, &mut levels);

    place(dag, &levels, &level_of)
}

/// The edges that close a cycle in a depth-first walk, and self loops.
fn back_edges(dag: &Dag) -> Vec<bool> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        OnPath,
        Done,
    }
    let mut back: Vec<bool> = dag.edges.iter().map(|(from, to)| from == to).collect();
    let mut out = vec![Vec::new(); dag.widths.len()];
    for (e, &(from, _)) in dag.edges.iter().enumerate() {
        out[from].push(e);
    }
    let mut marks = vec![Mark::New; dag.widths.len()];
    for start in 0..marks.len() {
        if marks[start] != Mark::New {
            continue;
        }
        marks[start] = Mark::OnPath;
        let mut path = vec![(start, 0)];
        while let Some((node, next)) = path.last_mut() {
            let Some(&e) = out[*node].get(*next) else {
                marks[*node] = Mark::Done;
                path.pop();
                continue;
            };
            *next += 1;
            let to = dag.edges[e].1;
            match marks[to] {
                Mark::OnPath => back[e] = true,
                Mark::New => {
                    marks[to] = Mark::OnPath;
                    path.push((to, 0));
                }
                Mark::Done => {}
            }
        }
    }
    back
}

fn node_levels(dag: &Dag, back: &[bool]) -> Vec<usize> {
    let mut levels = vec![0; dag.widths.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (&(from, to), &back) in dag.edges.iter().zip(back) {
            let (upper, lower) = if back { (to, from) } else { (from, to) };
            if from != to && levels[upper] + 1 > levels[lower] {
                levels[lower] = levels[upper] + 1;
                changed = true;
            }
        }
    }
    levels
}

impl Dag {
    fn width(&self, item: Item) -> usize {
        match item {
            Item::Node(node) => self.widths[node],
            Item::Edge(_) => EDGE_WIDTH,
        }
    }

    /// The cluster of an item; an edge belongs to the one that holds both its ends.
    fn owner(&self, item: Item) -> Option<usize> {
        match item {
            Item::Node(node) => self.owner[node],
            Item::Edge(e) => {
                let (from, to) = self.edges[e];
                self.owner[from].filter(|_| self.owner[from] == self.owner[to])
            }
        }
    }

    /// The clusters around a cluster, from the inside out, with itself.
    fn around(&self, cluster: Option<usize>) -> impl Iterator<Item = usize> {
        std::iter::successors(cluster, |&at| self.clusters[at].parent)
    }

    /// The clusters, each one after all it contains.
    fn inner_first(&self) -> impl Iterator<Item = usize> {
        rising((0..self.clusters.len()).map(|c| usize::MAX - self.around(Some(c)).count()))
    }
}

/// Finds what the items of a level connect to in the level beside it.
struct Links<'a> {
    dag: &'a Dag,
    /// The edges of each node.
    touching: Vec<Vec<usize>>,
    /// The places of nodes and edges in the level beside.
    nodes: Vec<Option<usize>>,
    edges: Vec<Option<usize>>,
}

impl<'a> Links<'a> {
    fn new(dag: &'a Dag) -> Self {
        let mut touching = vec![Vec::new(); dag.widths.len()];
        for (e, &(from, to)) in dag.edges.iter().enumerate() {
            touching[from].push(e);
            touching[to].push(e);
        }
        Links {
            dag,
            touching,
            nodes: vec![None; dag.widths.len()],
            edges: vec![None; dag.edges.len()],
        }
    }
    fn enter(&mut self, beside: &Level) {
        for (place, &item) in beside.items.iter().enumerate() {
            *self.slot(item) = Some(place);
        }
    }

    fn leave(&mut self, beside: &Level) {
        for &item in &beside.items {
            *self.slot(item) = None;
        }
    }

    fn slot(&mut self, item: Item) -> &mut Option<usize> {
        match item {
            Item::Node(node) => &mut self.nodes[node],
            Item::Edge(e) => &mut self.edges[e],
        }
    }

    /// The places in the level beside of everything that `item` connects to.
    fn of(&self, item: Item) -> Vec<usize> {
        let mut out = Vec::new();
        match item {
            Item::Node(node) => {
                for &e in &self.touching[node] {
                    let (from, to) = self.dag.edges[e];
                    out.extend(self.nodes[from].filter(|_| from != node));
                    out.extend(self.nodes[to].filter(|_| to != node));
                    out.extend(self.edges[e]);
                }
            }
            Item::Edge(e) => {
                let (from, to) = self.dag.edges[e];
                out.extend(self.edges[e]);
                out.extend(self.nodes[from]);
                out.extend(self.nodes[to]);
            }
        }
        out
    }
}

/// The levels from the second to the last, and then from the last but one to the first, each with
/// the level that comes before it.
fn sweep(depth: usize) -> impl Iterator<Item = (usize, usize)> {
    let down = (1..depth).map(|level| (level, level - 1));
    let up = (1..depth).rev().map(|level| (level - 1, level));
    down.chain(up)
}

/// Four rounds of median ordering, then two of exchanging neighbors; each goes down and up again.
fn reduce_crossings(links: &mut Links, levels: &mut [Level]) {
    for round in 0..6 {
        for (level, beside) in sweep(levels.len()) {
            links.enter(&levels[beside]);
            let items = &mut levels[level].items;
            if round < 4 {
                // An item without a link stays about where it is.
                let keys = items.iter().enumerate().map(|(i, &item)| {
                    let mut near = links.of(item);
                    if near.is_empty() {
                        2 * i
                    } else {
                        doubled_median(&mut near)
                    }
                });
                *items = rising(keys).map(|i| items[i]).collect();
            } else {
                exchange_neighbors(links, items);
            }
            links.leave(&levels[beside]);
        }
    }
}

/// Twice the median, so that a half stays an integer.
pub fn doubled_median(xs: &mut [usize]) -> usize {
    xs.sort_unstable();
    let middle = xs.len() / 2;
    if xs.len() % 2 == 1 {
        2 * xs[middle]
    } else {
        xs[middle - 1] + xs[middle]
    }
}

fn exchange_neighbors(links: &Links, items: &mut [Item]) {
    for i in 1..items.len() {
        let left = links.of(items[i - 1]);
        let right = links.of(items[i]);
        let (mut kept, mut swapped) = (0, 0);
        for a in &left {
            for b in &right {
                kept += usize::from(a > b);
                swapped += usize::from(a < b);
            }
        }
        if swapped < kept {
            items.swap(i - 1, i);
        }
    }
}

/// Orders the items by cluster and gives them their columns.
fn finish_levels(links: &mut Links, levels: &mut [Level]) {
    let dag = links.dag;
    let clustered = !dag.clusters.is_empty();
    for level in levels.iter_mut() {
        if clustered {
            level.items = group_by_root(dag, &level.items);
        }
        level.widths = level.items.iter().map(|&item| dag.width(item)).collect();
        level.owners = level.items.iter().map(|&item| dag.owner(item)).collect();
        let mut x = 0;
        let mut before = None;
        for (i, (&width, &owner)) in level.widths.iter().zip(&level.owners).enumerate() {
            // Borders must fit between clusters.
            if clustered && owner != before {
                x += if i == 0 { CLUSTER_PAD } else { 2 * CLUSTER_PAD };
            }
            before = owner;
            level.xs.push(x);
            x += width + ITEM_GAP;
        }
    }
    if clustered {
        let near = near_places(links, levels);
        for _ in 0..3 {
            refine_xs(&near, levels);
            compact_clusters(dag, levels);
        }
    }
}

/// Brings the items of each outermost cluster together, the groups in order of their mean place.
fn group_by_root(dag: &Dag, items: &[Item]) -> Vec<Item> {
    let roots = items.iter().map(|&item| dag.around(dag.owner(item)).last());
    let groups = super::group_by_key(roots);
    // A mean as a number that sorts like the fraction.
    let means = groups
        .iter()
        .map(|group| (group.iter().sum::<usize>() << 32) / group.len());
    let order = rising(means);
    order
        .flat_map(|group| &groups[group])
        .map(|&i| items[i])
        .collect()
}

/// For each item of a level, the places in the level above and in the level below that it connects
/// to.
struct Near {
    above: Vec<Vec<usize>>,
    below: Vec<Vec<usize>>,
}

fn near_places(links: &mut Links, levels: &[Level]) -> Vec<Near> {
    let mut places = |level: usize, beside: Option<&Level>| {
        let Some(beside) = beside else {
            return Vec::new();
        };
        links.enter(beside);
        let near = levels[level].items.iter().map(|&item| links.of(item));
        let near = near.collect();
        links.leave(beside);
        near
    };
    (0..levels.len())
        .map(|level| Near {
            above: places(level, level.checked_sub(1).map(|above| &levels[above])),
            below: places(level, levels.get(level + 1)),
        })
        .collect()
}

impl Level {
    /// The least space between an item and the one before it.
    fn gap_before(&self, i: usize) -> usize {
        if self.owners[i - 1] != self.owners[i] {
            CLUSTER_GAP
        } else {
            ITEM_GAP
        }
    }

    fn center(&self, i: usize) -> usize {
        self.xs[i] + self.widths[i] / 2
    }

    /// The column in `target`'s direction that an item can move to without touching its neighbors.
    fn free_place(&self, i: usize, target: usize) -> usize {
        let (low, high) = self.free_range(i);
        target.max(low).min(high)
    }

    fn free_range(&self, i: usize) -> (usize, usize) {
        let low = match i.checked_sub(1) {
            Some(left) => self.xs[left] + self.widths[left] + self.gap_before(i),
            None if self.owners[0].is_some() => CLUSTER_PAD,
            None => 0,
        };
        let high = self.xs.get(i + 1).map_or(usize::MAX, |right| {
            right.saturating_sub(self.widths[i] + self.gap_before(i + 1))
        });
        (low, high)
    }

    /// Moves the items left of `i` out of its way.
    fn push_left(&mut self, i: usize) {
        for i in (1..=i).rev() {
            let mut needed = self.xs[i].saturating_sub(self.widths[i - 1] + self.gap_before(i));
            if self.xs[i - 1] <= needed {
                break;
            }
            if i == 1 && self.owners[0].is_some() {
                needed = needed.max(CLUSTER_PAD);
            }
            self.xs[i - 1] = needed;
        }
    }

    fn push_right(&mut self, i: usize) {
        for i in i + 1..self.xs.len() {
            let needed = self.xs[i - 1] + self.widths[i - 1] + self.gap_before(i);
            if self.xs[i] >= needed {
                break;
            }
            self.xs[i] = needed;
        }
    }
}

/// Moves items below (or above) the middle of what they connect to, back and forth.
fn refine_xs(near: &[Near], levels: &mut [Level]) {
    for _ in 0..8 {
        for (level, beside) in sweep(levels.len()) {
            let near = if beside < level {
                &near[level].above
            } else {
                &near[level].below
            };
            for i in (0..near.len()).rev().chain(0..near.len()) {
                if near[i].is_empty() {
                    continue;
                }
                let centers = near[i].iter().map(|&place| levels[beside].center(place));
                let middle = doubled_median(&mut centers.collect::<Vec<_>>()) / 2;
                let level = &mut levels[level];
                level.xs[i] = level.free_place(i, middle.saturating_sub(level.widths[i] / 2));
            }
        }
    }
}

/// Pulls the items of each cluster towards its middle column.
fn compact_clusters(dag: &Dag, levels: &mut [Level]) {
    for cluster in 0..dag.clusters.len() {
        // Level, place, and the middle column of each item.
        let mut members = Vec::new();
        for (number, level) in levels.iter().enumerate() {
            let places = (0..level.items.len()).filter(|&i| level.owners[i] == Some(cluster));
            members.extend(places.map(|i| (number, i, level.center(i))));
        }
        if members.len() <= 1 {
            continue;
        }
        // The mean of the nodes, or of the edges if there is no node.
        let is_node = |&&(level, i, _): &&(usize, usize, usize)| {
            matches!(levels[level].items[i], Item::Node(_))
        };
        let center = |&(_, _, center): &(usize, usize, usize)| center;
        let mut centers: Vec<usize> = members.iter().filter(is_node).map(center).collect();
        if centers.is_empty() {
            centers.extend(members.iter().map(center));
        }
        let middle = centers.iter().sum::<usize>() / centers.len();

        // From the farthest to the nearest.
        let away = |member| center(member).abs_diff(middle);
        for member in rising(members.iter().map(|m| usize::MAX - away(m))) {
            let (level, i, _) = members[member];
            if away(&members[member]) < CLUSTER_GAP {
                continue;
            }
            let level = &mut levels[level];
            let x = level.xs[i];
            let center = level.center(i);
            let target = middle.saturating_sub(level.widths[i] / 2);
            let to = level.free_place(i, target);
            if center > middle && to < x || center < middle && to > x {
                level.xs[i] = to;
            } else if matches!(level.items[i], Item::Node(_)) {
                let (low, high) = level.free_range(i);
                if center > middle && target < low {
                    level.xs[i] = (x + target) / 2;
                    level.push_left(i);
                } else if center < middle && target > high {
                    level.xs[i] = (x + target) / 2;
                    level.push_right(i);
                }
            }
        }
    }
}

/// Gives the nodes their final columns and rows.
fn place(dag: &Dag, levels: &[Level], level_of: &[usize]) -> Vec<Placed> {
    let clustered = !dag.clusters.is_empty();
    let level_width = |level: &Level| {
        let ends = level.xs.iter().zip(&level.widths);
        ends.map(|(x, width)| x + width).max().unwrap_or(0)
    };
    let widest = levels.iter().map(level_width).max().unwrap_or(0);
    let total = widest + 4 + if dag.labeled { 8 } else { 0 };
    let mut node_x = vec![0; dag.widths.len()];
    for level in levels {
        // Without clusters each level is centered.
        let shift = if clustered {
            0
        } else {
            (total - level_width(level)) / 2
        };
        for (item, x) in level.items.iter().zip(&level.xs) {
            if let Item::Node(node) = *item {
                node_x[node] = x + shift;
            }
        }
    }
    if clustered {
        part_clusters(dag, level_of, &mut node_x);
    }
    let rows = level_rows(dag, levels, level_of, &node_x);
    let mut out = Vec::with_capacity(dag.widths.len());
    for (level, y) in rows.into_iter().enumerate() {
        for item in &levels[level].items {
            if let Item::Node(node) = *item {
                let x = node_x[node];
                out.push(Placed { node, x, y, level });
            }
        }
    }
    out
}

/// From `low` to `high`, or nothing while `low` is the largest number.
#[derive(Clone, Copy)]
struct Extent {
    low: usize,
    high: usize,
}

impl Extent {
    const EMPTY: Extent = Extent {
        low: usize::MAX,
        high: 0,
    };

    fn is_empty(self) -> bool {
        self.low == usize::MAX
    }

    fn include(&mut self, low: usize, high: usize) {
        self.low = self.low.min(low);
        self.high = self.high.max(high);
    }
}

/// The levels that each cluster is in.
fn cluster_levels(dag: &Dag, level_of: &[usize]) -> Vec<Extent> {
    let mut out = vec![Extent::EMPTY; dag.clusters.len()];
    for (owner, &level) in dag.owner.iter().zip(level_of) {
        if let Some(owner) = *owner {
            out[owner].include(level, level);
        }
    }
    for cluster in dag.inner_first() {
        if let Some(parent) = dag.clusters[cluster].parent {
            let Extent { low, high } = out[cluster];
            out[parent].include(low, high);
        }
    }
    out
}

/// Moves clusters apart that share a level and overlap.
fn part_clusters(dag: &Dag, level_of: &[usize], node_x: &mut [usize]) {
    let extents = cluster_levels(dag, level_of);
    let used: Vec<usize> = (0..extents.len())
        .filter(|&c| !extents[c].is_empty())
        .collect();
    // Clusters with the same parent, the groups in order of their first member.
    let mut families = super::group_by_key(used.iter().map(|&c| dag.clusters[c].parent));
    families.retain(|family| family.len() >= 2);
    if families.is_empty() {
        return;
    }
    for _ in 0..8 {
        let mut boxes = vec![Extent::EMPTY; dag.clusters.len()];
        for (node, owner) in dag.owner.iter().enumerate() {
            if let Some(owner) = *owner {
                boxes[owner].include(node_x[node], node_x[node] + dag.widths[node]);
            }
        }
        for cluster in dag.inner_first() {
            let Extent { low, high } = boxes[cluster];
            if let Some(parent) = dag.clusters[cluster].parent
                && !boxes[cluster].is_empty()
            {
                boxes[parent].include(low.saturating_sub(1), high + 1);
            }
        }
        for &c in &used {
            let low = boxes[c].low.saturating_sub(CLUSTER_PAD);
            let labeled = low + dag.clusters[c].label_len + 4;
            let high = labeled.max(boxes[c].high + CLUSTER_PAD);
            boxes[c] = Extent { low, high };
        }
        let mut moved = false;
        for family in &families {
            let order = rising(family.iter().map(|&i| boxes[used[i]].low));
            let row: Vec<usize> = order.map(|i| used[family[i]]).collect();
            for (i, &c) in row.iter().enumerate() {
                let shares_level = |&&other: &&usize| {
                    extents[other].low <= extents[c].high && extents[c].low <= extents[other].high
                };
                let left = row[..i].iter().filter(shares_level);
                let frontier = left.map(|&other| boxes[other].high).max().unwrap_or(0);
                if frontier == 0 || frontier < boxes[c].low {
                    continue;
                }
                let shift = frontier + 1 - boxes[c].low;
                boxes[c].high += shift;
                moved = true;
                for (x, &owner) in node_x.iter_mut().zip(&dag.owner) {
                    if dag.around(owner).any(|around| around == c) {
                        *x += shift;
                    }
                }
            }
        }
        if !moved {
            return;
        }
        part_nodes(dag, level_of, node_x);
    }
}

/// Moves nodes to the right until none of a level overlap.
fn part_nodes(dag: &Dag, level_of: &[usize], node_x: &mut [usize]) {
    for row in super::group_by_key(level_of.iter()) {
        let order = rising(row.iter().map(|&node| node_x[node]));
        let row: Vec<usize> = order.map(|i| row[i]).collect();
        for pair in row.windows(2) {
            let (left, right) = (pair[0], pair[1]);
            let gap = match (dag.owner[left], dag.owner[right]) {
                (Some(a), Some(b)) if a != b => CLUSTER_GAP,
                _ => ITEM_GAP,
            };
            node_x[right] = node_x[right].max(node_x[left] + dag.widths[left] + gap);
        }
    }
}

/// The first row of each level.
fn level_rows(dag: &Dag, levels: &[Level], level_of: &[usize], node_x: &[usize]) -> Vec<usize> {
    let tracks = routing_tracks(dag, levels.len(), level_of, node_x);
    let (mut y, extras) = cluster_rows(dag, level_of, levels.len());
    let mut out = Vec::with_capacity(levels.len());
    for (number, level) in levels.iter().enumerate() {
        out.push(y);
        let mut height = 1;
        let mut passing = 0;
        for item in &level.items {
            match *item {
                Item::Node(node) => height = height.max(dag.heights[node]),
                Item::Edge(_) => passing += 1,
            }
        }
        y += height + if dag.labeled { 4 } else { 2 };
        y += tracks[number].max(passing).saturating_sub(1) + extras[number];
    }
    out
}

/// How many rows the crate reserves below each level for the horizontal parts of edges.
fn routing_tracks(dag: &Dag, depth: usize, level_of: &[usize], node_x: &[usize]) -> Vec<usize> {
    const MOST_TRACKS: usize = 8;
    let mut track_of = vec![None; dag.widths.len()];
    let mut used: Vec<Vec<Vec<Extent>>> = vec![Vec::new(); depth];
    for &(from, to) in &dag.edges {
        let start = node_x[from] + dag.widths[from] / 2;
        let end = node_x[to] + dag.widths[to] / 2;
        let is_straight = start == end && level_of[to] == level_of[from] + 1;
        if level_of[to] <= level_of[from] || is_straight {
            continue;
        }
        let new = Extent {
            low: start.min(end),
            high: start.max(end),
        };
        let tracks = &mut used[level_of[from]];
        if let Some(track) = track_of[from] {
            // Edges of one node share its track.
            let track: &mut Vec<Extent> = &mut tracks[track];
            match track.last_mut() {
                Some(last) if new.low <= last.high && new.high >= last.low => {
                    last.include(new.low, new.high);
                }
                _ => track.push(new),
            }
            continue;
        }
        let free = tracks.iter().position(|track| {
            track.last().is_some_and(|last| new.low >= last.high)
                || track.iter().all(|e| e.low >= new.high || e.high <= new.low)
        });
        let track = match free {
            Some(track) => track,
            None if tracks.len() < MOST_TRACKS => {
                tracks.push(Vec::new());
                tracks.len() - 1
            }
            None => 0,
        };
        track_of[from] = Some(track);
        tracks[track].push(new);
    }
    used.iter().map(Vec::len).collect()
}

/// The rows for cluster borders: before the first level, and after each level.
fn cluster_rows(dag: &Dag, level_of: &[usize], depth: usize) -> (usize, Vec<usize>) {
    let mut extras = vec![0; depth];
    if dag.clusters.is_empty() || depth == 1 {
        return (0, extras);
    }
    let extents = cluster_levels(dag, level_of);
    let mut opening = vec![0; depth];
    let mut closing = vec![0; depth];
    for (cluster, extent) in extents.iter().enumerate() {
        if extent.is_empty() {
            continue;
        }
        let around = || dag.around(Some(cluster)).map(|at| extents[at]);
        let opens = around().take_while(|e| e.low == extent.low).count();
        let closes = around().take_while(|e| e.high == extent.high).count();
        opening[extent.low] = opens.max(opening[extent.low]);
        closing[extent.high] = closes.max(closing[extent.high]);
    }
    for level in 1..depth {
        extras[level - 1] = closing[level - 1] * CLUSTER_PAD + opening[level] * CLUSTER_PAD_TOP;
    }
    (opening[0] * CLUSTER_PAD_TOP, extras)
}
