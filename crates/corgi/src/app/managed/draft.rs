//! The working draft and the immutable revision awaiting a receipt live side by side.
//! Editing a rejected submission suspends the newer draft until the correction is sent.

use corgi_tasks::{AttemptId, Command, Cursor, Dispatch, Fake, MAX_TEXT_BYTES, ProjectId, RequestId, Route, TaskId};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{Deserialize, Serialize};

/// Reference the selected outcome without copying the report into draft history.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Link {
    // Seek straight to the source's history page. Older drafts only have task/attempt.
    #[serde(default)]
    pub request: Option<RequestId>,
    pub source: TaskId,
    pub attempt: AttemptId,
    pub verify: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Editor {
    pub text: String,
    /// Always a UTF-8 boundary, including after loading a saved draft.
    pub at: usize,
    pub direct: bool,
    pub fake: Fake,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<Dispatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
}

impl Editor {
    pub fn insert(&mut self, text: &str) -> Result<(), &'static str> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t')) {
            return Err("Input contains control characters");
        }
        if self.text.len() + text.len() > MAX_TEXT_BYTES {
            return Err("Draft exceeds 16 KiB · nothing inserted");
        }
        self.text.insert_str(self.at, &text);
        self.at += text.len();
        Ok(())
    }

    fn home(&self) -> usize {
        self.text[..self.at].rfind('\n').map_or(0, |n| n + 1)
    }

    fn end(&self) -> usize {
        self.text[self.at..].find('\n').map_or(self.text.len(), |n| self.at + n)
    }

    fn vertical(&mut self, up: bool) {
        let col = self.text[self.home()..self.at].chars().count();
        if up && self.home() > 0 {
            self.at = self.home() - 1;
        } else if !up && self.end() < self.text.len() {
            self.at = self.end() + 1;
        } else {
            return;
        }
        self.at = self.home()
            + self.text[self.home()..self.end()]
                .chars()
                .take(col)
                .map(char::len_utf8)
                .sum::<usize>();
    }

    pub fn key(&mut self, k: KeyEvent) -> Result<bool, &'static str> {
        let prev = self.text[..self.at].char_indices().next_back().map_or(0, |(i, _)| i);
        let next = self.at + self.text[self.at..].chars().next().map_or(0, char::len_utf8);
        let plain = (k.modifiers - KeyModifiers::SHIFT).is_empty();
        match k.code {
            KeyCode::F(2) if self.dispatch.is_none() => self.direct = !self.direct,
            KeyCode::F(3) if self.dispatch.is_none() => {
                self.fake = match self.fake {
                    Fake::Complete => Fake::Hold,
                    Fake::Hold => Fake::Approval,
                    Fake::Approval => Fake::Complete,
                }
            }
            KeyCode::Left => self.at = prev,
            KeyCode::Right => self.at = next,
            KeyCode::Up => self.vertical(true),
            KeyCode::Down => self.vertical(false),
            KeyCode::Home => self.at = self.home(),
            KeyCode::End => self.at = self.end(),
            KeyCode::Backspace => {
                self.text.replace_range(prev..self.at, "");
                self.at = prev;
            }
            KeyCode::Delete => self.text.replace_range(self.at..next, ""),
            KeyCode::Enter if plain => self.insert("\n")?,
            KeyCode::Char(c) if plain => self.insert(&c.to_string())?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn route(&self) -> Route {
        if self.direct { Route::Direct } else { Route::Lead }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Pending {
    pub revision: u64,
    pub draft: Editor,
    pub rejected: Option<String>,
    #[serde(default)]
    pub uncertain: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Book {
    pub caller: String,
    pub cursor: Cursor,
    pub draft: Editor,
    pub pending: Option<Pending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Editor>,
    pub correction: Option<Editor>,
    pub(super) revision: u64,
    pub(super) history: Vec<Editor>,
    pub(super) browsing: Option<(usize, Editor)>,
}

impl Book {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.caller.is_empty(), "missing draft caller");
        anyhow::ensure!(
            self.correction.is_none() || self.rejected().is_some(),
            "invalid correction"
        );
        anyhow::ensure!(
            self.handoff
                .as_ref()
                .is_none_or(|e| e.link.is_some() && self.pending.is_none()),
            "invalid handoff draft"
        );
        if let Some(p) = &self.pending {
            anyhow::ensure!(p.revision == self.revision, "inconsistent draft revision");
        }
        for e in std::iter::once(&self.draft)
            .chain(&self.handoff)
            .chain(&self.history)
            .chain(self.pending.iter().map(|p| &p.draft))
            .chain(&self.correction)
            .chain(self.browsing.iter().map(|(_, e)| e))
        {
            anyhow::ensure!(
                e.text.len() <= MAX_TEXT_BYTES
                    && e.text.is_char_boundary(e.at)
                    && (e.link.is_none() || e.dispatch.is_some_and(|d| d.lead.is_none())),
                "invalid draft or cursor"
            );
        }
        Ok(())
    }

    pub fn editor(&self) -> &Editor {
        self.handoff
            .as_ref()
            .or(self.correction.as_ref())
            .unwrap_or(&self.draft)
    }

    pub fn editor_mut(&mut self) -> &mut Editor {
        self.handoff
            .as_mut()
            .or(self.correction.as_mut())
            .unwrap_or(&mut self.draft)
    }

    pub fn rejected(&self) -> Option<&str> {
        self.pending.as_ref()?.rejected.as_deref()
    }

    pub fn correct(&mut self) {
        if self.correction.take().is_none() && self.rejected().is_some() {
            if self.pending.as_ref().is_some_and(|p| p.draft.link.is_some()) {
                self.handoff = self.pending.take().map(|p| p.draft);
            } else {
                self.correction = self.pending.as_ref().map(|p| p.draft.clone());
            }
        }
    }

    pub fn recall(&mut self, previous: bool) {
        if self.handoff.is_some() || self.correction.is_some() || self.history.is_empty() {
            return;
        }
        let (i, original) = self
            .browsing
            .take()
            .unwrap_or_else(|| (self.history.len(), self.draft.clone()));
        let i = if previous {
            i.saturating_sub(1)
        } else {
            i.saturating_add(1)
        };
        if let Some(d) = self.history.get(i) {
            self.draft = d.clone();
            self.browsing = Some((i, original));
        } else {
            self.draft = original;
        }
    }

    pub fn check_queue(&self) -> Result<(), &'static str> {
        if self.pending.is_some() && self.correction.is_none() {
            return Err("Waiting for the previous receipt");
        }
        if self.editor().text.trim().is_empty() {
            return Err("Write a request first");
        }
        Ok(())
    }

    pub fn queue(&mut self) -> Result<(), &'static str> {
        self.check_queue()?;
        self.revision += 1;
        let draft = self
            .handoff
            .take()
            .or_else(|| self.correction.take())
            .unwrap_or_else(|| {
                let original = self.browsing.take().map(|(_, editor)| editor).unwrap_or_default();
                std::mem::replace(&mut self.draft, original)
            });
        self.pending = Some(Pending {
            revision: self.revision,
            draft,
            rejected: None,
            uncertain: false,
        });
        Ok(())
    }

    pub fn ready(&self) -> Option<u64> {
        self.pending
            .as_ref()
            .filter(|p| p.rejected.is_none() && !p.uncertain)
            .map(|p| p.revision)
    }

    /// Only a write containing this exact pending revision can authorize its first send.
    pub fn submit(&self, project: ProjectId, written: u64) -> Option<Command> {
        let p = self.pending.as_ref().filter(|_| self.ready() == Some(written))?;
        let caller = self.caller.clone();
        let key = format!("draft-{written}");
        let text = p.draft.text.clone();
        if let Some(link) = p.draft.link {
            return Some(Command::FollowUp {
                project,
                caller,
                key,
                source: link.source,
                worker: p.draft.dispatch?.worker,
                text,
                verify: link.verify,
            });
        }
        Some(match p.draft.dispatch {
            Some(dispatch) => Command::Dispatch {
                project,
                caller,
                key,
                text,
                dispatch,
            },
            None => Command::Submit {
                project,
                caller,
                key,
                text,
                route: p.draft.route(),
                fake: p.draft.fake,
            },
        })
    }

    pub fn saved(&mut self, revision: u64) -> bool {
        if self.ready() != Some(revision) {
            return false;
        }
        let Some(p) = self.pending.take() else { return false };
        if p.draft.link.is_some() {
            return true;
        }
        self.history.push(p.draft);
        if self.history.len() > 20 {
            self.history.remove(0);
            if let Some((i, _)) = &mut self.browsing {
                *i = i.saturating_sub(1);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_and_motion_keep_multiline_utf8_boundaries() {
        let mut e = Editor::default();
        e.insert("a雪\r\nBC\rd").unwrap();
        assert_eq!(e.text, "a雪\nBC\nd");
        for code in [
            KeyCode::Up,
            KeyCode::Up,
            KeyCode::Right,
            KeyCode::Backspace,
            KeyCode::Enter,
        ] {
            e.key(KeyEvent::new(code, KeyModifiers::NONE)).unwrap();
        }
        e.insert("語").unwrap();
        assert_eq!(e.text, "a\n語\nBC\nd");
        assert_eq!(e.at, 5);
        assert!(e.insert(&"x".repeat(MAX_TEXT_BYTES)).is_err());
        assert!(e.insert("\x1b[31m").is_err());
        assert_eq!(e.at, 5);
    }

    #[test]
    fn queueing_edited_history_restores_the_suspended_draft_immediately() {
        let mut b = Book::default();
        b.draft.insert("old").unwrap();
        b.queue().unwrap();
        assert!(b.saved(1));
        b.draft.insert("雪\nnext").unwrap();
        b.draft.at = 3;
        b.draft.direct = true;
        b.recall(true);
        b.editor_mut().insert("!").unwrap();
        b.queue().unwrap();
        assert_eq!(b.pending.as_ref().unwrap().draft.text, "old!");
        assert!(b.browsing.is_none());
        assert!(b.draft.direct);
        assert_eq!((&*b.draft.text, b.draft.at), ("雪\nnext", 3));
        b.draft.insert("!").unwrap();
        assert!(b.saved(2));
        assert_eq!((&*b.draft.text, b.draft.at), ("雪!\nnext", 4));
    }

    #[test]
    fn stale_receipt_and_rejected_correction_never_replace_newer_typing() {
        let mut b = Book::default();
        b.draft.insert("one").unwrap();
        b.queue().unwrap();
        b.draft.insert("two").unwrap();
        b.draft.at = 1;
        assert!(b.submit(ProjectId(1), 0).is_none());
        let original = b.submit(ProjectId(1), 1).unwrap();
        b.pending.as_mut().unwrap().rejected = Some("full".into());
        b.correct();
        b.editor_mut().insert("!").unwrap();
        b.queue().unwrap();
        assert_ne!(b.submit(ProjectId(1), 2).unwrap(), original);
        assert!(!b.saved(1));
        assert!(b.saved(2));
        assert!(!b.saved(2));
        assert_eq!((&*b.draft.text, b.draft.at), ("two", 1));
        b.recall(true);
        assert_eq!(b.draft.text, "one!");
        b.recall(false);
        assert_eq!((&*b.draft.text, b.draft.at), ("two", 1));
    }
}
