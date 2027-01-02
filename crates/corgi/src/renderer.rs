//! The programs that draw an image as coloured characters: chafa, else viu.
//!
//! Neither comes with corgi, and nothing looks for them until the first preview ([`draw`]). They
//! are run directly (no shell), with the image on their input, in a process group of their own
//! that's killed when they take too long or nobody wants the answer any more. What they print
//! goes through [`Drawing::read`] and nowhere else.

use crate::image::{Drawing, Header};
use crate::process::{self, Cancel, Failed, Input};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long drawing an image may take.
const DEADLINE: Duration = Duration::from_secs(3);
/// The most a renderer may print: a few times what a whole big screen takes.
const OUTPUT_MAX: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Chafa,
    Viu,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Chafa => "chafa",
            Kind::Viu => "viu",
        }
    }
}

/// A renderer that was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub kind: Kind,
    path: PathBuf,
}

/// What there is to draw on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    /// Columns and rows.
    pub room: (u16, u16),
    /// A cell's width and height in pixels.
    pub cell: [u16; 2],
}

/// The first `name` that can be run in the folders of `path` (a `PATH`). Only absolute ones:
/// an empty or relative entry means whatever folder corgi happens to be in.
fn find(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| runnable(p))
}

fn runnable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else { return false };
    #[cfg(unix)]
    let may = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let may = true;
    m.is_file() && may
}

/// The options that make it draw characters in full colour, one still picture, as big as the
/// canvas lets it, without asking the terminal anything; the image comes on its input.
fn args(kind: Kind, canvas: Canvas, image: Header) -> Vec<String> {
    let (cols, rows) = canvas.room;
    let [w, h] = canvas.cell.map(|n| n.max(1));
    let (fixed, size): (&[&str], Vec<String>) = match kind {
        // It keeps the image's shape itself, and turns a photo the right way up first.
        Kind::Chafa => (
            &[
                "--format=symbols",
                "--probe=off",
                "--animate=off",
                "--colors=full",
                "--polite=on",
                "--optimize=0",
            ],
            vec![format!("--size={cols}x{rows}"), format!("--font-ratio={w}/{h}")],
        ),
        // It stretches the image to both sides if it's given both.
        Kind::Viu => {
            let size = match image.size {
                Some(size) => {
                    let (c, r) = crate::image::fit(size, canvas.cell, canvas.room);
                    vec!["-w".into(), c.to_string(), "-h".into(), r.to_string()]
                }
                None => vec!["-w".into(), cols.to_string()],
            };
            (&["--protocol", "blocks", "--static"], size)
        }
    };
    let mut all: Vec<String> = fixed.iter().map(|s| s.to_string()).collect();
    all.extend(size);
    all.push("-".into());
    all
}

/// How one renderer did.
enum Tried {
    Drew(Drawing),
    /// It isn't there, or doesn't know the options: another may do.
    Useless,
    /// It's the image, or what came of it: another isn't tried.
    Failed(String),
}

fn attempt(tool: &Tool, input: Input, canvas: Canvas, image: Header, cancel: &Cancel) -> Tried {
    let name = tool.kind.name();
    let args = args(tool.kind, canvas, image);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let o = match process::run_with(&tool.path, &args, input, DEADLINE, OUTPUT_MAX, cancel) {
        Ok(o) => o,
        Err(Failed::Missing | Failed::Broken(_)) => return Tried::Useless,
        Err(Failed::Late) => return Tried::Failed(format!("{name} took too long")),
        Err(Failed::Cancelled) => return Tried::Failed("cancelled".into()),
    };
    if !o.ok {
        let said = crate::toast::clean(&String::from_utf8_lossy(&o.errors));
        if outdated(&said) {
            return Tried::Useless;
        }
        return Tried::Failed(if said.is_empty() {
            format!("{name} can't draw it")
        } else {
            format!("{name} can't draw it: {}", said.chars().take(200).collect::<String>())
        });
    }
    if o.cut {
        return Tried::Failed(format!("{name} printed too much"));
    }
    let drawing = Drawing::read(&o.bytes, canvas.room);
    if drawing.is_empty() {
        return Tried::Failed(format!("{name} drew nothing"));
    }
    Tried::Drew(drawing)
}

/// Whether what it says is about its options rather than the image (chafa's words, then viu's,
/// of several versions).
fn outdated(said: &str) -> bool {
    let said = said.to_ascii_lowercase();
    [
        "unknown option",
        "unrecognized option",
        "unexpected argument",
        "wasn't expected",
        "invalid value",
        "isn't a valid value",
    ]
    .iter()
    .any(|w| said.contains(w))
}

