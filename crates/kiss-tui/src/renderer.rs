//! Viewport-aware differential renderer for the terminal main screen.
//!
//! The renderer keeps the complete logical frame and a map from logical rows
//! to the visible terminal viewport. This distinction matters after output has
//! scrolled: cursor movement sequences operate on screen rows, not on logical
//! frame indices. The renderer is the only frame writer in the TUI.

use crate::text::{display_width, strip_ansi, truncate_to_width, wrap_terminal_text};
use std::borrow::Cow;
use std::io::{BufWriter, Write};
use std::sync::Arc;

/// Zero-width APC sequence inserted by a focused component at its cursor.
/// The renderer removes it and positions the terminal cursor at that cell.
pub use crate::text::CURSOR_MARKER;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CursorPosition {
    row: usize,
    col: usize,
}

struct PreparedFrame {
    source: Vec<Arc<str>>,
    lines: Vec<Arc<str>>,
    cursor_position: Option<CursorPosition>,
}

struct ReusableLines<'a> {
    source: &'a [Arc<str>],
    prepared: &'a [Arc<str>],
}

/// Rows at the start of a frame that the caller keeps in its own compact form.
///
/// The renderer does not store these rows. While the epoch of the
/// [`FrozenPrefix`] stays the same, the caller promises three things: each row
/// is the same as when an earlier frame gave it, each row fits the width, and
/// no row contains [`CURSOR_MARKER`]. The renderer reads the rows only to
/// replay the whole frame, for example after a resize.
pub trait FrozenRows {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Call `row` once for each row, in order.
    fn for_each_row(&self, row: &mut dyn FnMut(&str));
}

/// The frozen first rows of a frame and the epoch that vouches for them.
pub struct FrozenPrefix<'a> {
    pub rows: &'a dyn FrozenRows,
    /// Change this whenever a frozen row can differ from the previous frame.
    pub epoch: u64,
}

pub struct DiffRenderer {
    /// Rows from logical row `base` to the end of the previous frame. Rows
    /// before `base` belong to the caller's frozen prefix.
    previous: Vec<Arc<str>>,
    source: Vec<Arc<str>>,
    base: usize,
    /// The epoch of the previous frozen prefix; `None` for a flat frame.
    epoch: Option<u64>,
    width: usize,
    height: usize,
    /// Logical row at the end of the rendered content.
    cursor_row: usize,
    /// Logical row that contains the real terminal cursor.
    hardware_cursor_row: usize,
    /// Logical row shown at the top of the previous visible viewport.
    previous_viewport_top: usize,
    cursor_position: Option<CursorPosition>,
    invalidated: bool,
}

impl Default for DiffRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl DiffRenderer {
    pub fn new() -> Self {
        Self {
            previous: Vec::new(),
            source: Vec::new(),
            base: 0,
            epoch: None,
            width: 0,
            height: 0,
            cursor_row: 0,
            hardware_cursor_row: 0,
            previous_viewport_top: 0,
            cursor_position: None,
            invalidated: false,
        }
    }

    /// Force the next frame to rebuild the visible screen from known content.
    pub fn invalidate(&mut self) {
        self.invalidated = true;
    }

    pub fn line_count(&self) -> usize {
        self.base + self.previous.len()
    }

    /// The rows of the terminal in the previous frame; 0 before the first.
    pub fn height(&self) -> usize {
        self.height
    }

    /// Logical rows above the visible viewport. A differential update never
    /// writes them; a change there replays the whole frame.
    pub fn rows_above_viewport(&self) -> usize {
        self.previous_viewport_top
    }

    /// Stop holding the rows before logical row `rows`, which the caller has
    /// frozen. They must be rows of the previous frame that it holds
    /// verbatim above the viewport; the next frame passes them as its
    /// frozen prefix with the same epoch.
    pub fn release_rows(&mut self, rows: usize) {
        let leaving = rows.saturating_sub(self.base).min(self.previous.len());
        self.previous.drain(..leaving);
        self.source.drain(..leaving);
        self.base += leaving;
        // After a long transcript freezes, the lists hold the viewport only.
        if self.previous.capacity() > 2 * self.previous.len() + 1024 {
            self.previous.shrink_to_fit();
            self.source.shrink_to_fit();
        }
    }

    /// The first logical row that the renderer holds. Rows before it belong
    /// to the caller's frozen prefix of the previous frame.
    pub fn held_from(&self) -> usize {
        self.base
    }

    /// Whether the previous frame, at `width`, wrote `line` at logical `row`
    /// as the same allocation: the row fit the width, had no cursor marker,
    /// and was not wrapped. Only such rows can join a frozen prefix.
    pub fn holds_verbatim(&self, row: usize, line: &Arc<str>, width: usize) -> bool {
        self.width == width.max(1)
            && row
                .checked_sub(self.base)
                .and_then(|row| self.previous.get(row))
                .is_some_and(|held| Arc::ptr_eq(held, line))
    }

    /// Render one logical frame for a terminal of `width` by `height` cells.
    pub fn render_frame(
        &mut self,
        new_lines: &[String],
        width: usize,
        height: usize,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        self.render_frame_lines(None, new_lines, width, height, out, |line, old| {
            old.cloned().unwrap_or_else(|| Arc::from(line.as_str()))
        })
    }

    /// Render immutable rows shared with the transcript cache.
    pub fn render_shared_frame(
        &mut self,
        new_lines: &[Arc<str>],
        width: usize,
        height: usize,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        // Keep the caller's row, not an equal older one, so the renderer
        // never holds a row that the transcript cache has dropped.
        self.render_frame_lines(None, new_lines, width, height, out, |line, _| line.clone())
    }

    /// Render a frame that starts with `frozen` rows, followed by `new_lines`
    /// shared with the caller. The output bytes are the same as for
    /// [`Self::render_shared_frame`] with all rows, while the frozen rows stay
    /// unchanged and above the viewport.
    pub fn render_frozen_frame(
        &mut self,
        frozen: FrozenPrefix<'_>,
        new_lines: &[Arc<str>],
        width: usize,
        height: usize,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        self.render_frame_lines(Some(frozen), new_lines, width, height, out, |line, _| {
            line.clone()
        })
    }

