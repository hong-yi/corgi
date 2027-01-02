//! `view-image`: an image over everything, drawn as characters by chafa or viu
//! (`crate::renderer`). It comes from a file on the focused pane's machine, or from this one's
//! clipboard; a file dropped on an open preview takes its place. Only what you do opens one:
//! never what a program prints.
//!
//! A path on another machine is only ever read there, through core; its bytes come here to be
//! drawn.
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

/// The biggest image fetched from another machine: what one may be on its way there
/// (`clipboard::MAX`), and the most core hands back of what a command prints.
const FETCH_MAX: usize = crate::clipboard::MAX;
/// How long fetching one may take, in seconds.
const FETCH_SECS: u64 = 60;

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
            return self.view_remote(&path, machine);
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
        self.open_preview(None, &title, Source::File(file));
        self.draw_image();
    }

    /// A file on the focused pane's machine, from its folder there.
    fn view_remote(&mut self, path: &str, machine: String) {
        let job = self.open_preview(Some(&machine), path, Source::Coming);
        let mut params = json!({"line": fetch_line(path), "on": machine, "timeout": FETCH_SECS});
        if let Some(cwd) = self.focused_cwd() {
            params["cwd"] = json!(cwd);
        }
        let (c, out) = (self.client.clone(), self.out.clone());
        tokio::spawn(async move {
            // Core ends it by then; a line that hangs is given up on a little later.
            let limit = Duration::from_secs(FETCH_SECS + 10);
            let r = match tokio::time::timeout(limit, c.call("machine.exec", params)).await {
                Ok(r) => r.map_err(|e| e.to_string()),
                Err(_) => Err(format!("{machine} took too long")),
            };
            // Megabytes of base64 are undone away from the UI.
            std::thread::spawn(move || {
                let r = r.and_then(|v| fetched(&v));
                let _ = out.send(Msg::Image(job, Update::Read(r)));
            });
        });
    }

    fn view_clipboard(&mut self) {
        let job = self.open_preview(None, "clipboard", Source::Coming);
        let command = self.config.paste.image_command.clone();
        let out = self.out.clone();
        // A thread rather than tokio's: corgi doesn't wait for it when it quits.
        std::thread::spawn(move || {
            let r = crate::clipboard::read(command.as_deref()).map(|i| i.bytes);
            let _ = out.send(Msg::Image(job, Update::Read(r)));
        });
    }

    /// A preview with nothing in it yet, in place of any other; its first job's number.
    fn open_preview(&mut self, machine: Option<&str>, title: &str, source: Source) -> u64 {
        self.image_jobs += 1;
        self.mode = Mode::Image(Box::new(View::new(
            machine,
            title,
            source,
            self.image_jobs,
            self.screen,
        )));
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

/// The shell line that prints the file `path` names there, and nothing if it isn't a regular one
/// or is too big. The path is a quoted word, and never an option: it's only tested and redirected.
fn fetch_line(path: &str) -> String {
    let file = crate::worktree::quote(path);
    format!(
        "f={file}; no() {{ echo \"$1\" >&2; exit 1; }}; \
         [ -e \"$f\" ] || no \"there's no such file\"; \
         [ -f \"$f\" ] || no \"it isn't a file\"; \
         [ -r \"$f\" ] || no \"it can't be read: permission denied\"; \
         [ \"$(($(wc -c < \"$f\")))\" -le {FETCH_MAX} ] || no \"it's over 8 MB\"; \
         head -c {FETCH_MAX} < \"$f\""
    )
}

/// The file's bytes out of core's answer, exactly as they are there.
fn fetched(v: &serde_json::Value) -> Result<Vec<u8>, String> {
    let bytes = |k: &str| crate::worktree::unbase64(v[k].as_str().unwrap_or_default());
    if v["timed_out"].as_bool() == Some(true) {
        return Err("it took too long to fetch".into());
    }
    if v["code"].as_i64() != Some(0) {
        let said = String::from_utf8_lossy(&bytes("stderr").unwrap_or_default()).into_owned();
        let last = said
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("it can't be read");
        return Err(crate::toast::clean(last));
    }
    if v["truncated"].as_bool() == Some(true) {
        return Err("only part of it came".into());
    }
    bytes("stdout").ok_or_else(|| "it came garbled".into())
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

    #[cfg(unix)]
    #[test]
    fn a_file_elsewhere_is_printed_as_it_is() {
        let dir = std::env::temp_dir().join(format!("corgi-fetch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let fetch = |path: &str| {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", &fetch_line(path)])
                .current_dir(&dir)
                .env("HOME", dir.join("sub"));
            let o = c.output().unwrap();
            let said = String::from_utf8_lossy(&o.stderr).trim().to_string();
            if o.status.success() { Ok(o.stdout) } else { Err(said) }
        };
        // Every byte there is, and no end of line after them.
        let all: Vec<u8> = (0..=255u8).cycle().take(70_000).collect();
        for name in [
            "a b.png",
            "it's \"1\".png",
            "-n.png",
            "--help",
            "$(touch pwned) `touch pwned`;touch pwned.png",
            "a\\nb\n.png",
            "~x*?.png",
            "=",
            "!",
        ] {
            std::fs::write(dir.join(name), &all).unwrap();
            assert!(fetch(name) == Ok(all.clone()), "{name:?}: {:?}", fetch(name).err());
        }
        assert!(!dir.join("pwned").exists());
        std::fs::write(dir.join("sub/home.png"), "h").unwrap();
        assert_eq!(fetch("~/home.png"), Ok(b"h".to_vec()), "its own home");
        assert_eq!(fetch("sub"), Err("it isn't a file".into()));
        assert_eq!(fetch("/dev/zero"), Err("it isn't a file".into()));
        assert_eq!(fetch("none.png"), Err("there's no such file".into()));
        let big = std::fs::File::create(dir.join("big.png")).unwrap();
        big.set_len(FETCH_MAX as u64).unwrap();
        assert_eq!(fetch("big.png").map(|b| b.len()), Ok(FETCH_MAX));
        big.set_len(FETCH_MAX as u64 + 1).unwrap();
        assert_eq!(
            fetch("big.png"),
            Err("it's over 8 MB".into()),
            "refused there, before any of it is sent"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_core_hands_back_is_checked() {
        let b64 = crate::clipboard::base64;
        let v = |code: i64, out: &[u8], err: &[u8]| json!({"code": code, "stdout": b64(out), "stderr": b64(err)});
        let raw = b"\x89PNG\r\n\x1a\n\xff\xfe\0";
        assert_eq!(fetched(&v(0, raw, b"")), Ok(raw.to_vec()), "not made into text");
        assert_eq!(
            fetched(&v(1, b"", b"x\n\x1b[31mno such\n\n")),
            Err("[31mno such".into())
        );
        let mut cut = v(0, raw, b"");
        cut["truncated"] = json!(true);
        assert!(fetched(&cut).unwrap_err().contains("only part"));
        let late = json!({"timed_out": true, "code": null, "stdout": "", "stderr": ""});
        assert!(fetched(&late).unwrap_err().contains("too long"));
        assert!(
            fetched(&json!({"code": 0, "stdout": "!!"}))
                .unwrap_err()
                .contains("garbled")
        );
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
