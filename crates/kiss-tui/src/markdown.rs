//! Terminal Markdown renderer (streaming-friendly: render is pure text-in,
//! lines-out, so callers can re-render partial documents cheaply).

use crate::text::{ansi_sequence_end, display_width, osc8_target, strip_ansi, wrap_text};
use crate::theme::Theme;
use kiss_diagrams::{math_block, math_line, mermaid};
use kiss_highlight::Highlighter;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

const MAX_LINK_BYTES: usize = 2 * 1024;
const MIN_TABLE_COLUMN_WIDTH: usize = 3;
/// A grid row taller than this reads worse than a `Header: value` record.
const MAX_TABLE_ROW_LINES: usize = 4;

/// Shared by all renderers, because it keeps what the languages of earlier code blocks need.
static HIGHLIGHTER: LazyLock<Mutex<Highlighter>> = LazyLock::new(Mutex::default);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MermaidMode {
    Off,
    Final,
    #[default]
    Streaming,
}

pub struct MarkdownRenderer {
    theme: Theme,
    pub code_indent: String,
}

/// The rows of a document that grows, as an answer that is still coming in.
#[derive(Default)]
pub struct StreamingMarkdownCache {
    /// The start of the document whose rows are final.
    stable_source: String,
    /// The rows of `stable_source`, then those of the rest.
    rows: Vec<Arc<str>>,
    stable_rows: usize,
    /// The start of the line of a complete top-level block. No text from there on changes the
    /// blocks before it, so only the blocks after it are read again.
    boundary: usize,
    /// The end of the blocks before `boundary`, with the white space after them.
    before_boundary: usize,
    width: usize,
    mermaid_mode: MermaidMode,
}

impl StreamingMarkdownCache {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The rows of the last call of [`Self::render`].
    pub fn rows(&self) -> &[Arc<str>] {
        &self.rows
    }

    /// Render a growing Markdown document and reuse complete top-level blocks.
    pub fn render(
        &mut self,
        renderer: &MarkdownRenderer,
        markdown: &str,
        width: usize,
        mermaid_mode: MermaidMode,
    ) -> &[Arc<str>] {
        let appended = markdown.strip_prefix(self.stable_source.as_str());
        if appended.is_none() {
            self.boundary = 0;
            self.before_boundary = 0;
        }
        if contains_link_reference_definition(appended.unwrap_or(markdown)) {
            // A definition can change every block, so nothing is final.
            self.clear();
            self.append(renderer.render_with_state(markdown, width, true, mermaid_mode));
            return &self.rows;
        }
        let stable_end = self.stable_prefix_len(markdown);
        self.rows.truncate(self.stable_rows);
        if appended.is_none()
            || self.width != width
            || self.mermaid_mode != mermaid_mode
            || stable_end < self.stable_source.len()
        {
            self.stable_source.clear();
            self.rows.clear();
        }
        let segment = &markdown[self.stable_source.len()..stable_end];
        if !segment.is_empty() {
            self.append(renderer.render_with_state(segment, width, true, mermaid_mode));
            self.stable_source.push_str(segment);
        }
        self.stable_rows = self.rows.len();
        self.width = width;
        self.mermaid_mode = mermaid_mode;
        self.append(renderer.render_with_state(&markdown[stable_end..], width, true, mermaid_mode));
        &self.rows
    }

    /// Adds the rows of a block after a blank row.
    fn append(&mut self, block: Vec<String>) {
        if !self.rows.is_empty() && !block.is_empty() {
            self.rows.push(Arc::from(""));
        }
        self.rows.extend(block.into_iter().map(Arc::from));
    }

    /// The end of the last top-level block that a blank line follows, with the white space after it.
    /// `markdown` starts with the text of the last call up to `boundary`.
    fn stable_prefix_len(&mut self, markdown: &str) -> usize {
        let base = self.boundary;
        let bytes = markdown.as_bytes();
        let mut stable_end = self.before_boundary;
        let mut depth = 0usize;
        // The stable end of the block before the current one, if it has one. Indented code goes on
        // over blank lines, so text after it can still change it.
        let mut previous = None;
        let mut boundary = None;
        let mut is_indented_code = false;
        for (event, range) in
            Parser::new_ext(&markdown[base..], MARKDOWN_OPTIONS).into_offset_iter()
        {
            let (start, end) = (base + range.start, base + range.end);
            match event {
                Event::Start(tag) => {
                    if depth == 0 {
                        is_indented_code = matches!(tag, Tag::CodeBlock(CodeBlockKind::Indented));
                        boundary = previous.filter(|previous_end| start <= *previous_end).map(
                            |previous_end| {
                                let line = markdown[..start].rfind('\n').map_or(0, |at| at + 1);
                                (line, previous_end)
                            },
                        );
                    }
                    depth += 1;
                }
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    if depth > 0 {
                        continue;
                    }
                    previous = None;
                    let before = bytes[..end].iter().rev().take_while(|byte| **byte == b'\n');
                    let after = bytes[end..]
                        .iter()
                        .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'));
                    let line_feeds =
                        before.count() + after.clone().filter(|byte| **byte == b'\n').count();
                    if line_feeds >= 2 {
                        stable_end = end + after.count();
                        previous = (!is_indented_code).then_some(stable_end);
                        if let Some((line, end)) = boundary {
                            self.boundary = line;
                            self.before_boundary = end;
                        }
                    }
                }
                _ if depth == 0 => previous = None,
                _ => {}
            }
        }
        stable_end
    }
}

fn contains_link_reference_definition(markdown: &str) -> bool {
    markdown.lines().any(|original| {
        let line = original.trim_start_matches(' ');
        let indent = original.len().saturating_sub(line.len());
        indent <= 3
            && line
                .strip_prefix('[')
                .and_then(|rest| rest.find("]:").map(|end| &rest[..end]))
                .is_some_and(|label| !label.is_empty())
    })
}

/// The Markdown dialect kiss renders. Block boundaries must be found with
/// the same options, or a block can be split where the renderer joins it.
const MARKDOWN_OPTIONS: Options = Options::ENABLE_STRIKETHROUGH
    .union(Options::ENABLE_TABLES)
    .union(Options::ENABLE_MATH);

/// Escape the opening `$` of inline math whose closing `$` is followed by a
/// digit, as in `a **$10 cap**, but only **$1**`. Pandoc reads such dollars as
/// currency; pulldown-cmark pairs them as math and mangles the text between.
/// Each fix frees the old closing `$` to pair again, so parse until none remain.
fn escape_currency_dollars(markdown: &str) -> Cow<'_, str> {
    let mut source = Cow::Borrowed(markdown);
    if !markdown.contains('$') {
        return source;
    }
    loop {
        let opener = Parser::new_ext(&source, MARKDOWN_OPTIONS)
            .into_offset_iter()
            .find_map(|(event, range)| {
                (matches!(event, Event::InlineMath(_))
                    && source
                        .as_bytes()
                        .get(range.end)
                        .is_some_and(u8::is_ascii_digit))
                .then_some(range.start)
            });
        let Some(opener) = opener else {
            return source;
        };
        source.to_mut().insert(opener, '\\');
    }
}