/// Draw an image: with the renderer that worked last (`known`) if it's still there, else with
/// the first one found in `path`. One that's missing or too old is passed over, and each is run
/// once at most. `input` opens the image anew for each.
pub fn draw(
    known: Option<Tool>,
    path: &OsStr,
    mut input: impl FnMut() -> Result<(Input, Header), String>,
    canvas: Canvas,
    cancel: &Cancel,
) -> Result<(Tool, Drawing), String> {
    let known = known.filter(|t| runnable(&t.path));
    let found = [Kind::Chafa, Kind::Viu]
        .into_iter()
        .filter(|k| known.as_ref().is_none_or(|t| t.kind != *k))
        .filter_map(|kind| find(kind.name(), path).map(|path| Tool { kind, path }));
    let mut old = Vec::new();
    for tool in known.clone().into_iter().chain(found) {
        let (bytes, image) = input()?;
        match attempt(&tool, bytes, canvas, image, cancel) {
            Tried::Drew(d) => return Ok((tool, d)),
            Tried::Failed(why) => return Err(why),
            Tried::Useless => old.push(tool.kind.name()),
        }
    }
    let how = if cfg!(target_os = "macos") {
        "brew install chafa"
    } else {
        "your package manager has it"
    };
    Err(if old.is_empty() {
        format!("previews need chafa or viu: install chafa ({how})")
    } else {
        format!(
            "{} can't be used here (too old?): update chafa ({how})",
            old.join(" and ")
        )
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    const PNG: &[u8] = include_bytes!("../tests/fixtures/halves.png");
    const CANVAS: Canvas = Canvas {
        room: (20, 10),
        cell: [10, 20],
    };

    /// A folder of fake programs, gone at the end.
    struct Bin(PathBuf);

    impl Bin {
        fn new(name: &str) -> Bin {
            let dir = std::env::temp_dir().join(format!("corgi-draw-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Bin(dir)
        }

        /// A shell script, which also counts its runs in `<name>.runs`. A process of its own writes
        /// it: a program another test starts while this one has the script open for writing would
        /// have it open too, for a moment, and Linux doesn't run a file that's being written.
        fn add(&self, name: &str, body: &str) -> &Bin {
            let p = self.0.join(name);
            let runs = self.0.join(format!("{name}.runs"));
            let text = format!("#!/bin/sh\necho \"$*\" >> '{}'\n{body}\n", runs.display());
            let wrote = std::process::Command::new("/bin/sh")
                .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
                .args([p.as_os_str(), OsStr::new(&text)])
                .status()
                .unwrap();
            assert!(wrote.success());
            self
        }

        fn runs(&self, name: &str) -> Vec<String> {
            let text = std::fs::read_to_string(self.0.join(format!("{name}.runs"))).unwrap_or_default();
            text.lines().map(str::to_string).collect()
        }

        fn draw(&self, known: Option<Tool>) -> Result<(Tool, Drawing), String> {
            draw(known, self.0.as_os_str(), png, CANVAS, &Cancel::default())
        }
    }

    impl Drop for Bin {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn png() -> Result<(Input, Header), String> {
        Ok((Input::Bytes(Arc::new(PNG.to_vec())), crate::image::header(PNG)?))
    }

    fn text(d: &Drawing) -> String {
        d.cells.iter().map(|c| c.symbol).collect()
    }

    #[test]
    fn chafa_comes_before_viu_and_is_kept() {
        let bin = Bin::new("order");
        bin.add("chafa", "cat > /dev/null; echo from-chafa")
            .add("viu", "cat > /dev/null; echo from-viu");
        let (tool, d) = bin.draw(None).unwrap();
        assert_eq!((tool.kind, text(&d).as_str()), (Kind::Chafa, "from-chafa"));
        let asked = &bin.runs("chafa")[0];
        for a in [
            "--format=symbols",
            "--probe=off",
            "--animate=off",
            "--size=20x10",
            "--font-ratio=10/20",
        ] {
            assert!(asked.contains(a), "{a}: {asked}");
        }
        assert!(asked.ends_with(" -"), "the image comes on its input: {asked}");
        // viu is asked for a size that keeps the image's shape.
        std::fs::remove_file(bin.0.join("chafa")).unwrap();
        let (tool, d) = bin.draw(Some(tool)).unwrap();
        assert_eq!(
            (tool.kind, text(&d).as_str()),
            (Kind::Viu, "from-viu"),
            "the one that's gone is looked for again"
        );
        assert_eq!(bin.runs("viu"), ["--protocol blocks --static -w 20 -h 5 -"]);
        // The one that worked stays in use.
        bin.add("chafa", "echo again");
        assert_eq!(bin.draw(Some(tool)).unwrap().0.kind, Kind::Viu);
    }

    #[test]
    fn it_reads_the_image() {
        let bin = Bin::new("reads");
        bin.add("chafa", "cksum");
        let said = text(&bin.draw(None).unwrap().1);
        assert!(said.contains(&PNG.len().to_string()), "{said}");
    }

    #[test]
    fn one_too_old_for_the_options_is_passed_over() {
        let bin = Bin::new("old");
        bin.add("chafa", "echo 'chafa: Unknown option --probe=off' >&2; exit 2")
            .add("viu", "echo ok");
        assert_eq!(bin.draw(None).unwrap().0.kind, Kind::Viu);
        bin.add(
            "viu",
            "echo \"error: Found argument '--protocol' which wasn't expected\" >&2; exit 1",
        );
        let e = bin.draw(None).unwrap_err();
        assert!(e.contains("chafa and viu can't be used here (too old?)"), "{e}");
        assert_eq!(
            (bin.runs("chafa").len(), bin.runs("viu").len()),
            (2, 2),
            "each once a time"
        );
    }

    #[test]
    fn a_broken_image_is_tried_once() {
        let bin = Bin::new("broken");
        bin.add(
            "chafa",
            "printf 'chafa: Failed to open: \\033[31mUnknown file format\\n' >&2; exit 2",
        )
        .add("viu", "echo ok");
        let e = bin.draw(None).unwrap_err();
        assert!(e.starts_with("chafa can't draw it: chafa: Failed to open"), "{e}");
        assert!(!e.contains('\u{1b}'), "{e:?}");
        assert_eq!((bin.runs("chafa").len(), bin.runs("viu").len()), (1, 0));
        bin.add("chafa", "exit 0");
        assert_eq!(bin.draw(None).unwrap_err(), "chafa drew nothing");
    }

    #[test]
    fn limits_hold() {
        let bin = Bin::new("limits");
        bin.add("chafa", "yes | head -c 5000000").add("viu", "echo ok");
        assert_eq!(bin.draw(None).unwrap_err(), "chafa printed too much");
        // Too slow, with a child of its own: both are gone after.
        bin.add(
            "chafa",
            &format!("sleep 33.25 & echo $! > '{}/pid'; wait", bin.0.display()),
        );
        let t = Instant::now();
        assert_eq!(bin.draw(None).unwrap_err(), "chafa took too long");
        // However slow the machine, long before the child would have ended by itself.
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
        assert!(bin.runs("viu").is_empty());
        let pid = std::fs::read_to_string(bin.0.join("pid")).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .output()
            .unwrap()
            .status
            .success()
        {
            assert!(Instant::now() < end, "{pid} still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn with_neither_it_says_what_to_install() {
        let bin = Bin::new("none");
        let e = bin.draw(None).unwrap_err();
        assert!(e.contains("previews need chafa or viu"), "{e}");
        assert_eq!(e.contains("brew install chafa"), cfg!(target_os = "macos"), "{e}");
        // A folder, and a file that can't be run, aren't it.
        std::fs::create_dir(bin.0.join("chafa")).unwrap();
        std::fs::write(bin.0.join("viu"), "echo no").unwrap();
        assert!(bin.draw(None).is_err());
    }

    #[test]
    fn only_absolute_folders_are_searched() {
        let bin = Bin::new("path");
        bin.add("chafa", "");
        let dir = bin.0.display();
        assert_eq!(
            find("chafa", OsStr::new(&format!(":.:bin:{dir}"))),
            Some(bin.0.join("chafa"))
        );
        // As if corgi had been started in that folder.
        for path in ["", ".", ":", "./", "x:y"] {
            assert_eq!(find("chafa", OsStr::new(path)), None, "{path:?}");
        }
    }

    /// The real ones, where they're installed.
    #[test]
    fn the_installed_renderers_draw_an_image() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for kind in [Kind::Chafa, Kind::Viu] {
            let Some(found) = find(kind.name(), &path) else {
                eprintln!("skipping: {} not installed", kind.name());
                continue;
            };
            let tool = Tool { kind, path: found };
            let (used, d) = draw(Some(tool), OsStr::new(""), png, CANVAS, &Cancel::default()).unwrap();
            assert_eq!(used.kind, kind);
            assert_eq!((d.cols, d.rows), (20, 5), "{kind:?}");
            // Whatever character it took, its colours are the image's: red, then blue.
            let has = |x: usize, want: [u8; 3]| {
                let c = d.cells[2 * 20 + x];
                [c.fg, c.bg].into_iter().flatten().any(|c| match c {
                    ratatui::style::Color::Rgb(r, g, b) => [r, g, b].iter().zip(want).all(|(a, b)| a.abs_diff(b) < 40),
                    _ => false,
                })
            };
            assert!(
                has(2, [230, 20, 20]) && has(17, [20, 20, 230]),
                "{kind:?}: {:?}",
                d.cells
            );
            // A PNG with nothing after its size: refused, or nothing comes of it.
            let junk = || Ok((Input::Bytes(Arc::new(PNG[..40].to_vec())), crate::image::header(PNG)?));
            let e = draw(Some(used), OsStr::new(""), junk, CANVAS, &Cancel::default()).unwrap_err();
            assert!(
                e.contains("can't draw it") || e.contains("drew nothing"),
                "{kind:?}: {e}"
            );
        }
    }
}
