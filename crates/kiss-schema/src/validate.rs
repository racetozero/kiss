//! Runs the checks of a compiled schema and words what fails.

use crate::ValidationError;
use crate::compile::{
    Bound, Check, Compiled, Limits, Link, MANY_PROPERTIES, Node, NodeId, Part, PatternId,
    Properties, Reach, Size, TYPES,
};
use crate::format;
use crate::number::{compare, equal, is_integer, is_multiple, is_unique};
use crate::pattern::TooHard;
use serde_json::{Map, Value};
use std::fmt::Write as _;

/// How deep schemas are followed into each other. Values nest at most 128 deep, but references can
/// go on for as long as the schema is, and past this depth nothing is reported.
const MAX_DEPTH: usize = 600;

struct Run<'c, 'a> {
    compiled: &'c Compiled<'a>,
    errors: Vec<ValidationError>,
    limit: usize,
    /// The crate looks for a single error in its own way, which shows in two places.
    is_single: bool,
    path: String,
    /// Only the answer counts: nothing is worded, and the first failure ends the check.
    is_quiet: bool,
    has_failed: bool,
    /// Tells values apart: every step into a member or an element takes a new number.
    value: usize,
    values: usize,
    /// The loops that are being followed, as node and value.
    loops: Vec<(NodeId, usize)>,
    /// The same for the search for what was looked at.
    marks: Vec<(NodeId, usize)>,
    depth: usize,
}

impl Compiled<'_> {
    /// The first `limit` errors of `value`.
    pub(crate) fn errors(&self, value: &Value, limit: usize) -> Vec<ValidationError> {
        self.run(value, limit, false)
    }

    /// The error of `value` that the method `validate` of the crate reports.
    pub(crate) fn error(&self, value: &Value) -> Option<ValidationError> {
        self.run(value, 1, true).pop()
    }

    fn run(&self, value: &Value, limit: usize, is_single: bool) -> Vec<ValidationError> {
        let mut run = Run {
            compiled: self,
            errors: Vec::new(),
            limit,
            is_single,
            path: String::new(),
            is_quiet: false,
            has_failed: false,
            value: 0,
            values: 0,
            loops: Vec::new(),
            marks: Vec::new(),
            depth: 0,
        };
        run.node(self.root, value);
        run.errors
    }
}

