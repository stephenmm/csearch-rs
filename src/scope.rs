//! The paths a search is limited to, and what its results are called.
//!
//! `csearch-rs REGEXP src` prints `src/a.c`, as `grep -r` does: the path the
//! way it was typed, followed by the way from there to the file.

use crate::paths::canonical_string;
use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};

const SEPARATORS: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };

/// Whether `name` is `dir` or lies somewhere below it. Both are spelled the way
/// the index spells names. Only what separates names on this platform counts:
/// on Unix `src\other.txt` is a file beside `src`, not one in it.
fn is_below(name: &str, dir: &str) -> bool {
    name.strip_prefix(dir).is_some_and(|rest| {
        rest.is_empty() || dir.ends_with(SEPARATORS) || rest.starts_with(SEPARATORS)
    })
}

/// What a file is called in the output, in two parts so that naming one costs
/// no allocation: the path as typed, and what is below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label<'a> {
    prefix: &'a [u8],
    rest: &'a str,
}

impl<'a> Label<'a> {
    /// The name itself.
    pub fn whole(name: &'a str) -> Label<'a> {
        Label {
            prefix: b"",
            rest: name,
        }
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.prefix);
        out.extend_from_slice(self.rest.as_bytes());
    }
}

/// One path from the command line.
#[derive(Debug)]
struct Below {
    /// Where it really is, spelled the way the index spells names.
    canonical: String,
    /// As typed, and with a `/` at the end if it had none.
    typed: Vec<u8>,
    typed_len: usize,
}

/// The files a search is about: those at or below any of the paths given, or
/// every file if none was.
#[derive(Debug, Default)]
pub struct Scope {
    paths: Vec<Below>,
}

impl Scope {
    /// Look up `paths`, each of which must exist and have something to do
    /// with one of `roots`: lie in it, be it, or have it somewhere below.
    pub fn new(paths: &[PathBuf], roots: &[String], index: &Path) -> Result<Scope> {
        let mut found = Vec::with_capacity(paths.len());
        for path in paths {
            // Symbolic links are followed: the index knows no other name of a
            // file than its real one.
            let canonical =
                canonical_string(path).map_err(|e| anyhow!("{}: {e}", path.display()))?;
            if !roots
                .iter()
                .any(|r| is_below(&canonical, r) || is_below(r, &canonical))
            {
                bail!(
                    "{}: not under any root of {}",
                    path.display(),
                    index.display()
                );
            }
            let mut typed = path.as_os_str().as_encoded_bytes().to_vec();
            let typed_len = typed.len();
            if !typed
                .last()
                .is_some_and(|&c| SEPARATORS.contains(&char::from(c)))
            {
                typed.push(b'/');
            }
            found.push(Below {
                canonical,
                typed,
                typed_len,
            });
        }
        Ok(Scope { paths: found })
    }

    /// What to call the file the index has as `name`, or `None` if it is not
    /// below any of the paths. Of several, the first one names it.
    pub fn label<'a>(&'a self, name: &'a str) -> Option<Label<'a>> {
        if self.paths.is_empty() {
            return Some(Label::whole(name));
        }
        let below = self.paths.iter().find(|p| is_below(name, &p.canonical))?;
        let rest = &name[below.canonical.len()..];
        Some(if rest.is_empty() {
            Label {
                prefix: &below.typed[..below.typed_len],
                rest,
            }
        } else {
            Label {
                prefix: &below.typed,
                rest: rest.trim_start_matches(SEPARATORS),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn shown(scope: &Scope, name: &str) -> Option<String> {
        scope.label(name).map(|label| {
            let mut out = Vec::new();
            label.write(&mut out);
            String::from_utf8(out).unwrap()
        })
    }

    #[test]
    fn without_a_path_every_file_keeps_its_name() {
        let scope = Scope::new(&[], &[], Path::new("index")).unwrap();
        assert_eq!(shown(&scope, "/r/a.c").as_deref(), Some("/r/a.c"));
    }

    #[test]
    fn below_means_past_a_separator() {
        assert!(is_below("/r/src/a.c", "/r/src"));
        assert!(is_below("/r/src", "/r/src"));
        assert!(is_below("/r", "/"));
        assert!(!is_below("/r/src-old/a.c", "/r/src"));
        assert!(!is_below("/r", "/r/src"));
        // A backslash is an ordinary character in a Unix file name.
        assert_eq!(is_below(r"/r/src\a.c", "/r/src"), cfg!(windows));
        assert_eq!(is_below(r"C:\code\a.c", r"C:\code"), cfg!(windows));
        assert_eq!(is_below(r"C:\code", r"C:\"), cfg!(windows));
    }

    #[test]
    fn a_file_is_named_by_the_first_path_it_is_below() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::create_dir_all(root.join("src2")).unwrap();
        fs::write(root.join("src/a.c"), "").unwrap();
        let canonical = canonical_string(&root).unwrap();
        let roots = [canonical.clone()];
        let sep = std::path::MAIN_SEPARATOR;
        let name = |rest: &str| format!("{canonical}{sep}{}", rest.replace('/', &sep.to_string()));
        let typed = |rest: &str| format!("{}/{rest}", root.display());
        let scope = |paths: &[String]| {
            let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
            Scope::new(&paths, &roots, Path::new("index")).unwrap()
        };

        let src = scope(&[typed("src")]);
        assert_eq!(shown(&src, &name("src/a.c")), Some(typed("src/a.c")));
        // A name that merely starts the same is not below it.
        assert_eq!(shown(&src, &name("src2/b.c")), None);
        // A separator that was typed is not doubled -- nor are two made one.
        let slash = scope(&[typed("src//")]);
        assert_eq!(shown(&slash, &name("src/a.c")), Some(typed("src//a.c")));
        // The file itself, just as typed.
        let odd = typed("src/deep/../a.c");
        assert_eq!(
            shown(&scope(std::slice::from_ref(&odd)), &name("src/a.c")),
            Some(odd.clone())
        );
        // The first path that covers it names it, not the closest one.
        let both = scope(&[typed("src/deep/.."), typed("src")]);
        assert_eq!(
            shown(&both, &name("src/a.c")),
            Some(typed("src/deep/../a.c"))
        );
        // A path above the root covers all of it.
        let above = Scope::new(&[dir.path().into()], &roots, Path::new("index")).unwrap();
        assert_eq!(
            shown(&above, &name("src/a.c")),
            Some(format!("{}/root{sep}src{sep}a.c", dir.path().display()))
        );
    }

    #[test]
    fn a_path_that_cannot_hold_a_result_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let other = dir.path().join("other");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&other).unwrap();
        let roots = [canonical_string(&root).unwrap()];
        let error = |path: &Path| {
            let paths = [path.to_path_buf()];
            let e = Scope::new(&paths, &roots, Path::new("the.index")).unwrap_err();
            format!("{e:?}")
        };
        assert_eq!(
            error(&other),
            format!("{}: not under any root of the.index", other.display())
        );
        let missing = root.join("nope");
        assert!(
            error(&missing).starts_with(&format!("{}: ", missing.display())),
            "{}",
            error(&missing)
        );
    }
}
