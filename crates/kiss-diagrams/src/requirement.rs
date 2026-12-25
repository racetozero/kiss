//! `requirementDiagram`: a box for each requirement and element, then a list of relationships.

use crate::Result;
use crate::text::{
    centered, ellipsis, is_description, padded, shortened, split_header, split_word, width,
};

/// A box: centered titles over rows of a key and a value.
struct Card {
    titles: Vec<String>,
    rows: Vec<(&'static str, String)>,
}

/// The kinds of blocks as they are shown.
const KINDS: [&str; 7] = [
    "requirement",
    "functionalRequirement",
    "interfaceRequirement",
    "performanceRequirement",
    "physicalRequirement",
    "designConstraint",
    ELEMENT,
];
const ELEMENT: &str = "element";
const RELATIONS: [&str; 7] = [
    "contains",
    "copies",
    "derives",
    "satisfies",
    "verifies",
    "refines",
    "traces",
];

pub fn draw(source: &str, width: usize) -> Result<String> {
    let (head, lines) = split_header(source, "`requirementDiagram`")?;
    if !head.eq_ignore_ascii_case("requirementDiagram") {
        refuse!("expected `requirementDiagram` header, got {head:?}");
    }
    let mut requirements = Vec::new();
    let mut elements = Vec::new();
    let mut relations = String::new();
    let mut lines = lines.into_iter().filter(|line| !is_description(line));
    while let Some(line) = lines.next() {
        if let Some((kind, name)) = line.strip_suffix('{').map(|l| split_word(l.trim()))
            && let Some(kind) = KINDS
                .into_iter()
                .find(|k| kind.to_lowercase() == k.to_lowercase())
            && !name.is_empty()
        {
            let mut is_closed = false;
            let body = lines.by_ref().take_while(|line| {
                is_closed = *line == "}";
                !is_closed
            });
            let body: Vec<&str> = body.collect();
            // A block that never ends is left out.
            if is_closed && kind == ELEMENT {
                elements.push(read_element(name, &body)?);
            } else if is_closed {
                requirements.push(read_requirement(kind, name, &body)?);
            }
            continue;
        }
        let Some((from, after)) = line.split_once(" - ") else {
            continue;
        };
        let Some((relation, to)) = after.split_once(" -> ") else {
            refuse!("malformed relationship — expected `source - kind -> target`, got {line:?}");
        };
        let (from, to) = (from.trim(), to.trim());
        if from.is_empty() || to.is_empty() {
            refuse!("malformed relationship — source or target is empty in {line:?}");
        }
        let relation = relation.trim().to_lowercase();
        if !RELATIONS.contains(&&*relation) {
            refuse!("unknown relationship kind {relation:?} in {line:?}");
        }
        relations += &format!("  {from} --[{relation}]--> {to}\n");
    }
    let inner = width.saturating_sub(4).max(20);
    let mut out = String::new();
    for card in &requirements {
        card.draw(&mut out, inner, ["┌", "┐", "└", "┘"]);
    }
    for card in &elements {
        card.draw(&mut out, inner, ["╭", "╮", "╰", "╯"]);
    }
    if !relations.is_empty() {
        out += "Relationships:\n";
        out += &relations;
    }
    Ok(out)
}

/// The last value of a key in the body of a block.
fn value<'a>(body: &[&'a str], key: &str) -> Option<&'a str> {
    let mut lines = body.iter().rev();
    lines.find_map(|line| line.strip_prefix(key)).map(str::trim)
}

fn read_requirement(kind: &str, name: &str, body: &[&str]) -> Result<Card> {
    let Some(id) = value(body, "id:") else {
        refuse!("requirement {name:?} is missing required `id:` field");
    };
    let Some(text) = value(body, "text:") else {
        refuse!("requirement {name:?} is missing required `text:` field");
    };
    let mut rows = vec![("id:", id.to_owned()), ("text:", text.to_owned())];
    let risk = value(body, "risk:").unwrap_or_default().to_lowercase();
    if ["low", "medium", "high"].contains(&&*risk) {
        rows.push(("risk:", risk));
    }
    let method = value(body, "verifymethod:")
        .unwrap_or_default()
        .to_lowercase();
    if ["analysis", "inspection", "test", "demonstration"].contains(&&*method) {
        rows.push(("verifymethod:", method));
    }
    let titles = vec![format!("<<{kind}>>"), name.to_owned()];
    Ok(Card { titles, rows })
}

fn read_element(name: &str, body: &[&str]) -> Result<Card> {
    let Some(kind) = value(body, "type:") else {
        refuse!("element {name:?} is missing required `type:` field");
    };
    let mut rows = vec![("type:", kind.to_owned())];
    rows.extend(value(body, "docref:").map(|text| ("docref:", text.to_owned())));
    let titles = vec![name.to_owned()];
    Ok(Card { titles, rows })
}

impl Card {
    fn draw(&self, out: &mut String, inner: usize, corners: [&str; 4]) {
        let line = "─".repeat(inner + 2);
        *out += &format!("{}{line}{}\n", corners[0], corners[1]);
        for title in &self.titles {
            let title = if width(title) < inner {
                centered(title, inner)
            } else {
                // Also a title that fits exactly is cut.
                padded(&ellipsis(title, inner - 1), inner)
            };
            *out += &format!("│ {title} │\n");
        }
        *out += &format!("├{line}┤\n");
        let keys = self
            .rows
            .iter()
            .map(|(key, _)| key.len())
            .max()
            .unwrap_or(0);
        for (key, value) in &self.rows {
            let value = shortened(value, inner.saturating_sub(keys + 1));
            let row = format!("{key:keys$} {value}");
            *out += &format!("│ {} │\n", padded(&row, inner));
        }
        *out += &format!("{}{line}{}\n\n", corners[2], corners[3]);
    }
}
