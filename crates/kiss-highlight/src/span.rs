use std::ops::Range;

/// A run of items in one of the vectors that hold the parts of patterns and syntaxes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Span {
    pub from: u32,
    pub len: u32,
}

impl Span {
    pub fn between(from: u32, end: usize) -> Span {
        let len = end as u32 - from;
        Span { from, len }
    }

    pub fn append<T: Clone>(items: &mut Vec<T>, more: &[T]) -> Span {
        let from = items.len() as u32;
        items.extend_from_slice(more);
        Span::between(from, items.len())
    }

    pub fn range(self) -> Range<usize> {
        self.from as usize..(self.from + self.len) as usize
    }
}
