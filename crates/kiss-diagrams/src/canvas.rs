//! The plain character canvas that the kinds with their own layout draw on. Later characters
//! replace earlier ones.

use crate::glyphs::{ACROSS, UPRIGHT};
use crate::text::width;
use crate::{Error, MAX_CELLS, Result, TOO_LARGE};
use std::collections::HashMap;
use unicode_width::UnicodeWidthChar;

pub struct Canvas {
    pub width: usize,
    /// By row; [`CONTINUED`] is the right half of a wide character.
    cells: Vec<char>,
    /// Combining characters, by cell.
    marks: HashMap<usize, String>,
}

const CONTINUED: char = '\0';

impl Canvas {
    pub fn new(width: usize, height: usize) -> Result<Canvas> {
        let count = width.checked_mul(height).filter(|&n| n <= MAX_CELLS);
        let count = count.ok_or_else(|| Error::Parse(TOO_LARGE.into()))?;
        Ok(Canvas {
            width,
            cells: vec![' '; count],
            marks: HashMap::new(),
        })
    }

    fn at(&self, row: usize, col: usize) -> Option<usize> {
        let at = row * self.width + col;
        (col < self.width && at < self.cells.len()).then_some(at)
    }

    pub fn get(&self, row: usize, col: usize) -> char {
        self.at(row, col).map_or(' ', |at| self.cells[at])
    }

    /// Puts a narrow character into a cell, unless that is the right half of a wide one.
    pub fn put(&mut self, row: usize, col: usize, glyph: char) {
        if let Some(at) = self.at(row, col)
            && self.cells[at] != CONTINUED
        {
            self.release(at, col);
            self.cells[at] = glyph;
        }
    }

    /// Like `put`, but combining characters of what was there stay.
    pub fn stamp(&mut self, row: usize, col: usize, glyph: char) {
        let marks = self.at(row, col).and_then(|at| self.marks.remove(&at));
        self.put(row, col, glyph);
        if let (Some(marks), Some(at)) = (marks, self.at(row, col)) {
            self.marks.insert(at, marks);
        }
    }

    /// Frees what belongs to the character in a cell: its marks and its right half.
    fn release(&mut self, at: usize, col: usize) {
        self.marks.remove(&at);
        if col + 1 < self.width && self.cells[at + 1] == CONTINUED {
            self.cells[at + 1] = ' ';
            self.marks.remove(&(at + 1));
        }
    }

    /// Writes text up to the right border. It stops at the first character that does not fit.
    pub fn write(&mut self, row: usize, col: usize, text: &str) {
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
            let Some(at) = self.at(row, col).filter(|_| col + width <= self.width) else {
                break;
            };
            last = None;
            if self.cells[at] != CONTINUED {
                for i in 0..width {
                    self.release(at + i, col + i);
                }
                self.cells[at] = c;
                if width == 2 {
                    self.cells[at + 1] = CONTINUED;
                }
                last = Some(at);
            }
            col += width;
        }
    }

    /// A horizontal line with its ends.
    pub fn line(&mut self, row: usize, left: usize, right: usize, start: char, end: char) {
        self.put(row, left, start);
        for col in left + 1..right.min(self.width) {
            self.put(row, col, ACROSS);
        }
        self.put(row, right, end);
    }

    /// A row of a box: its two sides with text in the middle.
    pub fn title(&mut self, row: usize, left: usize, right: usize, text: &str) {
        self.put(row, left, UPRIGHT);
        let free = (right - left - 1).saturating_sub(width(text));
        self.write(row, left + 1 + free / 2, text);

        self.put(row, right, UPRIGHT);
    }

    /// A row without the white space at its end.
    pub fn row(&self, row: usize) -> String {
        let from = row * self.width;
        let mut out = String::new();
        for (i, &c) in self.cells[from..from + self.width].iter().enumerate() {
            if c != CONTINUED {
                out.push(c);
            }
            if let Some(marks) = self.marks.get(&(from + i)) {
                out.push_str(marks);
            }
        }
        out.truncate(out.trim_end().len());
        out
    }

    /// The text without white space at the end of its lines and without empty lines at its end.
    pub fn text(&self) -> String {
        let height = self.cells.len() / self.width.max(1);
        let rows: Vec<String> = (0..height).map(|row| self.row(row)).collect();
        rows.join("\n").trim_end_matches('\n').to_owned()
    }
}