impl MarkdownRenderer {
    pub fn new(theme: Theme) -> Self {
        MarkdownRenderer {
            theme,
            code_indent: "  ".into(),
        }
    }

    pub fn render(&self, markdown: &str, width: usize) -> Vec<String> {
        self.render_with_state(markdown, width, false, MermaidMode::Streaming)
    }

    pub fn render_with_state(
        &self,
        markdown: &str,
        width: usize,
        is_streaming: bool,
        mermaid_mode: MermaidMode,
    ) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let markdown = escape_currency_dollars(markdown);
        let parser = Parser::new_ext(&markdown, MARKDOWN_OPTIONS);

        let mut current = String::new();
        let mut has_bare_url = false;
        let mut styles: Vec<&'static str> = Vec::new();
        let mut links: Vec<bool> = Vec::new();
        let mut list_stack: Vec<Option<u64>> = Vec::new();
        let mut in_code_block = false;
        let mut code_buffer = String::new();
        let mut code_language: Option<String> = None;
        let mut quote_depth = 0usize;
        let mut in_table = false;
        let mut table_row: Vec<String> = Vec::new();
        let mut table_rows: Vec<Vec<String>> = Vec::new();
        let mut table_alignments: Vec<Alignment> = Vec::new();
        let mut heading: Option<HeadingLevel> = None;

        let flush = |current: &mut String,
                     has_bare_url: &mut bool,
                     out: &mut Vec<String>,
                     quote_depth: usize,
                     width: usize,
                     theme: &Theme| {
            if current.is_empty() {
                return;
            }
            let prefix = if quote_depth > 0 {
                theme.fg("mdQuote", &"│ ".repeat(quote_depth))
            } else {
                String::new()
            };
            let prefix_width = 2 * quote_depth;
            let linked = if *has_bare_url {
                linkify_bare_urls(current, theme, false)
            } else {
                Cow::Borrowed(current.as_str())
            };
            for line in wrap_text(&linked, width.saturating_sub(prefix_width).max(10)) {
                out.push(format!("{prefix}{line}"));
            }
            current.clear();
            *has_bare_url = false;
        };

