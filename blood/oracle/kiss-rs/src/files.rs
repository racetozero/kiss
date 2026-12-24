include!(concat!(env!("OUT_DIR"), "/file_search.rs"));

fn synthetic(count: usize) -> FileIndex {
    let entries = (0..count)
        .map(|index| {
            let path = format!(
                "src/module_{:06}/component_{index:06}_handler.rs",
                index / 100
            );
            IndexedPath::new(path, false)
        })
        .collect();
    FileIndex::new(entries, false)
}

fn query(text: &str) -> FileSearchQuery {
    FileSearchQuery {
        prefix: format!("@{text}"),
        root: "/synthetic".into(),
        query: text.into(),
        display_base: String::new(),
        quoted: false,
    }
}

/// Every indexed path in walk order; a directory ends in `/`.
pub fn walk(root: &str) {
    let index = build_index(Path::new(root), None).unwrap();
    let mut out = String::new();
    for entry in &index.entries {
        out.push_str(index.path(entry));
        out.push_str(if entry.is_directory { "/\n" } else { "\n" });
    }
    print!("{out}");
}

/// Ranks each line of standard input as a query.
pub fn search(root: &str) {
    let index = build_index(Path::new(root), None).unwrap();
    for line in std::io::read_to_string(std::io::stdin()).unwrap().lines() {
        let (values, matched) = index.search_reusing(&query(line), None, None).unwrap();
        println!("== {line} {}", matched.len());
        for value in values {
            println!("{} {}", value.path, value.is_directory);
        }
    }
}

/// Reads `cwd \x1f home \x1f prefix` lines; an empty home means none.
pub fn queries() {
    for line in std::io::read_to_string(std::io::stdin()).unwrap().lines() {
        let parts: Vec<&str> = line.split('\x1f').collect();
        let home = (!parts[1].is_empty()).then(|| Path::new(parts[1]));
        match FileSearchQuery::from_prefix(Path::new(parts[0]), home, parts[2]) {
            None => println!("none"),
            Some(q) => println!(
                "{}|{}|{}|{}|{}",
                q.prefix,
                q.root.display(),
                q.query,
                q.display_base,
                q.quoted
            ),
        }
    }
}

/// The median of 15 runs in microseconds, after three warm ones, as `kiss-bench` measures.
fn median_us(mut work: impl FnMut() -> usize) -> u128 {
    for _ in 0..3 {
        std::hint::black_box(work());
    }
    let mut times: Vec<u128> = (0..15)
        .map(|_| {
            let started = Instant::now();
            std::hint::black_box(work());
            started.elapsed().as_nanos()
        })
        .collect();
    times.sort_unstable();
    times[times.len() / 2] / 1000
}

pub fn bench(count: usize) {
    let started = Instant::now();
    let index = synthetic(count);
    println!("build_us {}", started.elapsed().as_micros());
    let three = median_us(|| {
        ["handler", "module42", "component999"]
            .into_iter()
            .map(|text| {
                index
                    .search_reusing(&query(text), None, None)
                    .unwrap()
                    .0
                    .len()
            })
            .sum()
    });
    println!("three_queries_us {three}");
    let prefix = median_us(|| {
        let mut candidates: Option<Arc<Vec<u32>>> = None;
        ["c", "component9", "component99", "component999"]
            .into_iter()
            .map(|text| {
                let (values, next) = index
                    .search_reusing(
                        &query(text),
                        candidates.as_deref().map(Vec::as_slice),
                        None,
                    )
                    .unwrap();
                candidates = (next.len() * 4 < index.entries.len() * 3).then_some(next);
                values.len()
            })
            .sum()
    });
    println!("prefix_queries_us {prefix}");
}

pub fn walk_bench(root: &str) {
    let entries = build_index(Path::new(root), None).unwrap().entries.len();
    let time = median_us(|| build_index(Path::new(root), None).unwrap().entries.len());
    println!("entries {entries}\nwalk_us {time}");
}
