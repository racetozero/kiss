//! Prints what `kiss-tui` and the crates it uses make of each case on standard input. A case is a
//! line of space-separated hex fields. The Blood oracles print the same lines, so `diff` shows
//! every difference. The first argument picks the group.

use kiss_tui::text::*;
use kiss_tui::*;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::fmt::Write as _;
use std::io::{Read, Write};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn show(out: &mut String, text: &str) {
    for byte in text.bytes() {
        if (0x20..0x7f).contains(&byte) && byte != b'\\' {
            out.push(byte as char);
        } else {
            write!(out, "\\{byte:02x}").unwrap();
        }
    }
}

fn show_all<S: AsRef<str>>(out: &mut String, name: &str, lines: &[S]) {
    writeln!(out, "{name} {}", lines.len()).unwrap();
    for line in lines {
        out.push_str("  ");
        show(out, line.as_ref());
        out.push('\n');
    }
}

fn unhex(field: &str) -> Vec<u8> {
    (0..field.len() / 2)
        .map(|i| u8::from_str_radix(&field[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn text(field: &[u8]) -> String {
    String::from_utf8(field.to_vec()).unwrap()
}

fn number(field: &[u8]) -> usize {
    text(field).parse().unwrap()
}

fn chars(out: &mut String) {
    for c in '\0'..=char::MAX {
        let lower: String = c.to_lowercase().collect();
        let fold = unicase::UniCase::unicode(c.to_string()).to_folded_case();
        write!(
            out,
            "{:x} {}{}{} ",
            c as u32,
            u8::from(c.is_alphanumeric()),
            u8::from(c.is_whitespace()),
            u8::from(c.is_control()),
        )
        .unwrap();
        show(out, &lower);
        out.push(' ');
        show(out, &fold);
        writeln!(
            out,
            " {} {}",
            c.to_string().width(),
            format!("a{c}b").graphemes(true).count(),
        )
        .unwrap();
    }
}

/// What the crate `idna` knows of every character outside ASCII: its mapped text, bidirectional
/// class, joining type, and whether it is a virama and a mark.
fn hosts(out: &mut String) {
    use idna_adapter::*;
    let data = Adapter::new();
    for c in '\u{80}'..=char::MAX {
        let mapped: String = data.map_normalize(std::iter::once(c)).collect();
        let bidi = data.bidi_class(c);
        let mask = bidi.to_mask();
        let class = if bidi.is_ltr() {
            'L'
        } else if bidi.is_nonspacing_mark() {
            'M'
        } else if bidi.is_european_number() {
            'E'
        } else if bidi.is_arabic_number() {
            'A'
        } else if RTL_MASK.intersects(mask) {
            'R'
        } else if MIDDLE_LTR_MASK.intersects(mask) {
            'N'
        } else {
            'X'
        };
        let joining = data.joining_type(c);
        let left = joining.to_mask().intersects(LEFT_OR_DUAL_JOINING_MASK);
        let right = joining.to_mask().intersects(RIGHT_OR_DUAL_JOINING_MASK);
        let join = match (joining.is_transparent(), left, right) {
            (true, ..) => 'T',
            (_, true, true) => 'D',
            (_, true, _) => 'L',
            (_, _, true) => 'R',
            _ => 'U',
        };
        write!(
            out,
            "{:x} {class}{join}{}{} ",
            c as u32,
            u8::from(data.is_virama(c)),
            u8::from(data.is_mark(c))
        )
        .unwrap();
        show(out, &mapped);
        out.push('\n');
    }
}

fn width(out: &mut String, case: &[Vec<u8>]) {
    let s = text(&case[0]);
    write!(out, "{}", s.width()).unwrap();
    for (at, g) in s.grapheme_indices(true) {
        write!(out, " {at}:{}", g.width()).unwrap();
    }
    out.push('\n');
}

fn wrap(out: &mut String, case: &[Vec<u8>]) {
    let (width, s) = (number(&case[0]), text(&case[1]));
    writeln!(out, "width {}", display_width(&s)).unwrap();
    show_all(out, "strip", &[strip_ansi(&s)]);
    show_all(out, "wrap", &wrap_text(&s, width));
    show_all(out, "terminal", &wrap_terminal_text(&s, width));
    show_all(out, "truncate", &[truncate_to_width(&s, width)]);
    show_all(out, "fit", &[fit_to_width(&s, width)]);
}

fn event_text(event: &InputEvent) -> String {
    let key_text = |key: &KeyEvent| {
        format!(
            "{key} {}{}{}",
            u8::from(key.ctrl),
            u8::from(key.alt),
            u8::from(key.shift)
        )
    };
    match event {
        InputEvent::Key(key) => format!("key {}", key_text(key)),
        InputEvent::KeyRepeat(key) => format!("repeat {}", key_text(key)),
        InputEvent::KeyRelease(key) => format!("release {}", key_text(key)),
        InputEvent::Paste(text) => format!("paste {text}"),
        InputEvent::Focus(on) => format!("focus {on}"),
    }
}

fn keys(out: &mut String, case: &[Vec<u8>]) {
    let bytes = &case[0];
    for chunk in [bytes.len().max(1), 1, 3] {
        let (mut decoder, mut events) = (InputDecoder::default(), Vec::new());
        for part in bytes.chunks(chunk) {
            decoder.feed(part, &mut events);
        }
        writeln!(out, "pending {}", decoder.escape_deadline().is_some()).unwrap();
        decoder.flush_escape(&mut events);
        let events: Vec<String> = events.iter().map(event_text).collect();
        show_all(out, "events", &events);
    }
}

fn spec(out: &mut String, case: &[Vec<u8>]) {
    match KeyEvent::parse(&text(&case[0])) {
        Some(key) => show_all(out, "spec", &[key.to_string()]),
        None => out.push_str("none\n"),
    }
}

fn fuzzy(out: &mut String, case: &[Vec<u8>]) {
    let query = text(&case[0]);
    let candidates: Vec<String> = case[1..].iter().map(|c| text(c)).collect();
    let prepared = fuzzy::PreparedFuzzyQuery::new(&query);
    writeln!(out, "mask {}", prepared.required_ascii_mask().unwrap_or(0)).unwrap();
    for candidate in &candidates {
        match prepared.score(candidate) {
            Some(score) => writeln!(out, "{score}").unwrap(),
            None => out.push_str("none\n"),
        }
    }
    for index in fuzzy::fuzzy_rank(&query, candidates.iter().map(String::as_str)) {
        write!(out, " {index}").unwrap();
    }
    out.push('\n');
}

fn editor(out: &mut String, case: &[Vec<u8>]) {
    let mut editor = Editor::new(Theme::dark());
    editor.placeholder = "Ask anything".into();
    let mut width = number(&case[0]);
    show_all(out, "render", &editor.render(width));
    let mut decoder = InputDecoder::default();
    for step in &case[1..] {
        match step[0] {
            b'w' => width = number(&step[1..]),
            b'i' => editor.insert_image(EditorImage {
                data: text(&step[1..]).into(),
                mime_type: "image/png".into(),
            }),
            b's' => editor.set_text(&text(&step[1..])),
            b'r' => {
                let done = editor.replace_prefix_before_cursor(&text(&step[1..]), "<R>");
                writeln!(out, "replaced {done}").unwrap();
            }
            _ => {
                let mut events = Vec::new();
                decoder.feed(&step[1..], &mut events);
                decoder.flush_escape(&mut events);
                for event in &events {
                    if let Some(done) = editor.handle_event(event) {
                        show_all(out, "submit", &[&done.display_text, &done.text]);
                        let images: Vec<&str> = done.images.iter().map(|i| &*i.data).collect();
                        show_all(out, "images", &images);
                    }
                }
            }
        }
        writeln!(out, "cursor {} {}", editor.cursor().0, editor.cursor().1).unwrap();
        show_all(out, "text", &[editor.text()]);
        show_all(out, "before", &[editor.current_line_before_cursor()]);
        show_all(out, "render", &editor.render(width));
    }
    show_all(out, "history", &editor.history());
}

fn select(out: &mut String, case: &[Vec<u8>]) {
    let mut width = number(&case[0]);
    let items = case[2..]
        .chunks_exact(2)
        .enumerate()
        .map(|(value, pair)| SelectItem {
            label: text(&pair[0]),
            detail: (!pair[1].is_empty()).then(|| text(&pair[1])),
            value,
        })
        .collect();
    let mut list = SelectList::new("Pick a thing", items, Theme::light());
    let (mut decoder, mut events) = (InputDecoder::default(), Vec::new());
    decoder.feed(&case[1], &mut events);
    for event in &events {
        let InputEvent::Key(key) = event else {
            continue;
        };
        match key.key {
            Key::Up => list.move_selection(-1),
            Key::Down => list.move_selection(1),
            Key::PageDown => list.move_selection(7),
            Key::F(2) => list.detail_below = !list.detail_below,
            Key::F(3) => width = width / 2 + 1,
            Key::F(4) => list.max_visible = list.max_visible / 2 + 1,
            _ => writeln!(out, "edit {}", list.edit_filter(key)).unwrap(),
        }
        let value = list.current().map_or(9999, |item| item.value);
        writeln!(out, "at {} {value}", list.selected).unwrap();
        show_all(out, "compact", &list.render_compact(width, "/"));
        show_all(out, "render", &list.render(width));
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
}

fn frame_row(r: &mut Rng) -> String {
    match r.next(12) {
        0 => String::new(),
        1 => format!("\x1b[38;2;90;170;255mstyled {}\x1b[39m tail", r.next(1000)),
        2 => {
            let (a, b) = (r.next(1000), r.next(90));
            format!("wide 界 row {a} {}", "x".repeat(b))
        }
        3 => format!("\x1b[1mbold\x1b[22m {}", "long ".repeat(r.next(30))),
        4 => {
            let (a, b) = (r.next(9), r.next(20));
            format!(
                "\x1b]8;;https://x.dev/{a}\x07{}\x1b]8;;\x07",
                "link ".repeat(b)
            )
        }
        5 => format!("{}👩‍👩‍👧 é{CURSOR_MARKER}", "日本".repeat(r.next(12))),
        _ => format!("plain row {}", r.next(100_000)),
    }
}

/// Frames come from a random walk that both programs make in the same way.
fn frames(out: &mut String, case: &[Vec<u8>]) {
    struct Prefix<'a>(&'a [std::sync::Arc<str>]);
    impl FrozenRows for Prefix<'_> {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn for_each_row(&self, row: &mut dyn FnMut(&str)) {
            self.0.iter().for_each(|line| row(line));
        }
    }
    let mut r = Rng(number(&case[0]) as u64 * 0x9e37_79b9 + 1);
    let mut rows: Vec<String> = Vec::new();
    let (mut width, mut height) = (40, 12);
    let (mut flat, mut frozen) = (DiffRenderer::new(), DiffRenderer::new());
    let (mut count, mut epoch) = (0, 0);
    for _ in 0..200 {
        let before = rows.clone();
        match r.next(16) {
            0..=4 => {
                for _ in 0..=r.next(4) {
                    rows.push(frame_row(&mut r));
                }
            }
            5 | 6 if !rows.is_empty() => {
                let back = r.next(rows.len().min(height + 3));
                let at = rows.len() - 1 - back;
                rows[at] = frame_row(&mut r);
            }
            7 if rows.len() > 2 => {
                let cut = 1 + r.next(2);
                rows.truncate(rows.len() - cut);
            }
            8 => {
                let resized = 1 + r.next(70);
                if resized != width {
                    width = resized;
                    count = 0;
                    epoch += 1;
                }
            }
            9 => height = 1 + r.next(20),
            10 if !rows.is_empty() => {
                let at = r.next(rows.len());
                rows[at] = frame_row(&mut r);
            }
            11 if !rows.is_empty() => {
                let at = r.next(rows.len());
                rows.remove(at);
            }
            12 => {
                flat.invalidate();
                frozen.invalidate();
            }
            13 => count = r.next(count + 1),
            14 if r.next(8) == 0 => rows.clear(),
            _ => {}
        }
        let same = (0..rows.len().max(before.len()))
            .find(|&i| rows.get(i) != before.get(i))
            .unwrap_or(usize::MAX);
        count = count.min(frozen.rows_above_viewport()).min(rows.len());
        if same < count {
            count = same;
            epoch += 1;
        }
        let shared: Vec<std::sync::Arc<str>> = rows.iter().map(|row| row.as_str().into()).collect();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        flat.render_frame(&rows, width, height, &mut a).unwrap();
        frozen
            .render_frozen_frame(
                FrozenPrefix {
                    rows: &Prefix(&shared[..count]),
                    epoch,
                },
                &shared[count..],
                width,
                height,
                &mut b,
            )
            .unwrap();
        show_all(out, "flat", &[String::from_utf8(a).unwrap()]);
        show_all(out, "frozen", &[String::from_utf8(b).unwrap()]);
        writeln!(out, "{} {}", flat.line_count(), flat.rows_above_viewport()).unwrap();
        while count < rows.len()
            && !rows[count].contains(CURSOR_MARKER)
            && count < frozen.rows_above_viewport()
            && frozen.holds_verbatim(count, &shared[count], width)
        {
            count += 1;
        }
        let above = count <= frozen.rows_above_viewport();
        if r.next(2) == 0 && above && count > frozen.held_from() {
            frozen.release_rows(count);
        }
        for row in &mut rows {
            if row.contains(CURSOR_MARKER) {
                *row = row.replace(CURSOR_MARKER, "");
            }
        }
    }
}

fn tag_name(tag: &TagEnd) -> &'static str {
    match tag {
        TagEnd::Paragraph => "paragraph",
        TagEnd::Heading(_) => "heading",
        TagEnd::BlockQuote(_) => "quote",
        TagEnd::CodeBlock => "code_block",
        TagEnd::HtmlBlock => "html_block",
        TagEnd::List(_) => "list",
        TagEnd::Item => "item",
        TagEnd::Table => "table",
        TagEnd::TableHead => "table_head",
        TagEnd::TableRow => "table_row",
        TagEnd::TableCell => "table_cell",
        TagEnd::Emphasis => "emphasis",
        TagEnd::Strong => "strong",
        TagEnd::Strikethrough => "strikethrough",
        TagEnd::Link => "link",
        TagEnd::Image => "image",
        _ => "other",
    }
}

fn events(out: &mut String, case: &[Vec<u8>]) {
    let source = text(&case[0]);
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_MATH;
    for (event, range) in Parser::new_ext(&source, options).into_offset_iter() {
        write!(out, "{} {} ", range.start, range.end).unwrap();
        let mut line = |kind: &str, text: &str| {
            out.push_str(kind);
            out.push(' ');
            show(out, text);
        };
        match event {
            Event::Start(tag) => {
                line("start", tag_name(&tag.to_end()));
                match &tag {
                    Tag::Heading { level, .. } => write!(out, " {}", *level as usize).unwrap(),
                    Tag::CodeBlock(CodeBlockKind::Fenced(info)) => {
                        out.push_str(" fenced ");
                        show(out, info);
                    }
                    Tag::List(Some(first)) => write!(out, " {first}").unwrap(),
                    Tag::Table(columns) => {
                        for column in columns {
                            write!(out, " {}", *column as usize).unwrap();
                        }
                    }
                    Tag::Link {
                        dest_url, title, ..
                    }
                    | Tag::Image {
                        dest_url, title, ..
                    } => {
                        out.push(' ');
                        show(out, dest_url);
                        out.push_str(" | ");
                        show(out, title);
                    }
                    _ => {}
                }
            }
            Event::End(tag) => line("end", tag_name(&tag)),
            Event::Text(t) => line("text", &t),
            Event::Code(t) => line("code", &t),
            Event::InlineMath(t) => line("math", &t),
            Event::DisplayMath(t) => line("display", &t),
            Event::Html(t) => line("html", &t),
            // The port keeps only the range: the renderer drops inline HTML.
            Event::InlineHtml(_) => line("inline_html", ""),
            Event::SoftBreak => line("soft", ""),
            Event::HardBreak => line("hard", ""),
            Event::Rule => line("rule", ""),
            _ => line("other", ""),
        }
        out.push('\n');
    }
}

fn markdown(out: &mut String, case: &[Vec<u8>]) {
    let (width, step, source) = (number(&case[0]), number(&case[1]), text(&case[2]));
    let theme = if step % 2 == 0 {
        Theme::dark()
    } else {
        Theme::light()
    };
    let renderer = MarkdownRenderer::new(theme);
    let lines = renderer.render_with_state(&source, width, false, MermaidMode::Final);
    show_all(out, "full", &lines);
    let mut cache = StreamingMarkdownCache::default();
    let mut end = 0;
    while end < source.len() {
        end = (end + step).min(source.len());
        while !source.is_char_boundary(end) {
            end += 1;
        }
        let lines = cache.render(&renderer, &source[..end], width, MermaidMode::Streaming);
        // A digest keeps the output small; the full render above shows where a change is.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for line in &lines {
            for byte in line.bytes().chain([b'\n']) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        writeln!(out, "{end} {} {hash}", lines.len()).unwrap();
    }
}

fn link(out: &mut String, case: &[Vec<u8>]) {
    let target = text(&case[0]);
    let good = target.len() <= 2048
        && !target.chars().any(char::is_control)
        && url::Url::parse(&target).is_ok_and(|parsed| {
            matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
        });
    writeln!(out, "{good}").unwrap();
}

fn main() {
    let group = std::env::args().nth(1).expect("give a group name");
    let mut out = String::new();
    if group == "chars" {
        chars(&mut out);
    } else if group == "hosts" {
        hosts(&mut out);
    } else {
        let run: fn(&mut String, &[Vec<u8>]) = match group.as_str() {
            "width" => width,
            "wrap" => wrap,
            "keys" => keys,
            "spec" => spec,
            "fuzzy" => fuzzy,
            "editor" => editor,
            "select" => select,
            "frames" => frames,
            "events" => events,
            "markdown" => markdown,
            "link" => link,
            other => panic!("unknown group {other}"),
        };
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input).unwrap();
        for (index, line) in input.lines().enumerate() {
            writeln!(out, "# {index}").unwrap();
            let case: Vec<Vec<u8>> = line.split(' ').map(unhex).collect();
            // The crate stops on a few odd inputs; show that and go on.
            let mut result = String::new();
            let done =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut result, &case)));
            out.push_str(if done.is_ok() { &result } else { "panicked\n" });
        }
    }
    std::io::stdout().write_all(out.as_bytes()).unwrap();
}