        for event in parser {
            match event {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        flush(
                            &mut current,
                            &mut has_bare_url,
                            &mut out,
                            quote_depth,
                            width,
                            &self.theme,
                        );
                        if !out.is_empty() {
                            out.push(String::new());
                        }
                        heading = Some(level);
                    }
                    Tag::Paragraph => {
                        if !out.is_empty() && !in_table {
                            out.push(String::new());
                        }
                    }
                    Tag::Strong => {
                        current.push_str("\x1b[1m");
                        styles.push("\x1b[1m");
                    }
                    Tag::Emphasis => {
                        current.push_str("\x1b[3m");
                        styles.push("\x1b[3m");
                    }
                    Tag::Strikethrough => {
                        current.push_str("\x1b[9m");
                        styles.push("\x1b[9m");
                    }
                    Tag::CodeBlock(kind) => {
                        flush(
                            &mut current,
                            &mut has_bare_url,
                            &mut out,
                            quote_depth,
                            width,
                            &self.theme,
                        );
                        if !out.is_empty() {
                            out.push(String::new());
                        }
                        in_code_block = true;
                        code_buffer.clear();
                        code_language = match kind {
                            CodeBlockKind::Fenced(info) => info
                                .split_whitespace()
                                .next()
                                .filter(|language| !language.is_empty())
                                .map(|language| language.to_ascii_lowercase()),
                            CodeBlockKind::Indented => None,
                        };
                    }
                    Tag::List(start) => {
                        if list_stack.is_empty() && !out.is_empty() {
                            out.push(String::new());
                        }
                        list_stack.push(start);
                    }
                    Tag::Item => {
                        flush(
                            &mut current,
                            &mut has_bare_url,
                            &mut out,
                            quote_depth,
                            width,
                            &self.theme,
                        );
                        let depth = list_stack.len().saturating_sub(1);
                        let marker = match list_stack.last_mut() {
                            Some(Some(n)) => {
                                let m = format!("{n}. ");
                                *list_stack.last_mut().unwrap() = Some(*n + 1);
                                m
                            }
                            _ => "• ".to_string(),
                        };
                        current.push_str(&"  ".repeat(depth));
                        current.push_str(&self.theme.fg("accent", &marker));
                    }
                    Tag::BlockQuote(_) => {
                        flush(
                            &mut current,
                            &mut has_bare_url,
                            &mut out,
                            quote_depth,
                            width,
                            &self.theme,
                        );
                        quote_depth += 1;
                    }
                    Tag::Link { dest_url, .. } => {
                        let target = terminal_link_target(&dest_url);
                        if let Some(target) = target {
                            current.push_str("\x1b]8;;");
                            current.push_str(target);
                            current.push_str("\x1b\\");
                        }
                        current.push_str(&self.theme.color("mdLink").fg_code());
                        current.push_str("\x1b[4m");
                        styles.push("\x1b[4m");
                        links.push(target.is_some());
                    }
                    Tag::Table(alignments) => {
                        flush(
                            &mut current,
                            &mut has_bare_url,
                            &mut out,
                            quote_depth,
                            width,
                            &self.theme,
                        );
                        if !out.is_empty() {
                            out.push(String::new());
                        }
                        in_table = true;
                        table_rows.clear();
                        table_alignments = alignments;
                    }
                    Tag::TableRow | Tag::TableHead => table_row.clear(),
                    Tag::TableCell => {
                        current.clear();
                        has_bare_url = false;
                    }
                    _ => {}
                },
                Event::End(tag) => match tag {
                    TagEnd::Heading(_) => {
                        let level = heading.take().unwrap_or(HeadingLevel::H3);
                        let hashes = "#".repeat(level as usize);
                        let linked = if has_bare_url {
                            linkify_bare_urls(&current, &self.theme, true)
                        } else {
                            Cow::Borrowed(current.as_str())
                        };
                        let text = format!("{hashes} {linked}");
                        out.push(self.theme.fg("mdHeading", &self.theme.bold(&text)));
                        current.clear();
                        has_bare_url = false;
                    }
                    TagEnd::Paragraph => flush(
                        &mut current,
                        &mut has_bare_url,
                        &mut out,
                        quote_depth,
                        width,
                        &self.theme,
                    ),
                    TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                        styles.pop();
                        current.push_str("\x1b[22m\x1b[23m\x1b[29m");
                        for s in &styles {
                            current.push_str(s);
                        }
                    }
                    TagEnd::CodeBlock => {
                        in_code_block = false;
                        out.extend(self.render_code_block(
                            &code_buffer,
                            code_language.as_deref(),
                            width,
                            is_streaming,
                            mermaid_mode,
                            true,
                        ));
                        code_language = None;
                    }
                    TagEnd::List(_) => {
                        flush(
                            &mut current,
                            &mut has_bare_url,
                            &mut out,
                            quote_depth,
                            width,
                            &self.theme,
                        );
                        list_stack.pop();
                    }
                    TagEnd::Item => flush(
                        &mut current,
                        &mut has_bare_url,
                        &mut out,
                        quote_depth,
                        width,
                        &self.theme,
                    ),
                    TagEnd::BlockQuote(_) => {
                        flush(
                            &mut current,
                            &mut has_bare_url,
                            &mut out,
                            quote_depth,
                            width,
                            &self.theme,
                        );
                        quote_depth = quote_depth.saturating_sub(1);
                    }
                    TagEnd::Link => {
                        styles.pop();
                        current.push_str("\x1b[24m\x1b[39m");
                        if links.pop().unwrap_or(false) {
                            current.push_str("\x1b]8;;\x1b\\");
                        }
                        if heading.is_some() {
                            current.push_str(&self.theme.color("mdHeading").fg_code());
                        }
                    }
                    TagEnd::TableCell => {
                        table_row.push(if has_bare_url {
                            linkify_bare_urls(&current, &self.theme, false).into_owned()
                        } else {
                            current.clone()
                        });
                        current.clear();
                        has_bare_url = false;
                    }
                    TagEnd::TableRow | TagEnd::TableHead => {
                        table_rows.push(table_row.clone());
                        table_row.clear();
                    }
                    TagEnd::Table => {
                        in_table = false;
                        out.extend(self.render_table(&table_rows, &table_alignments, width));
                        table_rows.clear();
                    }
                    _ => {}
                },
                Event::Text(text) => {
                    if in_code_block {
                        code_buffer.push_str(&text);
                    } else {
                        if links.is_empty() && contains_web_prefix(&text) {
                            has_bare_url = true;
                        }
                        current.push_str(&text);
                    }
                }
                Event::Code(code) => {
                    current.push_str(&self.theme.fg("mdCode", &format!("`{code}`")));
                    for s in &styles {
                        current.push_str(s);
                    }
                }
                Event::InlineMath(math) => match math_line(&math) {
                    Some(line) => current.push_str(&self.theme.fg("mdCode", &line)),
                    None => current.push_str(&format!("${math}$")),
                },
                Event::DisplayMath(math) => {
                    flush(
                        &mut current,
                        &mut has_bare_url,
                        &mut out,
                        quote_depth,
                        width,
                        &self.theme,
                    );
                    let lines = math_block(&math);
                    let fits = |line: &String| display_width(line) <= width;
                    let lines = lines.filter(|lines| lines.iter().all(fits));
                    let lines = lines.unwrap_or_else(|| vec![format!("$${math}$$")]);
                    out.extend(lines.iter().map(|line| self.theme.fg("mdCode", line)));
                }

                Event::SoftBreak => current.push(' '),
                Event::HardBreak => flush(
                    &mut current,
                    &mut has_bare_url,
                    &mut out,
                    quote_depth,
                    width,
                    &self.theme,
                ),
                Event::Rule => {
                    flush(
                        &mut current,
                        &mut has_bare_url,
                        &mut out,
                        quote_depth,
                        width,
                        &self.theme,
                    );
                    out.push(self.theme.fg("dim", &"─".repeat(width.min(40))));
                }
                _ => {}
            }
        }
        flush(
            &mut current,
            &mut has_bare_url,
            &mut out,
            quote_depth,
            width,
            &self.theme,
        );
        if in_code_block && !code_buffer.is_empty() {
            out.extend(self.render_code_block(
                &code_buffer,
                code_language.as_deref(),
                width,
                is_streaming,
                mermaid_mode,
                false,
            ));
        }
        while out.first().is_some_and(|l| l.is_empty()) {
            out.remove(0);
        }
        out
    }

    fn render_code_block(
        &self,
        source: &str,
        language: Option<&str>,
        width: usize,
        is_streaming: bool,
        mermaid_mode: MermaidMode,
        complete_fence: bool,
    ) -> Vec<String> {
        let source_lines = || {
            source
                .trim_end_matches('\n')
                .split('\n')
                .map(|line| format!("{}{}", self.code_indent, self.theme.fg("mdCode", line)))
                .collect::<Vec<_>>()
        };
        let is_mermaid = language.is_some_and(|language| language.eq_ignore_ascii_case("mermaid"));
        let render_allowed = is_mermaid
            && mermaid_mode != MermaidMode::Off
            && (!is_streaming || mermaid_mode == MermaidMode::Streaming);
        if !render_allowed {
            if complete_fence
                && let Some(language) = language
                && let Some(lines) = self.highlight_code(source, language)
            {
                return lines;
            }
            return source_lines();
        }

        let inner_width = width.saturating_sub(self.code_indent.len()).max(10);
        // An unfinished diagram that is too wide shows its source, so it does not pay for more
        // attempts to make it fit.
        let notice = match mermaid(source, inner_width, complete_fence) {
            Ok(diagram) if !diagram.is_empty() => {
                return diagram
                    .lines()
                    .map(|line| format!("{}{}", self.code_indent, self.theme.fg("mdCode", line)))
                    .collect();
            }
            // An unfinished diagram is often invalid or incomplete; keep its source quietly.
            _ if is_streaming || !complete_fence => return source_lines(),
            Ok(_) => return source_lines(),
            Err(kiss_diagrams::Error::TooWide { columns }) => format!(
                "Mermaid diagram needs {columns} columns, but only {inner_width} are available. Widen the terminal to see the diagram."
            ),
            Err(error) => format!(
                "Mermaid diagram not rendered: {error}. The source is shown above. Fix the diagram syntax, or set Mermaid rendering to \"off\" in /settings to show Mermaid blocks as code."
            ),
        };

        let mut lines = source_lines();
        lines.extend(
            wrap_text(&notice, inner_width)
                .into_iter()
                .map(|line| format!("{}{}", self.code_indent, self.theme.fg("warning", &line))),
        );
        lines
    }

    fn highlight_code(&self, source: &str, language: &str) -> Option<Vec<String>> {
        let theme = if self.theme.name.eq_ignore_ascii_case("light") {
            kiss_highlight::Theme::Light
        } else {
            kiss_highlight::Theme::Dark
        };
        HIGHLIGHTER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .highlight(source, language, theme, &self.code_indent)
    }

    /// Draw a boxed grid in the style of Claude Code: bold centered headers,
    /// column alignment from the delimiter row, and a rule between body rows.
    /// A grid that cannot fit, or whose rows wrap taller than
    /// `MAX_TABLE_ROW_LINES`, becomes one `Header: value` record per row.
    fn render_table(
        &self,
        rows: &[Vec<String>],
        alignments: &[Alignment],
        width: usize,
    ) -> Vec<String> {
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return Vec::new();
        }
        let mut minimum = vec![MIN_TABLE_COLUMN_WIDTH; cols];
        let mut ideal = vec![MIN_TABLE_COLUMN_WIDTH; cols];
        for row in rows {
            for (column, cell) in row.iter().enumerate() {
                let plain = if cell.contains('\x1b') {
                    Cow::Owned(strip_ansi(cell))
                } else {
                    Cow::Borrowed(cell.as_str())
                };
                ideal[column] = ideal[column].max(display_width(&plain));
                for word in plain.split_whitespace() {
                    minimum[column] = minimum[column].max(display_width(word));
                }
            }
        }

        // `│ a │ b │` costs one border plus a space, a border, and a space per column.
        let available = width.saturating_sub(1 + 3 * cols);
        let total_minimum: usize = minimum.iter().sum();
        let widths = if ideal.iter().sum::<usize>() <= available {
            ideal
        } else if total_minimum <= available {
            // Every column gets its longest word. The remaining space follows
            // each column's overflow, so prose columns grow before short ones.
            let extra = available - total_minimum;
            let overflow: Vec<usize> = ideal.iter().zip(&minimum).map(|(i, m)| i - m).collect();
            let total_overflow: usize = overflow.iter().sum();
            let mut widths: Vec<usize> = minimum
                .iter()
                .zip(&overflow)
                .map(|(m, o)| m + o * extra / total_overflow)
                .collect();
            let mut leftover = available - widths.iter().sum::<usize>();
            let mut order: Vec<usize> = (0..cols).collect();
            order.sort_by_key(|&column| std::cmp::Reverse(ideal[column] - widths[column]));
            for column in order {
                if leftover == 0 {
                    break;
                }
                if widths[column] < ideal[column] {
                    widths[column] += 1;
                    leftover -= 1;
                }
            }
            widths
        } else {
            // Words must break. Scale the minimums down; the row-height check
            // below sends unreadable results to the record layout.
            let scaled: Vec<usize> = minimum
                .iter()
                .map(|m| (m * available / total_minimum).max(MIN_TABLE_COLUMN_WIDTH))
                .collect();
            if scaled.iter().sum::<usize>() > available {
                return self.render_table_records(rows, cols, width);
            }
            scaled
        };

        let wrapped: Vec<Vec<Vec<String>>> = rows
            .iter()
            .map(|row| {
                widths
                    .iter()
                    .enumerate()
                    .map(|(column, &w)| {
                        wrap_text(row.get(column).map(String::as_str).unwrap_or(""), w)
                    })
                    .collect()
            })
            .collect();
        if wrapped
            .iter()
            .flatten()
            .any(|cell| cell.len() > MAX_TABLE_ROW_LINES)
        {
            return self.render_table_records(rows, cols, width);
        }

        let border = |left: &str, cross: &str, right: &str| {
            let mut line = left.to_string();
            for (column, w) in widths.iter().enumerate() {
                line.push_str(&"─".repeat(w + 2));
                line.push_str(if column + 1 < cols { cross } else { right });
            }
            self.theme.fg("border", &line)
        };
        let separator = self.theme.fg("border", "│");
        let middle = border("├", "┼", "┤");
        let mut out = vec![border("┌", "┬", "┐")];
        for (row_index, cells) in wrapped.iter().enumerate() {
            let is_header = row_index == 0;
            if row_index > 0 {
                out.push(middle.clone());
            }
            let height = cells.iter().map(Vec::len).max().unwrap_or(1);
            for line_index in 0..height {
                let mut line = separator.clone();
                for (column, (cell, &w)) in cells.iter().zip(&widths).enumerate() {
                    let offset = (height - cell.len()) / 2;
                    let fragment = line_index
                        .checked_sub(offset)
                        .and_then(|index| cell.get(index))
                        .map(String::as_str)
                        .unwrap_or("");
                    let alignment = if is_header {
                        Alignment::Center
                    } else {
                        alignments.get(column).copied().unwrap_or(Alignment::None)
                    };
                    let pad = w.saturating_sub(display_width(fragment));
                    let (left, right) = match alignment {
                        Alignment::Center => (pad / 2, pad - pad / 2),
                        Alignment::Right => (pad, 0),
                        Alignment::Left | Alignment::None => (0, pad),
                    };
                    line.push(' ');
                    line.push_str(&" ".repeat(left));
                    if is_header && !fragment.is_empty() {
                        line.push_str(&self.theme.bold(fragment));
                    } else {
                        line.push_str(fragment);
                    }
                    // Wrapped rows keep their styles open; close them before the border.
                    if fragment.contains('\x1b') {
                        line.push_str("\x1b[0m");
                    }
                    line.push_str(&" ".repeat(right + 1));
                    line.push_str(&separator);
                }
                out.push(line);
            }
        }
        out.push(border("└", "┴", "┘"));
        out
    }

    /// Show each body row as `Header: value` lines for terminals too narrow
    /// for a readable grid.
    fn render_table_records(&self, rows: &[Vec<String>], cols: usize, width: usize) -> Vec<String> {
        let width = width.max(1);
        let labels: Vec<String> = (0..cols)
            .map(|column| {
                let label = rows[0]
                    .get(column)
                    .map(|cell| strip_ansi(cell))
                    .unwrap_or_default();
                let label = label.trim();
                if label.is_empty() {
                    format!("Column {}", column + 1)
                } else {
                    label.to_string()
                }
            })
            .collect();
        if rows.len() == 1 {
            return labels
                .iter()
                .flat_map(|label| wrap_text(&self.theme.bold(label), width))
                .collect();
        }
        let indent = if width > 2 { "  " } else { "" };
        let rule = self.theme.fg("border", &"─".repeat(width.min(40)));
        let mut out = Vec::new();
        for (row_index, row) in rows[1..].iter().enumerate() {
            if row_index > 0 {
                out.push(rule.clone());
            }
            for (column, label) in labels.iter().enumerate() {
                let value = row.get(column).map(String::as_str).unwrap_or("");
                let record = format!("{} {value}", self.theme.bold(&format!("{label}:")));
                let mut lines = wrap_text(&record, width).into_iter();
                out.extend(lines.next());
                let rest = lines.collect::<Vec<_>>().join(" ");
                if !rest.is_empty() {
                    out.extend(
                        wrap_text(&rest, width - indent.len())
                            .into_iter()
                            .map(|line| format!("{indent}{line}")),
                    );
                }
            }
        }
        out
    }
}

