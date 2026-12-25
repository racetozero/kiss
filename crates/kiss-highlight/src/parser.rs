//! Parses lines of code: keeps a stack of contexts, finds the next match of their patterns, and
//! notes how the scopes change.
//!
//! `syntect` searches the rest of a line once for each pattern of a context. Here, all patterns
//! that apply in a state form a plan, and one pass over the line tries at each character only
//! those that can start there.

use crate::charset::{END, Interner, byte_at, byte_before, is_ascii_word, width};
use crate::matcher::Tried;
use crate::span::Span;

use crate::regexes::Regexes;
use crate::styles::Change;
use crate::syntax::{Clear, Context, Item, NONE, Operation, Rule, Syntaxes};
use crate::table::{COLUMNS, Map, Table, byte_of, column};

/// What stays the same between blocks of code: decoded syntaxes, compiled patterns and plans.
pub struct Parser {
    pub syntaxes: Syntaxes,
    pub plans: Vec<Plan>,
    /// Plans for a context together with prototypes or saved texts; see `plan_for`.
    plan_ids: Map<Vec<u32>, u32>,
    /// Texts of the groups 0 to 9 of matches that opened a context with back-references.
    saved: Interner<Vec<String>>,
    /// Patterns with such texts put in.
    filled: Map<String, u32>,
    /// How the scopes change in the current line, and at which bytes.
    pub changes: Vec<(u32, Change)>,
    /// What syntect remembers about searches in the current line; see `search_exactly`.
    searched: Map<u32, Vec<u32>>,
    /// Rules that Oniguruma gave up on in the current line.
    dead: Vec<u32>,
    /// Always search as syntect does.
    #[cfg(test)]
    pub exactly: bool,
}

/// A pattern in a plan.
#[derive(Clone, Copy)]
struct Entry {
    rule: u32,
    regex: u32,
    from_prototype: bool,
    saved: u32,
}

/// All patterns to try for one state of the parser, in order, with the ones worth trying listed
/// for each kind of place in a line.
#[cfg_attr(test, derive(Clone))]
pub struct Plan {
    entries: Vec<Entry>,
    /// Numbers of entries, by the kind of place ([`SITES`]) and the next character.
    table: Table,

    /// Some pattern uses `\G`, so the place where a search starts matters.
    anchored: bool,
}

/// Kinds of places in a line, by the character before: none, an ASCII character that is not part
/// of a word, one that is, or a wide character. For each, a byte that stands for all of them.
const SITES: [u8; 4] = [END, b' ', b'a', u8::MAX];

#[inline]
fn site(before: u8) -> usize {
    match before {
        ..END => 1 + usize::from(is_ascii_word(before)),
        END => 0,
        _ => 3,
    }
}

/// An open context.
#[derive(Clone, Copy)]
struct Level {
    context: u32,
    /// Contexts whose patterns apply here and above, in [`State::prototypes`].
    prototypes: Span,
    saved: u32,
    /// The plan for this level on top of the stack, when prototypes from level `plan_from` apply.
    plan: u32,
    plan_from: u32,
}

/// The state between two lines of one block of code.
pub struct State {
    levels: Vec<Level>,
    prototypes: Vec<u32>,
    /// Heights of the stack where a match came from a prototype. Prototypes below the last one do
    /// not apply.
    prototype_floors: Vec<u32>,
    is_first_line: bool,
}

struct Found {
    entry: Entry,
    start: usize,
    end: usize,
    loops: bool,
}

/// Why a line is not parsed to its end.
enum Stop {
    FullStack,
    /// The definitions name a syntax that does not exist.
    NoSuchSyntax,
}

/// syntect stops to push contexts at this height.
const HIGHEST: usize = 100;

impl Parser {
    pub fn new() -> Parser {
        Parser {
            syntaxes: Syntaxes::new(),
            plans: Vec::new(),
            plan_ids: Map::default(),
            saved: Interner::default(),
            filled: Map::default(),
            changes: Vec::new(),
            searched: Map::default(),
            dead: Vec::new(),
            #[cfg(test)]
            exactly: false,
        }
    }

