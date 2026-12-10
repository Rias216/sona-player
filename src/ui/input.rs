use gpui::{App, Keystroke};

#[derive(Default)]
pub(crate) struct Input {
    pub(crate) value: String,
    pub(crate) cursor: usize,
    pub(crate) anchor: Option<usize>,
}
impl Input {
    pub(crate) fn set(&mut self, value: String, selected: bool) {
        self.cursor = value.len();
        self.value = value;
        self.anchor = selected.then_some(0);
    }

    pub(crate) fn selection(&self) -> Option<std::ops::Range<usize>> {
        let anchor = self.anchor.filter(|&anchor| anchor != self.cursor)?;
        Some(anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    pub(crate) fn select_all(&mut self) {
        self.cursor = self.value.len();
        self.anchor = Some(0);
    }

    fn replace(&mut self, range: std::ops::Range<usize>, text: &str) {
        self.cursor = range.start + text.len();
        self.value.replace_range(range, text);
        self.anchor = None;
    }

    pub(crate) fn key(&mut self, key: &Keystroke, cx: &App) {
        self.edit_key(key, cx, false, usize::MAX);
    }

    pub(crate) fn edit_key(
        &mut self,
        key: &Keystroke,
        cx: &App,
        multiline: bool,
        max_chars: usize,
    ) {
        use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

        let command = super::shortcut_modifier(key.modifiers) && !key.modifiers.alt;
        let mac = cfg!(target_os = "macos");
        if if mac {
            key.modifiers.control
        } else {
            key.modifiers.alt || key.modifiers.platform
        } {
            return;
        }
        let by_word = if mac { key.modifiers.alt } else { command };

        let previous = || {
            if by_word {
                self.value[..self.cursor]
                    .unicode_word_indices()
                    .next_back()
                    .map_or(0, |(start, _)| start)
            } else {
                GraphemeCursor::new(self.cursor, self.value.len(), true)
                    .prev_boundary(&self.value, 0)
                    .ok()
                    .flatten()
                    .unwrap_or(0)
            }
        };
        let next = || {
            if by_word {
                self.value
                    .unicode_word_indices()
                    .find(|&(start, _)| start > self.cursor)
                    .map_or(self.value.len(), |(start, _)| start)
            } else {
                GraphemeCursor::new(self.cursor, self.value.len(), true)
                    .next_boundary(&self.value, 0)
                    .ok()
                    .flatten()
                    .unwrap_or(self.value.len())
            }
        };

        let selection = self.selection();
        let collapse = !key.modifiers.shift && !by_word && !(mac && command);
        let destination = match key.key.as_str() {
            "left" if mac && command => Some(0),
            "right" if mac && command => Some(self.value.len()),
            "left" if collapse && selection.is_some() => {
                selection.as_ref().map(|range| range.start)
            }
            "right" if collapse && selection.is_some() => selection.as_ref().map(|range| range.end),
            "left" => Some(previous()),
            "right" => Some(next()),
            "home" => Some(0),
            "end" => Some(self.value.len()),
            _ => None,
        };
        if let Some(cursor) = destination {
            self.anchor = key
                .modifiers
                .shift
                .then_some(self.anchor.unwrap_or(self.cursor));
            self.cursor = cursor;
            return;
        }

        let insert = match (command, key.key.as_str()) {
            (_, "backspace") => {
                let range = selection.unwrap_or_else(|| previous()..self.cursor);
                self.replace(range, "");
                return;
            }
            (_, "delete") => {
                let range = selection.unwrap_or_else(|| self.cursor..next());
                self.replace(range, "");
                return;
            }
            (true, "a") => {
                self.select_all();
                return;
            }
            (true, "c" | "x") => {
                if let Some(range) = selection {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        self.value[range.clone()].to_owned(),
                    ));
                    if key.key == "x" {
                        self.replace(range, "");
                    }
                }
                return;
            }
            (true, "v") => cx.read_from_clipboard().and_then(|item| item.text()),
            (true, _) => None,
            (false, "space") => Some(" ".into()),
            (false, "enter") if multiline => Some("\n".into()),
            (false, _) => key.key_char.clone(),
        };
        if let Some(insert) = insert {
            let range = selection.unwrap_or(self.cursor..self.cursor);
            let remaining = max_chars.saturating_sub(
                self.value[..range.start].chars().count() + self.value[range.end..].chars().count(),
            );
            let text: String = insert
                .chars()
                .filter(|c| !c.is_control() || (multiline && *c == '\n'))
                .take(remaining.min(2048))
                .collect();
            if !text.is_empty() {
                self.replace(range, &text);
            }
        }
    }
}
