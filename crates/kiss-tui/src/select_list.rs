//! Filterable, scrollable selection list (model picker, session picker,
//! settings, tree view).

use crate::text::{display_width, fit_to_width, truncate_to_width, wrap_text};
use crate::theme::Theme;

#[derive(Debug, Clone)]
pub struct SelectItem {
    pub label: String,
    pub detail: Option<String>,
    /// Opaque payload index for the caller.
    pub value: usize,
}

pub struct SelectList {
    pub items: Vec<SelectItem>,
    filter: String,
    pub selected: usize,
    pub max_visible: usize,
    pub title: String,
    /// Put secondary detail on its own indented line.
    pub detail_below: bool,
    theme: Theme,
    filtered_cache: Option<Vec<usize>>,
}

impl SelectList {
    pub fn new(title: impl Into<String>, items: Vec<SelectItem>, theme: Theme) -> Self {
        SelectList {
            items,
            filter: String::new(),
            selected: 0,
            max_visible: 10,
            title: title.into(),
            detail_below: false,
            theme,
            filtered_cache: None,
        }
    }

    pub fn filtered_indices(&mut self) -> Vec<usize> {
        if let Some(cache) = &self.filtered_cache {
            return cache.clone();
        }
        let indices: Vec<usize> = if self.filter.is_empty() {
            (0..self.items.len()).collect()
        } else {
            crate::fuzzy::fuzzy_rank(&self.filter, self.items.iter().map(|i| i.label.as_str()))
        };
        self.filtered_cache = Some(indices.clone());
        indices
    }

    pub fn move_selection(&mut self, delta: isize) {
        let count = self.filtered_indices().len();
        if count == 0 {
            return;
        }
        let new = (self.selected as isize + delta).rem_euclid(count as isize);
        self.selected = new as usize;
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Edit the filter with a key, as a one-line text field. Returns whether
    /// the key was a filter edit.
    pub fn edit_filter(&mut self, key: &crate::KeyEvent) -> bool {
        let mut filter = self.filter.clone();
        if !crate::editor::edit_single_line(&mut filter, key) {
            return false;
        }
        self.set_filter(filter);
        true
    }

    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.selected = 0;
        self.filtered_cache = None;
    }

    /// Select the visible item with the given opaque value.
    ///
    /// This is useful after a caller rebuilds the item labels while it keeps
    /// the same logical choices. It also works when a filter is active.
    pub fn select_value(&mut self, value: usize) -> bool {
        let indices = self.filtered_indices();
        let Some(position) = indices
            .iter()
            .position(|index| self.items[*index].value == value)
        else {
            return false;
        };
        self.selected = position;
        true
    }

    pub fn current(&mut self) -> Option<&SelectItem> {
        let indices = self.filtered_indices();
        let idx = *indices.get(self.selected)?;
        self.items.get(idx)
    }

    /// Render only selectable rows. This is used for editor-attached
    /// completion menus, where the editor already shows the active filter.
    pub fn render_compact(&mut self, width: usize, label_prefix: &str) -> Vec<String> {
        let theme = self.theme.clone();
        let indices = self.filtered_indices();
        if indices.is_empty() {
            return vec![theme.fg("dim", "  No matching commands")];
        }

        let visible = self.max_visible.min(indices.len());
        let start = self
            .selected
            .saturating_sub(visible / 2)
            .min(indices.len().saturating_sub(visible));
        let widest = indices
            .iter()
            .map(|index| display_width(&format!("{label_prefix}{}", self.items[*index].label)))
            .max()
            .unwrap_or(0);
        // Use the available row width for long primary labels. File
        // completion puts the base name here and the full path in detail.
        let primary_width = (widest + 2).max(12).min(width.max(1));
        let mut lines = Vec::with_capacity(visible);

        for (row, &item_idx) in indices[start..start + visible].iter().enumerate() {
            let absolute = start + row;
            let item = &self.items[item_idx];
            let marker = if absolute == self.selected {
                "→ "
            } else {
                "  "
            };
            // A compact row is one terminal row. A newline from a skill
            // description (YAML `>` or `|`) would move the cursor to another
            // row, and the renderer would then write later rows in the wrong place.
            let one_line = |text: &str| text.replace(|c: char| c.is_control(), " ");
            let primary = one_line(&format!("{label_prefix}{}", item.label));
            let primary = truncate_to_width(&primary, primary_width.saturating_sub(2));
            let mut line = format!("{marker}{primary}");
            if width > 40
                && let Some(detail) = &item.detail
            {
                let used = display_width(&line);
                let padding = primary_width.saturating_add(2).saturating_sub(used).max(1);
                let remaining = width.saturating_sub(used + padding);
                if remaining > 10 {
                    line.push_str(&" ".repeat(padding));
                    line.push_str(
                        &theme.fg("muted", &truncate_to_width(&one_line(detail), remaining)),
                    );
                }
            }
            let line = if display_width(&line) > width {
                truncate_to_width(&crate::text::strip_ansi(&line), width)
            } else {
                line
            };
            if absolute == self.selected {
                lines.push(theme.fg("accent", &line));
            } else {
                lines.push(line);
            }
        }
        lines
    }