    pub fn start(&mut self, syntax: u32) -> State {
        State {
            levels: vec![Level {
                context: self.syntaxes.start(syntax),
                prototypes: Span::default(),
                saved: NONE,
                plan: NONE,
                plan_from: 0,
            }],
            prototypes: Vec::new(),
            prototype_floors: Vec::new(),
            is_first_line: true,
        }
    }

    /// Parses `text`, one line with its newline, and leaves the changes of scope in `changes`.
    /// Returns `None` where the definitions name a syntax that does not exist.
    pub fn parse_line(&mut self, state: &mut State, text: &str) -> Option<()> {
        #[cfg(test)]
        if self.exactly {
            return self.parse_with(state, text, true).ok();
        }
        if state.levels.len() < HIGHEST {
            let levels = state.levels.clone();
            let floors = state.prototype_floors.clone();
            let is_first_line = state.is_first_line;
            match self.parse_with(state, text, false) {
                Err(Stop::FullStack) => {}
                result => return result.ok(),
            }
            // What matches now depends on the searches made before, so start over and keep track of
            // them.
            state.levels = levels;
            state.prototype_floors = floors;
            state.is_first_line = is_first_line;
        }
        self.parse_with(state, text, true).ok()
    }

    /// Does the work of `parse_line`. A full stack stops it only if `exactly` is false.
    fn parse_with(&mut self, state: &mut State, text: &str, exactly: bool) -> Result<(), Stop> {
        self.changes.clear();
        self.searched.clear();
        self.dead.clear();
        if std::mem::take(&mut state.is_first_line) {
            let context = self.syntaxes.contexts[state.levels[0].context as usize];
            if let Some(&scope) = self.syntaxes.numbers[context.content.range()].first() {
                self.changes.push((0, Change::Push(scope)));
            }
        }
        let mut at = 0;
        // Where a push took no text, and how high the stack was after it. A pop that takes no text
        // there would undo it and never end.
        let mut pushed = (0, 0);
        loop {
            let height = state.levels.len();
            if !exactly && height >= HIGHEST {
                return Err(Stop::FullStack);
            }
            let floors = &mut state.prototype_floors;
            while floors.last().is_some_and(|&floor| floor as usize >= height) {
                floors.pop();
            }
            let may_loop = pushed == (at, height);
            let plan = self.plan_for(state).ok_or(Stop::NoSuchSyntax)?;
            let found = if exactly || self.plans[plan as usize].anchored {
                self.search_exactly(plan, text, at, may_loop, height)
            } else {
                self.scan(plan, text, at, may_loop)
            };
            let Some(found) = found else {
                return Ok(());
            };
            if found.loops {
                at += width(byte_at(text, at));
                if at >= text.len() {
                    return Ok(());
                }
                continue;
            }
            let rule = self.syntaxes.rules[found.entry.rule as usize];
            if found.end <= at && matches!(rule.operation, Operation::Push(_)) {
                pushed = (found.end, height + 1);
            }
            at = found.end;
            if found.entry.from_prototype {
                state.prototype_floors.push(height as u32);
            }
            self.apply(state, text, &rule, &found)
                .ok_or(Stop::NoSuchSyntax)?;
        }
    }

    /// Finds the earliest match at or after `from`, and among matches at one place the first in
    /// order. Its groups are then in the matcher.
    fn scan(&mut self, plan: u32, text: &str, from: usize, may_loop: bool) -> Option<Found> {
        let plan = &mut self.plans[plan as usize];
        // Entries whose matches the rest of the line cannot use.
        let mut idle = Vec::new();
        let mut looping = None;
        let mut at = from;
        let mut place = site(byte_before(text, at));
        loop {
            let byte = byte_at(text, at);
            let cell = place * COLUMNS + column(byte);
            let mut next = match plan.table.list(cell) {
                Some(list) => list,
                None => plan.fill_cell(&mut self.syntaxes.regexes, cell),
            };
            while let Some(number) = plan.table.number(next) {
                next += 1;
                let entry = plan.entries[usize::from(number)];
                if idle.contains(&number) || self.dead.contains(&entry.rule) {
                    continue;
                }
                let regexes = &mut self.syntaxes.regexes;
                match regexes.try_at(entry.regex, text, from, at) {
                    Tried::Matches => {}
                    Tried::Fails => continue,
                    Tried::GaveUp => {
                        self.dead.push(entry.rule);
                        continue;
                    }
                }
                let end = regexes.matcher.end();
                let found = Found {
                    entry,
                    start: at,
                    end,
                    loops: false,
                };
                match self.syntaxes.rules[entry.rule as usize].operation {
                    // Such a match does nothing, and syntect then ignores the later ones.
                    Operation::Stay if end == at => idle.push(number),
                    Operation::Pop if may_loop && end <= from => {
                        looping = Some(Found {
                            loops: true,
                            ..found
                        });
                    }
                    _ => return Some(found),
                }
            }
            if looping.is_some() || at >= text.len() {
                return looping;
            }
            // The first byte of a wide character is as good as its last one.
            place = site(byte);
            at += width(byte);
        }
    }

