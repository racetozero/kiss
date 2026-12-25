//! kiss-tui: differential-rendering terminal UI library.
//!
//! Components render to `Vec<String>`. The `DiffRenderer` compares frames
//! and repaints only changed rows on the terminal main screen. Nothing else
//! writes escape sequences.

pub mod editor;
pub mod fuzzy;
pub mod keybindings;
pub mod keys;
pub mod markdown;
pub mod renderer;
pub mod select_list;
pub mod terminal;
pub mod text;
pub mod theme;
#[cfg(windows)]
mod windows_console;

pub use editor::{Editor, EditorImage, EditorSubmission, edit_single_line};
pub use keybindings::{Action, Keybindings};
pub use keys::{InputDecoder, InputEvent, Key, KeyEvent, PasteCollector};
pub use markdown::{MarkdownRenderer, MermaidMode, StreamingMarkdownCache};
pub use renderer::{CURSOR_MARKER, DiffRenderer, FrozenPrefix, FrozenRows};
pub use select_list::{SelectItem, SelectList};
pub use terminal::{BlockedKind, ProgramStatus, Terminal};
pub use theme::{Color, Theme};
