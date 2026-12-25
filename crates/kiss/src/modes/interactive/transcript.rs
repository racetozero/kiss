//! Transcript cells with their rendered rows.
//!
//! A long session has hundreds of thousands of styled rows. Most of them have
//! scrolled above the terminal viewport, where the renderer can no longer
//! change them. Cells whose rows are all there "freeze": their rows move into
//! one compact string per cell, and frames give them to the renderer as a
//! prefix that it does not store (`kiss_tui::FrozenRows`). Each frame then
//! costs time and memory for the visible rows only.
//!
//! Every change to a cell goes through `Transcript`, so a frame finds the
//! frozen cells that changed without hashing the whole transcript. A frozen
//! cell thaws when its rows change, when the width changes, or when the
//! renderer's viewport moves up over it. The frame bytes stay the same as for
//! a transcript without frozen cells.

use super::{CachedCellLines, Cell, SavedPart, cell_render_key, render_cell_lines as render_cell};
use kiss_tui::{DiffRenderer, FrozenPrefix, FrozenRows, MarkdownRenderer, MermaidMode, Theme};
use std::ops::{Deref, Index, IndexMut};
use std::sync::Arc;

/// Reads the cell that a restored cell stands for from the session, and
/// whether its text came from the session file.
pub(super) type SavedReader<'a> = &'a dyn Fn(&str, SavedPart) -> Option<(Cell, bool)>;

/// What a cell needs to render, apart from its width.
pub(super) struct CellStyle<'a> {
    pub saved: SavedReader<'a>,
    pub theme: &'a Theme,
    pub md: &'a MarkdownRenderer,
    pub hide_thinking: bool,
    pub expand_tools: bool,
    pub mermaid_mode: MermaidMode,
}

impl CellStyle<'_> {
    fn key(&self, cell: &Cell) -> u64 {
        cell_render_key(
            cell,
            self.hide_thinking,
            self.expand_tools,
            self.mermaid_mode,
        )
    }
}

enum CellRows {
    Missing,
    Live(CachedCellLines),
    /// The rows of a frozen cell, joined, with the end offset of each row.
    Frozen {
        key: u64,
        text: Packed,
        ends: Box<[u32]>,
    },
}

impl CellRows {
    /// Join the live rows of a cell into one compact text.
    fn freeze(&mut self) {
        let CellRows::Live(cached) = std::mem::replace(self, CellRows::Missing) else {
            unreachable!("only live cells freeze");
        };
        let mut text = String::with_capacity(cached.lines.iter().map(|line| line.len()).sum());
        let mut ends = Vec::with_capacity(cached.lines.len());
        for line in cached.lines {
            text.push_str(&line);
            ends.push(u32::try_from(text.len()).expect("a cell has less than 4 GiB of rows"));
        }
        *self = CellRows::Frozen {
            key: cached.key,
            text: Packed::new(&text),
            ends: ends.into_boxed_slice(),
        };
    }
}

/// Text compressed with LZ4. Styled rows repeat escape codes and padding,
/// and real session rows shrink to about a third. A full replay reads
/// them back faster than it writes them.
pub(super) struct Packed {
    bytes: Box<[u8]>,
    len: u32,
}

impl Packed {
    pub(super) fn new(text: &str) -> Self {
        let len = u32::try_from(text.len()).expect("a cell has less than 4 GiB of rows");
        let compressed = lz4_flex::block::compress(text.as_bytes());
        // Text that does not shrink stays as it is.
        let bytes = if compressed.len() < text.len() {
            compressed
        } else {
            text.as_bytes().to_vec()
        };
        Self {
            bytes: bytes.into_boxed_slice(),
            len,
        }
    }

    pub(super) fn unpack(&self) -> std::borrow::Cow<'_, str> {
        if self.bytes.len() == self.len as usize {
            return std::borrow::Cow::Borrowed(
                std::str::from_utf8(&self.bytes).expect("packed rows are UTF-8"),
            );
        }
        let bytes = lz4_flex::block::decompress(&self.bytes, self.len as usize)
            .expect("packed rows decompress to their recorded length");
        std::borrow::Cow::Owned(String::from_utf8(bytes).expect("packed rows are UTF-8"))
    }
}

