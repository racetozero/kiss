//! Lists of numbers that are found by the next character, and fast hash maps.

use crate::charset::END;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// One column for each ASCII character, for the end of the text, and for each byte from 0xC0.
pub const COLUMNS: usize = 193;

/// The column of a first byte, or of [`END`].
#[inline]
pub fn column(byte: u8) -> usize {
    let byte = usize::from(byte);
    if byte <= usize::from(END) {
        byte
    } else {
        byte - 63
    }
}

/// The first byte that belongs to `column`.
pub fn byte_of(column: usize) -> u8 {
    let byte = if column <= usize::from(END) {
        column
    } else {
        column + 63
    };
    byte as u8
}

/// Lists of numbers. Most cells have a list that another one has, so each different list is stored
/// once.
#[derive(Clone)]
pub struct Table {
    /// For each cell a place in `lists`, or [`UNKNOWN`].
    cells: Box<[u16]>,
    /// Each list ends with [`LAST`].
    lists: Vec<u16>,
}

const UNKNOWN: u16 = u16::MAX;
const LAST: u16 = u16::MAX;

impl Table {
    pub fn new(cells: usize) -> Table {
        Table {
            cells: vec![UNKNOWN; cells].into(),
            lists: Vec::new(),
        }
    }

    /// The place of the list for `cell`, unless `fill` has not been called for it.
    #[inline]
    pub fn list(&self, cell: usize) -> Option<usize> {
        let list = self.cells[cell];
        (list != UNKNOWN).then_some(list.into())
    }

    /// Gives `cell` the list at `place`.
    pub fn share(&mut self, cell: usize, place: usize) {
        self.cells[cell] = place as u16;
    }

    /// The number at a place in a list, or `None` at its end.
    #[inline]
    pub fn number(&self, place: usize) -> Option<u16> {
        let number = self.lists[place];
        (number != LAST).then_some(number)
    }

    /// Sets the list for `cell` and returns its place.
    pub fn fill(&mut self, cell: usize, list: impl Iterator<Item = u16>) -> usize {
        if self.lists.len() > usize::from(UNKNOWN) / 2 {
            // Places would no longer fit. The lists that are still needed come again.
            self.cells.fill(UNKNOWN);
            self.lists.clear();
        }
        let start = self.lists.len();
        self.lists.extend(list);
        self.lists.push(LAST);
        let (known, new) = self.lists.split_at(start);
        let mut starts = (0..start).filter(|&at| at == 0 || known[at - 1] == LAST);
        let place = starts.find(|&at| known[at..].starts_with(new));
        if place.is_some() {
            self.lists.truncate(start);
        }
        let place = place.unwrap_or(start);
        self.share(cell, place);
        place
    }
}

/// A hash map for keys that are small numbers and short texts.
pub type Map<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// Mixes with one multiplication for each eight bytes. It does not resist keys that are made to
/// collide, and the maps here are too small for that to matter.
#[derive(Default)]
pub struct FastHasher(u64);

impl Hasher for FastHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u32(&mut self, number: u32) {
        self.write_u64(number.into());
    }

    fn write_u64(&mut self, number: u64) {
        self.0 = (self.0.rotate_left(5) ^ number).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn write_usize(&mut self, number: usize) {
        self.write_u64(number as u64);
    }

    fn finish(&self) -> u64 {
        // The map takes the lowest bits, and the highest ones are mixed best.
        self.0.rotate_left(26)
    }
}