    fn render_frame_lines<S: AsRef<str>>(
        &mut self,
        frozen: Option<FrozenPrefix<'_>>,
        new_lines: &[S],
        width: usize,
        height: usize,
        out: &mut impl Write,
        share_source: impl Fn(&S, Option<&Arc<str>>) -> Arc<str>,
    ) -> std::io::Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        let frozen_rows = frozen.as_ref().map(|prefix| prefix.rows);
        let frozen_len = frozen_rows.map_or(0, |rows| rows.len());
        let epoch = frozen.as_ref().map(|prefix| prefix.epoch);
        let previous_len = self.line_count();
        // Line the stored rows up with the first unfrozen row of the new frame. A renderer that
        // holds the whole previous frame compares every row itself.
        let mut aligned = self.base == 0 || epoch == self.epoch;
        let mut passed = None;
        if aligned
            && frozen_len > self.base
            && let Some(frozen) = frozen_rows
        {
            passed = self.pass_frozen(frozen);
        } else if aligned && frozen_len < self.base {
            // The caller thawed unchanged rows, so the new frame holds them again.
            let returning = self.base - frozen_len;
            if returning <= new_lines.len() {
                let rows: Vec<Arc<str>> = new_lines[..returning]
                    .iter()
                    .map(|line| share_source(line, None))
                    .collect();
                self.previous.splice(0..0, rows.iter().cloned());
                self.source.splice(0..0, rows);
            } else {
                aligned = false;
            }
        }
        if aligned {
            self.base = frozen_len;
        }
        self.epoch = epoch;
        let reusable = (aligned && self.width == width).then_some(ReusableLines {
            source: &self.source,
            prepared: &self.previous,
        });
        let prepared = if new_lines.iter().enumerate().any(|(row, line)| {
            let source = line.as_ref();
            // The source cache has already processed this row at the same width.
            let unchanged = reusable
                .as_ref()
                .and_then(|old| old.source.get(row))
                .is_some_and(|old| same_row(old, source));
            !unchanged && source.len() > width && display_width(source) > width
        }) {
            let wrapped: Vec<String> = new_lines
                .iter()
                .flat_map(|line| {
                    let line = line.as_ref();
                    if display_width(line) <= width {
                        vec![line.to_owned()]
                    } else {
                        wrap_terminal_text(line, width)
                    }
                })
                .collect();
            prepare_lines(
                &wrapped,
                frozen_len,
                width,
                height,
                reusable,
                |line, old| old.cloned().unwrap_or_else(|| Arc::from(line.as_str())),
            )
        } else {
            prepare_lines(new_lines, frozen_len, width, height, reusable, share_source)
        };

        let first_render =
            self.width == 0 && self.height == 0 && self.previous.is_empty() && self.base == 0;
        let width_changed = self.width != 0 && self.width != width;
        let height_changed = self.height != 0 && self.height != height;

        if first_render {
            self.full_render(frozen_rows, prepared, width, height, self.invalidated, out)?;
            return Ok(());
        }
        // A shorter frame does not need a full redraw. Clearing the screen
        // and scrollback to drop a few rows at the bottom replays the whole
        // transcript, which flickers while a completion menu changes height.
        if !aligned
            || self.invalidated
            || width_changed
            || height_changed
            || prepared.lines.is_empty()
        {
            self.full_render(frozen_rows, prepared, width, height, true, out)?;
            return Ok(());
        }

        let base = self.base;
        let held = changed_range(&self.previous, &prepared.lines)
            .map(|(first, last)| (base + first, base + last));
        let changed = match (passed, held) {
            (Some((first, _)), Some((_, last))) => Some((first, last)),
            (passed, held) => passed.or(held),
        };
        let Some((first_changed, last_changed)) = changed else {
            self.position_hardware_cursor(prepared.cursor_position, false, out)?;
            self.width = width;
            self.height = height;
            return Ok(());
        };

        let new_len = base + prepared.lines.len();
        let shrank = new_len < previous_len;
        // When only rows were dropped, rewrite the last kept row so the
        // cursor ends on it and `\x1b[J` can clear everything below.
        let first_changed = first_changed.min(new_len - 1);

        // A differential write cannot change a row that has left the visible
        // viewport. Rebuild the frame so the logical-to-screen map is valid.
        if first_changed < self.previous_viewport_top {
            self.full_render(frozen_rows, prepared, width, height, true, out)?;
            return Ok(());
        }

        let appended = new_len > previous_len;
        let append_start = appended && first_changed == previous_len && first_changed > 0;
        let mut previous_viewport_top = self.previous_viewport_top;
        let mut viewport_top = previous_viewport_top;
        let mut hardware_cursor_row = self.hardware_cursor_row;
        let previous_viewport_bottom = previous_viewport_top + height - 1;
        let move_target_row = if append_start {
            first_changed - 1
        } else {
            first_changed
        };