    /// Does what `scan` does in syntect's own way: one search per pattern to the end of the line,
    /// each result kept until the parser has passed it. That shows in two cases: a pattern with
    /// `\G` that fails once stays without a match for the whole line, and with a full stack only a
    /// push that was found earlier still ends the line.
    fn search_exactly(
        &mut self,
        plan: u32,
        text: &str,
        from: usize,
        may_loop: bool,
        height: usize,
    ) -> Option<Found> {
        let mut best: Option<(Found, Vec<u32>)> = None;
        for &entry in &self.plans[plan as usize].entries {
            let rule = &self.syntaxes.rules[entry.rule as usize];
            let keeps = !rule.has_backrefs || entry.saved == NONE;
            // An empty list stands for "no match in the rest of the line".
            let mut groups = Vec::new();
            if keeps && let Some(known) = self.searched.get(&entry.rule) {
                match known.first() {
                    None => continue,
                    Some(&start) if start as usize >= from => groups.clone_from(known),
                    Some(_) => {}
                }
            }
            if groups.is_empty() {
                if !self.syntaxes.regexes.search(entry.regex, text, from) {
                    if keeps {
                        self.searched.insert(entry.rule, groups);
                    }
                    continue;
                }
                groups.extend_from_slice(self.syntaxes.regexes.matcher.places());
                let is_useful = match rule.operation {
                    Operation::Stay => groups[0] != groups[1],
                    Operation::Push(_) => height < HIGHEST,
                    Operation::Pop | Operation::Set(_) => true,
                };
                if !is_useful {
                    continue;
                }
                if keeps {
                    self.searched.insert(entry.rule, groups.clone());
                }
            }
            let (start, end) = (groups[0] as usize, groups[1] as usize);
            if let Some((best, _)) = &best
                && (start > best.start || start == best.start && !best.loops)
            {
                continue;
            }
            if height >= HIGHEST && matches!(rule.operation, Operation::Push(_)) {
                return None;
            }
            let loops = may_loop && end <= from && matches!(rule.operation, Operation::Pop);
            let found = Found {
                entry,
                start,
                end,
                loops,
            };
            best = Some((found, groups));
            if start == from && !loops {
                break;
            }
        }
        let (found, groups) = best?;
        if !found.loops {
            self.syntaxes.regexes.matcher.restore(&groups);
        }
        Some(found)
    }

    /// The plan for the top of the stack.
    fn plan_for(&mut self, state: &mut State) -> Option<u32> {
        let floor = state.prototype_floors.last().copied().unwrap_or(0);
        let (top, below) = state.levels.split_last_mut()?;
        if top.plan != NONE && top.plan_from == floor {
            return Some(top.plan);
        }
        // Pairs of a prototype and its saved texts.
        let mut prototypes = Vec::new();
        for level in below.iter().chain([&*top]).skip(floor as usize) {
            for &context in &state.prototypes[level.prototypes.range()] {
                prototypes.extend([context, level.saved]);
            }
        }
        let is_plain = prototypes.is_empty() && top.saved == NONE;
        let known = if is_plain {
            let plan = self.syntaxes.contexts[top.context as usize].plan;
            (plan != NONE).then_some(plan)
        } else {
            prototypes.extend([top.context, top.saved]);
            self.plan_ids.get(&prototypes).copied()
        };
        let plan = match known {
            Some(plan) => plan,
            None => {
                let others = prototypes.len().saturating_sub(2);
                let plan = self.new_plan(&prototypes[..others], top.context, top.saved)?;
                if is_plain {
                    self.syntaxes.contexts[top.context as usize].plan = plan;
                } else {
                    self.plan_ids.insert(prototypes, plan);
                }
                plan
            }
        };
        top.plan = plan;
        top.plan_from = floor;
        Some(plan)
    }

