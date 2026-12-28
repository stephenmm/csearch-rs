//! `csearch-rs --fresh`: what `cindex-rs` and then the same search would
//! print, without building or changing anything.

mod common;

use common::{git, have_git, run_from, set_mtime, settle, text, with_index, CINDEX, CSEARCH};
use csearch::names;
use csearch::stamp::stamp_path;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

struct Scene {
    dir: tempfile::TempDir,
    root: PathBuf,
    index: PathBuf,
}

/// An untouched tree with an index of it.
fn scene(files: &[(&str, &[u8])]) -> Scene {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(&root).unwrap();
    for (name, content) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    settle(&root);
    let index = dir.path().join("index");
    let out = with_index(CINDEX, &index, &[root.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    Scene { dir, root, index }
}

impl Scene {
    fn fresh(&self, args: &[&str]) -> Output {
        with_index(CSEARCH, &self.index, &[&["--fresh"], args].concat())
    }

    /// The files --fresh finds `pattern` in, by their last component.
    fn finds(&self, pattern: &str) -> Vec<String> {
        let out = self.fresh(&["-l", pattern]);
        assert_eq!(text(&out.stderr), "");
        base_names(&out)
    }

    fn write(&self, name: &str, content: &[u8]) {
        fs::write(self.root.join(name), content).unwrap();
    }
}

fn base_names(out: &Output) -> Vec<String> {
    text(&out.stdout)
        .lines()
        .map(|l| l.rsplit(['/', '\\']).next().unwrap().to_string())
        .collect()
}

/// The line of --verbose that says how many files the index did not cover.
fn new_or_changed(out: &Output) -> String {
    text(&out.stderr)
        .lines()
        .find(|l| l.starts_with("fresh: "))
        .unwrap_or_else(|| panic!("no fresh: line in {}", text(&out.stderr)))
        .to_string()
}

#[test]
fn changes_are_found_without_touching_the_index() {
    let s = scene(&[
        ("changed.txt", b"alpha\n"),
        ("deleted.txt", b"alpha beta\n"),
        ("same.txt", b"alpha beta\n"),
        ("sub/emptied.txt", b"alpha beta\n"),
    ]);
    let before = (fs::read(&s.index), fs::read(stamp_path(&s.index)));
    let out = s.fresh(&["--verbose", "beta"]);
    assert_eq!(new_or_changed(&out), "fresh: 0 new or changed files");

    s.write("changed.txt", b"now beta\n");
    s.write("new.txt", b"beta\n");
    s.write("sub/emptied.txt", b"");
    fs::remove_file(s.root.join("deleted.txt")).unwrap();
    // In the order of an index built now, and not a word about what is gone.
    assert_eq!(s.finds("beta"), ["changed.txt", "new.txt", "same.txt"]);
    assert_eq!(s.finds("alpha"), ["same.txt"]);
    let out = s.fresh(&["--verbose", "beta"]);
    assert_eq!(new_or_changed(&out), "fresh: 3 new or changed files");
    let err = text(&out.stderr);
    let at = |line: &str| {
        err.find(line)
            .unwrap_or_else(|| panic!("no {line:?} in {err}"))
    };
    assert!(at("query: ") < at("fresh: ") && at("fresh: ") < at("candidates: 4 of 4 files"));

    // With --brute as well, the index picks everything and vouches for less.
    let brute = s.fresh(&["--brute", "--verbose", "-l", "beta"]);
    assert_eq!(base_names(&brute), ["changed.txt", "new.txt", "same.txt"]);
    assert_eq!(new_or_changed(&brute), "fresh: 3 new or changed files");

    let after = (fs::read(&s.index), fs::read(stamp_path(&s.index)));
    assert_eq!(before.0.unwrap(), after.0.unwrap());
    assert_eq!(before.1.unwrap(), after.1.unwrap());
    let mut there: Vec<String> = fs::read_dir(s.dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    there.sort();
    assert_eq!(there, ["index", "index.lock", "index.meta", "root"]);
}

#[test]
fn what_would_not_be_indexed_has_no_matches() {
    let s = scene(&[("text.txt", b"needle\n"), ("was_text.txt", b"needle\n")]);
    s.write("binary.txt", b"needle\n\0");
    s.write("latin1.txt", b"needle \xe9\n");
    let long = format!("needle\n{}\n", "x".repeat(2001));
    s.write("long.txt", long.as_bytes());
    let mut many = String::from("needle\n");
    for i in 0..26 * 26 * 40u32 {
        let from = |first: char, n: u32| char::from_u32(first as u32 + n).unwrap();
        many.extend([
            from('A', i / 1040),
            from('a', i / 40 % 26),
            from('0', i % 40),
            '\n',
        ]);
    }
    s.write("many.txt", many.as_bytes());
    s.write("was_text.txt", b"needle\n\0");
    s.write(".hidden.txt", b"needle\n");
    for extra in [&[][..], &["--brute"]] {
        let out = s.fresh(&[&["-l", "needle"], extra].concat());
        assert_eq!(base_names(&out), ["text.txt"], "{extra:?}");
        assert_eq!(text(&out.stderr), "");
    }
    let out = s.fresh(&["-c", "-f", "binary|long", "needle"]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn a_change_within_two_seconds_of_the_build_counts() {
    // As on a file system with coarse timestamps: the time of the file is
    // from before the build, though it was written after.
    let s = scene(&[("a.txt", b"alpha\n"), ("b.txt", b"alpha\n")]);
    s.write("a.txt", b"beta\n");
    let built = csearch::stamp::read(&s.index).unwrap().taken_at;
    set_mtime(&s.root.join("a.txt"), built - Duration::from_millis(1900));
    assert_eq!(s.finds("beta"), ["a.txt"]);
}

#[cfg(unix)]
#[test]
fn an_older_file_moved_into_place_is_a_change() {
    // `cindex-rs` would index what is there now, however old it is.
    let s = scene(&[("a.txt", b"alpha\n")]);
    let old = s.dir.path().join("old.txt");
    fs::write(&old, "beta\n").unwrap();
    set_mtime(
        &old,
        std::time::SystemTime::now() - Duration::from_secs(1_000_000),
    );
    fs::rename(&old, s.root.join("a.txt")).unwrap();
    assert_eq!(s.finds("beta"), ["a.txt"]);
}

#[test]
fn without_a_stamp_of_this_index_everything_may_have_changed() {
    let s = scene(&[("a.txt", b"alpha\n"), ("b.txt", b"beta\n")]);
    let verbose = || new_or_changed(&s.fresh(&["--verbose", "alpha"]));
    assert_eq!(verbose(), "fresh: 0 new or changed files");
    // A stamp that was written for some other index says nothing about this.
    let stamp = stamp_path(&s.index);
    let own = fs::read_to_string(&stamp).unwrap();
    let foreign = own.replace("\nindex ", "\nindex 1");
    fs::write(&stamp, foreign).unwrap();
    assert_eq!(verbose(), "fresh: 2 new or changed files");
    fs::remove_file(&stamp).unwrap();
    assert_eq!(verbose(), "fresh: 2 new or changed files");
    assert_eq!(s.finds("alpha"), ["a.txt"]);
}

#[test]
fn a_root_that_cannot_be_listed_is_an_error() {
    let s = scene(&[("a.txt", b"alpha\n")]);
    let other = s.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("o.txt"), "alpha\n").unwrap();
    let out = with_index(CINDEX, &s.index, &[other.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    // One root of two has gone: the indexer drops it, says so, and goes on.
    fs::remove_dir_all(&other).unwrap();
    let out = s.fresh(&["-l", "alpha"]);
    assert_eq!(base_names(&out), ["a.txt"]);
    let err = text(&out.stderr);
    assert!(
        err.starts_with(names::CSEARCH) && err.ends_with("other: no longer exists\n"),
        "{err}"
    );
    // Both have: there is nothing left to list.
    fs::remove_dir_all(&s.root).unwrap();
    let out = s.fresh(&["alpha"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("Error: no root of "),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_git_root_is_listed_by_git() {
    if !have_git() {
        eprintln!("skipping: git not on PATH");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let home = dir.path().join("home");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(root.join(".gitignore"), "ignored*\n").unwrap();
    fs::write(root.join("a.txt"), "alpha\n").unwrap();
    assert!(git(&root, &["init", "-q"]));
    assert!(git(&root, &["add", "-A"]) && git(&root, &["commit", "-q", "-m", "one"]));
    let out = run_from(CINDEX, &root, &home, &["--local"]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    fs::write(root.join("ignored.txt"), "beta\n").unwrap();
    fs::write(root.join("new.txt"), "beta\n").unwrap();
    assert!(git(&root, &["commit", "-q", "--allow-empty", "-m", "two"]));
    let search = |args: &[&str]| run_from(CSEARCH, &root, &home, args);
    // An ordinary search says that the repository has moved on. With --fresh
    // it makes no difference that it has, so nothing is said.
    assert!(text(&search(&["beta"]).stderr).contains("behind HEAD"));
    let out = search(&["--fresh", "-l", "beta"]);
    assert_eq!(base_names(&out), ["new.txt"]);
    assert_eq!(text(&out.stderr), "");

    // git in trouble: walking instead would search what git leaves out.
    fs::write(root.join(".git/index"), "not an index").unwrap();
    let out = search(&["--fresh", "-l", "beta"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(text(&out.stdout), "");
    assert!(
        text(&out.stderr).contains("git could not list the files"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn fresh_prints_what_a_rebuild_and_a_search_would() {
    // The promise itself, over a tree that keeps changing in every way there
    // is, next to an index that is never rebuilt.
    let s = scene(&[
        ("a.txt", b"alpha one\nbeta\n"),
        ("b/a.txt", b"alpha two\n"),
        ("b.txt", b"gamma alpha\n"),
        ("c/d/e.txt", b"beta gamma\n"),
    ]);
    let rebuilt = s.dir.path().join("rebuilt");
    let mut state = 12345u32;
    let mut pick = |n: usize| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 16) as usize % n
    };
    let contents: [&[u8]; 6] = [
        b"alpha\nbeta\n",
        b"beta alpha\n",
        b"gamma\n",
        b"alpha \0\n",
        b"beta \xff\n",
        b"",
    ];
    let names = [
        "a.txt",
        "b/a.txt",
        "b.txt",
        "b/z.txt",
        "c/d/e.txt",
        "c-x.txt",
    ];
    let mut nonempty = 0;
    for step in 0..40 {
        let path = s.root.join(names[pick(names.len())]);
        match pick(4) {
            0 => drop(fs::remove_file(&path)),
            _ => fs::write(&path, contents[pick(contents.len())]).unwrap(),
        }
        let out = with_index(CINDEX, &rebuilt, &[s.root.to_str().unwrap()]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        for args in [
            &["alpha"][..],
            &["-n", "-C1", "beta|gamma"],
            &["-c", "a$"],
            &["-l", "-f", "b", "alpha"],
            &["-l", "--brute", "a"],
        ] {
            let expected = with_index(CSEARCH, &rebuilt, args);
            let got = s.fresh(args);
            let show = |out: &Output| (out.status.code(), text(&out.stdout));
            assert_eq!(show(&got), show(&expected), "step {step}, {args:?}");
            nonempty += usize::from(!got.stdout.is_empty());
        }
    }
    assert!(
        nonempty > 100,
        "vacuous: {nonempty} searches found something"
    );
}

#[test]
fn the_spelling_of_the_root_does_not_matter() {
    // Names are compared as strings, so both sides must spell them alike:
    // here the index was built from a relative path.
    let s = scene(&[("a.txt", b"alpha\n")]);
    let index = s.dir.path().join("relative");
    let out = common::sealed(CINDEX)
        .env(names::INDEX_ENV, &index)
        .current_dir(&s.root)
        .arg("../root/.")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = with_index(
        CSEARCH,
        Path::new(&index),
        &["--fresh", "--verbose", "alpha"],
    );
    assert_eq!(new_or_changed(&out), "fresh: 0 new or changed files");
}