        let render_end = last_changed.min(new_len - 1);
        let mut buffer = BufWriter::with_capacity(64 * 1024, &mut *out);
        let result = (|| -> std::io::Result<()> {
            buffer.write_all(b"\x1b[?2026h")?;

            // A cursor-down command cannot move below the viewport. Scroll with
            // real newlines when the target logical row is below it.
            if move_target_row > previous_viewport_bottom {
                let current_screen_row = hardware_cursor_row
                    .saturating_sub(previous_viewport_top)
                    .min(height - 1);
                let move_to_bottom = height - 1 - current_screen_row;
                if move_to_bottom > 0 {
                    write!(buffer, "\x1b[{move_to_bottom}B")?;
                }
                let scroll = move_target_row - previous_viewport_bottom;
                for _ in 0..scroll {
                    buffer.write_all(b"\r\n")?;
                }
                previous_viewport_top += scroll;
                viewport_top += scroll;
                hardware_cursor_row = move_target_row;
            }

            let current_screen_row = hardware_cursor_row.saturating_sub(previous_viewport_top);
            let target_screen_row = move_target_row.saturating_sub(viewport_top);
            let mut movement = String::new();
            push_vertical_move(&mut movement, current_screen_row, target_screen_row);
            buffer.write_all(movement.as_bytes())?;
            buffer.write_all(if append_start { b"\r\n" } else { b"\r" })?;

            let mut is_first = true;
            let mut write_row = |line: &str| -> std::io::Result<()> {
                if !std::mem::take(&mut is_first) {
                    buffer.write_all(b"\r\n")?;
                }
                buffer.write_all(b"\x1b[2K")?;
                buffer.write_all(line.as_bytes())?;
                buffer.write_all(ROW_RESET)
            };
            // Frozen rows that no frame had before.
            if first_changed < base
                && let Some(frozen) = frozen_rows
            {
                let mut written = Ok(());
                let mut row = 0;
                frozen.for_each_row(&mut |line| {
                    if (first_changed..=render_end).contains(&row) && written.is_ok() {
                        written = write_row(line);
                    }
                    row += 1;
                });
                written?;
            }
            for line in &prepared.lines
                [first_changed.saturating_sub(base)..(render_end + 1).saturating_sub(base)]
            {
                write_row(line)?;
            }
            if shrank {
                buffer.write_all(b"\x1b[J")?;
            }
            buffer.write_all(b"\x1b[?2026l")?;
            buffer.flush()
        })();
        // Discard pending bytes on failure; Drop must not retry a partial frame.
        let _ = buffer.into_parts();
        if result.is_err() {
            self.invalidated = true;
        }
        result?;

        let final_cursor_row = render_end;
        self.cursor_row = new_len - 1;
        self.hardware_cursor_row = final_cursor_row;
        self.previous_viewport_top =
            previous_viewport_top.max(final_cursor_row.saturating_sub(height - 1));
        self.previous = prepared.lines;
        self.source = prepared.source;
        self.width = width;
        self.height = height;
        self.invalidated = false;
        self.position_hardware_cursor(prepared.cursor_position, true, out)?;
        Ok(())
    }

    /// Compares the frozen rows after the held-back ones with the previous frame, and stops holding
    /// them. Answers the logical rows of the first and the last difference.
    fn pass_frozen(&mut self, frozen: &dyn FrozenRows) -> Option<(usize, usize)> {
        let (base, count) = (self.base, frozen.len());
        let changed = if self.previous.is_empty() {
            // As in the first frame of a long session: nothing to compare, and the rows are
            // expensive to read.
            Some((base, count - 1))
        } else {
            let mut changed: Option<(usize, usize)> = None;
            let mut row = 0;
            frozen.for_each_row(&mut |line| {
                if row >= base
                    && self
                        .previous
                        .get(row - base)
                        .is_none_or(|held| !same_row(held, line))
                {
                    changed = Some((changed.map_or(row, |(first, _)| first), row));
                }
                row += 1;
            });
            changed
        };
        self.release_rows(count);
        self.base = count;
        changed
    }

    fn full_render(
        &mut self,
        frozen: Option<&dyn FrozenRows>,
        prepared: PreparedFrame,
        width: usize,
        height: usize,
        clear: bool,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        let frozen_len = frozen.map_or(0, |rows| rows.len());
        let new_len = frozen_len + prepared.lines.len();
        let viewport_top = height.max(new_len) - height;
        // Frozen rows that stay visible must be held for differential writes.
        let mut visible_frozen: Vec<Arc<str>> = Vec::new();
        let mut buffer = BufWriter::with_capacity(64 * 1024, &mut *out);
        let result = (|| -> std::io::Result<()> {
            buffer.write_all(b"\x1b[?2026h")?;
            if clear {
                // Clear the visible screen and stale scrollback before the full
                // logical frame is replayed.
                buffer.write_all(b"\x1b[2J\x1b[H\x1b[3J")?;
            } else {
                buffer.write_all(b"\r")?;
            }
            let mut index = 0;
            let mut write_row = |line: &str| -> std::io::Result<()> {
                if index > 0 {
                    buffer.write_all(b"\r\n")?;
                }
                index += 1;
                buffer.write_all(b"\x1b[2K")?;
                buffer.write_all(line.as_bytes())?;
                buffer.write_all(ROW_RESET)
            };
            if let Some(frozen) = frozen {
                let mut failure = None;
                let mut row = 0;
                frozen.for_each_row(&mut |line| {
                    if row >= viewport_top {
                        visible_frozen.push(Arc::from(line));
                    }
                    row += 1;
                    if failure.is_none()
                        && let Err(error) = write_row(line)
                    {
                        failure = Some(error);
                    }
                });
                if let Some(error) = failure {
                    return Err(error);
                }
            }
            for line in &prepared.lines {
                write_row(line)?;
            }
            buffer.write_all(b"\x1b[?2026l")?;
            buffer.flush()
        })();
        // Discard pending bytes on failure; Drop must not retry a partial frame.
        let _ = buffer.into_parts();
        if result.is_err() {
            self.invalidated = true;
        }
        result?;

        self.cursor_row = new_len.saturating_sub(1);
        self.hardware_cursor_row = self.cursor_row;
        self.previous_viewport_top = viewport_top;
        self.base = frozen_len - visible_frozen.len();
        self.source = visible_frozen.to_vec();
        self.source.extend(prepared.source);
        visible_frozen.extend(prepared.lines);
        self.previous = visible_frozen;
        self.width = width;
        self.height = height;
        self.invalidated = false;
        self.cursor_position = None;
        self.position_hardware_cursor(prepared.cursor_position, true, out)?;
        Ok(())
    }

    fn position_hardware_cursor(
        &mut self,
        position: Option<CursorPosition>,
        force: bool,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        if !force && position == self.cursor_position {
            return Ok(());
        }

        match position {
            Some(position) => {
                let mut buffer = String::new();
                push_vertical_move(&mut buffer, self.hardware_cursor_row, position.row);
                buffer.push_str(&format!("\x1b[{}G\x1b[1 q\x1b[?25h", position.col + 1));
                out.write_all(buffer.as_bytes())?;
                self.hardware_cursor_row = position.row;
            }
            None => {
                if force || self.cursor_position.is_some() {
                    out.write_all(b"\x1b[?25l")?;
                }
            }
        }
        self.cursor_position = position;
        Ok(())
    }
}

