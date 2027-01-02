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
use std::time::{Duration, Instant};

/// How long one renderer may take to draw an image, over both sets of options.
const DEADLINE: Duration = Duration::from_secs(3);
/// The most a renderer may print, over both sets: a few times what a whole big screen takes.
const OUTPUT_MAX: usize = 4 * 1024 * 1024;
/// How to get chafa.
const HOW: &str = if cfg!(target_os = "macos") {
    "brew install chafa"
} else {
    "your package manager has it"
};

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
    /// The options to start it with, and the program they're for.
    set: Set,
    program: Option<Stamp>,
}

/// Which options a renderer knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Set {
    /// Those of chafa 1.18 and viu 1.8.
    Newer,
    /// Those of chafa 1.14 and viu 1.7.
    Older,
}

/// What tells a program from the one that was in its place before: its size and when it was
/// written (links followed, so a package manager's too).
type Stamp = (u64, std::time::SystemTime);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

impl Tool {
    fn new(kind: Kind, path: PathBuf) -> Tool {
        let program = stamp(&path);
        Tool {
            kind,
            path,
            set: Set::Newer,
            program,
        }
    }

    /// The same, as it is now: one that was updated since may know the newer options.
    fn now(self) -> Tool {
        if stamp(&self.path) == self.program {
            self
        } else {
            Tool::new(self.kind, self.path)
        }
    }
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
fn args(kind: Kind, set: Set, canvas: Canvas, image: Header) -> Vec<String> {
    let (cols, rows) = canvas.room;
    let [w, h] = canvas.cell.map(|n| n.max(1));
    // What only one of the sets has. A chafa without `--probe` has no probing to turn off, and
    // `-b` is how a viu without `--protocol` is kept from images the terminal would draw.
    let own: &[&str] = match (kind, set) {
        (Kind::Chafa, Set::Newer) => &["--probe=off"],
        (Kind::Chafa, Set::Older) => &[],
        (Kind::Viu, Set::Newer) => &["--protocol", "blocks", "--static"],
        (Kind::Viu, Set::Older) => &["-b", "-s"],
    };
    let (fixed, size): (&[&str], Vec<String>) = match kind {
        // It keeps the image's shape itself, and turns a photo the right way up first.
        Kind::Chafa => (
            &[
                "--format=symbols",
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
            (&[], size)
        }
    };
    let mut all: Vec<String> = own.iter().chain(fixed).map(|s| s.to_string()).collect();
    all.extend(size);
    all.push("-".into());
    all
}

/// How one renderer did.
enum Tried {
    Drew(Drawing),
    /// It doesn't know the options, so it's no use for any image.
    Useless(String),
    /// Nothing came of it, and why: it can't draw this image.
    FellShort(String),
    /// It can't be started, and why: that may be over by the next image.
    NoStart(String),
    /// It was stopped at a limit, or because nobody wants the answer any more.
    Stopped(String),
}

/// Have one renderer draw the image: with the options that worked last, or if it doesn't know
/// them, which it says at once, with the others. `tool` then has the ones it knows. One deadline
/// and one limit on what's printed cover both.
fn attempt(
    tool: &mut Tool,
    input: &mut impl FnMut() -> Result<(Input, Header), String>,
    canvas: Canvas,
    cancel: &Cancel,
) -> Result<Tried, String> {
    let name = tool.kind.name();
    let end = Instant::now() + DEADLINE;
    let mut room = OUTPUT_MAX;
    let sets = match tool.set {
        Set::Newer => [Set::Newer, Set::Older],
        Set::Older => [Set::Older, Set::Newer],
    };
    for set in sets {
        let (bytes, image) = input()?;
        let args = args(tool.kind, set, canvas, image);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let left = end.saturating_duration_since(Instant::now());
        let o = match process::run_with(&tool.path, &args, bytes, left, room, cancel) {
            Ok(o) => o,
            // It was there a moment ago: it's gone, or the program that runs it isn't there.
            Err(Failed::Missing) => return Ok(Tried::NoStart(format!("{name} can't be started: not found"))),
            Err(Failed::Broken(why)) => return Ok(Tried::NoStart(format!("{name} can't be started: {why}"))),
            Err(Failed::Late) => return Ok(Tried::Stopped(format!("{name} took too long"))),
            Err(Failed::Cancelled) => return Ok(Tried::Stopped("cancelled".into())),
        };
        if o.cut {
            return Ok(Tried::Stopped(format!("{name} printed too much")));
        }
        let said = crate::toast::clean(&String::from_utf8_lossy(&o.errors));
        if !o.ok && outdated(&said) {
            room -= o.bytes.len();
            continue;
        }
        tool.set = set;
        if !o.ok {
            return Ok(Tried::FellShort(if said.is_empty() {
                format!("{name} can't draw it")
            } else {
                format!("{name} can't draw it: {}", said.chars().take(200).collect::<String>())
            }));
        }
        let drawing = Drawing::read(&o.bytes, canvas.room);
        return Ok(if drawing.is_empty() {
            Tried::FellShort(format!("{name} drew nothing"))
        } else {
            Tried::Drew(drawing)
        });
    }
    Ok(Tried::Useless(format!(
        "{name} can't be used here (too old?): update chafa ({HOW})"
    )))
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

/// An image that was drawn.
#[derive(Debug)]
pub struct Drawn {
    pub drawing: Drawing,
    /// What drew it.
    pub kind: Kind,
    /// The renderer to start with for the next image (`known`), or none to look from chafa on.
    pub keep: Option<Tool>,
}

/// Draw an image: with the renderer that worked last (`known`) if it's still there, else with
/// the first one found in `path`. If that one is too old or falls short, the other one is tried;
/// each is run once at most, besides a start that only shows it doesn't know the options. One that's stopped at a limit is the end of it. When none drew it,
/// the error is from the first that fell short, else from the first that's too old. `input` opens
/// the image anew for each.
pub fn draw(
    known: Option<Tool>,
    path: &OsStr,
    mut input: impl FnMut() -> Result<(Input, Header), String>,
    canvas: Canvas,
    cancel: &Cancel,
) -> Result<Drawn, String> {
    let known = known.filter(|t| runnable(&t.path)).map(Tool::now);
    let found = [Kind::Chafa, Kind::Viu]
        .into_iter()
        .filter(|k| known.as_ref().is_none_or(|t| t.kind != *k))
        .filter_map(|kind| find(kind.name(), path).map(|path| Tool::new(kind, path)));
    let (mut useless, mut short, mut usual) = (None, None, None);
    for mut tool in known.clone().into_iter().chain(found) {
        match attempt(&mut tool, &mut input, canvas, cancel)? {
            Tried::Drew(drawing) => {
                return Ok(Drawn {
                    drawing,
                    kind: tool.kind,
                    // One odd image doesn't put viu in chafa's place.
                    keep: if short.is_none() || tool.kind == Kind::Chafa {
                        Some(tool)
                    } else {
                        usual
                    },
                });
            }
            Tried::Useless(why) => _ = useless.get_or_insert(why),
            Tried::FellShort(why) => {
                short.get_or_insert(why);
                usual = Some(tool);
            }
            Tried::NoStart(why) => _ = short.get_or_insert(why),
            Tried::Stopped(why) => return Err(short.unwrap_or(why)),
        }
    }
    Err(short
        .or(useless)
        .unwrap_or_else(|| format!("previews need chafa or viu: install chafa ({HOW})")))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Arc;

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

        /// A shell script, which also counts its runs in `<name>.runs`.
        fn add(&self, name: &str, body: &str) -> &Bin {
            let runs = self.0.join(format!("{name}.runs"));
            self.write(
                name,
                &format!("#!/bin/sh\necho \"$*\" >> '{}'\n{body}\n", runs.display()),
            )
        }

        /// A process of its own writes it: a program another test starts while this one has the
        /// file open for writing would have it open too, for a moment, and Linux doesn't run a
        /// file that's being written ("Text file busy").
        fn write(&self, name: &str, text: &str) -> &Bin {
            let wrote = std::process::Command::new("/bin/sh")
                .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
                .args([self.0.join(name).as_os_str(), OsStr::new(text)])
                .status()
                .unwrap();
            assert!(wrote.success());
            self
        }

        fn runs(&self, name: &str) -> Vec<String> {
            let text = std::fs::read_to_string(self.0.join(format!("{name}.runs"))).unwrap_or_default();
            text.lines().map(str::to_string).collect()
        }

        fn draw(&self, known: Option<Tool>) -> Result<Drawn, String> {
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
        let d = bin.draw(None).unwrap();
        assert_eq!((d.kind, text(&d.drawing).as_str()), (Kind::Chafa, "from-chafa"));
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
        let d = bin.draw(d.keep).unwrap();
        assert_eq!(
            (d.kind, text(&d.drawing).as_str()),
            (Kind::Viu, "from-viu"),
            "the one that's gone is looked for again"
        );
        assert_eq!(bin.runs("viu"), ["--protocol blocks --static -w 20 -h 5 -"]);
        // The one that worked stays in use.
        bin.add("chafa", "echo again");
        assert_eq!(bin.draw(d.keep).unwrap().kind, Kind::Viu);
    }

    #[test]
    fn it_reads_the_image() {
        let bin = Bin::new("reads");
        bin.add("chafa", "cksum");
        let said = text(&bin.draw(None).unwrap().drawing);
        assert!(said.contains(&PNG.len().to_string()), "{said}");
    }

    #[test]
    fn one_too_old_for_the_options_is_passed_over() {
        let bin = Bin::new("old");
        bin.add("chafa", "echo 'chafa: Unknown option --probe=off' >&2; exit 2")
            .add("viu", "echo ok");
        let d = bin.draw(None).unwrap();
        assert_eq!((d.kind, d.keep.map(|t| t.kind)), (Kind::Viu, Some(Kind::Viu)));
        bin.add(
            "viu",
            "echo \"error: Found argument '--protocol' which wasn't expected\" >&2; exit 1",
        );
        let e = bin.draw(None).unwrap_err();
        assert!(
            e.starts_with("chafa can't be used here (too old?): update chafa"),
            "{e}"
        );
        assert_eq!(
            (bin.runs("chafa").len(), bin.runs("viu").len()),
            (4, 3),
            "both sets of options each time, but viu knew the first at first"
        );
    }

    /// What a renderer that can't read the image does, or one that reads it and draws nothing.
    const SHORT: [&str; 2] = ["echo 'Unknown file format' >&2; exit 2", "exit 0"];

    #[test]
    fn when_the_first_falls_short_the_other_draws() {
        for (n, short) in SHORT.into_iter().enumerate() {
            let bin = Bin::new(&format!("short{n}"));
            bin.add("chafa", short).add("viu", "echo ok");
            let d = bin.draw(None).unwrap();
            assert_eq!((d.kind, text(&d.drawing).as_str()), (Kind::Viu, "ok"), "{short}");
            assert_eq!((bin.runs("chafa").len(), bin.runs("viu").len()), (1, 1));
            // The next image starts with the default again.
            bin.add("chafa", "echo better");
            let d = bin.draw(d.keep).unwrap();
            assert_eq!((d.kind, text(&d.drawing).as_str()), (Kind::Chafa, "better"), "{short}");
            // Also when it was the one in use: it's tried once, not found again.
            bin.add("chafa", short);
            let d = bin.draw(d.keep).unwrap();
            assert_eq!((d.kind, d.keep.map(|t| t.kind)), (Kind::Viu, Some(Kind::Chafa)));
            assert_eq!((bin.runs("chafa").len(), bin.runs("viu").len()), (3, 2));
        }
    }

    #[test]
    fn when_both_fall_short_the_first_says_why() {
        let bin = Bin::new("broken");
        bin.add(
            "chafa",
            "printf 'Failed to open: \\033[31mUnknown file format\\n' >&2; exit 2",
        );
        for (n, second) in ["exit 0", "echo 'no such thing' >&2; exit 1", "yes | head -c 5000000"]
            .into_iter()
            .enumerate()
        {
            bin.add("viu", second);
            let e = bin.draw(None).unwrap_err();
            assert!(e.starts_with("chafa can't draw it: Failed to open"), "{e}");
            assert!(!e.contains('\u{1b}'), "{e:?}");
            assert_eq!((bin.runs("chafa").len(), bin.runs("viu").len()), (n + 1, n + 1));
        }
        bin.add("chafa", "exit 0");
        assert_eq!(bin.draw(None).unwrap_err(), "chafa drew nothing");
    }

    /// The start of a program that doesn't know the newer options, as they say it themselves.
    fn rejects_newer(kind: Kind) -> &'static str {
        match kind {
            Kind::Chafa => "case $* in *--probe*) echo 'chafa: Unknown option --probe=off' >&2; exit 2;; esac;",
            Kind::Viu => {
                "case $* in *--protocol*) echo \"error: unexpected argument '--protocol' found\" >&2; exit 2;; esac;"
            }
        }
    }

    #[test]
    fn an_older_one_gets_options_it_knows() {
        for kind in [Kind::Chafa, Kind::Viu] {
            let (bin, name) = (Bin::new(&format!("older-{}", kind.name())), kind.name());
            bin.add(name, &format!("{} cksum", rejects_newer(kind)));
            let d = bin.draw(None).unwrap();
            assert!(
                text(&d.drawing).contains(&PNG.len().to_string()),
                "it gets the whole image"
            );
            let ran = bin.runs(name);
            assert_eq!(ran.len(), 2, "{ran:#?}");
            match kind {
                Kind::Chafa => assert_eq!(ran[1], ran[0].replace("--probe=off ", ""), "only what it lacks"),
                Kind::Viu => assert_eq!(ran[1], "-b -s -w 20 -h 5 -"),
            }
            // The next image starts it once, with those.
            let d = bin.draw(d.keep).unwrap();
            assert_eq!(bin.runs(name)[2..], ran[1..], "{name}");
            // Updated since: it may know the newer ones, and gets them first.
            bin.add(name, "echo an updated one");
            let d = bin.draw(d.keep).unwrap();
            assert_eq!(text(&d.drawing), "an updated one");
            assert_eq!(bin.runs(name)[3..], ran[..1], "{name}");
            // The other way round too: one that's put back is found out again.
            bin.add(name, &format!("{} echo older", rejects_newer(kind)));
            assert_eq!(text(&bin.draw(d.keep).unwrap().drawing), "older");
            assert_eq!(bin.runs(name)[4..], ran[..], "{name}");
        }
    }

    #[test]
    fn its_options_are_kept_when_it_cant_draw_one_image() {
        let bin = Bin::new("older-short");
        bin.add("chafa", &format!("{} exit 1", rejects_newer(Kind::Chafa)))
            .add("viu", "echo ok");
        let d = bin.draw(None).unwrap();
        assert_eq!((d.kind, bin.runs("chafa").len()), (Kind::Viu, 2));
        let d = bin.draw(d.keep).unwrap();
        assert_eq!((d.kind, bin.runs("chafa").len()), (Kind::Viu, 3), "chafa first, once");
    }

    #[test]
    fn limits_cover_both_sets_of_options() {
        let bin = Bin::new("older-limits");
        bin.add("viu", "echo ok");
        let reject = "case $* in *--probe*) echo 'Unknown option --probe' >&2; exit 2;; esac";
        // Neither start is over a limit, but the two are.
        for (each, why) in [
            ("sleep 2", "chafa took too long"),
            ("yes | head -c 2500000", "chafa printed too much"),
        ] {
            bin.add("chafa", &format!("{each}; {reject}; echo ok"));
            assert_eq!(bin.draw(None).unwrap_err(), why);
        }
        // Closed between the two: the second never starts.
        bin.add("chafa", &format!("{reject}; echo ok"));
        let (before, cancel, mut asked) = (bin.runs("chafa").len(), Cancel::default(), 0);
        let input = || {
            asked += 1;
            if asked == 2 {
                cancel.cancel();
            }
            png()
        };
        assert_eq!(
            draw(None, bin.0.as_os_str(), input, CANVAS, &cancel).unwrap_err(),
            "cancelled"
        );
        assert_eq!(bin.runs("chafa").len(), before + 1);
        assert!(bin.runs("viu").is_empty());
    }

    #[test]
    fn one_that_cant_be_started_isnt_called_old() {
        let bin = Bin::new("start");
        // What should run it isn't there, or isn't a program.
        for (text, why) in [("#!/no/such/shell\n", "not found"), ("#!/\n", "Permission denied")] {
            bin.write("chafa", text);
            let _ = std::fs::remove_file(bin.0.join("viu"));
            let e = bin.draw(None).unwrap_err();
            assert!(e.starts_with(&format!("chafa can't be started: {why}")), "{e}");
            bin.add("viu", "echo ok");
            let d = bin.draw(None).unwrap();
            assert_eq!((d.kind, d.keep), (Kind::Viu, None), "it may start next time");
        }
    }

    #[test]
    fn limits_hold() {
        let bin = Bin::new("limits");
        bin.add("chafa", "yes | head -c 5000000").add("viu", "echo ok");
        assert_eq!(bin.draw(None).unwrap_err(), "chafa printed too much");
        // Also when it fails after that: a limit is the end, and viu isn't tried.
        bin.add("chafa", "yes | head -c 5000000; exit 2");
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
            let tool = Tool::new(kind, found);
            let drawn = draw(Some(tool), OsStr::new(""), png, CANVAS, &Cancel::default()).unwrap();
            assert_eq!(drawn.kind, kind);
            let (d, used) = (drawn.drawing, drawn.keep);
            assert_eq!((d.cols, d.rows), (20, 5), "{kind:?}");
            // Whatever character it took, its colours are the image's: red, then blue.
            let has = |x: usize, want: [u8; 3]| {
                let c = d.cells[2 * 20 + x];
                [c.fg, c.bg].into_iter().flatten().any(|c| {
                    let got = match c {
                        ratatui::style::Color::Rgb(r, g, b) => [r, g, b],
                        // viu takes the nearest of 256 where COLORTERM isn't set.
                        ratatui::style::Color::Indexed(n @ 16..=231) => {
                            let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
                            [(n - 16) / 36, (n - 16) / 6 % 6, (n - 16) % 6].map(level)
                        }
                        _ => return false,
                    };
                    got.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 40)
                })
            };
            assert!(
                has(2, [230, 20, 20]) && has(17, [20, 20, 230]),
                "{kind:?}: {:?}",
                d.cells
            );
            // A PNG with nothing after its size: refused, or nothing comes of it.
            let junk = || Ok((Input::Bytes(Arc::new(PNG[..40].to_vec())), crate::image::header(PNG)?));
            let e = draw(used, OsStr::new(""), junk, CANVAS, &Cancel::default()).unwrap_err();
            assert!(
                e.contains("can't draw it") || e.contains("drew nothing"),
                "{kind:?}: {e}"
            );
        }
    }
}
