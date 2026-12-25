//! Sets of characters as the pattern dialect writes them, and quick answers about the next one.
//!
//! Almost every question is about an ASCII character or can be answered from the first byte of a
//! character in UTF-8, so a set is a bitmap of first bytes. The members above ASCII are an
//! expression that is worked out for the few characters that need it.

use crate::data::Reader;
use crate::table::Map;
use std::cell::LazyCell;
use std::hash::Hash;
use std::ops::{BitAnd, BitOr, Index};

/// Stands for the end of the text where a first byte is expected. No character starts with it.
pub const END: u8 = 0x80;

/// First bytes of characters, and maybe [`END`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ByteSet([u64; 4]);

impl ByteSet {
    pub const NONE: ByteSet = ByteSet([0; 4]);
    /// The bytes 0xC2 to 0xF4 start the characters above ASCII.
    const ALL_CHARS: ByteSet = ByteSet([u64::MAX, u64::MAX, 0, 0x001f_ffff_ffff_fffc]);
    pub const ANYTHING: ByteSet = ByteSet([u64::MAX, u64::MAX, 1, 0x001f_ffff_ffff_fffc]);

    pub fn of(byte: u8) -> ByteSet {
        let mut set = ByteSet::NONE;
        set.insert(byte);
        set
    }

    pub fn insert(&mut self, byte: u8) {
        self.0[usize::from(byte >> 6)] |= 1 << (byte & 63);
    }

    #[inline]
    pub fn has(self, byte: u8) -> bool {
        self.0[usize::from(byte >> 6)] >> (byte & 63) & 1 != 0
    }

    /// Whether some character can start both. The end of the text is not a character.
    pub fn overlaps(self, other: ByteSet) -> bool {
        self & other & ByteSet::ALL_CHARS != ByteSet::NONE
    }

    /// Whether only one ASCII character is possible. A loop in Oniguruma looks ahead for it.
    pub fn is_one_ascii(self) -> bool {
        self.0[2] == 0 && self.0[3] == 0 && self.0[0].count_ones() + self.0[1].count_ones() == 1
    }

    fn has_wide(self) -> bool {
        self.0[3] != 0
    }
}

impl BitOr for ByteSet {
    type Output = ByteSet;
    fn bitor(self, other: ByteSet) -> ByteSet {
        ByteSet(std::array::from_fn(|i| self.0[i] | other.0[i]))
    }
}

impl BitAnd for ByteSet {
    type Output = ByteSet;
    fn bitand(self, other: ByteSet) -> ByteSet {
        ByteSet(std::array::from_fn(|i| self.0[i] & other.0[i]))
    }
}

/// The first byte of the character at `at`, or [`END`].
#[inline]
pub fn byte_at(text: &str, at: usize) -> u8 {
    text.as_bytes().get(at).copied().unwrap_or(END)
}

/// The first byte of the character before `at`, or [`END`] at the start of the text. For a wide
/// character it is another byte above [`END`].
pub fn byte_before(text: &str, at: usize) -> u8 {
    match at.checked_sub(1).map(|before| text.as_bytes()[before]) {
        Some(byte) => byte.saturating_add(byte >> 7),
        None => END,
    }
}

/// The number of bytes in the character that starts with `byte`.
#[inline]
pub fn width(byte: u8) -> usize {
    match byte {
        0..0x80 => 1,
        0x80..0xe0 => 2,
        0xe0..0xf0 => 3,
        _ => 4,
    }
}

/// The character at `at`, which is the start of one.
pub fn char_at(text: &str, at: usize) -> u32 {
    text[at..].chars().next().map_or(0, u32::from)
}

pub fn is_ascii_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The first byte in UTF-8 of `c`, which is above ASCII.
fn lead(c: u32) -> u8 {
    match c {
        0..0x800 => 0xc0 | (c >> 6) as u8,
        0x800..0x10000 => 0xe0 | (c >> 12) as u8,
        _ => 0xf0 | (c >> 18) as u8,
    }
}

