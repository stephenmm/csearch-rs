//! What `csearch-rs` prints, end to end: one line at a time, below given
//! paths, with context, and in batches that keep the order.

mod common;

use common::{sealed, text, with_index, CINDEX, CSEARCH};
use csearch::names::INDEX_ENV;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

struct Scene {
    dir: tempfile::TempDir,
    root: PathBuf,
    index: PathBuf,
}

/// A tree `root` with these files in it, indexed.
fn scene(files: &[(&str, &str)]) -> Scene {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(&root).unwrap();
    for (name, content) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    let index = dir.path().join("the.index");
    let out = with_index(CINDEX, &index, &[root.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    Scene { dir, root, index }
}

impl Scene {
    fn search_from(&self, cwd: &Path, args: &[&str]) -> Output {
        sealed(CSEARCH)
            .env(INDEX_ENV, &self.index)
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap()
    }

    /// Search from the root, expecting no complaint: exit status and output,
    /// with the separators of this platform made `/`.
    fn search(&self, args: &[&str]) -> (i32, String) {
        let out = self.search_from(&self.root, args);
        assert_eq!(text(&out.stderr), "", "{args:?}");
        (
            out.status.code().unwrap(),
            text(&out.stdout).replace('\\', "/"),
        )
    }
}

fn found(output: &str) -> (i32, String) {
    (0, output.to_string())
}

fn nothing() -> (i32, String) {
    (1, String::new())
}

#[test]
fn a_match_never_runs_past_the_end_of_its_line() {
    let s = scene(&[
        ("a.py", "import x\n\n\ndef main():\n"),
        ("b.txt", "foo\n\nbar\n"),
        ("c.txt", "foo(a\nfoo(b\nend)\n"),
    ]);
    let numbered = |pattern: &str, file: &str| s.search(&["-n", "-h", pattern, file]);
    assert_eq!(numbered(r"^\s*def main", "a.py"), found("4:def main():\n"));
    assert_eq!(numbered(r"\s+$", "b.txt"), nothing());
    assert_eq!(numbered("foo[^)]*", "c.txt"), found("1:foo(a\n2:foo(b\n"));
    // The index is asked about one line too: nothing here is a candidate for
    // the sake of what the next line begins with.
    assert_eq!(numbered(r"(?s)foo.*bar", "b.txt"), nothing());
    assert_eq!(numbered(r"foo[\r\n]*$", "b.txt"), found("1:foo\n"));
}

#[test]
fn a_pattern_with_a_newline_is_refused() {
    let s = scene(&[("a.txt", "foo\nbar\n")]);
    for (pattern, shown) in [
        (r"foo\n", r#""foo\\n""#),
        (r"\x0A", r#""\\x0A""#),
        (r"o\nb", r#""o\\nb""#),
        ("o\nb", r#""o\nb""#),
        (r"[\n]", r#""[\\n]""#),
    ] {
        for extra in [&[][..], &["--brute"], &["-i"]] {
            let out = s.search_from(&s.root, &[&[pattern], extra].concat());
            assert_eq!(out.status.code(), Some(2), "{pattern}");
            assert_eq!(
                text(&out.stderr),
                format!(
                    "Error: bad regexp {shown}\n\nCaused by:\n    a search looks at one \
                     line at a time, so the pattern cannot contain a newline\n"
                )
            );
            assert_eq!(text(&out.stdout), "");
        }
    }
    // File names are not lines, and -f is what it was.
    assert_eq!(
        s.search(&["-l", "-f", r"\n|a\.txt$", "foo", "."]),
        found("./a.txt\n")
    );
}

#[test]
fn the_index_is_asked_for_every_branch() {
    let s = scene(&[("a.c", "u8(x)\n"), ("b.c", "u16(x)\n"), ("c.c", "u32(x)\n")]);
    let out = s.search_from(&s.root, &["--verbose", "-l", r"u(8|16)\(", "."]);
    let err = text(&out.stderr);
    assert!(err.contains("query: (u8()|(16( u16)\n"), "{err}");
    assert!(err.contains("candidates: 2 of 3 files"), "{err}");
    assert_eq!(text(&out.stdout), "./a.c\n./b.c\n");
}

#[test]
fn a_path_limits_the_search_and_names_the_results() {
    let s = scene(&[
        ("src/a.c", "foo\n"),
        ("src/deep/b.c", "foo\n"),
        ("src2/c.c", "foo\n"),
        ("top.c", "foo\n"),
    ]);
    let list = |paths: &[&str]| s.search(&[&["-l", "foo"], paths].concat());
    assert_eq!(list(&["src"]), found("src/a.c\nsrc/deep/b.c\n"));
    assert_eq!(list(&["src/"]), found("src/a.c\nsrc/deep/b.c\n"));
    assert_eq!(list(&["./src//"]), found("./src//a.c\n./src//deep/b.c\n"));
    assert_eq!(
        list(&["."]),
        found("./src/a.c\n./src/deep/b.c\n./src2/c.c\n./top.c\n")
    );
    // A file, as typed.
    assert_eq!(list(&["src/../top.c"]), found("src/../top.c\n"));
    assert_eq!(s.search(&["foo", "top.c"]), found("top.c:foo\n"));
    assert_eq!(s.search(&["-c", "foo", "src2"]), found("src2/c.c:1\n"));
    assert_eq!(s.search(&["-h", "foo", "src2"]), found("foo\n"));
    // Index order, whatever the order of the paths, and each file once --
    // under the first path that has it.
    assert_eq!(
        list(&["top.c", "src/deep", "src"]),
        found("src/a.c\nsrc/deep/b.c\ntop.c\n")
    );
    assert_eq!(
        list(&["src", "."]),
        found("src/a.c\nsrc/deep/b.c\n./src2/c.c\n./top.c\n")
    );
    // From elsewhere, and from above the root.
    let out = s.search_from(&s.root.join("src/deep"), &["-l", "foo", ".."]);
    assert_eq!(
        text(&out.stdout).replace('\\', "/"),
        "../a.c\n../deep/b.c\n"
    );
    let out = s.search_from(s.dir.path(), &["-l", "foo", "."]);
    assert_eq!(text(&out.stdout).lines().count(), 4);
    assert!(text(&out.stdout)
        .replace('\\', "/")
        .starts_with("./root/src/a.c\n"));
    // Together with the other ways to choose files. -f goes by the full name.
    assert_eq!(
        s.search(&["-l", "-f", r"root.src.a\.c$", "foo", "."]),
        found("./src/a.c\n")
    );
    assert_eq!(
        s.search(&["-l", "--brute", "foo", "src2"]),
        found("src2/c.c\n")
    );
    assert_eq!(
        s.search(&["-l", "--fresh", "foo", "src2"]),
        found("src2/c.c\n")
    );
    // Options may come after the paths, and a directory with nothing to find
    // in it is just that.
    fs::create_dir(s.root.join("empty")).unwrap();
    assert_eq!(s.search(&["foo", "src2", "-l"]), found("src2/c.c\n"));
    assert_eq!(list(&["empty"]), nothing());
}

#[test]
fn a_path_that_cannot_be_searched_is_an_error() {
    let s = scene(&[("a.c", "foo\n")]);
    let outside = s.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    for extra in [&[][..], &["--fresh"], &["--brute"]] {
        // One good path does not make up for a bad one.
        let out = s.search_from(&s.root, &[&["foo", ".", "src/nope"], extra].concat());
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(text(&out.stdout), "");
        let err = text(&out.stderr);
        assert!(err.starts_with("Error: src/nope: "), "{err}");
        #[cfg(unix)]
        assert_eq!(
            err,
            "Error: src/nope: No such file or directory (os error 2)\n"
        );

        let out = s.search_from(&s.root, &[&["foo", "../outside"], extra].concat());
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            text(&out.stderr),
            format!(
                "Error: ../outside: not under any root of {}\n",
                s.index.display()
            )
        );
    }
}

#[cfg(unix)]
#[test]
fn a_backslash_in_a_name_is_no_separator() {
    // Used to be found as well, as `src/\other.txt`.
    let s = scene(&[("src/a.txt", "foo\n"), (r"src\other.txt", "foo\n")]);
    let out = s.search_from(&s.root, &["-l", "foo", "src"]);
    assert_eq!(text(&out.stdout), "src/a.txt\n");
}

#[cfg(unix)]
#[test]
fn a_path_through_a_symbolic_link_finds_the_real_files() {
    let s = scene(&[("src/a.c", "foo\n")]);
    let link = s.dir.path().join("link");
    std::os::unix::fs::symlink(s.root.join("src"), &link).unwrap();
    let out = s.search_from(s.dir.path(), &["foo", "link"]);
    assert_eq!(text(&out.stdout), "link/a.c:foo\n");
    // One that leads out of the roots leads nowhere.
    std::os::unix::fs::symlink("/", s.root.join("away")).unwrap();
    let out = s.search_from(&s.root, &["foo", "away/etc"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
}

#[test]
fn context_lines_are_those_of_grep() {
    // Expected output: GNU grep 3.12's, for the same arguments with `-r`.
    let s = scene(&[
        ("a.txt", "1\nhit 2\n3\n4\n5\nhit 6\nhit 7\n8\n"),
        ("b.txt", "none\n"),
        ("c.txt", "hit 1\n2\n3"),
    ]);
    let all = |args: &[&str]| s.search(&[args, &["hit", "."]].concat());
    assert_eq!(
        all(&["-n", "-C1"]),
        found(
            "./a.txt-1-1\n./a.txt:2:hit 2\n./a.txt-3-3\n--\n./a.txt-5-5\n./a.txt:6:hit 6\n\
             ./a.txt:7:hit 7\n./a.txt-8-8\n--\n./c.txt:1:hit 1\n./c.txt-2-2\n"
        )
    );
    let context = "3\n4\n5\nhit 6\nhit 7\n--\nhit 1\n";
    assert_eq!(all(&["-h", "-B3"]), found(&format!("1\nhit 2\n{context}")));
    // An explicit side wins over -C, before or after it.
    for args in [["-C9", "-A0"], ["-A0", "-C9"]] {
        assert_eq!(
            all(&["-h", args[0], args[1]]),
            found(&format!("1\nhit 2\n{context}"))
        );
    }
    assert_eq!(
        all(&["-h", "--after-context", "1", "--max-count", "2"]),
        found("hit 2\n3\n--\nhit 6\nhit 7\n--\nhit 1\n2\n")
    );
    assert_eq!(
        all(&["-m1", "--context=0"]),
        found("./a.txt:hit 2\n--\n./c.txt:hit 1\n")
    );
    // A hit past the limit is shown as what it is there: context.
    assert_eq!(
        s.search(&["-n", "-m", "2", "-A2", "hit", "a.txt"]),
        found("a.txt:2:hit 2\na.txt-3-3\na.txt-4-4\n--\na.txt:6:hit 6\na.txt-7-hit 7\na.txt-8-8\n")
    );
    // Counts and names have no context.
    assert_eq!(all(&["-c", "-C2", "-m2"]), found("./a.txt:2\n./c.txt:1\n"));
    assert_eq!(all(&["-l", "-A2", "-B1"]), found("./a.txt\n./c.txt\n"));
    for args in [
        &["-m0"][..],
        &["-m0", "-c"],
        &["-m0", "-l"],
        &["-m0", "-C1"],
    ] {
        assert_eq!(all(args), nothing(), "{args:?}");
    }
}

#[test]
fn order_survives_batches_that_grow_and_shrink() {
    // 5,000 files take batches of 64, 128 ... up to 2,048. In the middle, a
    // few files with a megabyte of output between them set the size back.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(&root).unwrap();
    for i in 0..5000 {
        let lines = if (400..410).contains(&i) { 20_000 } else { 1 };
        let text = format!("needle {i:04}\n").repeat(lines);
        fs::write(root.join(format!("f{i:04}.txt")), text).unwrap();
    }
    let index = dir.path().join("index");
    let out = with_index(CINDEX, &index, &[root.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = text(&with_index(CSEARCH, &index, &["-h", "needle"]).stdout);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4990 + 10 * 20_000);
    assert!(lines.windows(2).all(|w| w[0] <= w[1]), "out of order");
    for threads in ["1", "3"] {
        let again = with_index(CSEARCH, &index, &["-h", "-j", threads, "needle"]);
        assert!(text(&again.stdout) == out, "-j {threads} differs");
    }
}

/// The first results are written when they are there, not when the search is
/// over: here it cannot be over, because the last file is a pipe that nobody
/// has written to yet.
#[cfg(unix)]
#[test]
fn the_first_batch_is_written_while_later_ones_are_searched() {
    use std::io::{BufRead, BufReader, Read, Write};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(&root).unwrap();
    for i in 0..100 {
        fs::write(root.join(format!("f{i:03}.txt")), format!("needle {i}\n")).unwrap();
    }
    let index = dir.path().join("index");
    let out = with_index(CINDEX, &index, &[root.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let last = root.join("f099.txt");
    fs::remove_file(&last).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&last).status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("skipping: no mkfifo");
        return;
    }

    let mut child = with_index_spawned(&index, &["-h", "needle"]);
    let mut lines = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    lines.read_line(&mut first).unwrap();
    assert_eq!(first, "needle 0\n");
    // Only now can the last file be read to its end.
    let mut pipe = fs::OpenOptions::new().write(true).open(&last).unwrap();
    pipe.write_all(b"needle at last\n").unwrap();
    drop(pipe);
    let mut rest = String::new();
    lines.read_to_string(&mut rest).unwrap();
    assert!(rest.ends_with("needle 98\nneedle at last\n"), "{rest}");
    assert!(child.wait().unwrap().success());
}

#[cfg(unix)]
fn with_index_spawned(index: &Path, args: &[&str]) -> std::process::Child {
    sealed(CSEARCH)
        .env(INDEX_ENV, index)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}