/// Written after every row, so a style cannot continue into the next row.
/// It is not stored with the row: most rows are then the same allocation as
/// the row that the transcript cache holds.
const ROW_RESET: &[u8] = b"\x1b[0m";

/// Row equality. An unchanged transcript row is the same allocation in each
/// frame, so most comparisons end at the pointer check.
fn same_row(old: &str, new: &str) -> bool {
    (old.len() == new.len() && std::ptr::eq(old.as_ptr(), new.as_ptr())) || old == new
}

/// Prepare the unfrozen rows of a frame. `lines[0]` is logical row `offset`.
fn prepare_lines<S: AsRef<str>>(
    lines: &[S],
    offset: usize,
    width: usize,
    height: usize,
    reusable: Option<ReusableLines<'_>>,
    share_source: impl Fn(&S, Option<&Arc<str>>) -> Arc<str>,
) -> PreparedFrame {
    let viewport_top = (offset + lines.len())
        .saturating_sub(height)
        .saturating_sub(offset);
    let mut position = None;
    let mut source_lines = Vec::with_capacity(lines.len());
    let mut prepared = Vec::with_capacity(lines.len());
    for (row, input) in lines.iter().enumerate() {
        let source = input.as_ref();
        let marker = (row >= viewport_top)
            .then(|| source.find(CURSOR_MARKER))
            .flatten();
        if let Some(index) = marker
            && position.is_none()
            && row >= viewport_top
        {
            position = Some(CursorPosition {
                row: offset + row,
                col: display_width(&source[..index]).min(width.saturating_sub(1)),
            });
        }
        if marker.is_none()
            && let Some(old) = reusable.as_ref()
            && let Some(old_source) = old.source.get(row)
            && same_row(old_source, source)
        {
            let shared = share_source(input, Some(old_source));
            // A row that needed no change is stored once for both lists.
            prepared.push(if Arc::ptr_eq(old_source, &old.prepared[row]) {
                shared.clone()
            } else {
                old.prepared[row].clone()
            });
            source_lines.push(shared);
            continue;
        }
        let shared = share_source(input, None);
        let without_marker = marker
            .map(|_| Cow::Owned(source.replace(CURSOR_MARKER, "")))
            .unwrap_or_else(|| Cow::Borrowed(source));
        let line = if display_width(&without_marker) > width {
            Cow::Owned(truncate_to_width(&strip_ansi(&without_marker), width))
        } else {
            without_marker
        };
        prepared.push(match line {
            Cow::Borrowed(_) => shared.clone(),
            Cow::Owned(line) => Arc::from(line),
        });
        source_lines.push(shared);
    }
    PreparedFrame {
        source: source_lines,
        lines: prepared,
        cursor_position: position,
    }
}

/// The first and the last row that differ.
fn changed_range(old: &[Arc<str>], new: &[Arc<str>]) -> Option<(usize, usize)> {
    let length = old.len().max(new.len());
    // A row that exists differs from a missing row, even when it is empty.
    let changed = |index: &usize| match (old.get(*index), new.get(*index)) {
        (Some(old_line), Some(new_line)) => !same_row(old_line, new_line),
        (None, None) => false,
        _ => true,
    };
    let first = (0..length).find(changed)?;
    let last = (first..length).rev().find(changed)?;
    Some((first, last))
}