/// Gives equal values equal numbers.
pub struct Interner<T> {
    items: Vec<T>,
    ids: Map<T, u32>,
}

impl<T> Default for Interner<T> {
    fn default() -> Self {
        Interner {
            items: Vec::new(),
            ids: Map::default(),
        }
    }
}

impl<T: Clone + Eq + Hash> Interner<T> {
    pub fn id(&mut self, item: T) -> u32 {
        if let Some(&id) = self.ids.get(&item) {
            return id;
        }
        let id = self.items.len() as u32;
        self.items.push(item.clone());
        self.ids.insert(item, id);
        id
    }
}

impl<T> Index<u32> for Interner<T> {
    type Output = T;
    #[inline]
    fn index(&self, id: u32) -> &T {
        &self.items[id as usize]
    }
}

/// The characters that one place of a pattern admits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CharSet {
    /// Exact for ASCII. Of the other first bytes it may name too many, never too few.
    pub bytes: ByteSet,
    /// The members above ASCII, as a number in [`Sets::wides`].
    wide: u32,
}

/// Members of a set above ASCII.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Wide {
    Nothing,
    Everything,
    Range(u32, u32),
    /// Any of these properties, one bit each.
    Properties(u32),
    Either(u32, u32),
    Both(u32, u32),
    Not(u32),
    /// The members of a set in every case.
    Folded(u32),
}

/// `Sets::new` gives these two their numbers.
const NOTHING: u32 = 0;
const EVERYTHING: u32 = 1;

impl CharSet {
    pub const NONE: CharSet = CharSet {
        bytes: ByteSet::NONE,
        wide: NOTHING,
    };
    pub const ALL: CharSet = CharSet {
        bytes: ByteSet::ALL_CHARS,
        wide: EVERYTHING,
    };

    pub fn is_ascii(self) -> bool {
        self.wide == NOTHING
    }
}

/// Unicode properties in the order of their bits in the data. The first ones have escapes.
const PROPERTIES: [&str; 23] = [
    "word", "digit", "space", "xdigit", "alpha", "print", "ascii", "l", "m", "n", "p", "s", "lu",
    "ll", "lt", "lo", "nl", "nd", "mn", "mc", "pc", "sm", "so",
];
pub const WORD: usize = 0;
pub const DIGIT: usize = 1;
pub const SPACE: usize = 2;
pub const HEX_DIGIT: usize = 3;

/// The properties and the letters of all characters, as Oniguruma knows them.
pub struct Unicode {
    /// Sorted runs of characters: the first one in the high 24 bits, its class in the low 8.
    runs: Vec<u32>,
    /// The properties of each class.
    classes: Vec<u32>,
    /// Runs of letters that have a smaller letter in another case: first, last, step, and the
    /// distance down to it.
    folds: Vec<[u32; 4]>,
}

impl Unicode {
    pub fn read(data: &mut Reader) -> Unicode {
        let classes = data.list(Reader::number);
        let mut start = 0;
        let runs = data.list(|r| {
            start += r.number();
            start << 8 | r.number()
        });
        let mut fold = 0;
        let folds = data.list(|r| {
            fold += r.number();
            [fold, fold + r.number(), r.number(), r.number()]
        });
        Unicode {
            runs,
            classes,
            folds,
        }
    }

    /// The smallest character that is the same letter as `c` in another case, or `c`.
    fn fold(&self, c: u32) -> u32 {
        self.folds
            .iter()
            .take_while(|run| run[0] <= c)
            .find(|run| c <= run[1] && (c - run[0]).is_multiple_of(run[2]))
            .map_or(c, |run| c - run[3])
    }

    fn has(&self, properties: u32, c: u32) -> bool {
        let run = self.runs[self.runs.partition_point(|run| run >> 8 <= c) - 1];
        self.classes[(run & 255) as usize] & properties != 0
    }
}