fn frozen_rows<'a>(text: &'a str, ends: &'a [u32]) -> impl Iterator<Item = &'a str> + 'a {
    let mut start = 0;
    ends.iter().map(move |&end| {
        let row = &text[start..end as usize];
        start = end as usize;
        row
    })
}

/// How many rows above the viewport stay live while a long session renders. Tests make it small.
const SPARE_ROWS: usize = if cfg!(test) { 3 } else { 512 };

pub(super) struct Transcript {
    cells: Vec<Cell>,
    rows: Vec<CellRows>,
    /// Cells `0..frozen` are frozen.
    frozen: usize,
    /// Rows of the frozen prefix: the startup lines, the frozen cells, and
    /// the blank rows between them.
    frozen_rows: usize,
    /// The width that the frozen rows were rendered at.
    frozen_width: usize,
    /// Whether frozen cells must render again and be compared, because the
    /// display settings or the theme changed.
    verify_frozen: bool,
    /// The display settings key that the frozen rows were rendered with.
    frozen_settings: u64,
    /// The lowest index of a cell that changed since the last frame.
    changed_from: usize,
    /// Changes when a frozen row can differ from the previous frame.
    epoch: u64,
    /// Whether the last frame started with the frozen prefix.
    prefix_in_frame: bool,
    /// Whether a frame without the transcript came after the last
    /// transcript frame. The renderer then holds that frame's rows.
    after_hidden_frame: bool,
    /// The startup lines before the first cell. They never change.
    head: Vec<Arc<str>>,
    /// The rows of cells that thawed since the last frame, from logical row
    /// `thawed_from`, separators included. The next frame compares them with
    /// its own rows: the renderer does not hold them.
    thawed: Vec<Arc<str>>,
    thawed_from: usize,
}

impl Deref for Transcript {
    type Target = [Cell];
    fn deref(&self) -> &[Cell] {
        &self.cells
    }
}

impl Index<usize> for Transcript {
    type Output = Cell;
    fn index(&self, index: usize) -> &Cell {
        &self.cells[index]
    }
}

impl IndexMut<usize> for Transcript {
    fn index_mut(&mut self, index: usize) -> &mut Cell {
        self.changed_from = self.changed_from.min(index);
        &mut self.cells[index]
    }
}

impl Transcript {
    pub(super) fn new(cells: Vec<Cell>) -> Self {
        Self {
            cells,
            rows: Vec::new(),
            frozen: 0,
            frozen_rows: 0,
            frozen_width: 0,
            verify_frozen: false,
            frozen_settings: 0,
            changed_from: usize::MAX,
            epoch: 0,
            prefix_in_frame: false,
            after_hidden_frame: false,
            head: Vec::new(),
            thawed: Vec::new(),
            thawed_from: 0,
        }
    }

    pub(super) fn push(&mut self, cell: Cell) {
        self.cells.push(cell);
    }

    pub(super) fn insert(&mut self, index: usize, cell: Cell) {
        if index < self.frozen {
            self.thaw(index, true, false);
        }
        self.cells.insert(index, cell);
        if index < self.rows.len() {
            self.rows.insert(index, CellRows::Missing);
        }
        self.changed_from = self.changed_from.min(index);
    }

    /// Replace every cell, as when the session changes. The old frozen rows
    /// stay for comparison with the next frame.
    pub(super) fn replace(&mut self, cells: Vec<Cell>) {
        self.thaw(0, true, false);
        let old = std::mem::replace(self, Self::new(cells));
        self.epoch = old.epoch;
        self.after_hidden_frame = old.after_hidden_frame;
        self.prefix_in_frame = old.prefix_in_frame;
        self.head = old.head;
        self.thawed = old.thawed;
        self.thawed_from = old.thawed_from;
    }

    /// Drop every rendered row, as after a theme change.
    pub(super) fn clear_rows(&mut self) {
        for rows in &mut self.rows[self.frozen..] {
            *rows = CellRows::Missing;
        }
        self.verify_frozen = true;
    }