fn linkify_bare_urls<'a>(styled: &'a str, theme: &Theme, heading: bool) -> Cow<'a, str> {
    let mut plain = String::with_capacity(styled.len());
    let mut plain_to_styled = vec![0usize];
    let mut protected = Vec::new();
    let mut in_link = false;
    let mut index = 0;
    while index < styled.len() {
        if styled.as_bytes()[index] == b'\x1b' {
            let end = ansi_sequence_end(styled, index);
            if let Some(target) = osc8_target(&styled[index..end]) {
                in_link = !target.is_empty();
            }
            index = end;
            continue;
        }
        let character = styled[index..]
            .chars()
            .next()
            .expect("index is before the end of styled text");
        plain_to_styled[plain.len()] = index;
        plain.push(character);
        protected.extend(std::iter::repeat_n(in_link, character.len_utf8()));
        index += character.len_utf8();
        plain_to_styled.resize(plain.len() + 1, index);
    }

    let ranges = bare_web_link_ranges(&plain)
        .into_iter()
        .filter(|range| !protected[range.clone()].iter().any(|protected| *protected))
        .collect::<Vec<_>>();
    if ranges.is_empty() {
        return Cow::Borrowed(styled);
    }

    let mut output = String::with_capacity(styled.len() + ranges.len() * 48);
    let mut copied_through = 0;
    for range in ranges {
        let start = plain_to_styled[range.start];
        let end = plain_to_styled[range.end];
        output.push_str(&styled[copied_through..start]);
        append_styled_terminal_link(
            &mut output,
            &plain[range],
            &styled[start..end],
            theme,
            heading,
        );
        copied_through = end;
    }
    output.push_str(&styled[copied_through..]);
    Cow::Owned(output)
}

