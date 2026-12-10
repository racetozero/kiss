//! App-level keybindings: defaults plus `~/.kiss/agent/keybindings.json`
//! overrides mapping action names to key specs.

use crate::keys::KeyEvent;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Submit,
    Newline,
    QueueFollowUp,
    Dequeue,
    Abort,
    Quit,
    CycleModel,
    CycleModelBackward,
    SelectModel,
    SaveDefault,
    CycleThinking,
    ToggleThinking,
    CopyLastResponse,
    OpenTree,
    ExternalEditor,
    HistoryPrev,
    HistoryNext,
    ExpandTools,
    Clear,
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::Submit => "submit",
            Action::Newline => "newline",
            Action::QueueFollowUp => "queueFollowUp",
            Action::Dequeue => "dequeue",
            Action::Abort => "abort",
            Action::Quit => "quit",
            Action::CycleModel => "cycleModel",
            Action::CycleModelBackward => "cycleModelBackward",
            Action::SelectModel => "selectModel",
            Action::SaveDefault => "saveDefault",
            Action::CycleThinking => "cycleThinking",
            Action::ToggleThinking => "toggleThinking",
            Action::CopyLastResponse => "copyLastResponse",
            Action::OpenTree => "openTree",
            Action::ExternalEditor => "externalEditor",
            Action::HistoryPrev => "historyPrev",
            Action::HistoryNext => "historyNext",
            Action::ExpandTools => "expandTools",
            Action::Clear => "clear",
        }
    }

    fn all() -> &'static [Action] {
        &[
            Action::Submit,
            Action::Newline,
            Action::QueueFollowUp,
            Action::Dequeue,
            Action::Abort,
            Action::Quit,
            Action::CycleModel,
            Action::CycleModelBackward,
            Action::SelectModel,
            Action::SaveDefault,
            Action::CycleThinking,
            Action::ToggleThinking,
            Action::CopyLastResponse,
            Action::OpenTree,
            Action::ExternalEditor,
            Action::HistoryPrev,
            Action::HistoryNext,
            Action::ExpandTools,
            Action::Clear,
        ]
    }

    fn default_spec(&self) -> &'static str {
        match self {
            Action::Submit => "enter",
            Action::Newline => "shift+enter",
            Action::QueueFollowUp => "ctrl+enter",
            Action::Dequeue => "alt+up",
            Action::Abort => "escape",
            Action::Quit => "ctrl+d",
            Action::CycleModel => "ctrl+p",
            Action::CycleModelBackward => "shift+ctrl+p",
            Action::SelectModel => "ctrl+l",
            Action::SaveDefault => "ctrl+s",
            Action::CycleThinking => "shift+tab",
            Action::ToggleThinking => "ctrl+t",
            Action::CopyLastResponse => "ctrl+x",
            Action::OpenTree => "",
            Action::ExternalEditor => "ctrl+g",
            Action::HistoryPrev => "up",
            Action::HistoryNext => "down",
            Action::ExpandTools => "ctrl+r",
            Action::Clear => "ctrl+c",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Keybindings {
    map: HashMap<KeyEvent, Action>,
}

impl Default for Keybindings {
    fn default() -> Self {
        let mut map = HashMap::new();
        for action in Action::all() {
            if let Some(key) = KeyEvent::parse(action.default_spec()) {
                map.insert(key, *action);
            }
        }
        Keybindings { map }
    }
}

impl Keybindings {
    /// Apply user overrides from `path`: {"cycleModel": "ctrl+m", ...}.
    /// Returns a warning when the file exists but is not a JSON object of
    /// action names to key strings; the defaults then stay in effect.
    pub fn load_overrides(&mut self, path: &std::path::Path) -> Option<String> {
        let text = std::fs::read_to_string(path).ok()?;
        let overrides = match serde_json::from_str::<HashMap<String, String>>(
            text.trim_start_matches('\u{feff}'),
        ) {
            Ok(overrides) => overrides,
            Err(error) => {
                return Some(format!(
                    "invalid keybindings file {}: {error}. It must be a JSON object of action names to keys, such as {{\"cycleModel\": \"ctrl+m\"}}. KISS uses the default keybindings until you fix the file and run /reload",
                    path.display()
                ));
            }
        };
        for (action_name, spec) in overrides {
            let Some(action) = Action::all()
                .iter()
                .find(|a| a.name() == action_name)
                .copied()
            else {
                continue;
            };
            let Some(key) = KeyEvent::parse(&spec) else {
                continue;
            };
            self.map.retain(|_, a| *a != action);
            self.map.insert(key, action);
        }
        None
    }

    pub fn action_for(&self, key: &KeyEvent) -> Option<Action> {
        self.map.get(key).copied()
    }

    pub fn key_for(&self, action: Action) -> Option<&KeyEvent> {
        self.map
            .iter()
            .find_map(|(key, mapped)| (*mapped == action).then_some(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_file_warns_and_keeps_the_defaults() {
        let path = std::env::temp_dir().join(format!(
            "kiss-keybindings-{}-{:?}.json",
            std::process::id(),
            std::thread::current().id()
        ));
        let mut kb = Keybindings::default();
        assert_eq!(kb.load_overrides(&path), None, "a missing file is fine");
        std::fs::write(&path, r#"{"cycleModel": "ctrl+m",}"#).unwrap();
        let warning = kb.load_overrides(&path).unwrap();
        assert!(warning.contains("invalid keybindings file"), "{warning}");
        assert_eq!(
            kb.action_for(&KeyEvent::parse("ctrl+p").unwrap()),
            Some(Action::CycleModel)
        );
        std::fs::write(&path, "\u{feff}{\"cycleModel\": \"ctrl+m\"}").unwrap();
        assert_eq!(kb.load_overrides(&path), None);
        assert_eq!(
            kb.action_for(&KeyEvent::parse("ctrl+m").unwrap()),
            Some(Action::CycleModel)
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn defaults_resolve() {
        let kb = Keybindings::default();
        assert_eq!(
            kb.action_for(&KeyEvent::parse("enter").unwrap()),
            Some(Action::Submit)
        );
        assert_eq!(
            kb.action_for(&KeyEvent::parse("ctrl+p").unwrap()),
            Some(Action::CycleModel)
        );
        assert_eq!(
            kb.action_for(&KeyEvent::parse("shift+ctrl+p").unwrap()),
            Some(Action::CycleModelBackward)
        );
        assert_eq!(
            kb.action_for(&KeyEvent::parse("shift+tab").unwrap()),
            Some(Action::CycleThinking)
        );
        assert_eq!(
            kb.action_for(&KeyEvent::parse("ctrl+s").unwrap()),
            Some(Action::SaveDefault)
        );
        assert_eq!(
            kb.action_for(&KeyEvent::parse("ctrl+d").unwrap()),
            Some(Action::Quit)
        );
        assert_eq!(
            kb.action_for(&KeyEvent::parse("shift+enter").unwrap()),
            Some(Action::Newline)
        );
        assert_eq!(
            kb.action_for(&KeyEvent::parse("ctrl+enter").unwrap()),
            Some(Action::QueueFollowUp)
        );
        assert_eq!(kb.action_for(&KeyEvent::parse("alt+enter").unwrap()), None);
        assert_eq!(
            kb.action_for(&KeyEvent::parse("ctrl+r").unwrap()),
            Some(Action::ExpandTools)
        );
        assert_eq!(
            kb.key_for(Action::SaveDefault).map(ToString::to_string),
            Some("ctrl+s".into())
        );
    }
}