    fn new_plan(&mut self, prototypes: &[u32], context: u32, saved: u32) -> Option<u32> {
        let mut entries = Vec::new();
        for &[context, saved] in prototypes.as_chunks().0 {
            self.collect(&mut entries, context, saved, true)?;
        }
        if let Some(prototype) = self.syntaxes.contexts[context as usize].prototype {
            let prototype = self.syntaxes.context(prototype)?;
            self.collect(&mut entries, prototype, NONE, false)?;
        }
        self.collect(&mut entries, context, saved, false)?;
        let regexes = &mut self.syntaxes.regexes;
        let anchored = |entry: &Entry| regexes.outline(entry.regex).anchored_to_search;
        self.plans.push(Plan {
            anchored: entries.iter().any(anchored),
            entries,
            table: Table::new(SITES.len() * COLUMNS),
        });
        Some(self.plans.len() as u32 - 1)
    }

    /// Adds the patterns of `context` and of what it includes.
    fn collect(
        &mut self,
        entries: &mut Vec<Entry>,
        context: u32,
        saved: u32,
        from_prototype: bool,
    ) -> Option<()> {
        for item in self.syntaxes.contexts[context as usize].items.range() {
            match self.syntaxes.items[item] {
                Item::Include(reference) => {
                    let context = self.syntaxes.context(reference)?;
                    self.collect(entries, context, saved, from_prototype)?;
                }
                Item::Match(rule) => {
                    entries.push(Entry {
                        rule,
                        regex: self.regex_for(rule, saved),
                        from_prototype,
                        saved,
                    });
                }
            }
        }
        Some(())
    }

    /// The pattern of `rule`, with the texts `saved` put in for its back-references.
    fn regex_for(&mut self, rule: u32, saved: u32) -> u32 {
        let rule = self.syntaxes.rules[rule as usize];
        let mut regex = rule.regex;
        if rule.has_backrefs && saved != NONE {
            let text = fill(self.syntaxes.regexes.text(regex), &self.saved[saved]);
            regex = match self.filled.get(&text) {
                Some(&regex) => return regex,
                None => self.syntaxes.regexes.add(&text),
            };
            self.filled.insert(text, regex);
        }
        if rule.has_backrefs || rule.captures.len > 0 || self.syntaxes.may_save_groups(&rule) {
            self.syntaxes.regexes.keep_groups(regex);
        }
        regex
    }

    /// Notes the scope changes of a match and changes the stack of contexts.
    fn apply(&mut self, state: &mut State, text: &str, rule: &Rule, found: &Found) -> Option<()> {
        let context = self.syntaxes.contexts[state.levels.last()?.context as usize];
        let (start, end) = (found.start as u32, found.end as u32);
        self.enter(&context, rule, start)?;
        self.push_scopes(rule.scopes, start);
        self.capture_scopes(rule.captures);
        self.pop_scopes(rule.scopes.len, end);
        self.leave(&context, rule, end)?;
        match rule.operation {
            Operation::Stay => {}
            Operation::Pop => {
                state.levels.pop();
            }
            Operation::Push(targets) => {
                self.push_contexts(state, text, rule, found, targets, Span::default())?;
            }
            Operation::Set(targets) => {
                // Prototypes stay until their level is popped, also when its context is replaced.
                let prototypes = state.levels.pop()?.prototypes;
                self.push_contexts(state, text, rule, found, targets, prototypes)?;
            }
        }
        // syntect fails when it finds the stack empty, which no syntax here brings about.
        (!state.levels.is_empty()).then_some(())
    }

    fn push_scopes(&mut self, scopes: Span, at: u32) {
        let scopes = self.syntaxes.numbers[scopes.range()].iter();
        self.changes
            .extend(scopes.map(|&scope| (at, Change::Push(scope))));
    }