impl<'c> Run<'c, '_> {
    fn is_done(&self) -> bool {
        if self.is_quiet {
            self.has_failed
        } else {
            self.errors.len() >= self.limit
        }
    }

    /// Notes a failure. `words` is asked only when somebody reads them.
    fn fail(&mut self, words: impl FnOnce() -> String) {
        if self.is_quiet {
            self.has_failed = true;
        } else if self.errors.len() < self.limit {
            self.errors.push(ValidationError {
                path: self.path.clone(),
                message: words(),
            });
        }
    }

    /// Whether `check` finds no failure.
    fn passes(&mut self, check: impl FnOnce(&mut Self)) -> bool {
        let before = (self.is_quiet, self.has_failed);
        (self.is_quiet, self.has_failed) = (true, false);
        check(self);
        let passes = !self.has_failed;
        (self.is_quiet, self.has_failed) = before;
        passes
    }

    fn accepts(&mut self, node: NodeId, value: &Value) -> bool {
        self.passes(|run| run.node(node, value))
    }

    /// Checks a member or an element.
    fn inner(&mut self, node: NodeId, value: &Value, name: impl std::fmt::Display) {
        let outer = self.value;
        self.values += 1;
        self.value = self.values;
        if self.is_quiet {
            self.node(node, value);
        } else {
            let length = self.path.len();
            // Writing to a string cannot fail.
            let _ = write!(self.path, "/{name}");
            self.node(node, value);
            self.path.truncate(length);
        }
        self.value = outer;
    }

    fn inner_accepts(&mut self, node: NodeId, value: &Value) -> bool {
        self.passes(|run| run.inner(node, value, ""))
    }

    fn node(&mut self, node: NodeId, value: &Value) {
        let Node {
            is_never, checks, ..
        } = &self.compiled.nodes[node as usize];
        if *is_never {
            return self.fail(|| format!("False schema does not allow {value}"));
        }
        if self.depth >= MAX_DEPTH {
            return;
        }
        self.depth += 1;
        for check in checks {
            if self.is_done() {
                break;
            }
            match check {
                // A chain of references goes through here alone, and needs little stack.
                Check::Ref(link) => self.link(*link, value),
                Check::Types { .. }
                | Check::Const(_)
                | Check::Enum(_)
                | Check::Bound { .. }
                | Check::MultipleOf(_)
                | Check::Least(..)
                | Check::Most(..)
                | Check::Required(_)
                | Check::DependentRequired(_)
                | Check::Pattern { .. }
                | Check::Format { .. }
                | Check::Content { .. }
                | Check::Unique
                | Check::NoItemsAfter(_) => self.check_alone(check, value),
                _ => self.check_within(node, check, value),
            }
        }
        self.depth -= 1;
    }

    fn link(&mut self, link: Link, value: &Value) {
        let step = (link.node, self.value);
        if !link.is_loop {
            self.node(link.node, value);
        } else if !self.loops.contains(&step) {
            self.loops.push(step);
            self.node(link.node, value);
            self.loops.pop();
        }
    }

    fn matches(&mut self, pattern: PatternId, text: &str) -> bool {
        match self.compiled.patterns[pattern as usize].is_match(text) {
            Ok(is_match) => is_match,
            Err(TooHard) => {
                self.fail(|| {
                    "Error executing regex: Max limit for backtracking count exceeded".to_owned()
                });
                true
            }
        }
    }

    /// The checks that look at `value` without another schema.
    // Apart from the ones that go deeper, so that those need less stack.
    #[inline(never)]
    fn check_alone(&mut self, check: &Check, value: &Value) {
        match (check, value) {
            (
                Check::Types {
                    allowed,
                    is_list,
                    is_draft4,
                },
                _,
            ) => {
                if allowed & types_of(value, *is_draft4) == 0 {
                    self.fail(|| wrong_type(*allowed, *is_list, value));
                }
            }
            (Check::Const(expected), _) if !equal(expected, value) => {
                self.fail(|| format!("{expected} was expected"));
            }
            (Check::Enum(options), _) if !options.iter().any(|o| equal(o, value)) => {
                self.fail(|| no_option(options, value));
            }
            (Check::Bound { kind, limit }, Value::Number(number)) => {
                let order = compare(number, limit);
                let (is_fine, words) = match kind {
                    Bound::Minimum => (order.is_ge(), "less than the minimum of"),
                    Bound::Maximum => (order.is_le(), "greater than the maximum of"),
                    Bound::ExclusiveMinimum => {
                        (order.is_gt(), "less than or equal to the minimum of")
                    }
                    Bound::ExclusiveMaximum => {
                        (order.is_lt(), "greater than or equal to the maximum of")
                    }
                };
                if !is_fine {
                    self.fail(|| format!("{value} is {words} {limit}"));
                }
            }
            (Check::MultipleOf(of), Value::Number(number)) if !is_multiple(number, of) => {
                let of = of.as_f64().unwrap_or_default();
                self.fail(|| format!("{value} is not a multiple of {of}"));
            }
            (Check::Least(what, limit), _) if size_of(*what, value).is_some_and(|n| n < *limit) => {
                self.fail(|| wrong_size(value, *what, *limit, "shorter", "less"));
            }
            (Check::Most(what, limit), _) if size_of(*what, value).is_some_and(|n| n > *limit) => {
                self.fail(|| wrong_size(value, *what, *limit, "longer", "more"));
            }
            (Check::Required(names), Value::Object(object)) => self.missing(object, names),
            (Check::DependentRequired(rows), Value::Object(object)) => {
                for (name, needed) in rows {
                    if object.contains_key(*name) {
                        self.missing(object, needed);
                    }
                }
            }
            (Check::Pattern { pattern, source }, Value::String(text)) => {
                if !self.matches(*pattern, text) {
                    self.fail(|| format!(r#"{value} does not match "{source}""#));
                }
            }
            (Check::Format { name, draft }, Value::String(text))
                if !format::matches(text, name, *draft) =>
            {
                self.fail(|| format!(r#"{value} is not a "{name}""#));
            }
            (Check::Content { encoding, is_json }, Value::String(text)) => {
                if let Some(message) = format::content_error(text, *encoding, *is_json) {
                    self.fail(|| message);
                }
            }
            (Check::Unique, Value::Array(items)) if !is_unique(items) => {
                self.fail(|| format!("{value} has non-unique elements"));
            }
            (Check::NoItemsAfter(skip), Value::Array(items)) if items.len() > *skip => {
                self.fail(|| unexpected("Additional items", items[*skip..].iter(), ""));
            }
            _ => {}
        }
    }

    /// The checks that put `value` or its parts to other schemas. `node` holds the check.
    fn check_within(&mut self, node: NodeId, check: &'c Check, value: &Value) {
        match (check, value) {
            (
                Check::Properties {
                    properties,
                    required,
                },
                Value::Object(object),
            ) => {
                self.missing(object, required);
                // The crate walks whichever side is shorter by its measure, which decides the
                // order.
                let count = properties.0.len();
                if count < MANY_PROPERTIES && object.len() > count * 4 {
                    for (name, node) in &properties.0 {
                        if let Some(member) = object.get(*name) {
                            self.inner(*node, member, Step(name));
                        }
                    }
                } else {
                    for (name, member) in object {
                        if let Some(node) = properties.get(name) {
                            self.inner(node, member, Step(name));
                        }
                    }
                }
            }
            (Check::PatternProperties(rows), Value::Object(object)) if self.is_single => {
                for (name, member) in object {
                    self.pattern_properties(rows, name, member);
                }
            }
            (Check::PatternProperties(rows), Value::Object(object)) => {
                for row in rows {
                    for (name, member) in object {
                        self.pattern_properties(std::slice::from_ref(row), name, member);
                    }
                }
            }
            (
                Check::Closed {
                    properties,
                    patterns,
                    rest,
                },
                Value::Object(object),
            ) => self.closed(properties, patterns, *rest, object),
            (Check::PropertyNames(node), Value::Object(object)) => {
                if self.compiled.nodes[*node as usize].is_never {
                    if !object.is_empty() {
                        self.fail(|| format!("False schema does not allow {value}"));
                    }
                    return;
                }
                let outer = self.value;
                for name in object.keys() {
                    self.values += 1;
                    self.value = self.values;
                    self.node(*node, &Value::from(name.as_str()));
                }
                self.value = outer;
            }
            (Check::Items { node, skip }, Value::Array(items)) => {
                self.elements(*node, items, *skip);
            }
            (Check::ArrayOf { node, limits }, Value::Array(items)) => {
                if let Some(least) = limits.least {
                    self.check_alone(&Check::Least(Size::Items, least), value);
                }
                if let Some(most) = limits.most {
                    self.check_alone(&Check::Most(Size::Items, most), value);
                }
                self.elements(*node, items, 0);
            }
            (Check::ArrayOf { .. }, _) => {
                self.fail(|| format!(r#"{value} is not of type "array""#));
            }
            (Check::Tuple(nodes), Value::Array(items)) => {
                for (index, (node, item)) in nodes.iter().zip(items).enumerate() {
                    self.inner(*node, item, index);
                }
            }
            (Check::Contains { node, limits }, Value::Array(items)) => {
                self.contains(*node, *limits, items, value);
            }
            (Check::Dependent(rows), Value::Object(object)) => {
                for (name, node) in rows {
                    if object.contains_key(*name) {
                        self.node(*node, value);
                    }
                }
            }
            (Check::AllOf(nodes), _) => nodes.iter().for_each(|node| self.node(*node, value)),
            (Check::AnyOf(nodes), _) => {
                if !nodes.iter().any(|node| self.accepts(*node, value)) {
                    self.fail(|| no_branch(value, "not valid under any", "anyOf"));
                }
            }
            (Check::OneOf(nodes), _) => {
                let accepting = nodes.iter().filter(|node| self.accepts(**node, value));
                match accepting.take(2).count() {
                    0 => self.fail(|| no_branch(value, "not valid under any", "oneOf")),
                    1 => {}
                    _ => self.fail(|| no_branch(value, "valid under more than one", "oneOf")),
                }
            }
            (Check::Not { node, source }, _) => {
                if self.accepts(*node, value) {
                    self.fail(|| format!("{source} is not allowed for {value}"));
                }
            }
            (
                Check::If {
                    condition,
                    then,
                    otherwise,
                },
                _,
            ) => {
                let next = if self.accepts(*condition, value) {
                    then
                } else {
                    otherwise
                };
                if let Some(node) = next {
                    self.node(*node, value);
                }
            }
            (Check::UnevaluatedProperties(rest), Value::Object(object)) => {
                let mut seen = vec![false; object.len()];
                self.mark_members(node, true, value, &mut seen);
                let mut extra = Vec::new();
                for ((name, member), seen) in object.iter().zip(seen) {
                    if !seen && !self.inner_accepts(*rest, member) {
                        extra.push(name);
                    }
                }
                if !extra.is_empty() {
                    self.fail(|| unexpected("Unevaluated properties", extra.into_iter(), "'"));
                }
            }
            (Check::UnevaluatedItems(rest), Value::Array(items)) => {
                let mut seen = vec![false; items.len()];
                self.mark_items(node, true, value, &mut seen);
                let mut extra = Vec::new();
                for (item, seen) in items.iter().zip(seen) {
                    if !seen && !self.inner_accepts(*rest, item) {
                        extra.push(item);
                    }
                }
                if !extra.is_empty() {
                    self.fail(|| unexpected("Unevaluated items", extra.into_iter(), "'"));
                }
            }
            _ => {}
        }
    }

    fn missing(&mut self, object: &Map<String, Value>, names: &[&str]) {
        for name in names {
            if self.is_done() {
                return;
            }
            if !object.contains_key(*name) {
                self.fail(|| format!("{} is a required property", Value::from(*name)));
            }
        }
    }

    fn elements(&mut self, node: NodeId, items: &[Value], skip: usize) {
        for (index, item) in items.iter().enumerate().skip(skip) {
            if self.is_done() {
                return;
            }
            self.inner(node, item, index);
        }
    }

    fn closed(
        &mut self,
        properties: &Properties,
        patterns: &[(PatternId, NodeId)],
        rest: Option<NodeId>,
        object: &Map<String, Value>,
    ) {
        let mut extra = Vec::new();
        for (name, member) in object {
            if self.is_done() {
                return;
            }
            let declared = properties.get(name);
            if let Some(node) = declared {
                self.inner(node, member, Step(name));
            }
            if self.pattern_properties(patterns, name, member) || declared.is_some() {
                continue;
            }
            match rest {
                Some(node) => self.inner(node, member, Step(name)),
                None => extra.push(name),
            }
            if self.is_single && !extra.is_empty() {
                break;
            }
        }
        if !extra.is_empty() {
            self.fail(|| unexpected("Additional properties", extra.into_iter(), "'"));
        }
    }

    /// Checks a member against the schema of each pattern that matches its name, and answers
    /// whether there is one.
    fn pattern_properties(
        &mut self,
        rows: &[(PatternId, NodeId)],
        name: &str,
        member: &Value,
    ) -> bool {
        let mut is_known = false;
        for (pattern, node) in rows {
            if self.is_done() {
                break;
            }
            if self.matches(*pattern, name) {
                is_known = true;
                self.inner(*node, member, Step(name));
            }
        }
        is_known
    }

    fn contains(&mut self, node: NodeId, limits: Limits, items: &[Value], value: &Value) {
        let wrong_count = |more: &str, limit| {
            let size = wrong_size(value, Size::Items, limit, "", more);
            format!("{size} valid under the given schema")
        };
        let mut count = 0;
        for item in items {
            if !self.inner_accepts(node, item) {
                continue;
            }
            count += 1;
            match limits.most {
                Some(most) if count > most => return self.fail(|| wrong_count("more", most)),
                None if count >= limits.least.unwrap_or(1) => return,
                _ => {}
            }
        }
        match limits.least {
            Some(least) if count < least => self.fail(|| wrong_count("less", least)),
            None if count == 0 => {
                self.fail(|| format!("None of {value} are valid under the given schema"));
            }
            _ => {}
        }
    }

    /// Starts to look at what the schema of `node` looks at, unless that is going on already.
    fn enter_reach(&mut self, node: NodeId, part: Part) -> Option<&'c Reach<'c>> {
        let compiled = self.compiled;
        let reach = compiled.nodes[node as usize].reach[part as usize].as_deref()?;
        let mark = (node, self.value);
        if self.marks.contains(&mark) || self.depth >= MAX_DEPTH {
            return None;
        }
        self.marks.push(mark);
        self.depth += 1;
        Some(reach)
    }

    fn leave_reach(&mut self) {
        self.depth -= 1;
        self.marks.pop();
    }

    /// Whether a part of a schema has to hold before what it looks at counts. Below the top the
    /// schema around the part holds, and with it the part. When only the answer counts, a part
    /// that does not hold decides it anyway.
    fn is_part_checked(&self, is_top: bool) -> bool {
        is_top && !self.is_quiet
    }

    /// Marks the members of `value` that the schema of `node` looks at.
    ///
    /// `is_top` is for the schema whose `unevaluatedProperties` asks, which leaves that keyword
    /// out. What it refers to counts only when it holds, see [`Self::is_part_checked`].
    fn mark_members(&mut self, node: NodeId, is_top: bool, value: &Value, seen: &mut [bool]) {
        let Value::Object(object) = value else { return };
        let Some(reach) = self.enter_reach(node, Part::Member) else {
            return;
        };
        let is_checked = self.is_part_checked(is_top);
        for link in &reach.links {
            if !is_checked || self.passes(|run| run.link(*link, value)) {
                self.mark_members(link.node, false, value, seen);
            }
        }
        for (name, seen) in object.keys().zip(&mut *seen) {
            *seen = *seen
                || reach.has_additional
                || reach.names.contains(name.as_str())
                || reach.patterns.iter().any(|p| self.matches(*p, name));
        }
        if let Some(rest) = reach.unevaluated.filter(|_| !is_top) {
            for (member, seen) in object.values().zip(&mut *seen) {
                *seen = *seen || self.inner_accepts(rest, member);
            }
        }
        for (name, node) in &reach.dependent {
            if object.contains_key(*name) && (!is_checked || self.accepts(*node, value)) {
                self.mark_members(*node, false, value, seen);
            }
        }
        for node in self.valid_branches(reach, is_checked, value) {
            self.mark_members(node, false, value, seen);
        }
        self.leave_reach();
    }

    /// The same for the elements of an array.
    fn mark_items(&mut self, node: NodeId, is_top: bool, value: &Value, seen: &mut [bool]) {
        let Value::Array(items) = value else { return };
        let Some(reach) = self.enter_reach(node, Part::Item) else {
            return;
        };
        let is_checked = self.is_part_checked(is_top);
        for link in &reach.links {
            if !is_checked || self.passes(|run| run.link(*link, value)) {
                self.mark_items(link.node, false, value, seen);
            }
        }
        let rest = reach.unevaluated.filter(|_| !is_top);
        for (index, (item, seen)) in items.iter().zip(&mut *seen).enumerate() {
            let schemas = [reach.contains, rest];
            *seen = *seen
                || index < reach.items
                || schemas
                    .into_iter()
                    .flatten()
                    .any(|node| self.inner_accepts(node, item));
        }
        for node in self.valid_branches(reach, is_checked, value) {
            self.mark_items(node, false, value, seen);
        }
        self.leave_reach();
    }

    /// The schemas in `if`, `allOf`, `anyOf` and `oneOf` that hold for `value` and so look at its
    /// parts.
    fn valid_branches(&mut self, reach: &Reach, is_checked: bool, value: &Value) -> Vec<NodeId> {
        let mut valid = Vec::new();
        if let Some(condition) = reach.condition {
            let holds = self.accepts(condition, value);
            let next = if holds { reach.then } else { reach.otherwise };
            valid.extend(holds.then_some(condition));
            valid.extend(next.filter(|node| !is_checked || self.accepts(*node, value)));
        }
        let branches = reach.all_of.iter().chain(&reach.any_of).copied();
        valid.extend(branches.filter(|node| self.accepts(*node, value)));
        let before = valid.len();
        valid.extend(
            reach
                .one_of
                .iter()
                .filter(|node| self.accepts(**node, value)),
        );
        if valid.len() != before + 1 {
            valid.truncate(before);
        }
        valid
    }
}

/// A member name as a step of a JSON pointer.
struct Step<'a>(&'a str);

impl std::fmt::Display for Step<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for c in self.0.chars() {
            match c {
                '~' => f.write_str("~0")?,
                '/' => f.write_str("~1")?,
                c => f.write_char(c)?,
            }
        }
        Ok(())
    }
}

/// The types of `value`, one bit for each of [`TYPES`].
fn types_of(value: &Value, is_draft4: bool) -> u8 {
    match value {
        Value::Null => 1,
        Value::Bool(_) => 1 << 1,
        Value::Number(number) => 1 << 3 | u8::from(is_integer(number, is_draft4)) << 2,
        Value::String(_) => 1 << 4,
        Value::Array(_) => 1 << 5,
        Value::Object(_) => 1 << 6,
    }
}

fn size_of(what: Size, value: &Value) -> Option<u64> {
    let size = match (what, value) {
        (Size::Length, Value::String(text)) => text.chars().count(),
        (Size::Items, Value::Array(items)) => items.len(),
        (Size::Properties, Value::Object(object)) => object.len(),
        _ => return None,
    };
    Some(size as u64)
}

fn wrong_type(allowed: u8, is_list: bool, value: &Value) -> String {
    let names = TYPES.iter().enumerate();
    let names = names.filter(|(bit, _)| allowed & 1 << bit != 0);
    let names: Vec<String> = names.map(|(_, name)| format!(r#""{name}""#)).collect();
    let plural = if is_list { "s" } else { "" };
    format!("{value} is not of type{plural} {}", names.join(", "))
}

fn wrong_size(value: &Value, what: Size, limit: u64, length: &str, count: &str) -> String {
    let is_one = limit == 1;
    match what {
        Size::Length => {
            let plural = if is_one { "" } else { "s" };
            format!("{value} is {length} than {limit} character{plural}")
        }
        Size::Items => {
            let plural = if is_one { "" } else { "s" };
            format!("{value} has {count} than {limit} item{plural}")
        }
        Size::Properties => {
            let plural = if is_one { "y" } else { "ies" };
            format!("{value} has {count} than {limit} propert{plural}")
        }
    }
}

fn no_option(options: &[Value], value: &Value) -> String {
    let (last, others) = match options {
        [] => return format!(r#"Empty "enum" does not allow {value}"#),
        [first, second, _, _, ..] => {
            let count = options.len() - 2;
            return format!("{value} is not one of {first}, {second} or {count} other candidates");
        }
        [others @ .., last] => (last, others),
    };
    let others: Vec<String> = others.iter().map(Value::to_string).collect();
    match others.join(", ").as_str() {
        "" => format!("{value} is not one of {last}"),
        others => format!("{value} is not one of {others} or {last}"),
    }
}

fn no_branch(value: &Value, how: &str, keyword: &str) -> String {
    format!("{value} is {how} of the schemas listed in the '{keyword}' keyword")
}

/// `Additional properties are not allowed ('a', 'b' were unexpected)`
fn unexpected(
    what: &str,
    extra: impl ExactSizeIterator<Item = impl std::fmt::Display>,
    quote: &str,
) -> String {
    let verb = if extra.len() == 1 { "was" } else { "were" };
    let extra: Vec<String> = extra.map(|item| format!("{quote}{item}{quote}")).collect();
    let extra = extra.join(", ");
    format!("{what} are not allowed ({extra} {verb} unexpected)")
}