fn append_styled_terminal_link(
    output: &mut String,
    destination: &str,
    label: &str,
    theme: &Theme,
    heading: bool,
) {
    output.push_str("\x1b]8;;");
    output.push_str(destination);
    output.push_str("\x1b\\");
    output.push_str(&theme.color("mdLink").fg_code());
    output.push_str("\x1b[4m");
    output.push_str(label);
    output.push_str("\x1b[24m\x1b[39m\x1b]8;;\x1b\\");
    if heading {
        output.push_str(&theme.color("mdHeading").fg_code());
    }
}

fn bare_web_link_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut search_from = 0;
    for token in text.split_whitespace() {
        let Some(relative_start) = text[search_from..].find(token) else {
            continue;
        };
        let token_start = search_from + relative_start;
        search_from = token_start + token.len();
        let leading = token
            .find(|character: char| !is_link_punctuation(character))
            .unwrap_or(token.len());
        // A bare URL ends at CJK punctuation, so in `https://a.dev。然后`
        // the following text stays text. Explicit links are not affected.
        let candidate = &token[leading..];
        let candidate = &candidate[..candidate
            .find(|character: char| {
                matches!(
                    character,
                    '\u{3001}'..='\u{303f}'
                        | '\u{30fb}'
                        | '\u{ff61}'..='\u{ff65}'
                        | '，' | '．' | '：' | '；' | '！' | '？' | '（' | '）'
                        | '［' | '］' | '｛' | '｝' | '“' | '”' | '‘' | '’' | '…' | '—'
                )
            })
            .unwrap_or(candidate.len())];
        let trailing = trailing_url_end(candidate) + leading;
        if leading < trailing && terminal_link_target(&token[leading..trailing]).is_some() {
            ranges.push(token_start + leading..token_start + trailing);
        }
    }
    ranges
}

fn contains_web_prefix(text: &str) -> bool {
    text.as_bytes()
        .windows(7)
        .any(|window| window.eq_ignore_ascii_case(b"http://"))
        || text
            .as_bytes()
            .windows(8)
            .any(|window| window.eq_ignore_ascii_case(b"https://"))
}

fn is_link_punctuation(character: char) -> bool {
    matches!(
        character,
        '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | '.' | ';' | '!' | '\'' | '"'
    )
}

fn trailing_url_end(candidate: &str) -> usize {
    let mut balances = [0isize; 4];
    for character in candidate.chars() {
        match character {
            '(' => balances[0] += 1,
            ')' => balances[0] -= 1,
            '[' => balances[1] += 1,
            ']' => balances[1] -= 1,
            '{' => balances[2] += 1,
            '}' => balances[2] -= 1,
            '<' => balances[3] += 1,
            '>' => balances[3] -= 1,
            _ => {}
        }
    }
    let mut end = candidate.len();
    while let Some(character) = candidate[..end].chars().next_back() {
        let balance = match character {
            ')' => Some(&mut balances[0]),
            ']' => Some(&mut balances[1]),
            '}' => Some(&mut balances[2]),
            '>' => Some(&mut balances[3]),
            _ => None,
        };
        let trim = if let Some(balance) = balance {
            let unmatched = *balance < 0;
            *balance += 1;
            unmatched
        } else {
            matches!(character, ',' | '.' | ';' | '!' | '\'' | '"')
        };
        if !trim {
            break;
        }
        end -= character.len_utf8();
    }
    end
}