/// Unicode data that is decoded when the first character above ASCII needs it.
pub type LazyUnicode = LazyCell<Unicode, Box<dyn FnOnce() -> Unicode + Send>>;

/// The sets of all compiled patterns.
pub struct Sets {
    all: Interner<CharSet>,
    wides: Interner<Wide>,
    /// The first bytes of the characters with each property.
    properties: [ByteSet; PROPERTIES.len()],
    unicode: LazyUnicode,
}

impl Sets {
    /// Reads the first bytes for each property.
    pub fn new(data: &mut Reader, unicode: LazyUnicode) -> Sets {
        let mut sets = Sets {
            all: Interner::default(),
            wides: Interner::default(),
            properties: std::array::from_fn(|_| {
                let mut bytes = ByteSet::NONE;
                for _ in 0..data.number() {
                    let first = data.number();
                    for byte in first..first + data.number() {
                        bytes.insert(byte as u8);
                    }
                }
                bytes
            }),
            unicode,
        };
        sets.wides.id(Wide::Nothing);
        sets.wides.id(Wide::Everything);
        sets
    }

    pub fn id(&mut self, set: CharSet) -> u32 {
        self.all.id(set)
    }

    pub fn union(&mut self, a: CharSet, b: CharSet) -> CharSet {
        let wide = match (self.wides[a.wide], self.wides[b.wide]) {
            _ if a.wide == b.wide => a.wide,
            (_, Wide::Nothing) | (Wide::Everything, _) => a.wide,
            (Wide::Nothing, _) | (_, Wide::Everything) => b.wide,
            (Wide::Properties(x), Wide::Properties(y)) => self.wides.id(Wide::Properties(x | y)),
            _ => self.wides.id(Wide::Either(a.wide, b.wide)),
        };
        let bytes = a.bytes | b.bytes;
        CharSet { bytes, wide }
    }

    pub fn intersection(&mut self, a: CharSet, b: CharSet) -> CharSet {
        let wide = match (self.wides[a.wide], self.wides[b.wide]) {
            _ if a.wide == b.wide => a.wide,
            (_, Wide::Everything) | (Wide::Nothing, _) => a.wide,
            (Wide::Everything, _) | (_, Wide::Nothing) => b.wide,
            _ => self.wides.id(Wide::Both(a.wide, b.wide)),
        };
        let mut bytes = a.bytes & b.bytes;
        if wide == NOTHING {
            bytes.0[3] = 0;
        }
        CharSet { bytes, wide }
    }

    pub fn complement(&mut self, a: CharSet) -> CharSet {
        let mut bytes = ByteSet::ALL_CHARS;
        bytes.0[0] &= !a.bytes.0[0];
        bytes.0[1] &= !a.bytes.0[1];
        let wide = match self.wides[a.wide] {
            Wide::Nothing => EVERYTHING,
            Wide::Everything => {
                bytes.0[3] = 0;
                NOTHING
            }
            _ => self.wides.id(Wide::Not(a.wide)),
        };
        CharSet { bytes, wide }
    }

    /// The set of `from..=to`.
    pub fn range(&mut self, from: u32, to: u32) -> CharSet {
        let to = to.min(0x10ffff);
        if from > to {
            return CharSet::NONE;
        }
        let wide = match (from.max(0x80), to) {
            (_, 0..0x80) => NOTHING,
            (0x80, 0x10ffff) => EVERYTHING,
            (low, high) => self.wides.id(Wide::Range(low, high)),
        };
        let bytes = byte_range(from, to);
        CharSet { bytes, wide }
    }

    /// The characters with property `name`, unless no syntax uses such a property.
    pub fn named(&mut self, name: &str) -> Option<CharSet> {
        let bit = PROPERTIES
            .iter()
            .position(|p| p.eq_ignore_ascii_case(name))?;
        Some(self.property(bit))
    }