    /// Drop every rendered and frozen row, as before a first frame.
    #[cfg(test)]
    pub(super) fn forget_rows(&mut self) {
        self.thaw(0, false, true);
        self.rows.clear();
    }

    #[cfg(test)]
    pub(super) fn cached_cells(&self) -> usize {
        self.rows.len()
    }

    #[cfg(test)]
    pub(super) fn frozen_cells(&self) -> usize {
        self.frozen
    }

    /// The frozen prefix of the last frame, for `DiffRenderer::render_frozen_frame`.
    pub(super) fn frozen_view<'a>(&'a self, head: &'a [Arc<str>]) -> FrozenView<'a> {
        FrozenView {
            head,
            transcript: self,
        }
    }

    /// Make cells `from..` live again. `keep_rows` turns their frozen rows
    /// into a live cache (to reuse, or to compare with when the theme or
    /// settings changed); without it they render again. `changed` starts a
    /// new epoch, so the renderer replays the frame.
    fn thaw(&mut self, from: usize, keep_rows: bool, changed: bool) {
        if from >= self.frozen {
            return;
        }
        // `row` is the logical row where the thawed rows start.
        let (mut row, mut thawed) = (0, Vec::new());
        if from == 0 {
            thawed.extend(self.head.iter().cloned());
        } else {
            row = self.head.len();
            for cell_rows in &self.rows[..from] {
                if let CellRows::Frozen { ends, .. } = cell_rows {
                    row += usize::from(row > 0) + ends.len();
                }
            }
        }
        let blank: Arc<str> = Arc::from("");
        for index in from..self.frozen {
            let rows = std::mem::replace(&mut self.rows[index], CellRows::Missing);
            if keep_rows && let CellRows::Frozen { key, text, ends } = rows {
                let text = text.unpack();
                let lines: Vec<Arc<str>> = frozen_rows(&text, &ends).map(Arc::from).collect();
                if thawed.len() + row > 0 {
                    thawed.push(blank.clone());
                }
                thawed.extend(lines.iter().cloned());
                self.rows[index] = CellRows::Live(CachedCellLines {
                    // Stale rows stay only for comparison; width 0 renders again.
                    width: if self.verify_frozen {
                        0
                    } else {
                        self.frozen_width
                    },
                    key,
                    lines,
                    streaming: None,
                });
            }
        }
        self.frozen = from;
        self.frozen_rows = row;
        if changed || !keep_rows {
            self.epoch += 1;
            self.thawed.clear();
        } else {
            thawed.append(&mut self.thawed);
            self.thawed = thawed;
            self.thawed_from = row;
        }
    }

