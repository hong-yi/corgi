//! One field of a form: its kinds, its value, and editing its text.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text,
    /// A folder: the ones that match are listed as it's typed (when `local`, on this machine).
    Path {
        local: bool,
    },
    /// One of `options` (value, label).
    Select {
        options: Vec<(String, String)>,
        at: usize,
    },
    /// On or off.
    Toggle(bool),
}

#[derive(Clone, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: String,
    pub kind: Kind,
    /// Text and path fields: the value, and the cursor in it (in chars).
    pub text: String,
    pub cursor: usize,
    /// Shown dimmed in an empty text field.
    pub placeholder: String,
    /// Not shown, and skipped by Tab (a field only some choices need).
    pub hidden: bool,
}

impl Field {
    pub fn text(key: &'static str, label: &str, value: &str, placeholder: &str) -> Field {
        Field {
            key,
            label: label.into(),
            kind: Kind::Text,
            text: value.into(),
            cursor: value.chars().count(),
            placeholder: placeholder.into(),
            hidden: false,
        }
    }

    pub fn path(key: &'static str, label: &str, value: &str, local: bool) -> Field {
        Field {
            kind: Kind::Path { local },
            ..Field::text(key, label, value, "")
        }
    }

    pub fn select(key: &'static str, label: &str, options: Vec<(String, String)>, at: usize) -> Field {
        let at = at.min(options.len().saturating_sub(1));
        Field {
            kind: Kind::Select { options, at },
            ..Field::text(key, label, "", "")
        }
    }

    pub fn toggle(key: &'static str, label: &str, on: bool) -> Field {
        Field {
            kind: Kind::Toggle(on),
            ..Field::text(key, label, "", "")
        }
    }

    /// The value as a string: text, the selected option's value, or `"true"`/`"false"`.
    pub fn value(&self) -> String {
        match &self.kind {
            Kind::Text | Kind::Path { .. } => self.text.clone(),
            Kind::Select { options, at } => options.get(*at).map(|o| o.0.clone()).unwrap_or_default(),
            Kind::Toggle(on) => on.to_string(),
        }
    }

    fn byte(&self, char_at: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_at)
            .map_or(self.text.len(), |(i, _)| i)
    }

    fn insert(&mut self, s: &str) {
        let at = self.byte(self.cursor);
        self.text.insert_str(at, s);
        self.cursor += s.chars().count();
    }

    /// Delete chars `from..to` (char positions); the cursor goes to `from`.
    fn delete(&mut self, from: usize, to: usize) {
        let (a, b) = (self.byte(from), self.byte(to));
        self.text.replace_range(a..b, "");
        self.cursor = from;
    }

    /// Paste `text` at the cursor: its first line, without control characters. A path goes in
    /// without the spaces and line ends copied around it. True if anything went in.
    pub(super) fn paste(&mut self, text: &str) -> bool {
        let path = match self.kind {
            Kind::Text => false,
            Kind::Path { .. } => true,
            Kind::Select { .. } | Kind::Toggle(_) => return false,
        };
        let text = if path { text.trim_start() } else { text };
        // Terminals send a pasted line end as `\r` too.
        let line = text.split(['\r', '\n']).next().unwrap_or_default();
        let line: String = line.chars().filter(|c| !c.is_control()).collect();
        let line = if path { line.trim() } else { &line };
        self.insert(line);
        !line.is_empty()
    }

    /// Edit with `k`. True if it was an editing key.
    pub(super) fn edit(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let n = self.text.chars().count();
        match k.code {
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Char('b') if ctrl => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(n),
            KeyCode::Char('f') if ctrl => self.cursor = (self.cursor + 1).min(n),
            KeyCode::Home => self.cursor = 0,
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::End => self.cursor = n,
            KeyCode::Char('e') if ctrl => self.cursor = n,
            KeyCode::Backspace if self.cursor > 0 => self.delete(self.cursor - 1, self.cursor),
            KeyCode::Backspace => {}
            KeyCode::Delete if self.cursor < n => self.delete(self.cursor, self.cursor + 1),
            KeyCode::Char('d') if ctrl && self.cursor < n => self.delete(self.cursor, self.cursor + 1),
            KeyCode::Delete => {}
            KeyCode::Char('d') if ctrl => {}
            KeyCode::Char('k') if ctrl => self.delete(self.cursor, n),
            KeyCode::Char('u') if ctrl => self.delete(0, self.cursor),
            KeyCode::Char('w') if ctrl => {
                // The word before the cursor (and the separators after it), shell-style.
                let chars: Vec<char> = self.text.chars().collect();
                let mut i = self.cursor;
                while i > 0 && matches!(chars[i - 1], ' ' | '/') {
                    i -= 1;
                }
                while i > 0 && !matches!(chars[i - 1], ' ' | '/') {
                    i -= 1;
                }
                self.delete(i, self.cursor);
            }
            KeyCode::Char(c) if !ctrl && !alt => self.insert(&c.to_string()),
            _ => return false,
        }
        true
    }
}