    fn pop_scopes(&mut self, count: u32, at: u32) {
        if count > 0 {
            self.changes.push((at, Change::Pop(count)));
        }
    }

    /// Notes the scopes of groups, outer groups before inner ones and ends before starts.
    fn capture_scopes(&mut self, captures: Span) {
        let mut captures = &self.syntaxes.numbers[captures.range()];
        // By place, then by the length of the group from long to short; ends count as longest.
        let mut sorted: Vec<(u32, i64, Change)> = Vec::new();
        while let [group, count, rest @ ..] = captures {
            let (scopes, rest) = rest.split_at(*count as usize);
            captures = rest;
            if let Some((from, to)) = self.syntaxes.regexes.matcher.group(*group as usize)
                && from != to
            {
                let order = i64::from(from) - i64::from(to);
                sorted.extend(scopes.iter().map(|&s| (from, order, Change::Push(s))));
                sorted.push((to, i64::MIN, Change::Pop(*count)));
            }
        }
        sorted.sort_by_key(|&(at, order, _)| (at, order));
        let sorted = sorted.into_iter();
        self.changes
            .extend(sorted.map(|(at, _, change)| (at, change)));
    }

    /// Notes the scope changes before a match. `context` is the one it was found in.
    fn enter(&mut self, context: &Context, rule: &Rule, at: u32) -> Option<()> {
        let is_set = matches!(rule.operation, Operation::Set(_));
        match rule.operation {
            Operation::Stay => {}
            Operation::Pop => self.pop_scopes(context.content.len, at),
            Operation::Push(targets) | Operation::Set(targets) => {
                if is_set && context.clear != Clear::Nothing {
                    self.changes.push((at, Change::Restore));
                }
                for target in targets.range() {
                    let target = self.target(target)?;
                    if !is_set {
                        self.clear_scopes(target.clear, at);
                    }
                    self.push_scopes(target.meta, at);
                }
            }
        }
        Some(())
    }

    /// Notes the scope changes after a match.
    fn leave(&mut self, context: &Context, rule: &Rule, at: u32) -> Option<()> {
        let is_set = matches!(rule.operation, Operation::Set(_));
        match rule.operation {
            Operation::Stay => {}
            Operation::Pop => {
                self.pop_scopes(context.meta.len, at);
                if context.clear != Clear::Nothing {
                    self.changes.push((at, Change::Restore));
                }
            }
            Operation::Push(targets) | Operation::Set(targets) => {
                let mut count = 0;
                let mut again = false;
                if is_set {
                    count = context.content.len + context.meta.len;
                    again = count > 0;
                }
                for target in targets.range() {
                    let target = self.target(target)?;
                    count += target.meta.len;
                    again |= target.content.len > 0 || is_set && target.clear != Clear::Nothing;
                }
                if !again {
                    return Some(());
                }
                // Take the scopes back and add them again with those of the content between.
                self.pop_scopes(count, at);
                for target in targets.range() {
                    let target = self.target(target)?;
                    if is_set {
                        self.clear_scopes(target.clear, at);
                    }
                    self.push_scopes(target.meta, at);
                    self.push_scopes(target.content, at);
                }
            }
        }
        Some(())
    }

    /// The context that the reference at `place` of [`Syntaxes::numbers`] names.
    fn target(&mut self, place: usize) -> Option<Context> {
        let context = self.syntaxes.context(self.syntaxes.numbers[place])?;
        Some(self.syntaxes.contexts[context as usize])
    }

    fn clear_scopes(&mut self, clear: Clear, at: u32) {
        let count = match clear {
            Clear::Nothing => return,
            Clear::Top(count) => count,
            Clear::All => u32::MAX,
        };
        self.changes.push((at, Change::Clear(count)));
    }