fn push_vertical_move(buffer: &mut String, current_row: usize, target_row: usize) {
    match target_row.cmp(&current_row) {
        std::cmp::Ordering::Less => buffer.push_str(&format!("\x1b[{}A", current_row - target_row)),
        std::cmp::Ordering::Greater => {
            buffer.push_str(&format!("\x1b[{}B", target_row - current_row))
        }
        std::cmp::Ordering::Equal => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(renderer: &mut DiffRenderer, lines: &[&str], width: usize, height: usize) -> String {
        let owned: Vec<String> = lines.iter().map(|line| (*line).to_string()).collect();
        let mut out = Vec::new();
        renderer
            .render_frame(&owned, width, height, &mut out)
            .unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn shared_frames_preserve_terminal_bytes_and_recover_from_write_failure() {
        let mut owned_renderer = DiffRenderer::new();
        let mut shared_renderer = DiffRenderer::new();
        for (rows, width, height) in [
            (vec!["old".to_owned(); 2000], 80, 24),
            (vec!["old".to_owned(); 2000], 80, 24),
            (
                vec![format!("styled \x1b[31mwide 界\x1b[0m{CURSOR_MARKER}"); 2001],
                80,
                24,
            ),
            (vec!["wrapped long row".to_owned(); 100], 5, 10),
            (vec!["short".to_owned()], 80, 24),
        ] {
            let shared: Vec<Arc<str>> = rows.iter().map(|row| Arc::from(row.as_str())).collect();
            let mut expected = Vec::new();
            let mut actual = Vec::new();
            owned_renderer
                .render_frame(&rows, width, height, &mut expected)
                .unwrap();
            shared_renderer
                .render_shared_frame(&shared, width, height, &mut actual)
                .unwrap();
            assert_eq!(actual, expected);
        }

        struct FailingWriter {
            writes: usize,
        }
        impl Write for FailingWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                match self.writes {
                    1 => Ok(bytes.len().min(7)),
                    _ => Err(std::io::Error::other("terminal disconnected")),
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let rows = vec!["retry".to_owned(); 20_000];
        let mut failing = FailingWriter { writes: 0 };
        assert!(
            shared_renderer
                .render_frame(&rows, 80, 24, &mut failing)
                .is_err()
        );
        assert_eq!(
            failing.writes, 2,
            "do not retry buffered output after an error"
        );
        let mut recovered = Vec::new();
        shared_renderer
            .render_frame(&rows, 80, 24, &mut recovered)
            .unwrap();
        assert!(recovered.starts_with(b"\x1b[?2026h\x1b[2J\x1b[H\x1b[3J"));
        let mut terminal = VirtualTerminal::new(80, 24);
        terminal.feed(std::str::from_utf8(&recovered).unwrap());
        assert_eq!(
            terminal.lines.last().unwrap().iter().collect::<String>(),
            "retry"
        );
    }

    /// Replay a fixed pseudo-random edit sequence and hash every byte sent to
    /// the terminal. The expected values were recorded before rows were
    /// shared between the transcript cache and the renderer.
    #[test]
    fn a_long_edit_sequence_writes_the_recorded_terminal_bytes() {
        fn fnv(hash: &mut u64, bytes: &[u8]) {
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        let row = |next: &mut dyn FnMut(usize) -> usize| match next(8) {
            0 => String::new(),
            1 => format!("\x1b[38;2;90;170;255mstyled {}\x1b[39m tail", next(1000)),
            2 => format!("wide 界 row {} {}", next(1000), "x".repeat(next(90))),
            3 => format!("\x1b[1mbold\x1b[22m {}", "long ".repeat(next(30))),
            _ => format!("plain row {}", next(100_000)),
        };
        let mut rows: Vec<String> = Vec::new();
        let (mut width, mut height) = (40, 12);
        let mut owned_renderer = DiffRenderer::new();
        let mut shared_renderer = DiffRenderer::new();
        let (mut owned_hash, mut shared_hash) =
            (0xcbf2_9ce4_8422_2325_u64, 0xcbf2_9ce4_8422_2325_u64);
        let mut total = 0;
        for _ in 0..600 {
            match next(12) {
                0..=4 => {
                    for _ in 0..=next(4) {
                        rows.push(row(&mut next));
                    }
                }
                5 | 6 if !rows.is_empty() => {
                    // Change a row near the end, usually inside the viewport.
                    let back = next(rows.len().min(height + 3));
                    let index = rows.len() - 1 - back;
                    rows[index] = row(&mut next);
                }
                7 if rows.len() > 2 => rows.truncate(rows.len() - 1 - next(2)),
                8 => width = 20 + next(60),
                9 => height = 5 + next(20),
                10 if !rows.is_empty() => {
                    let index = rows.len() - 1 - next(rows.len().min(3));
                    let split = rows[index]
                        .char_indices()
                        .map(|(offset, _)| offset)
                        .nth(next(6))
                        .unwrap_or(rows[index].len());
                    // An escape sequence must stay whole.
                    if !rows[index][..split].contains('\x1b') {
                        rows[index].insert_str(split, CURSOR_MARKER);
                    }
                }
                _ => {}
            }
            let frame: Vec<String> = rows.clone();
            let shared: Vec<Arc<str>> = frame.iter().map(|row| Arc::from(row.as_str())).collect();
            let mut owned_out = Vec::new();
            let mut shared_out = Vec::new();
            owned_renderer
                .render_frame(&frame, width, height, &mut owned_out)
                .unwrap();
            shared_renderer
                .render_shared_frame(&shared, width, height, &mut shared_out)
                .unwrap();
            // The cursor marker belongs to one frame only.
            for row in &mut rows {
                if row.contains(CURSOR_MARKER) {
                    *row = row.replace(CURSOR_MARKER, "");
                }
            }
            total += owned_out.len();
            fnv(&mut owned_hash, &owned_out);
            fnv(&mut shared_hash, &shared_out);
        }
        assert_eq!(
            (total, owned_hash, shared_hash),
            (
                1_866_928,
                16_542_310_529_929_354_599,
                16_542_310_529_929_354_599
            ),
            "the terminal bytes changed"
        );
    }

    /// A caller that freezes rows above the viewport must write the same
    /// bytes as a caller that passes every row in every frame.
    #[test]
    fn frozen_prefix_frames_write_the_same_bytes_as_full_frames() {
        struct Prefix<'a>(&'a [Arc<str>]);
        impl FrozenRows for Prefix<'_> {
            fn len(&self) -> usize {
                self.0.len()
            }
            fn for_each_row(&self, row: &mut dyn FnMut(&str)) {
                self.0.iter().for_each(|line| row(line));
            }
        }
        let mut frozen_frames = 0;
        for seed in 1..=40_u64 {
            let mut seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let mut next = move |bound: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % bound as u64) as usize
            };
            let row = |next: &mut dyn FnMut(usize) -> usize| -> Arc<str> {
                Arc::from(match next(6) {
                    0 => String::new(),
                    1 => format!("\x1b[38;2;90;170;255mstyled {}\x1b[39m", next(1000)),
                    // Mostly narrow, sometimes wider than the terminal.
                    2 => {
                        let limit = next(70) + 1;
                        format!("wide 界 {}", "x".repeat(next(limit)))
                    }
                    _ => format!("plain row {}", next(100_000)),
                })
            };
            let mut rows: Vec<Arc<str>> = Vec::new();
            let (mut width, mut height) = (40, 8);
            let mut flat = DiffRenderer::new();
            let mut frozen = DiffRenderer::new();
            let mut frozen_count = 0;
            let mut epoch = 0;
            for step in 0..300 {
                let before = rows.clone();
                match next(14) {
                    0..=5 => {
                        for _ in 0..=next(5) {
                            rows.push(row(&mut next));
                        }
                    }
                    6 if !rows.is_empty() => {
                        let index = rows.len() - 1 - next(rows.len().min(height + 3));
                        rows[index] = row(&mut next);
                    }
                    // An edit anywhere, often inside the frozen prefix.
                    7 if !rows.is_empty() => {
                        let index = next(rows.len());
                        rows[index] = row(&mut next);
                    }
                    8 if rows.len() > 2 => rows.truncate(rows.len() - 1 - next(2)),
                    9 => {
                        let resized = 20 + next(60);
                        if resized != width {
                            width = resized;
                            frozen_count = 0;
                            epoch += 1;
                        }
                    }
                    10 => height = 4 + next(16),
                    11 if !rows.is_empty() => {
                        let index = next(rows.len());
                        rows.insert(index, row(&mut next));
                    }
                    // Thaw unchanged rows without a new epoch.
                    12 => frozen_count = next(frozen_count + 1),
                    _ => {}
                }
                // The first row whose text differs from the last frame.
                let changed_from = (0..rows.len().max(before.len()))
                    .find(|&index| {
                        rows.get(index).map(|row| &**row) != before.get(index).map(|row| &**row)
                    })
                    .unwrap_or(usize::MAX);
                // Frozen rows must stay above the viewport of the last frame.
                frozen_count = frozen_count.min(frozen.rows_above_viewport());
                if changed_from < frozen_count {
                    frozen_count = changed_from;
                    epoch += 1;
                }
                // Freeze unchanged rows that the last frame wrote verbatim.
                while frozen_count < rows.len().min(changed_from)
                    && frozen_count < frozen.rows_above_viewport()
                    && frozen.holds_verbatim(frozen_count, &rows[frozen_count], width)
                {
                    frozen_count += 1;
                }
                let mut expected = Vec::new();
                let mut actual = Vec::new();
                flat.render_shared_frame(&rows, width, height, &mut expected)
                    .unwrap();
                frozen
                    .render_frozen_frame(
                        FrozenPrefix {
                            rows: &Prefix(&rows[..frozen_count]),
                            epoch,
                        },
                        &rows[frozen_count..],
                        width,
                        height,
                        &mut actual,
                    )
                    .unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&actual),
                    String::from_utf8_lossy(&expected),
                    "step {step}, frozen {frozen_count} of {}",
                    rows.len()
                );
                assert_eq!(frozen.line_count(), flat.line_count());
                frozen_frames += usize::from(frozen_count > 0);
                // Sometimes freeze at once, as the transcript does after a frame.
                if next(2) == 0 {
                    let before = frozen_count;
                    while frozen_count < rows.len()
                        && frozen_count < frozen.rows_above_viewport()
                        && frozen.holds_verbatim(frozen_count, &rows[frozen_count], width)
                    {
                        frozen_count += 1;
                    }
                    if frozen_count > before {
                        frozen.release_rows(frozen_count);
                    }
                }
            }
        }
        assert!(
            frozen_frames > 2_000,
            "only {frozen_frames} frames had a frozen prefix"
        );
    }

    fn generated_lines(count: usize) -> Vec<String> {
        (0..count)
            .map(|index| {
                format!(
                    "\x1b[38;2;90;170;255m{index:05}\x1b[0m source/path/module_{index:05}.rs: deterministic renderer benchmark"
                )
            })
            .collect()
    }

    #[derive(Debug)]
    struct VirtualTerminal {
        width: usize,
        height: usize,
        lines: Vec<Vec<char>>,
        viewport_top: usize,
        row: usize,
        col: usize,
    }

    impl VirtualTerminal {
        fn new(width: usize, height: usize) -> Self {
            Self {
                width,
                height,
                lines: vec![Vec::new(); height],
                viewport_top: 0,
                row: 0,
                col: 0,
            }
        }

        fn feed(&mut self, input: &str) {
            let chars: Vec<char> = input.chars().collect();
            let mut index = 0;
            while index < chars.len() {
                match chars[index] {
                    '\x1b' if chars.get(index + 1) == Some(&'[') => {
                        index += 2;
                        let start = index;
                        while index < chars.len() && !('@'..='~').contains(&chars[index]) {
                            index += 1;
                        }
                        if index >= chars.len() {
                            break;
                        }
                        let final_byte = chars[index];
                        let params: String = chars[start..index].iter().collect();
                        self.csi(final_byte, &params);
                    }
                    '\x1b' => {
                        // APC and OSC sequences end at BEL in these tests.
                        while index < chars.len() && chars[index] != '\x07' {
                            index += 1;
                        }
                    }
                    '\r' => self.col = 0,
                    '\n' => self.line_feed(),
                    character if !character.is_control() => self.put(character),
                    _ => {}
                }
                index += 1;
            }
        }

        fn csi(&mut self, final_byte: char, params: &str) {
            let count = params
                .trim_start_matches('?')
                .parse::<usize>()
                .unwrap_or(1)
                .max(1);
            match final_byte {
                'A' => self.row = self.row.saturating_sub(count).max(self.viewport_top),
                'B' => self.row = (self.row + count).min(self.viewport_top + self.height - 1),
                'G' => self.col = count - 1,
                'H' => {
                    self.row = self.viewport_top;
                    self.col = 0;
                }
                'J' if params.is_empty() => {
                    self.ensure_row(self.row);
                    self.lines[self.row].truncate(self.col);
                    for row in self.row + 1..self.viewport_top + self.height {
                        self.ensure_row(row);
                        self.lines[row].clear();
                    }
                }
                'J' if params == "2" => {
                    for row in self.viewport_top..self.viewport_top + self.height {
                        self.ensure_row(row);
                        self.lines[row].clear();
                    }
                }
                'J' if params == "3" => {
                    let visible = self.lines.split_off(self.viewport_top);
                    self.lines = visible;
                    self.row = self.row.saturating_sub(self.viewport_top);
                    self.viewport_top = 0;
                    while self.lines.len() < self.height {
                        self.lines.push(Vec::new());
                    }
                }
                'K' => {
                    self.ensure_row(self.row);
                    self.lines[self.row].clear();
                    self.col = 0;
                }
                _ => {}
            }
        }

        fn line_feed(&mut self) {
            let bottom = self.viewport_top + self.height - 1;
            if self.row == bottom {
                self.viewport_top += 1;
                self.row += 1;
                self.ensure_row(self.row);
            } else {
                self.row += 1;
                self.ensure_row(self.row);
            }
        }

        fn put(&mut self, character: char) {
            self.ensure_row(self.row);
            while self.lines[self.row].len() < self.col {
                self.lines[self.row].push(' ');
            }
            if self.col < self.lines[self.row].len() {
                self.lines[self.row][self.col] = character;
            } else if self.col < self.width {
                self.lines[self.row].push(character);
            }
            self.col = (self.col + 1).min(self.width);
        }

        fn ensure_row(&mut self, row: usize) {
            while self.lines.len() <= row {
                self.lines.push(Vec::new());
            }
        }

        fn history(&self) -> Vec<String> {
            self.lines
                .iter()
                .map(|line| line.iter().collect::<String>().trim_end().to_string())
                .collect()
        }

        fn viewport(&self) -> Vec<String> {
            self.history()[self.viewport_top..self.viewport_top + self.height].to_vec()
        }
    }

    #[test]
    fn identical_frame_is_noop() {
        let mut renderer = DiffRenderer::new();
        render(&mut renderer, &["a", "b"], 80, 24);
        assert!(render(&mut renderer, &["a", "b"], 80, 24).is_empty());
    }

    #[test]
    fn overlong_rows_wrap_instead_of_truncating() {
        let mut renderer = DiffRenderer::new();
        let mut terminal = VirtualTerminal::new(14, 5);
        terminal.feed(&render(
            &mut renderer,
            &["skills: ponytail, linkup-search"],
            14,
            5,
        ));

        assert_eq!(
            &terminal.history()[..3],
            &["skills: ponyta", "il, linkup-sea", "rch"]
        );
        assert_eq!(renderer.line_count(), 3);

        let shared = vec![Arc::<str>::from("skills: ponytail, linkup-search")];
        let mut output = Vec::new();
        renderer
            .render_shared_frame(&shared, 14, 5, &mut output)
            .unwrap();
        assert!(output.is_empty(), "unchanged wrapped text must not repaint");
        renderer
            .render_shared_frame(&shared, 10, 5, &mut output)
            .unwrap();
        let mut narrowed = VirtualTerminal::new(10, 5);
        narrowed.feed(std::str::from_utf8(&output).unwrap());
        assert_eq!(
            &narrowed.history()[..4],
            &["skills: po", "nytail, li", "nkup-searc", "h"]
        );
    }

    #[test]
    fn wrapped_rows_keep_style_changes() {
        let mut renderer = DiffRenderer::new();
        render(&mut renderer, &["\x1b[31mabcdef\x1b[0m"], 3, 5);
        let update = render(&mut renderer, &["\x1b[34mabcdef\x1b[0m"], 3, 5);

        assert!(update.contains("\x1b[34m"));
    }

    #[test]
    fn append_only_does_not_repaint_prefix() {
        let mut renderer = DiffRenderer::new();
        render(&mut renderer, &["line-one", "line-two"], 80, 24);
        let output = render(
            &mut renderer,
            &["line-one", "line-two", "line-three"],
            80,
            24,
        );
        assert!(!output.contains("line-one"));
        assert!(!output.contains("line-two"));
        assert!(output.contains("line-three"));
    }

    #[test]
    fn middle_change_preserves_other_rows() {
        let mut renderer = DiffRenderer::new();
        let mut terminal = VirtualTerminal::new(20, 5);
        terminal.feed(&render(&mut renderer, &["aaa", "bbb", "ccc"], 20, 5));
        terminal.feed(&render(&mut renderer, &["aaa", "BBB", "ccc"], 20, 5));
        assert_eq!(&terminal.viewport()[..3], &["aaa", "BBB", "ccc"]);
    }

    #[test]
    fn overflow_append_preserves_history() {
        let mut renderer = DiffRenderer::new();
        let mut terminal = VirtualTerminal::new(20, 5);
        let first: Vec<String> = (0..8).map(|index| format!("PRE {index:02}")).collect();
        let mut output = Vec::new();
        renderer.render_frame(&first, 20, 5, &mut output).unwrap();
        terminal.feed(&String::from_utf8(output).unwrap());

        let mut second = first.clone();
        second.extend((0..8).map(|index| format!("TOOL {index:02}")));
        let mut output = Vec::new();
        renderer.render_frame(&second, 20, 5, &mut output).unwrap();
        terminal.feed(&String::from_utf8(output).unwrap());

        let mut final_frame = second.clone();
        final_frame.extend((0..3).map(|index| format!("POST {index:02}")));
        let mut output = Vec::new();
        renderer
            .render_frame(&final_frame, 20, 5, &mut output)
            .unwrap();
        terminal.feed(&String::from_utf8(output).unwrap());

        let history = terminal.history();
        for expected in first
            .iter()
            .chain(second[first.len()..].iter())
            .chain(final_frame[second.len()..].iter())
        {
            assert!(
                history.iter().any(|line| line == expected),
                "missing preserved row {expected:?}: {history:?}"
            );
        }
        assert_eq!(
            terminal.viewport(),
            vec!["TOOL 06", "TOOL 07", "POST 00", "POST 01", "POST 02"]
        );
    }

    #[test]
    fn change_above_viewport_forces_full_redraw() {
        let mut renderer = DiffRenderer::new();
        let first: Vec<String> = (0..8).map(|index| format!("line {index}")).collect();
        let mut output = Vec::new();
        renderer.render_frame(&first, 20, 5, &mut output).unwrap();
        let mut changed = first;
        changed[0] = "changed".into();
        let mut output = Vec::new();
        renderer.render_frame(&changed, 20, 5, &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("\x1b[2J\x1b[H\x1b[3J"));
    }

    #[test]
    fn shrink_clears_stale_rows_and_can_grow_again() {
        let mut renderer = DiffRenderer::new();
        let mut terminal = VirtualTerminal::new(20, 5);
        terminal.feed(&render(&mut renderer, &["a", "b", "c", "d"], 20, 5));
        terminal.feed(&render(&mut renderer, &["only"], 20, 5));
        assert_eq!(terminal.viewport(), vec!["only", "", "", "", ""]);
        terminal.feed(&render(&mut renderer, &["new-0", "new-1"], 20, 5));
        assert_eq!(terminal.viewport(), vec!["new-0", "new-1", "", "", ""]);
    }

    #[test]
    fn shrinking_a_tall_frame_keeps_scrollback_and_repaints_only_the_tail() {
        let rows: Vec<String> = (0..10).map(|index| format!("row {index}")).collect();
        let tall: Vec<&str> = rows
            .iter()
            .map(String::as_str)
            .chain(["menu a", "menu b", "footer"])
            .collect();
        let short: Vec<&str> = rows.iter().map(String::as_str).chain(["footer"]).collect();
        let mut renderer = DiffRenderer::new();
        let mut terminal = VirtualTerminal::new(20, 5);
        terminal.feed(&render(&mut renderer, &tall, 20, 5));

        let output = render(&mut renderer, &short, 20, 5);
        assert!(!output.contains("\x1b[2J") && !output.contains("\x1b[3J"));
        assert!(!output.contains("row 8"), "unchanged rows must not repaint");
        terminal.feed(&output);
        assert_eq!(terminal.viewport(), ["row 8", "row 9", "footer", "", ""]);
        assert!(rows.iter().all(|row| terminal.history().contains(row)));

        let mut terminal = VirtualTerminal::new(20, 5);
        let mut renderer = DiffRenderer::new();
        terminal.feed(&render(&mut renderer, &tall, 20, 5));
        terminal.feed(&render(&mut renderer, &short, 20, 5));
        terminal.feed(&render(&mut renderer, &tall, 20, 5));
        assert_eq!(
            terminal.viewport(),
            ["row 8", "row 9", "menu a", "menu b", "footer"]
        );
        assert_eq!(
            terminal
                .history()
                .iter()
                .filter(|row| *row == "row 8")
                .count(),
            1,
            "growing again must not duplicate rows"
        );
    }

    #[test]
    fn resize_forces_full_redraw() {
        let mut renderer = DiffRenderer::new();
        render(&mut renderer, &["same"], 20, 5);
        assert!(render(&mut renderer, &["same"], 21, 5).contains("\x1b[2J"));
        assert!(render(&mut renderer, &["same"], 21, 6).contains("\x1b[2J"));
    }

    #[test]
    fn resize_redraw_is_one_complete_synchronized_frame() {
        let mut renderer = DiffRenderer::new();
        let lines = generated_lines(200);
        let refs = lines.iter().map(String::as_str).collect::<Vec<_>>();
        render(&mut renderer, &refs, 120, 40);

        let output = render(&mut renderer, &refs, 100, 40);

        assert_eq!(output.matches("\x1b[?2026h").count(), 1);
        assert_eq!(output.matches("\x1b[?2026l").count(), 1);
        assert_eq!(output.matches("\x1b[2J\x1b[H\x1b[3J").count(), 1);
        assert_eq!(
            output.matches("deterministic renderer benchmark").count(),
            200
        );
    }

    #[test]
    fn cursor_marker_is_removed_and_positions_cursor() {
        let mut renderer = DiffRenderer::new();
        let output = render(&mut renderer, &[&format!("ab{CURSOR_MARKER}cd")], 20, 5);
        assert!(!output.contains(CURSOR_MARKER));
        assert!(output.contains("\x1b[3G\x1b[1 q\x1b[?25h"));

        let rows: Vec<Arc<str>> =
            vec![Arc::from(format!("ab{CURSOR_MARKER}cd")), Arc::from("tail")];
        let mut renderer = DiffRenderer::new();
        let mut output = Vec::new();
        renderer
            .render_shared_frame(&rows, 20, 1, &mut output)
            .unwrap();
        assert!(!output.windows(6).any(|bytes| bytes == b"\x1b[?25h"));
        output.clear();
        renderer
            .render_shared_frame(&rows, 20, 2, &mut output)
            .unwrap();
        let output = std::str::from_utf8(&output).unwrap();
        assert!(!output.contains(CURSOR_MARKER));
        assert!(output.contains("\x1b[3G\x1b[1 q\x1b[?25h"));
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_renderer_frames() {
        let lines_1_800 = generated_lines(1_800);
        kiss_bench::measure("renderer_full_1800", 11, 3, "1800_logical_rows", || {
            let mut renderer = DiffRenderer::new();
            let mut output = Vec::with_capacity(256 * 1024);
            renderer
                .render_frame(&lines_1_800, 120, 40, &mut output)
                .unwrap();
            output.len()
        });

        let lines_10_000 = generated_lines(10_000);
        let mut renderer = DiffRenderer::new();
        let mut output = Vec::with_capacity(1024);
        renderer
            .render_frame(&lines_10_000, 120, 40, &mut output)
            .unwrap();
        kiss_bench::measure(
            "renderer_same_10000",
            15,
            10,
            "10000_unchanged_logical_rows",
            || {
                output.clear();
                renderer
                    .render_frame(&lines_10_000, 120, 40, &mut output)
                    .unwrap();
                output.len()
            },
        );

        let mut changed = lines_10_000.clone();
        let mut toggle = false;
        kiss_bench::measure(
            "renderer_last_change_10000",
            15,
            10,
            "10000_rows_last_row_changes",
            || {
                toggle.toggle();
                changed[9_999] = if toggle {
                    "changed terminal row a".into()
                } else {
                    "changed terminal row b".into()
                };
                output.clear();
                renderer
                    .render_frame(&changed, 120, 40, &mut output)
                    .unwrap();
                output.len()
            },
        );
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_renderer_resize() {
        let lines = generated_lines(1_800);
        let mut renderer = DiffRenderer::new();
        let mut output = Vec::with_capacity(256 * 1024);
        renderer.render_frame(&lines, 120, 40, &mut output).unwrap();
        output.clear();
        renderer.render_frame(&lines, 100, 40, &mut output).unwrap();
        let resize_bytes = output.len();
        let mut wide = false;
        kiss_bench::measure(
            "renderer_resize_1800",
            11,
            3,
            &format!("1800_logical_rows_{resize_bytes}_output_bytes"),
            || {
                wide.toggle();
                output.clear();
                renderer
                    .render_frame(&lines, if wide { 120 } else { 100 }, 40, &mut output)
                    .unwrap();
                output.len()
            },
        );
    }
}