    /// Render the transcript part of a frame: the startup lines `head`, then
    /// each cell with a blank row before it. With `renderer`, unchanged cells
    /// above its viewport freeze, and the returned rows start after the
    /// frozen prefix. Without it, every cell thaws and the rows are complete.
    pub(super) fn render(
        &mut self,
        head: &[Arc<str>],
        width: usize,
        settings: u64,
        style: &CellStyle<'_>,
        renderer: Option<&DiffRenderer>,
    ) -> Vec<Arc<str>> {
        if self.head.len() != head.len() {
            self.head = head.to_vec();
        }
        if std::mem::take(&mut self.after_hidden_frame) {
            self.epoch += 1;
        }
        let limit = renderer.map_or(0, DiffRenderer::rows_above_viewport);
        let held_from = renderer.map_or(0, DiffRenderer::held_from);
        if self.frozen > 0 && self.frozen_width != width {
            self.thaw(0, false, true);
        }
        if self.frozen > 0 && self.frozen_settings != settings {
            self.verify_frozen = true;
        }

        // Frozen rows must stay above the viewport of the last frame. The
        // renderer holds the rows that the viewport moved back over.
        if self.frozen > 0 && self.frozen_rows > limit {
            let mut end = head.len();
            let mut first_visible = if end > limit { Some(0) } else { None };
            for (index, cell_rows) in self.rows[..self.frozen].iter().enumerate() {
                if first_visible.is_some() {
                    break;
                }
                let CellRows::Frozen { ends, .. } = cell_rows else {
                    unreachable!("cells before the frozen count are frozen");
                };
                end += usize::from(end > 0) + ends.len();
                if end > limit {
                    first_visible = Some(index);
                }
            }
            if let Some(index) = first_visible {
                self.thaw(index, true, false);
            }
        }

        // A changed frozen cell thaws only when its rows differ.
        let verify_from = if self.verify_frozen {
            0
        } else {
            self.changed_from
        };
        for index in verify_from..self.frozen {
            let cell = &self.cells[index];
            let key = style.key(cell);
            let CellRows::Frozen {
                key: frozen_key,
                text,
                ends,
            } = &mut self.rows[index]
            else {
                unreachable!("cells before the frozen count are frozen");
            };
            if *frozen_key == key && !self.verify_frozen {
                continue;
            }
            let lines = render_cell(cell, width, style);
            if lines.len() == ends.len()
                && lines
                    .iter()
                    .map(String::as_str)
                    .eq(frozen_rows(&text.unpack(), ends))
            {
                *frozen_key = key;
            } else {
                self.thaw(index, true, false);
                break;
            }
        }
        self.verify_frozen = false;
        self.frozen_settings = settings;
        self.frozen_width = width;
        self.changed_from = usize::MAX;
        self.rows
            .resize_with(self.cells.len(), || CellRows::Missing);

        // Each cell of a long session freezes as soon as enough rows follow it, so the rows of all
        // cells are never in memory together. A whole screen of rows must follow it, because the
        // renderer holds the visible rows. After a resize the renderer writes every row and picks
        // them itself. Thawed rows wait for a comparison with live rows.
        let screen = renderer
            .filter(|_| self.thawed.is_empty())
            .map(DiffRenderer::height);
        let mut live = 0;
        for index in self.frozen..self.cells.len() {
            self.render_live(index, width, style);
            live += self.live_lines(index).len() + 1;
            while let Some(screen) = screen
                && let leaving = self.live_lines(self.frozen).len() + 1
                && live >= screen + SPARE_ROWS + leaving
                && self.freeze_first(width)
            {
                live -= leaving;
            }
        }

        let mut frame: Vec<Arc<str>> = Vec::with_capacity(live + self.head.len());
        if self.frozen == 0 {
            frame.extend(head.iter().cloned());
        }
        let blank: Arc<str> = Arc::from("");
        for index in self.frozen..self.cells.len() {
            if self.frozen_rows > 0 || !frame.is_empty() {
                frame.push(blank.clone());
            }
            frame.extend(self.live_lines(index).iter().cloned());
        }
        // The renderer holds rows from `held_from` only. A thawed row before
        // that which changed needs a full replay, as a change above the
        // viewport always does.
        let thawed = std::mem::take(&mut self.thawed);
        let changed = !thawed.is_empty()
            && (self.thawed_from..held_from).any(|row| {
                let old = thawed.get(row - self.thawed_from);
                let new = row
                    .checked_sub(self.frozen_rows)
                    .and_then(|offset| frame.get(offset));
                !matches!((old, new), (Some(old), Some(new)) if old == new)
            });
        if changed {
            self.epoch += 1;
        }
        self.prefix_in_frame = true;
        frame
    }

    /// Bring the live rows of a cell up to date.
    fn render_live(&mut self, index: usize, width: usize, style: &CellStyle<'_>) {
        let cell = &self.cells[index];
        let key = style.key(cell);
        if let CellRows::Live(cached) = &self.rows[index]
            && cached.width == width
            && cached.key == key
        {
            return;
        }
        let (lines, streaming) = if let Cell::AssistantStreaming(text) = cell {
            let mut streaming = match std::mem::replace(&mut self.rows[index], CellRows::Missing) {
                CellRows::Live(cached) => cached.streaming.unwrap_or_default(),
                _ => Default::default(),
            };
            streaming.render(style.md, text, width, style.mermaid_mode);
            (Vec::new(), Some(streaming))
        } else {
            let lines = render_cell(cell, width, style);
            (lines.into_iter().map(Arc::from).collect(), None)
        };
        self.rows[index] = CellRows::Live(CachedCellLines {
            width,
            key,
            lines,
            streaming,
        });
    }

