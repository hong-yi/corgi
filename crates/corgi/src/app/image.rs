//! `view-image`: an image over everything, drawn as characters by chafa or viu
//! (`crate::renderer`). It comes from a file, or from this machine's clipboard; a file dropped
//! on an open preview takes its place. Only what you do opens one: never what a program prints.
//!
//! Reading, drawing and waiting happen on threads of their own. Each answer carries the number
//! of the job it's for, so one that's late for a preview that's closed, or has moved on, is
//! ignored.

use super::*;
use crate::image::Header;
use crate::preview::{Shown, Source, View};
use crate::process::Input;
use crate::renderer::{Canvas, Tool};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What came of a preview's job.
#[derive(Debug)]
pub enum Update {
    /// The image itself.
    Read(Result<Vec<u8>, String>),
    Drawn(Result<(Tool, Header, crate::image::Drawing), String>),
}

impl App {
    /// `view-image`: a file, by its path from the focused pane's folder, or the clipboard's image.
    pub(super) fn view_image(&mut self, path: Option<String>) {
        let Some(path) = path else {
            return self.view_clipboard();
        };
        let remote = self
            .window()
            .and_then(|w| crate::machines::of(&w.focus).map(str::to_string));
        if let Some(machine) = remote {
            self.notify(format!(
                "view-image: {path} is on {machine}; only files here can be shown"
            ));
            return;
        }
        match local(&path, self.focused_cwd().as_deref(), &crate::paths::home()) {
            Some(file) => self.view_file(file),
            None => self.notify(format!("view-image: {path}: no folder to look for it in")),
        }
    }

    fn view_file(&mut self, file: PathBuf) {
        let home = crate::paths::home().display().to_string();
        let shown = file.display().to_string();
        let title = match shown.strip_prefix(&home).filter(|r| r.starts_with('/')) {
            Some(rest) => format!("~{rest}"),
            None => shown,
        };
        self.open_preview(&title, Source::File(file));
        self.draw_image();
    }

    fn view_clipboard(&mut self) {
        let job = self.open_preview("clipboard", Source::Coming);
        let command = self.config.paste.image_command.clone();
        let out = self.out.clone();
        // A thread rather than tokio's: corgi doesn't wait for it when it quits.
        std::thread::spawn(move || {
            let r = crate::clipboard::read(command.as_deref()).map(|i| i.bytes);
            let _ = out.send(Msg::Image(job, Update::Read(r)));
        });
    }

    /// A preview with nothing in it yet, in place of any other; its first job's number.
    fn open_preview(&mut self, title: &str, source: Source) -> u64 {
        self.image_jobs += 1;
        self.mode = Mode::Image(Box::new(View::new(title, source, self.image_jobs, self.screen)));
        self.image_jobs
    }

    /// Have the image drawn for the room there is, in place of any drawing under way.
    fn draw_image(&mut self) {
        let Mode::Image(v) = &mut self.mode else { return };
        self.image_jobs += 1;
        v.job = self.image_jobs;
        v.cancel.cancel();
        v.cancel = Default::default();
        let canvas = Canvas {
            room: v.room,
            cell: self.display.as_ref().and_then(|d| d.cell).unwrap_or(crate::image::CELL),
        };
        let (job, source, cancel) = (v.job, v.source.clone(), v.cancel.clone());
        let (known, out) = (self.image_tool.clone(), self.out.clone());
        std::thread::spawn(move || {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut header = None;
            let input = || {
                let (input, h) = open(&source)?;
                header = Some(h);
                Ok((input, h))
            };
            let r = crate::renderer::draw(known, &path, input, canvas, &cancel);
            let r = match (r, header) {
                (Ok((tool, drawing)), Some(h)) => Ok((tool, h, drawing)),
                (Err(e), _) => Err(e),
                (Ok(_), None) => Err("nothing was read".into()),
            };
            let _ = out.send(Msg::Image(job, Update::Drawn(r)));
        });
    }

    /// An answer: false if nobody waits for it any more.
    pub(super) fn image_update(&mut self, job: u64, update: Update) -> bool {
        let Mode::Image(v) = &mut self.mode else { return false };
        if v.job != job {
            return false;
        }
        match update {
            Update::Read(Ok(bytes)) => {
                v.source = Source::Bytes(Arc::new(bytes));
                self.draw_image();
            }
            Update::Drawn(Ok((tool, h, drawing))) => {
                let size = h.size.map(|(w, h)| format!(" · {w}x{h}")).unwrap_or_default();
                v.shown = Shown::Image {
                    drawing,
                    about: format!("{}{size} · {}", h.kind, tool.kind.name()),
                };
                self.image_tool = Some(tool);
            }
            Update::Read(Err(e)) | Update::Drawn(Err(e)) => v.shown = Shown::Error(e),
        }
        true
    }

    /// When an open preview is to be drawn again for the window's new size.
    pub(super) fn image_deadline(&self) -> Option<Instant> {
        match &self.mode {
            Mode::Image(v) => v.deadline(),
            _ => None,
        }
    }

    /// Draw it again, if that's due.
    pub(super) fn image_settled(&mut self, now: Instant) {
        if let Mode::Image(v) = &mut self.mode
            && v.due(now)
        {
            self.draw_image();
        }
    }