    /// Opens the contexts `targets`. The first one gets the prototypes `kept`.
    fn push_contexts(
        &mut self,
        state: &mut State,
        text: &str,
        rule: &Rule,
        found: &Found,
        targets: Span,
        kept: Span,
    ) -> Option<()> {
        let mut texts = NONE;
        let mut prototypes = kept;
        for place in targets.range() {
            let is_last = place + 1 == targets.range().end;
            if is_last && let Some(extra) = rule.with_prototype {
                let extra = self.syntaxes.context(extra)?;
                let from = state.prototypes.len() as u32;
                state.prototypes.extend_from_within(prototypes.range());
                state.prototypes.push(extra);
                prototypes = Span::between(from, state.prototypes.len());
            }
            let context = self.syntaxes.context(self.syntaxes.numbers[place])?;
            let mut others = state.prototypes[prototypes.range()]
                .iter()
                .chain([&context]);
            let uses_backrefs =
                others.any(|&context| self.syntaxes.contexts[context as usize].uses_backrefs);
            if uses_backrefs && texts == NONE {
                texts = self.save(text, found);
            }
            state.levels.push(Level {
                context,
                prototypes: std::mem::take(&mut prototypes),
                saved: if uses_backrefs { texts } else { NONE },
                plan: NONE,
                plan_from: 0,
            });
        }
        Some(())
    }

    /// Keeps the texts of the groups of the current match and returns their number in `saved`.
    fn save(&mut self, text: &str, found: &Found) -> u32 {
        let regexes = &mut self.syntaxes.regexes;
        if !regexes.keeps_groups(found.entry.regex) {
            // The prototypes that need the groups were not known when the rule came into a plan.
            regexes.keep_groups(found.entry.regex);
            regexes.try_at(found.entry.regex, text, found.start, found.start);
        }
        let groups = (0..10).map_while(|number| regexes.matcher.text(number, text));
        let texts = groups.map(str::to_owned).collect();
        self.saved.id(texts)
    }
}

impl Plan {
    /// Lists the entries that the characters around a place do not rule out.
    fn fill_cell(&mut self, regexes: &mut Regexes, cell: usize) -> usize {
        let before = SITES[cell / COLUMNS];
        let next = byte_of(cell % COLUMNS);
        let entries = (0..).zip(&self.entries);
        let admitted =
            entries.filter(|(_, entry)| regexes.outline(entry.regex).admits(before, next));
        self.table.fill(cell, admitted.map(|(number, _)| number))
    }
}

/// Puts saved texts in for `\0` to `\9`, with the characters escaped that mean something in a
/// pattern.
fn fill(pattern: &str, saved: &[String]) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(digit @ '0'..='9') => {
                let text = saved.get(digit as usize - '0' as usize);
                for c in text.into_iter().flat_map(|text| text.chars()) {
                    if "\\.+*?()|[]{}^$#&-~".contains(c) {
                        out.push('\\');
                    }
                    out.push(c);
                }
            }
            other => {
                out.push(c);
                out.extend(other);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::COUNT;

    #[test]
    fn every_syntax_decodes_and_its_patterns_compile() {
        let mut parser = Parser::new();
        for syntax in 0..COUNT as u32 {
            parser.syntaxes.start(syntax);
        }
        assert_eq!(parser.syntaxes.contexts.len(), 12_939);
        assert_eq!(parser.syntaxes.rules.len(), 22_926);
        let texts = [" a", "b", "c", "d", "e"].map(str::to_owned).to_vec();
        let saved = parser.saved.id(texts);
        let mut broken = 0;
        for rule in 0..parser.syntaxes.rules.len() as u32 {
            let regex = parser.regex_for(rule, NONE);
            if parser.syntaxes.regexes.compile(regex).is_some() {
                continue;
            }
            // Only patterns that wait for the text of an earlier match may fail, as in Oniguruma.
            assert!(parser.syntaxes.rules[rule as usize].has_backrefs);
            let filled = parser.regex_for(rule, saved);
            assert!(parser.syntaxes.regexes.compile(filled).is_some());
            broken += 1;
        }
        assert!(broken > 0);
    }

    #[test]
    fn saved_texts_replace_back_references() {
        let saved = ["\\[]()bcde", "\\[]()", "b", "c", "d", "e"].map(str::to_owned);
        assert_eq!(
            fill(r"lol \\ \2 \1 '\9' \wz", &saved),
            r"lol \\ b \\\[\]\(\) '' \wz"
        );
    }
}