    /// The characters with the property that has the number `bit` in [`PROPERTIES`].
    pub fn property(&mut self, bit: usize) -> CharSet {
        let bytes = self.properties[bit];
        let wide = if bytes.has_wide() {
            self.wides.id(Wide::Properties(1 << bit))
        } else {
            NOTHING
        };
        CharSet { bytes, wide }
    }

    /// `set` and every other case of its members.
    pub fn folded(&mut self, set: CharSet) -> CharSet {
        let mut out = set;
        // Two wide characters fold to ASCII: the Kelvin sign and the long s.
        for (letter, wide) in [(b'K', 0x212a), (b'S', 0x17f)] {
            if set.bytes.has(letter) || set.bytes.has(letter | 0x20) {
                let one = self.range(wide, wide);
                out = self.union(out, one);
            } else if self.has_wide(set.wide, wide) {
                out.bytes.insert(letter);
            }
        }
        let letters = (out.bytes.0[1] | out.bytes.0[1] >> 32) & 0x07ff_fffe;
        out.bytes.0[1] |= letters | letters << 32;
        if set.wide != NOTHING && out.wide != EVERYTHING {
            out.wide = self.wides.id(Wide::Folded(out.wide));
            out.bytes = out.bytes | ByteSet([0, 0, 0, ByteSet::ALL_CHARS.0[3]]);
        }
        out
    }

    /// Whether two characters are the same letter, maybe in another case.
    pub fn is_same_letter(&self, a: u32, b: u32) -> bool {
        a == b || self.unicode.fold(a) == self.unicode.fold(b)
    }

    /// Whether `c`, which is above ASCII, belongs to the expression `id`.
    fn has_wide(&self, id: u32, c: u32) -> bool {
        match self.wides[id] {
            Wide::Nothing => false,
            Wide::Everything => true,
            Wide::Range(from, to) => (from..=to).contains(&c),
            Wide::Properties(properties) => self.unicode.has(properties, c),
            Wide::Either(a, b) => self.has_wide(a, c) || self.has_wide(b, c),
            Wide::Both(a, b) => self.has_wide(a, c) && self.has_wide(b, c),
            Wide::Not(a) => !self.has_wide(a, c),
            Wide::Folded(a) => {
                let unicode = &self.unicode;
                let key = unicode.fold(c);
                let is_member = |c| c > 0x7f && self.has_wide(a, c);
                let mut others = unicode.folds.iter().map(|run| key + run[3]);
                is_member(c)
                    || is_member(key)
                    || others.any(|other| unicode.fold(other) == key && is_member(other))
            }
        }
    }

    /// Whether the character at `at` belongs to `set`. The end of the text belongs to none.
    #[inline]
    pub fn has(&self, set: CharSet, text: &str, at: usize) -> bool {
        let byte = byte_at(text, at);
        set.bytes.has(byte)
            && (byte < 0x80 || set.wide == EVERYTHING || self.has_wide(set.wide, char_at(text, at)))
    }

    /// Whether the character at `at` is part of a word.
    pub fn is_word(&self, text: &str, at: usize) -> bool {
        match byte_at(text, at) {
            END => false,
            byte @ 0..0x80 => is_ascii_word(byte),
            _ => self.unicode.has(1 << WORD, char_at(text, at)),
        }
    }
}

impl Index<u32> for Sets {
    type Output = CharSet;
    #[inline]
    fn index(&self, id: u32) -> &CharSet {
        &self.all[id]
    }
}

/// The first bytes of the characters `from..=to`.
fn byte_range(from: u32, to: u32) -> ByteSet {
    let mut bytes = ByteSet::NONE;
    for c in from..=to.min(0x7f) {
        bytes.insert(c as u8);
    }
    if to > 0x7f {
        for byte in lead(from.max(0x80))..=lead(to) {
            bytes.insert(byte);
        }
    }
    bytes
}