    pub(super) fn image_key(&mut self, v: Box<View>, k: KeyEvent) {
        if !matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) {
            self.mode = Mode::Image(v);
        }
    }

    /// A paste while a preview is open: an image file dropped on it is shown instead. It's on
    /// this machine, whatever pane is behind. Anything else does nothing.
    pub(super) fn image_paste(&mut self, text: &str) {
        if let Some(file) = crate::clipboard::dropped(text) {
            self.view_file(file);
        }
    }
}

/// The file `path` names on this machine, from a pane's folder; `None` if it's relative and
/// there's no such folder.
fn local(path: &str, cwd: Option<&str>, home: &Path) -> Option<PathBuf> {
    if let Some(rest) = path.strip_prefix("~/") {
        return Some(home.join(rest));
    }
    if Path::new(path).is_absolute() {
        return Some(path.into());
    }
    cwd.map(Path::new).filter(|c| c.is_absolute()).map(|c| c.join(path))
}

/// The image, for a program to read from its start, and what it says of itself.
fn open(source: &Source) -> Result<(Input, Header), String> {
    match source {
        Source::Coming => Err("it isn't here yet".into()),
        Source::Bytes(b) => Ok((Input::Bytes(b.clone()), crate::image::header(b)?)),
        Source::File(path) => open_file(path),
    }
}

/// A regular file of at most `image::FILE_MAX`. Anything else that has a path isn't read at all:
/// a pipe or a device could keep it waiting, or never end.
fn open_file(path: &Path) -> Result<(Input, Header), String> {
    use std::io::{Read, Seek};
    let why = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "there's no such file".to_string(),
        std::io::ErrorKind::PermissionDenied => "it can't be read: permission denied".to_string(),
        _ => format!("it can't be read: {e}"),
    };
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // Opening a pipe nobody writes to doesn't wait.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let mut file = options.open(path).map_err(why)?;
    let meta = file.metadata().map_err(why)?;
    if !meta.is_file() {
        return Err("it isn't a file".into());
    }
    if meta.len() > crate::image::FILE_MAX as u64 {
        return Err("it's over 32 MB".into());
    }
    let mut head = Vec::new();
    (&mut file)
        .take(crate::image::HEAD as u64)
        .read_to_end(&mut head)
        .map_err(why)?;
    let header = crate::image::header(&head)?;
    file.rewind().map_err(why)?;
    Ok((Input::File(file), header))
}

/// A path as it's typed or dropped at the prompt: one that's quoted or escaped, as a shell (and a
/// terminal, for a dropped file) would have it, is undone; any other is as it is, spaces too.
pub(super) fn typed(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    match crate::commands::words(text).as_deref() {
        Ok([one]) => Some(one.clone()),
        _ => Some(text.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_start_from_the_panes_folder() {
        let home = Path::new("/home/me");
        let at = |p: &str, cwd| local(p, cwd, home).map(|p| p.display().to_string());
        assert_eq!(at("shot 1.png", Some("/src/a")).as_deref(), Some("/src/a/shot 1.png"));
        assert_eq!(at("/x/y.png", Some("/src/a")).as_deref(), Some("/x/y.png"));
        assert_eq!(at("~/y.png", None).as_deref(), Some("/home/me/y.png"));
        assert_eq!(at("y.png", None), None);
        assert_eq!(at("y.png", Some("")), None, "never corgi's own folder");
    }

    #[test]
    fn a_typed_path_may_be_quoted_escaped_or_plain() {
        for (text, path) in [
            ("shot.png", "shot.png"),
            ("  my shot.png ", "my shot.png"),
            ("'my shot.png'", "my shot.png"),
            ("/a/my\\ shot\\ \\(1\\).png ", "/a/my shot (1).png"),
            ("it's mine.png", "it's mine.png"),
            ("-x.png", "-x.png"),
        ] {
            assert_eq!(typed(text).as_deref(), Some(path), "{text:?}");
        }
        assert_eq!(typed("  "), None, "the clipboard");
    }

    #[cfg(unix)]
    #[test]
    fn only_regular_image_files_are_opened() {
        let dir = std::env::temp_dir().join(format!("corgi-view-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let no = |p: &Path| open_file(p).err().unwrap();
        let png = include_bytes!("../../tests/fixtures/halves.png");
        std::fs::write(dir.join("a.png"), png).unwrap();
        let (input, h) = open_file(&dir.join("a.png")).unwrap();
        assert_eq!((h.kind, h.size), ("PNG", Some((64, 32))));
        let Input::File(mut f) = input else {
            panic!("read by corgi")
        };
        let mut all = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut all).unwrap();
        assert_eq!(all, png, "from its start");
        std::os::unix::fs::symlink(dir.join("a.png"), dir.join("link.png")).unwrap();
        assert!(open_file(&dir.join("link.png")).is_ok());

        std::fs::write(dir.join("b.png"), "# Notes").unwrap();
        assert!(no(&dir.join("b.png")).contains("isn't a PNG"));
        assert_eq!(no(&dir), "it isn't a file");
        assert_eq!(no(&dir.join("none.png")), "there's no such file");
        assert_eq!(no(Path::new("/dev/zero")), "it isn't a file");
        // A pipe nobody writes to: no wait.
        let pipe = dir.join("pipe.png");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        assert_eq!(no(&pipe), "it isn't a file");
        // Too big, by its size alone.
        let big = std::fs::File::create(dir.join("big.png")).unwrap();
        big.set_len(crate::image::FILE_MAX as u64 + 1).unwrap();
        assert_eq!(no(&dir.join("big.png")), "it's over 32 MB");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