fn terminal_link_target(destination: &str) -> Option<&str> {
    if destination.len() > MAX_LINK_BYTES
        || destination.chars().any(|character| character.is_control())
    {
        return None;
    }
    let parsed = url::Url::parse(destination).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some())
        .then_some(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_urls_stop_at_cjk_punctuation() {
        let text = "访问 https://example.com/docs。然后继续 https://example.com/a（说明）";
        let ranges = bare_web_link_ranges(text);
        let links: Vec<&str> = ranges.iter().map(|range| &text[range.clone()]).collect();
        assert_eq!(links, ["https://example.com/docs", "https://example.com/a"]);
        // CJK letters without punctuation stay part of the URL.
        let text = "https://ja.wikipedia.org/wiki/日本 text";
        let ranges = bare_web_link_ranges(text);
        assert_eq!(
            &text[ranges[0].clone()],
            "https://ja.wikipedia.org/wiki/日本"
        );
    }
    use crate::text::strip_ansi;

    fn render_plain(md: &str) -> Vec<String> {
        MarkdownRenderer::new(Theme::dark())
            .render(md, 60)
            .iter()
            .map(|l| strip_ansi(l))
            .collect()
    }

    fn render_plain_at(md: &str, width: usize) -> Vec<String> {
        MarkdownRenderer::new(Theme::dark())
            .render(md, width)
            .iter()
            .map(|line| strip_ansi(line))
            .collect()
    }

    fn render_mermaid_plain(md: &str, streaming: bool, mode: MermaidMode) -> Vec<String> {
        MarkdownRenderer::new(Theme::dark())
            .render_with_state(md, 80, streaming, mode)
            .iter()
            .map(|line| strip_ansi(line))
            .collect()
    }

    #[test]
    fn headings_and_paragraphs() {
        let lines = render_plain("# Title\n\nBody text here.");
        assert_eq!(lines[0], "# Title");
        assert!(lines.contains(&"Body text here.".to_string()));
    }

    #[test]
    fn strong_text_writes_bold_terminal_codes() {
        let lines = MarkdownRenderer::new(Theme::dark()).render("This is **important**.", 60);
        let text = lines.join("\n");
        assert!(text.contains("\x1b[1mimportant\x1b[22m"), "{text:?}");
    }

    #[test]
    fn inline_link_text_is_underlined() {
        let lines =
            MarkdownRenderer::new(Theme::dark()).render("Read [OpenAI](https://openai.com).", 60);
        let text = lines.join("\n");
        assert!(text.contains("\x1b[4mOpenAI\x1b[24m"), "{text:?}");
        assert!(
            text.contains("\x1b]8;;https://openai.com\x1b\\"),
            "{text:?}"
        );
        assert!(
            text.contains(&format!(
                "{}\x1b[4mOpenAI",
                Theme::dark().color("mdLink").fg_code()
            )),
            "{text:?}"
        );
        assert!(text.contains("\x1b]8;;\x1b\\"), "{text:?}");
    }

    #[test]
    fn bare_web_urls_are_cyan_underlined_terminal_links() {
        let lines = MarkdownRenderer::new(Theme::dark()).render(
            "See (https://example.com/a_(b)). Then HTTPS://example.org/docs.",
            100,
        );
        let text = lines.join("\n");
        for destination in ["https://example.com/a_(b)", "HTTPS://example.org/docs"] {
            assert!(
                text.contains(&format!("\x1b]8;;{destination}\x1b\\")),
                "{text:?}"
            );
        }
        assert!(text.contains(&Theme::dark().color("mdLink").fg_code()));
        assert_eq!(
            strip_ansi(&text),
            "See (https://example.com/a_(b)). Then HTTPS://example.org/docs."
        );
    }

    #[test]
    fn fenced_code_uses_syntax_highlighting() {
        let lines = MarkdownRenderer::new(Theme::dark())
            .render("```rust\nfn main() { let answer = 42; }\n```", 100);
        let text = lines.join("\n");
        assert!(text.contains("\x1b[38;2;"), "{text:?}");
        assert_eq!(strip_ansi(&text), "  fn main() { let answer = 42; }");
    }

    #[test]
    fn terminal_links_wrap_with_a_link_on_each_row() {
        let lines = MarkdownRenderer::new(Theme::dark()).render(
            "Read [a long linked label](https://example.com/docs) now.",
            12,
        );
        let linked = lines
            .iter()
            .filter(|line| line.contains("\x1b]8;;https://example.com/docs\x1b\\"))
            .count();
        assert!(linked >= 2, "{lines:?}");
        assert!(
            lines
                .iter()
                .all(|line| crate::text::display_width(line) <= 12)
        );
    }

    #[test]
    fn terminal_links_reject_control_sequences() {
        assert!(terminal_link_target("https://example.com").is_some());
        assert!(terminal_link_target("javascript:alert(1)").is_none());
        assert!(terminal_link_target("https://example.com/\x1b]8;;evil").is_none());
    }

    #[test]
    fn lists_render_markers() {
        let lines = render_plain("- one\n- two\n  1. nested");
        let text = lines.join("\n");
        assert!(text.contains("• one"));
        assert!(text.contains("• two"));
        assert!(text.contains("1. nested"));
    }

    #[test]
    fn code_blocks_indented() {
        let lines = render_plain("```\nlet x = 1;\n```");
        assert!(lines.iter().any(|l| l == "  let x = 1;"));
    }

    #[test]
    fn unterminated_fence_still_renders() {
        let lines = render_plain("```rust\npartial code");
        assert!(lines.iter().any(|l| l.contains("partial code")));
    }

    #[test]
    fn table_renders_boxed_grid_with_alignment() {
        let lines = MarkdownRenderer::new(Theme::dark()).render(
            "| Feature | Status | Notes |\n|:--------|:------:|------:|\n| Tables | **done** | Right aligned `code` |\n| Mermaid | partial | short |",
            60,
        );
        let plain = lines
            .iter()
            .map(|line| strip_ansi(line))
            .collect::<Vec<_>>();
        assert_eq!(
            plain,
            [
                "┌─────────┬─────────┬──────────────────────┐",
                "│ Feature │ Status  │        Notes         │",
                "├─────────┼─────────┼──────────────────────┤",
                "│ Tables  │  done   │ Right aligned `code` │",
                "├─────────┼─────────┼──────────────────────┤",
                "│ Mermaid │ partial │                short │",
                "└─────────┴─────────┴──────────────────────┘",
            ]
        );
        assert!(
            lines[1].contains("\x1b[1mFeature\x1b[22m"),
            "{:?}",
            lines[1]
        );
    }

    #[test]
    fn table_wraps_long_prose() {
        let prose = "This is a deliberately long line of text that keeps going across the table cell to show how a table renders when its content is much wider than the column heading.";
        let md = format!(
            "| Column | Long line |\n|---|---|\n| Example | {prose} |\n| Another | Short text |\n"
        );
        let lines = MarkdownRenderer::new(Theme::dark()).render(&md, 60);
        let plain = lines
            .iter()
            .map(|line| strip_ansi(line))
            .collect::<Vec<_>>();
        assert!(
            plain.iter().all(|line| display_width(line) <= 60),
            "{plain:?}"
        );
        assert!(!plain.join("\n").contains('…'), "{plain:?}");
        assert!(plain[0].starts_with('┌'), "{plain:?}");
        let fragments = plain[3..]
            .iter()
            .take_while(|line| !line.starts_with('├'))
            .map(|line| line.split('│').nth(2).unwrap_or("").trim())
            .filter(|fragment| !fragment.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(fragments, prose);
    }

    #[test]
    fn table_wraps_long_links_and_unicode_without_losing_text() {
        let md = "| Key | Value |\n|---|---|\n| 🔑 | [café 漢字 repeated words](https://example.com/docs) and `code` |";
        let lines = MarkdownRenderer::new(Theme::dark()).render(md, 22);
        assert!(
            lines.iter().all(|line| display_width(line) <= 22),
            "{lines:?}"
        );
        let text = lines[3..]
            .iter()
            .map(|line| {
                strip_ansi(line)
                    .split('│')
                    .nth(2)
                    .unwrap_or("")
                    .trim()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("café 漢字 repeated words"), "{text:?}");
        assert!(text.contains("`code`"), "{text:?}");
        assert!(
            lines
                .iter()
                .filter(|line| line.contains("\x1b]8;;https://example.com/docs\x1b\\"))
                .count()
                >= 2
        );
    }

    #[test]
    fn table_cell_styles_end_before_the_border() {
        let lines = MarkdownRenderer::new(Theme::dark())
            .render("| a |\n|---|\n| **bold words wrap here** |", 14);
        let bold_rows = lines
            .iter()
            .skip(3)
            .filter(|line| line.contains("\x1b[1m"))
            .collect::<Vec<_>>();
        assert!(bold_rows.len() >= 2, "{lines:?}");
        for line in bold_rows {
            let reset = line.rfind("\x1b[0m").expect("cell style is reset");
            assert!(reset > line.rfind("\x1b[1m").unwrap(), "{line:?}");
            assert!(strip_ansi(&line[reset..]).ends_with('│'), "{line:?}");
        }
    }

    #[test]
    fn narrow_table_renders_header_value_records() {
        let lines = render_plain_at(
            "| Feature | Status | Notes |\n|---|---|---|\n| Tables | done | Right aligned code |\n| | partial | x |",
            20,
        );
        assert_eq!(
            lines,
            [
                "Feature: Tables",
                "Status: done",
                "Notes: Right aligned",
                "  code",
                "────────────────────",
                "Feature:",
                "Status: partial",
                "Notes: x",
            ]
        );
        let lines = render_plain_at("| | b |\n|---|---|\n| x | y |", 9);
        assert_eq!(lines[0], "Column 1:");
    }

    #[test]
    fn table_tiny_width_keeps_cells() {
        let lines = render_plain("| a | b |\n|---|---|\n| x | y |");
        assert!(
            lines.iter().any(|line| line == "│ x   │ y   │"),
            "{lines:?}"
        );
        let lines =
            MarkdownRenderer::new(Theme::dark()).render("| a | b |\n|---|---|\n| x | y |", 1);
        assert!(lines.iter().all(|line| display_width(line) <= 1));
        assert!(lines.iter().any(|line| strip_ansi(line) == "y"));
    }

    #[test]
    fn table_after_a_paragraph_is_separated_by_a_blank_row() {
        let lines = render_plain("Intro\n\n| a |\n|---|\n| x |");
        assert_eq!(lines[0], "Intro");
        assert_eq!(lines[1], "");
        assert!(lines[2].starts_with('┌'));
    }

    #[test]
    #[ignore = "manual rendering microbenchmark"]
    fn table_render_cost() {
        let renderer = MarkdownRenderer::new(Theme::dark());
        let source = format!(
            "| Column | Long line |\n|---|---|\n{}",
            (0..20)
                .map(|_| "| Example | This is a deliberately long line of text that keeps going across the table cell to show how a table renders when its content is much wider than the column heading. |\n")
                .collect::<String>()
        );
        for _ in 0..100 {
            std::hint::black_box(renderer.render(&source, 80));
        }
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(renderer.render(&source, 80));
        }
        eprintln!(
            "table_render_cost: {:.1} us/render",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }

    #[test]
    fn mermaid_streaming_mode_renders_terminal_art() {
        let lines = render_mermaid_plain(
            "```mermaid\ngraph LR\n  A --> B\n```",
            true,
            MermaidMode::Streaming,
        );
        let text = lines.join("\n");
        assert!(text.contains('A'));
        assert!(text.contains('B'));
        assert!(!text.contains("graph LR"));
    }

    #[test]
    fn mermaid_final_mode_keeps_source_while_streaming() {
        let lines = render_mermaid_plain(
            "```Mermaid\ngraph LR\n  A --> B\n```",
            true,
            MermaidMode::Final,
        );
        assert!(lines.join("\n").contains("graph LR"));

        let lines = render_mermaid_plain(
            "```Mermaid\ngraph LR\n  A --> B\n```",
            false,
            MermaidMode::Final,
        );
        assert!(!lines.join("\n").contains("graph LR"));
    }

    #[test]
    fn mermaid_off_mode_always_keeps_source() {
        let lines = render_mermaid_plain(
            "```mermaid\ngraph LR\n  A --> B\n```",
            false,
            MermaidMode::Off,
        );
        assert!(lines.join("\n").contains("graph LR"));
    }

    #[test]
    fn invalid_mermaid_warns_only_after_the_final_fence() {
        let source = "```mermaid\nthis is not mermaid\n```";
        let streaming = render_mermaid_plain(source, true, MermaidMode::Streaming).join("\n");
        assert!(!streaming.contains("not rendered"));
        let final_text = render_mermaid_plain(source, false, MermaidMode::Streaming).join("\n");
        assert!(final_text.contains("Mermaid diagram not rendered"));
    }

    #[test]
    fn mermaid_inputs_that_crashed_older_renderers_render() {
        // mermaid-text 0.57.0 panicked on both; release builds abort on panic.
        let class = render_mermaid_plain(
            "```mermaid\nclassDiagram\n  Животное <|-- Собака\n```",
            false,
            MermaidMode::Final,
        )
        .join("\n");
        assert!(
            class.contains("Животное") && class.contains("Собака"),
            "{class}"
        );
        assert!(!class.contains("<|--"), "{class}");
        let slashes = render_mermaid_plain(
            "```mermaid\nflowchart LR\n  A[/] --> B[\\]\n```",
            false,
            MermaidMode::Final,
        );
        assert!(!slashes.is_empty());
    }

    #[test]
    fn mermaid_top_down_flowcharts_use_compact_layer_gaps() {
        let source = "flowchart TD\n  A[Read config] --> B[Parse]\n  B --> C{Valid?}\n  C -->|yes| D[Run]\n  C -->|no| E[Report error]";
        let lines = render_mermaid_plain(
            &format!("```mermaid\n{source}\n```"),
            false,
            MermaidMode::Final,
        );
        assert!(lines.join("\n").contains("Report error"), "{lines:?}");
        // The default gaps give 37 lines.
        assert!(lines.len() < 37, "{} lines", lines.len());
    }

    #[test]
    fn mermaid_wider_than_the_terminal_keeps_source_and_explains() {
        let source = "```mermaid\nsequenceDiagram\n  Alice->>Bob: Hello\n  Bob->>Carol: Hello\n  Carol->>Dave: Hello\n  Dave->>Erin: Hello\n```";
        let lines = MarkdownRenderer::new(Theme::dark())
            .render_with_state(source, 30, false, MermaidMode::Final)
            .iter()
            .map(|line| strip_ansi(line))
            .collect::<Vec<_>>();
        let text = lines.join("\n");
        assert!(text.contains("sequenceDiagram"), "{text}");
        assert!(text.contains("Mermaid diagram needs"), "{text}");
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            words.contains("Widen the terminal to see the diagram."),
            "{text}"
        );
        let streaming = render_mermaid_plain(source, true, MermaidMode::Streaming);
        assert!(!streaming.join("\n").contains("Mermaid diagram needs"));
    }

    #[test]
    fn mermaid_flowchart_wraps_labels_harder_to_fit_the_terminal() {
        // The crate's own label wrap leaves this 84 columns wide at 78.
        let source = "flowchart LR\n  A[First step with a long label] --> B[Second step with a long label] --> C[Third step with a long label] --> D[Fourth step with a long label]";
        let lines = render_mermaid_plain(
            &format!("```mermaid\n{source}\n```"),
            false,
            MermaidMode::Final,
        );
        let text = lines.join("\n");
        assert!(!text.contains("Mermaid diagram"), "{text}");
        assert!(!text.contains("flowchart LR"), "{text}");
        assert!(lines.iter().all(|line| display_width(line) <= 80), "{text}");
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words.contains("Fourth"), "{text}");
    }

    #[test]
    fn mermaid_sequence_arrows_the_crate_lacks_become_arrows_it_draws() {
        let source = "sequenceDiagram\n  A-)B: async -) stays\n  B--)A: dashed async\n  A-xB: cross\n  B--xA: dashed cross\n  A<<->>B: both ways\n  Note over A: -x stays\n  A->>B: plain\n  web-xhr->>A: name with -x";

        let text = render_mermaid_plain(
            &format!("```mermaid\n{source}\n```"),
            false,
            MermaidMode::Final,
        )
        .join("\n");
        assert!(!text.contains("Mermaid diagram"), "{text}");
        assert!(text.contains("async -) stays"), "{text}");
    }

    #[test]
    fn latex_math_renders_as_terminal_unicode() {
        let lines = render_plain("Use $x^2 + \\pi$.\n\n$$\\frac{a}{b}$$");
        let text = lines.join("\n");
        assert!(text.contains("x²+π"), "{text:?}");
        assert!(!text.contains("\\pi"));
        assert!(text.contains('a'));
        assert!(text.contains('b'));
        assert!(text.contains('─'));
    }

    #[test]
    fn currency_dollars_followed_by_digits_stay_literal() {
        let cases = [
            (
                "Your key has a **$10 cap**, while this run permits only **$1**.",
                "Your key has a $10 cap, while this run permits only $1.",
            ),
            (
                "At our $0.01/million-token rate, a 100-token query costs **$0.000001**.",
                "At our $0.01/million-token rate, a 100-token query costs $0.000001.",
            ),
            ("Pay $5, $10, or $20 today.", "Pay $5, $10, or $20 today."),
            (
                "| Cost |\n| --- |\n| $0.01 per $1 spent, then $2 |",
                "$0.01 per $1 spent, then $2",
            ),
        ];
        for (source, expected) in cases {
            let text = render_plain_at(source, 200).join("\n");
            assert!(text.contains(expected), "{source:?} rendered as {text:?}");
        }
        let math = render_plain("Use $x^2$ and $\\pi$.").join("\n");
        assert!(math.contains("x²") && math.contains('π'), "{math:?}");
    }

    #[test]
    fn latex_relational_join_symbols_render_as_unicode() {
        let lines = render_plain(
            "$R \\bowtie S \\ltimes T \\rtimes U \\leftouterjoin V \\rightouterjoin W \\fullouterjoin X$",
        );
        let text = lines.join("\n");
        for symbol in ['⋈', '⋉', '⋊', '⟕', '⟖', '⟗'] {
            assert!(text.contains(symbol), "missing {symbol} in {text:?}");
        }
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_markdown_streaming() {
        let paragraph = "This is a deterministic streaming paragraph with **bold text**, `code`, and a [link](https://example.com).\n\n";
        let markdown = paragraph.repeat(400);
        let renderer = MarkdownRenderer::new(Theme::dark());
        kiss_bench::measure(
            "markdown_full_40k",
            11,
            2,
            "one_approximately_40kb_document",
            || {
                renderer
                    .render_with_state(&markdown, 100, false, MermaidMode::Off)
                    .len()
            },
        );

        let boundaries = (1..=200)
            .map(|part| {
                let mut end = markdown.len() * part / 200;
                while !markdown.is_char_boundary(end) {
                    end -= 1;
                }
                end
            })
            .collect::<Vec<_>>();
        kiss_bench::measure(
            "markdown_growing_40k_200",
            9,
            1,
            "200_streaming_prefix_renders",
            || {
                boundaries
                    .iter()
                    .map(|end| {
                        renderer
                            .render_with_state(&markdown[..*end], 100, true, MermaidMode::Off)
                            .len()
                    })
                    .sum::<usize>()
            },
        );

        let mut cache = StreamingMarkdownCache::default();
        kiss_bench::measure(
            "markdown_incremental_40k_200",
            9,
            1,
            "200_streaming_prefix_renders",
            || {
                boundaries
                    .iter()
                    .map(|end| {
                        cache
                            .render(&renderer, &markdown[..*end], 100, MermaidMode::Off)
                            .len()
                    })
                    .sum::<usize>()
            },
        );
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_markdown_syntax() {
        let source = (0..200)
            .map(|index| format!("fn item_{index}() -> usize {{ {index} }}"))
            .collect::<Vec<_>>()
            .join("\n");
        let markdown = format!("```rust\n{source}\n```");
        let renderer = MarkdownRenderer::new(Theme::dark());
        std::hint::black_box(renderer.render(&markdown, 100));
        kiss_bench::measure(
            "markdown_syntax_rust_200",
            11,
            10,
            "one_200_line_rust_fence",
            || renderer.render(&markdown, 100).len(),
        );
    }

    fn strings(rows: &[Arc<str>]) -> Vec<String> {
        rows.iter().map(|row| row.to_string()).collect()
    }

    /// [`StreamingMarkdownCache::stable_prefix_len`] without memory.
    fn whole_stable_prefix_len(markdown: &str) -> usize {
        let parser = Parser::new_ext(markdown, MARKDOWN_OPTIONS);
        let mut depth = 0usize;
        let mut stable_end = 0usize;
        for (event, range) in parser.into_offset_iter() {
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let mut start = range.end;
                        while start > 0 && markdown.as_bytes()[start - 1] == b'\n' {
                            start -= 1;
                        }
                        let mut end = range.end;
                        while end < markdown.len()
                            && matches!(markdown.as_bytes()[end], b' ' | b'\t' | b'\r' | b'\n')
                        {
                            end += 1;
                        }
                        let newlines = markdown[start..end]
                            .bytes()
                            .filter(|byte| *byte == b'\n')
                            .count();
                        if newlines >= 2 {
                            stable_end = end;
                        }
                    }
                }
                _ => {}
            }
        }
        stable_end
    }

    #[test]
    fn a_growing_document_has_the_same_stable_prefix_as_a_whole_one() {
        const PARTS: &[&str] = &[
            "word",
            " ",
            "  ",
            "    ",
            "\n",
            "\n",
            "\n\n",
            "\n\n",
            "- ",
            "* ",
            "1. ",
            "2) ",
            "> ",
            "# ",
            "```",
            "```rust\n",
            "~~~\n",
            "---",
            "***",
            "===",
            "| a | b |\n|---|---|\n",
            "| 1 |",
            "\t",
            "<div>",
            "</div>",
            "<!--",
            "-->",
            "$$",
            "$x$",
            "`",
            "**",
            "\r\n",
            "[a](b)",
            "\\",
            "é",
            "&amp;",
            "<pre>",
            "</pre>",
            "+",
            "\n    code\n",
            "\n- item\n",
            "\n\n  next",
        ];
        let runs = std::env::var("KISS_GROWING_RUNS").map_or(400, |runs| runs.parse().unwrap());
        let mut state = 1u64;
        let mut next = |limit: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % limit
        };
        for _ in 0..runs {
            let mut cache = StreamingMarkdownCache::default();
            let mut text = String::new();
            for _ in 0..next(60) {
                text.push_str(PARTS[next(PARTS.len())]);
                assert_eq!(
                    cache.stable_prefix_len(&text),
                    whole_stable_prefix_len(&text),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn incremental_markdown_matches_full_streaming_render() {
        let renderer = MarkdownRenderer::new(Theme::dark());
        let markdown = "# Heading\n\nFirst **paragraph**.\n\n- one\n- two\n\n| a | b |\n|---|---:|\n| 1 | **2** |\n\n```rust\nfn main() {}\n```\n\nTail text";
        let mut cache = StreamingMarkdownCache::default();
        for end in markdown
            .char_indices()
            .map(|(index, character)| index + character.len_utf8())
        {
            assert_eq!(
                strings(cache.render(&renderer, &markdown[..end], 80, MermaidMode::Off)),
                renderer.render_with_state(&markdown[..end], 80, true, MermaidMode::Off),
                "prefix ending at byte {end}"
            );
        }
    }

    #[test]
    fn incremental_markdown_reloads_late_link_definitions() {
        let renderer = MarkdownRenderer::new(Theme::dark());
        let mut cache = StreamingMarkdownCache::default();
        let initial = "Read [the guide][guide].\n\nMore text.\n\n";
        cache.render(&renderer, initial, 80, MermaidMode::Off);
        let complete = format!("{initial}[guide]: https://example.com/guide\n");

        assert_eq!(
            strings(cache.render(&renderer, &complete, 80, MermaidMode::Off)),
            renderer.render_with_state(&complete, 80, true, MermaidMode::Off)
        );
    }
}
