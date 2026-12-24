//! Settings, skills, prompt templates, project files, trust and the choice of the model, each case in
//! a tree of files with its own home directory.

use kiss_coding::context_files::{self, ContextFile};
use kiss_coding::model_choice::{ModelRequest, choose, for_session};
use kiss_coding::skills::{self, Skill};
use kiss_coding::system_prompt::{SystemPromptOptions, build_system_prompt};
use kiss_coding::{SessionManager, Settings, prompts, trust};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

fn show_settings(settings: &Settings) {
    println!("settings {}", text(settings));
    println!("problems {}", text(&settings.problems));
}

pub fn run(dir: &str) {
    let mut cases: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    cases.sort();
    for case in cases {
        println!("case {}", case.file_name().unwrap().to_str().unwrap());
        // SAFETY: this program has one thread here.
        unsafe { std::env::set_var("HOME", case.join("home")) };
        let cwd = case.join("project/sub");
        let extra = [case.join("extra"), case.join("extra/one.md"), case.join("none")];
        for trusted in [true, false] {
            show_settings(&Settings::load(&cwd, trusted));
            let skills = skills::discover(&cwd, trusted, &extra);
            for s in &skills {
                println!(
                    "skill {} {} {} {}",
                    text(&s.name),
                    text(&s.description),
                    s.file_path.display(),
                    s.disable_model_invocation
                );
            }
            let (templates, problems) = prompts::discover(&cwd, trusted, &extra);
            for t in &templates {
                println!(
                    "prompt {} {} {} {} {}",
                    text(&t.name),
                    text(&t.description),
                    text(&t.argument_hint),
                    text(&t.body),
                    t.path.display()
                );
            }
            for p in &problems {
                println!("problem {p}");
            }
            let files: Vec<ContextFile> = context_files::discover(&cwd);
            let system = context_files::system_prompt_files(&cwd, trusted);
            for tools in [vec!["read", "bash", "edit", "write"], vec!["bash", "grep"], vec!["other"], vec![]] {
                let tools: Vec<String> = tools.into_iter().map(String::from).collect();
                let append = system.append_after(tools.first().map(String::as_str));
                println!(
                    "system {}",
                    build_system_prompt(&SystemPromptOptions {
                        custom_prompt: system.replace.as_deref(),
                        append: append.as_deref(),
                        selected_tools: &tools,
                        cwd: "/work\\x",
                        context_files: &files,
                        skills: &skills,
                    })
                );
            }
        }
        println!(
            "trust {} {:?} {} {}",
            trust::has_project_resources(&cwd),
            trust::saved_decision(&cwd),
            trust::resolve(&cwd, None),
            trust::resolve(&cwd, Some(false))
        );
        for (path, trusted) in [(cwd.clone(), true), (case.clone(), false)] {
            match trust::save_decision(&path, trusted) {
                Ok(()) => println!("{}", std::fs::read_to_string(case.join("home/.kiss/agent/trust.json")).unwrap()),
                Err(error) => println!("trust error {error:#}"),
            }
        }
        choice(&cwd);
        save(&case, &cwd);
    }
}

fn choice(cwd: &Path) {
    let settings = Settings::load(cwd, false);
    let registry = kiss_ai::Registry::load(None);
    let mut manager = SessionManager::in_memory(cwd);
    manager.append_model_change("anthropic", "claude-opus-4-5").unwrap();
    for (pattern, provider, key) in [
        (None, None, false),
        (None, None, true),
        (None, Some("groq"), false),
        (Some("gpt-5"), None, false),
        (Some("openai/gpt-5.4:high"), None, false),
        (Some("zzz-none"), None, false),
    ] {
        let request = ModelRequest { pattern, provider, api_key_given: key, import_external_credentials: false };
        match choose(&request, &settings, &registry) {
            Ok(Some(chosen)) => {
                print!("chosen {}/{} ", chosen.0.provider, chosen.0.id);
                let (model, level) = for_session(&request, None, chosen, &manager, &settings, &registry);
                println!("session {}/{} {}", model.provider, model.id, level.as_str());
            }
            Ok(None) => println!("no model"),
            Err(error) => println!("choice error {error:#}"),
        }
    }
}

/// Changes some settings and saves them.
fn save(case: &Path, cwd: &Path) {
    let changes: Value =
        serde_json::from_str(&std::fs::read_to_string(case.join("changes.json")).unwrap()).unwrap();
    let mut settings = Settings::load(cwd, true);
    settings.override_for_run(|s| s.shell_path = Some("/run/only".into()));
    settings.quiet_startup = changes["quiet"] == true;
    settings.theme = changes["theme"].as_str().map(String::from);
    settings.compaction.reserve_tokens = changes["reserve"].as_u64().unwrap();
    settings.compaction.mode = serde_json::from_value(changes["mode"].clone()).unwrap();
    settings.enabled_models = serde_json::from_value(changes["enabledModels"].clone()).unwrap();
    settings.status_line = serde_json::from_value(changes["statusLine"].clone()).unwrap();
    settings.extra.remove("custom");
    settings.extra.insert("added".into(), json!([1, {"a": null}]));
    for _ in 0..2 {
        match settings.save_global() {
            Ok(()) => println!("{}", std::fs::read_to_string(case.join("home/.kiss/agent/settings.json")).unwrap()),
            Err(error) => println!("save error {error:#}"),
        }
        settings.hide_thinking_block = !settings.hide_thinking_block;
    }
}

/// Each line of `path` is what a user types, with arguments.
pub fn inputs(path: &str) {
    let list: Vec<Skill> = ["review", "a-b", "skill:x", "é"]
        .iter()
        .map(|name| Skill {
            name: name.to_string(),
            description: String::new(),
            file_path: "/none".into(),
            disable_model_invocation: false,
        })
        .collect();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = case.as_str().unwrap();
        let args = prompts::parse_args(input);
        println!("args {}", text(&args));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        println!("expand {}", text(&prompts::expand(input, &args)));
        let (header, body) = skills::split_frontmatter(input);
        println!("split {} {}", text(&header), text(&body));
        match skills::parse_invocation(input, &list) {
            Some(call) => println!("call {} {}", text(&call.skill_names), text(&call.request)),
            None => println!("no call"),
        }
    }
}
