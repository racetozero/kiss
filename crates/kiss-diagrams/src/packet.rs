//! `packet`: the fields of a packet header in rows of 32 bits.

use crate::text::{centered, first_word, is_description, shortened, split_header};
use crate::{Error, Result, TOO_LARGE};

struct Field<'a> {
    label: &'a str,
    start: u32,
    end: u32,
}

/// Bits in one row, and more bits than any packet header has.
const ROW_BITS: usize = 32;
const MAX_BITS: usize = 4_000_000;

pub fn draw(source: &str, budget: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`packet-beta` or `packet`")?;
    if !matches!(
        &*first_word(head).to_ascii_lowercase(),
        "packet-beta" | "packet"
    ) {
        refuse!("expected `packet-beta` or `packet` header, got {head:?}");
    }
    let mut out = String::new();
    let mut fields: Vec<Field> = Vec::new();
    for line in lines.into_iter().filter(|line| !is_description(line)) {
        let title = line.strip_prefix("title");
        if let Some(title) = title.filter(|title| title.starts_with([' ', '\t'])) {
            out = format!("{}\n\n", title.trim());
        }
        // Other lines are left out.
        if !line.starts_with(|c: char| c.is_ascii_digit()) || !line.contains(':') {
            continue;
        }
        let new = Field::parse(line)?;
        let overlaps = |field: &&Field| field.start <= new.end && new.start <= field.end;
        if let Some(known) = fields.iter().find(overlaps) {
            refuse!(
                "field {:?} (bits {}-{}) overlaps with existing field {:?} (bits {}-{})",
                new.label,
                new.start,
                new.end,
                known.label,
                known.start,
                known.end
            );
        }
        fields.push(new);
    }
    let Some(last) = fields.iter().map(|field| field.end as usize).max() else {
        return Ok("(empty packet diagram)".into());
    };
    if last >= MAX_BITS {
        return Err(Error::Parse(TOO_LARGE.into()));
    }
    // The field of each bit.
    let rows = last / ROW_BITS + 1;
    let mut owners = vec![None; rows * ROW_BITS];
    for (i, field) in fields.iter().enumerate() {
        owners[field.start as usize..=field.end as usize].fill(Some(i));
    }
    let cell = (budget.saturating_sub(1) / ROW_BITS)
        .saturating_sub(1)
        .max(1);
    for (row, bits) in owners.chunks(ROW_BITS).enumerate() {
        push_ruler(&mut out, row * ROW_BITS, cell);
        let is_first = row == 0;
        let mut border = String::from(if is_first { "┌" } else { "├" });
        let mut middle = String::from("│");
        let mut bottom = String::from("└");
        let mut bit = 0;
        for run in bits.chunk_by(|a, b| a == b) {
            if bit > 0 {
                border.push(if is_first { '┬' } else { '┼' });
                bottom.push('┴');
            }
            let width = run.len() * (cell + 1) - 1;
            // Only the first part of a field has its label.
            let field = run[0].map(|field: usize| &fields[field]);
            let starts_here = |field: &&Field| field.start as usize == row * ROW_BITS + bit;
            let label = field.filter(starts_here).map_or("", |field| field.label);
            middle += &centered(&shortened(label, width), width);
            middle.push('│');
            border += &"─".repeat(width);
            bottom += &"─".repeat(width);
            bit += run.len();
        }
        border.push(if is_first { '┐' } else { '┤' });
        out += &format!("{border}\n{middle}\n");
        if row + 1 == rows {
            out += &format!("{bottom}┘\n");
        }
    }
    Ok(out)
}

/// The numbers of the first, the middle and the last bit of a row.
fn push_ruler(out: &mut String, first: usize, cell: usize) {
    let mut line = vec![b' '; ROW_BITS * (cell + 1) + 1];
    let mut write = |at: usize, bit: usize| {
        for (cell, digit) in line[at..].iter_mut().zip(bit.to_string().bytes()) {
            *cell = digit;
        }
    };
    let last = first + ROW_BITS - 1;
    write(1, first);
    if cell >= 2 {
        write(1 + ROW_BITS / 2 * (cell + 1), first + ROW_BITS / 2);
    }
    let shift = cell - last.to_string().len().min(cell);
    write(1 + (ROW_BITS - 1) * (cell + 1) + shift, last);
    let line: String = line.into_iter().map(char::from).collect();
    *out += line.trim_end();
    out.push('\n');
}

impl Field<'_> {
    /// Reads `0-15: "label"` or `3: label`.
    fn parse(line: &str) -> Result<Field<'_>> {
        let (range, label) = line.split_once(':').unwrap_or((line, ""));
        let range = range.trim();
        let (start, end) = if let Some((start, end)) = range.split_once('-') {
            let (start, end) = (start.trim(), end.trim());
            let Ok(first) = start.parse() else {
                refuse!("invalid bit range start {start:?} in {range:?}");
            };
            let Ok(last) = end.parse() else {
                refuse!("invalid bit range end {end:?} in {range:?}");
            };
            (first, last)
        } else {
            let Ok(bit) = range.parse() else {
                refuse!("invalid bit index {range:?}");
            };
            (bit, bit)
        };
        let mut label = label.trim();
        for (quote, kind) in [('"', "double"), ('\'', "single")] {
            if let Some(quoted) = label.strip_prefix(quote) {
                let Some((text, _)) = quoted.split_once(quote) else {
                    refuse!("unclosed {kind}-quoted label in {line:?}");
                };
                label = text;
                break;
            }
        }
        if end < start {
            refuse!("end bit {end} is less than start bit {start} in field {label:?}");
        }
        Ok(Field { label, start, end })
    }
}
