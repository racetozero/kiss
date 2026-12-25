//! Diff operations, how they are cleaned up, and how they form hunks, as in the modules `compact`,
//! `replace` and `group_diff_ops` of `similar`.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tag {
    Equal,
    Delete,
    Insert,
    Replace,
}

/// One run of lines. `old_len` is 0 for an insertion and `new_len` is 0 for a deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Op {
    pub tag: Tag,
    pub old_at: usize,
    pub old_len: usize,
    pub new_at: usize,
    pub new_len: usize,
}

impl Op {
    pub fn equal(old_at: usize, new_at: usize, len: usize) -> Self {
        Self {
            tag: Tag::Equal,
            old_at,
            old_len: len,
            new_at,
            new_len: len,
        }
    }

    pub fn delete(old_at: usize, old_len: usize, new_at: usize) -> Self {
        Self {
            tag: Tag::Delete,
            old_at,
            old_len,
            new_at,
            new_len: 0,
        }
    }

    pub fn insert(old_at: usize, new_at: usize, new_len: usize) -> Self {
        Self {
            tag: Tag::Insert,
            old_at,
            old_len: 0,
            new_at,
            new_len,
        }
    }

    pub fn old_range(&self) -> Range<usize> {
        self.old_at..self.old_at + self.old_len
    }

    pub fn new_range(&self) -> Range<usize> {
        self.new_at..self.new_at + self.new_len
    }

    pub fn is_blank(&self) -> bool {
        self.old_len == 0 && self.new_len == 0
    }

    /// The length of the side that the op has.
    fn len(&self) -> usize {
        if self.tag == Tag::Insert {
            self.new_len
        } else {
            self.old_len
        }
    }

    /// Changes the length on the side or sides that the op has.
    fn lengthen(&mut self, by: usize) {
        if self.tag != Tag::Insert {
            self.old_len += by;
        }
        if self.tag != Tag::Delete {
            self.new_len += by;
        }
    }

    fn shorten(&mut self, by: usize) {
        if self.tag != Tag::Insert {
            self.old_len -= by;
        }
        if self.tag != Tag::Delete {
            self.new_len -= by;
        }
    }

    /// Moves the start and keeps the length.
    fn slide_left(&mut self, by: usize) {
        self.old_at -= by;
        self.new_at -= by;
    }

    fn slide_right(&mut self, by: usize) {
        self.old_at += by;
        self.new_at += by;
    }
}

/// How many lines two ranges have in common at their start.
pub(super) fn common_prefix(old: &[u32], new: &[u32]) -> usize {
    old.iter().zip(new).take_while(|(a, b)| a == b).count()
}

pub(super) fn common_suffix(old: &[u32], new: &[u32]) -> usize {
    old.iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
}

/// Swaps a neighbouring insertion and deletion and repairs the index of the side each one lacks.
fn swap_pair(ops: &mut [Op], left: usize) {
    let (mut a, mut b) = (ops[left], ops[left + 1]);
    let (old_end, new_end) = (b.old_range().end, b.new_range().end);
    if b.tag == Tag::Insert {
        b.old_at = a.old_at;
    } else {
        b.new_at = a.new_at;
    }
    if a.tag == Tag::Insert {
        a.old_at = old_end;
    } else {
        a.new_at = new_end;
    }
    ops[left] = b;
    ops[left + 1] = a;
}

fn has_tag(ops: &[Op], at: Option<usize>, tag: Tag) -> bool {
    at.and_then(|at| ops.get(at))
        .is_some_and(|op| op.tag == tag)
}

/// Slides the change at `at` up as far as equal lines permit and merges what it meets.
fn shift_up(ops: &mut Vec<Op>, old: &[u32], new: &[u32], mut at: usize) -> usize {
    while at >= 1 {
        let (before, this) = (ops[at - 1], ops[at]);
        if before.tag == Tag::Equal {
            if this.tag == Tag::Delete && !has_tag(ops, at.checked_sub(2), Tag::Delete) {
                break;
            }
            let (o, n) = if this.tag == Tag::Insert {
                (before, this)
            } else {
                (this, before)
            };
            let suffix = common_suffix(&old[o.old_range()], &new[n.new_range()]);
            if suffix > 0 {
                if has_tag(ops, Some(at + 1), Tag::Equal) {
                    ops[at + 1].slide_left(suffix);
                    ops[at + 1].lengthen(suffix);
                } else {
                    let equal = Op::equal(
                        o.old_range().end - suffix,
                        n.new_range().end - suffix,
                        suffix,
                    );
                    ops.insert(at + 1, equal);
                }
                ops[at].slide_left(suffix);
                ops[at - 1].shorten(suffix);
            }
            if ops[at - 1].is_blank() {
                ops.remove(at - 1);
                at -= 1;
            } else if suffix == 0 {
                break;
            }
        } else if before.tag == this.tag {
            ops[at - 1].lengthen(this.len());
            ops.remove(at);
            at -= 1;
        } else {
            swap_pair(ops, at - 1);
            at -= 1;
        }
    }
    at
}