    /// "(selected/total)" when the compact rows do not show every match.
    /// Callers put it on their own status row so the menu height is stable.
    pub fn position_label(&mut self) -> Option<String> {
        let count = self.filtered_indices().len();
        (count > self.max_visible).then(|| format!("({}/{count})", self.selected + 1))
    }
}

impl SelectList {
    /// The list as lines no wider than `width`.
    pub fn render(&mut self, width: usize) -> Vec<String> {
        let mut lines = Vec::new();
        let theme = self.theme.clone();
        lines.extend(
            wrap_text(&self.title, width)
                .into_iter()
                .map(|line| theme.fg("accent", &theme.bold(&line))),
        );
        if !self.filter.is_empty() {
            lines.extend(
                wrap_text(&format!("filter: {}", self.filter), width)
                    .into_iter()
                    .map(|line| theme.fg("muted", &line)),
            );
        }
        let indices = self.filtered_indices();
        if indices.is_empty() {
            lines.push(theme.fg("dim", "(no matches)"));
            return lines;
        }
        let visible = self.max_visible.min(indices.len());
        // Scroll window centered on selection.
        let start = self
            .selected
            .saturating_sub(visible / 2)
            .min(indices.len().saturating_sub(visible));
        for (row, &item_idx) in indices[start..start + visible].iter().enumerate() {
            let absolute = start + row;
            let item = &self.items[item_idx];
            let mut label = item.label.clone();
            if !self.detail_below
                && let Some(detail) = &item.detail
            {
                label.push_str(&format!("  {detail}"));
            }
            let mut item_lines = wrap_text(&label, width.saturating_sub(2).max(1))
                .into_iter()
                .map(|text| (text, false))
                .collect::<Vec<_>>();
            if self.detail_below
                && let Some(detail) = &item.detail
            {
                item_lines.extend(
                    wrap_text(detail, width.saturating_sub(4).max(1))
                        .into_iter()
                        .map(|text| (format!("  {text}"), true)),
                );
            }
            for (part, (text, is_detail)) in item_lines.into_iter().enumerate() {
                let marker = if part == 0 && absolute == self.selected {
                    "→ "
                } else {
                    "  "
                };
                let mut line = format!("{marker}{text}");
                if is_detail && absolute != self.selected {
                    line = theme.fg("muted", &line);
                }
                if absolute == self.selected {
                    lines.push(format!(
                        "{}{}\x1b[49m",
                        theme.color("selectedBg").bg_code(),
                        fit_to_width(&line, width)
                    ));
                } else {
                    lines.push(line);
                }
            }
        }
        if let Some(position) = self.position_label() {
            lines.push(theme.fg("dim", &position));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> SelectList {
        let items = (0..3)
            .map(|i| SelectItem {
                label: format!("item-{i}"),
                detail: None,
                value: i,
            })
            .collect();
        SelectList::new("Pick", items, Theme::dark())
    }

    #[test]
    fn selection_wraps() {
        let mut l = list();
        l.move_selection(-1);
        assert_eq!(l.selected, 2);
        l.move_selection(1);
        assert_eq!(l.selected, 0);
    }

    #[test]
    fn filter_narrows() {
        let mut l = list();
        l.set_filter("item-2".into());
        assert_eq!(l.filtered_indices(), vec![2]);
        assert_eq!(l.current().unwrap().value, 2);
    }

    #[test]
    fn selection_can_be_restored_by_value_with_a_filter() {
        let mut list = SelectList::new(
            "Settings",
            vec![
                SelectItem {
                    label: "Auto compaction".into(),
                    detail: Some("on".into()),
                    value: 6,
                },
                SelectItem {
                    label: "Automatic retry".into(),
                    detail: Some("off".into()),
                    value: 7,
                },
                SelectItem {
                    label: "Automatic recap".into(),
                    detail: Some("on".into()),
                    value: 12,
                },
            ],
            Theme::dark(),
        );
        list.set_filter("automatic".into());

        assert!(list.select_value(12));
        assert_eq!(list.selected, 1);
        assert_eq!(list.current().map(|item| item.value), Some(12));
        assert!(!list.select_value(6));
        assert_eq!(list.current().map(|item| item.value), Some(12));
    }

    #[test]
    fn renders_within_width() {
        let mut l = list();
        for line in l.render(20) {
            assert!(crate::text::display_width(&line) <= 20);
        }
    }

    #[test]
    fn compact_render_has_no_title_or_filter_row() {
        let mut list = list();
        list.set_filter("item".into());
        let rendered = list.render_compact(60, "");
        let plain: Vec<String> = rendered
            .iter()
            .map(|line| crate::text::strip_ansi(line))
            .collect();
        assert!(plain[0].contains("item-0"));
        assert!(plain.iter().all(|line| !line.contains("Pick")));
        assert!(plain.iter().all(|line| !line.contains("filter:")));
    }

    #[test]
    fn compact_render_keeps_a_file_name_when_the_row_has_room() {
        let file_name = "a_complete_file_name_that_is_longer_than_32.rs";
        let mut list = SelectList::new(
            "Files",
            vec![SelectItem {
                label: file_name.into(),
                detail: Some(format!("src/generated/{file_name}")),
                value: 0,
            }],
            Theme::dark(),
        );
        let rendered = list.render_compact(80, "");
        let plain = crate::text::strip_ansi(&rendered[0]);
        assert!(plain.contains(file_name));
    }

    #[test]
    fn compact_rows_turn_control_characters_into_spaces() {
        let mut list = SelectList::new(
            "Skills",
            vec![SelectItem {
                label: "handoff".into(),
                detail: Some("Compact the conversation.\nKeep\tdecisions.\n".into()),
                value: 0,
            }],
            Theme::dark(),
        );
        let plain = crate::text::strip_ansi(&list.render_compact(80, "")[0]);
        assert!(
            plain
                .trim_end()
                .ends_with("Compact the conversation. Keep decisions.")
        );
    }

    #[test]
    fn regular_rows_wrap_without_ellipsis() {
        let mut list = SelectList::new(
            "A long picker title",
            vec![SelectItem {
                label: "a long session name".into(),
                detail: Some("12 entries".into()),
                value: 0,
            }],
            Theme::dark(),
        );
        let lines = list.render(12);
        let plain = lines
            .iter()
            .map(|line| crate::text::strip_ansi(line))
            .collect::<Vec<_>>();
        assert!(plain.len() > 3);
        assert!(plain.iter().all(|line| !line.contains('…')));
        assert_eq!(plain.iter().filter(|line| line.starts_with('→')).count(), 1);
        assert!(plain.iter().skip(1).any(|line| line.starts_with("  ")));
    }

    #[test]
    fn detail_below_makes_a_compact_two_line_item() {
        let mut list = SelectList::new(
            "Sessions",
            vec![SelectItem {
                label: "Fix the renderer".into(),
                detail: Some("Codex · 12 entries · ~/dev/kiss".into()),
                value: 0,
            }],
            Theme::dark(),
        );
        list.detail_below = true;
        let plain = list
            .render(80)
            .into_iter()
            .map(|line| crate::text::strip_ansi(&line))
            .collect::<Vec<_>>();
        assert_eq!(plain.len(), 3);
        assert!(plain[1].starts_with("→ Fix the renderer"));
        assert!(plain[2].starts_with("    Codex · 12 entries"));
    }
}