    fn live_lines(&self, index: usize) -> &[Arc<str>] {
        match &self.rows[index] {
            CellRows::Live(CachedCellLines {
                streaming: Some(streaming),
                ..
            }) => streaming.rows(),
            CellRows::Live(cached) => &cached.lines,
            _ => &[],
        }
    }

    /// Freeze the first live cell before any frame has it. Answers false for a cell that must stay
    /// live: an answer that still grows, or one with a row that the renderer must wrap.
    fn freeze_first(&mut self, width: usize) -> bool {
        let fits = |lines: &[Arc<str>]| {
            lines
                .iter()
                .all(|line| line.len() <= width || kiss_tui::text::display_width(line) <= width)
        };
        let CellRows::Live(cached) = &self.rows[self.frozen] else {
            return false;
        };
        if cached.streaming.is_some()
            || !fits(&cached.lines)
            || (self.frozen == 0 && !fits(&self.head))
        {
            return false;
        }
        if self.frozen == 0 {
            self.frozen_rows = self.head.len();
        }
        self.frozen_rows += usize::from(self.frozen_rows > 0) + cached.lines.len();
        self.rows[self.frozen].freeze();
        self.frozen += 1;
        true
    }

    /// Freeze the cells that the renderer has just written, unchanged and
    /// verbatim, above its viewport, and let it drop their rows.
    pub(super) fn freeze(&mut self, renderer: &mut DiffRenderer, width: usize) {
        if !self.prefix_in_frame || self.changed_from != usize::MAX {
            return;
        }
        let limit = renderer.rows_above_viewport();
        let head = &self.head;
        let mut row = if self.frozen == 0 {
            if head.len() > limit
                || !head
                    .iter()
                    .enumerate()
                    .all(|(row, line)| renderer.holds_verbatim(row, line, width))
            {
                return;
            }
            head.len()
        } else {
            self.frozen_rows
        };
        // Find the cells first, then let the renderer drop its references,
        // so that each cell's rows are freed as soon as its blob exists.
        let mut end = self.frozen;
        while let Some(CellRows::Live(cached)) = self.rows.get(end) {
            let start = row + usize::from(row > 0);
            if cached.width != width
                || cached.streaming.is_some()
                || start + cached.lines.len() > limit
                || !cached
                    .lines
                    .iter()
                    .enumerate()
                    .all(|(offset, line)| renderer.holds_verbatim(start + offset, line, width))
            {
                break;
            }
            row = start + cached.lines.len();
            end += 1;
        }
        if end == self.frozen {
            return;
        }
        renderer.release_rows(row);
        self.rows[self.frozen..end]
            .iter_mut()
            .for_each(CellRows::freeze);
        self.frozen = end;
        self.frozen_rows = row;
    }

    /// Note a frame that does not show the transcript.
    pub(super) fn hidden_frame(&mut self) {
        self.prefix_in_frame = false;
        self.after_hidden_frame = true;
        self.epoch += 1;
    }
}

/// The frozen prefix of the last frame.
pub(super) struct FrozenView<'a> {
    head: &'a [Arc<str>],
    transcript: &'a Transcript,
}

impl FrozenView<'_> {
    pub(super) fn prefix(&self) -> FrozenPrefix<'_> {
        FrozenPrefix {
            rows: self,
            epoch: self.transcript.epoch,
        }
    }
}

impl FrozenRows for FrozenView<'_> {
    fn len(&self) -> usize {
        if self.transcript.prefix_in_frame {
            self.transcript.frozen_rows
        } else {
            0
        }
    }

    fn for_each_row(&self, row: &mut dyn FnMut(&str)) {
        if self.is_empty() {
            return;
        }
        for line in self.head {
            row(line);
        }
        let mut rows = self.head.len();
        for cell_rows in &self.transcript.rows[..self.transcript.frozen] {
            let CellRows::Frozen { text, ends, .. } = cell_rows else {
                unreachable!("cells before the frozen count are frozen");
            };
            if rows > 0 {
                row("");
            }
            frozen_rows(&text.unpack(), ends).for_each(&mut *row);
            rows += usize::from(rows > 0) + ends.len();
        }
    }
}