fn shift_down(ops: &mut Vec<Op>, old: &[u32], new: &[u32], mut at: usize) -> usize {
    while at + 1 < ops.len() {
        let (after, this) = (ops[at + 1], ops[at]);
        if after.tag == Tag::Equal {
            if this.tag == Tag::Delete && !has_tag(ops, Some(at + 2), Tag::Delete) {
                break;
            }
            let (o, n) = if this.tag == Tag::Insert {
                (after, this)
            } else {
                (this, after)
            };
            let prefix = common_prefix(&old[o.old_range()], &new[n.new_range()]);
            if prefix > 0 {
                if has_tag(ops, at.checked_sub(1), Tag::Equal) {
                    ops[at - 1].lengthen(prefix);
                } else {
                    ops.insert(at, Op::equal(o.old_at, this.new_at, prefix));
                    at += 1;
                }
                ops[at].slide_right(prefix);
                ops[at + 1].slide_right(prefix);
                ops[at + 1].shorten(prefix);
            }
            if ops[at + 1].is_blank() {
                ops.remove(at + 1);
            } else if prefix == 0 {
                break;
            }
        } else if after.tag == this.tag {
            ops[at].lengthen(after.len());
            ops.remove(at + 1);
        } else {
            swap_pair(ops, at);
            at += 1;
        }
    }
    at
}

/// Slides deletions, then insertions, up and down to merge them, and then gives every op the cursor
/// of the side that it does not consume.
pub(super) fn compact(ops: &mut Vec<Op>, old: &[u32], new: &[u32]) {
    for tag in [Tag::Delete, Tag::Insert] {
        let mut at = 0;
        while at < ops.len() {
            if ops[at].tag == tag {
                at = shift_up(ops, old, new, at);
                at = shift_down(ops, old, new, at);
            }
            at += 1;
        }
    }
    let Some(first) = ops.first() else {
        return;
    };
    let (mut old_cursor, mut new_cursor) = (first.old_at, first.new_at);
    for op in ops {
        if op.tag == Tag::Insert {
            op.old_at = old_cursor;
        } else {
            old_cursor = op.old_range().end;
        }
        if op.tag == Tag::Delete {
            op.new_at = new_cursor;
        } else {
            new_cursor = op.new_range().end;
        }
    }
}

/// Joins neighbouring ops of one kind, and a deletion with an insertion into a replacement.
pub(super) fn merge(ops: &[Op]) -> Vec<Op> {
    let mut out: Vec<Op> = Vec::new();
    let (mut deleted, mut inserted): (Option<Op>, Option<Op>) = (None, None);
    let join = |have: &mut Option<Op>, op: &Op| match have {
        Some(have) => have.lengthen(op.len()),
        None => *have = Some(*op),
    };
    for op in ops {
        match op.tag {
            Tag::Delete => join(&mut deleted, op),
            Tag::Insert => join(&mut inserted, op),
            _ => {
                let change = change(deleted.take(), inserted.take());
                match out.last_mut() {
                    Some(equal) if change.is_none() && equal.tag == Tag::Equal => {
                        equal.lengthen(op.len());
                    }
                    _ => out.extend(change.into_iter().chain([*op])),
                }
            }
        }
    }
    out.extend(change(deleted, inserted));
    out
}

fn change(deleted: Option<Op>, inserted: Option<Op>) -> Option<Op> {
    let (Some(deleted), Some(inserted)) = (deleted, inserted) else {
        return deleted.or(inserted);
    };
    Some(Op {
        tag: Tag::Replace,
        old_at: deleted.old_at,
        old_len: deleted.old_len,
        new_at: inserted.new_at,
        new_len: inserted.new_len,
    })
}

/// Splits ops into hunks that keep at most `radius` equal lines around each change.
pub(super) fn group(mut ops: Vec<Op>, radius: usize) -> Vec<Vec<Op>> {
    if let Some(first) = ops.first_mut().filter(|op| op.tag == Tag::Equal) {
        let extra = first.old_len.saturating_sub(radius);
        first.slide_right(extra);
        first.shorten(extra);
    }
    if let Some(last) = ops.last_mut().filter(|op| op.tag == Tag::Equal) {
        last.shorten(last.old_len.saturating_sub(radius));
    }
    let mut hunks = Vec::new();
    let mut hunk = Vec::new();
    for op in ops {
        if op.tag == Tag::Equal && op.old_len > radius * 2 {
            hunk.push(Op::equal(op.old_at, op.new_at, radius));
            hunks.push(std::mem::take(&mut hunk));
            let skip = op.old_len - radius;
            hunk.push(Op::equal(op.old_at + skip, op.new_at + skip, radius));
        } else {
            hunk.push(op);
        }
    }
    if hunk.iter().any(|op| op.tag != Tag::Equal) || hunk.len() > 1 {
        hunks.push(hunk);
    }
    hunks
}
