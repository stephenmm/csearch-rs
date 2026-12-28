//! The search itself: one file at a time, matched and formatted.
//!
//! The output is that of GNU grep, context lines and all. A file is read
//! whole and its matching lines are found in a single pass over it (see
//! [`crate::regexp::LineMatcher`]).

use crate::regexp::LineMatcher;
use crate::scope::Label;
use crate::trigram;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The line between two groups of lines that do not touch.
pub const GROUP_SEPARATOR: &[u8] = b"--\n";

/// How many lines to show around each hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context {
    pub before: usize,
    pub after: usize,
}

/// What to print about the lines that match.
#[derive(Debug, Clone, Copy, Default)]
pub struct Format {
    /// Only the number of matching lines (`-c`).
    pub count: bool,
    /// Only the name of a file that matches (`-l`).
    pub list: bool,
    pub names: bool,
    pub line_numbers: bool,
    /// Lines around each hit, if they were asked for at all: as in grep,
    /// asking for none of them still separates the groups. Has no meaning
    /// with `count` or `list`.
    pub context: Option<Context>,
    /// Stop looking after this many matching lines.
    pub max_count: Option<usize>,
}

/// One file to search.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    /// Its full name, which is what is opened.
    pub name: &'a str,
    /// What to call it in the output.
    pub label: Label<'a>,
    /// The index does not vouch for what is in this file, so it has to pass
    /// the indexer's own test: one that would not be indexed has no matches.
    pub vet: bool,
}

pub struct Grep {
    pub matcher: LineMatcher,
    pub format: Format,
    /// Files that no longer exist, or could not be read: counted here and
    /// reported once at the end, so a stale index is never silent.
    pub missing: AtomicUsize,
    pub unreadable: AtomicUsize,
}

impl Grep {
    pub fn new(matcher: LineMatcher, format: Format) -> Grep {
        Grep {
            matcher,
            format,
            missing: AtomicUsize::new(0),
            unreadable: AtomicUsize::new(0),
        }
    }

    /// Whether the output of one file has to be set apart from the next.
    pub fn separates_files(&self) -> bool {
        self.format.context.is_some() && !self.format.count && !self.format.list
    }

    /// Search one file; returns its output (empty if nothing matched) and the
    /// number of matching lines.
    pub fn file(&self, target: &Target) -> (Vec<u8>, usize) {
        let data = match std::fs::read(target.name) {
            Ok(data) => data,
            Err(e) => {
                let counter = if e.kind() == io::ErrorKind::NotFound {
                    &self.missing
                } else {
                    &self.unreadable
                };
                counter.fetch_add(1, Ordering::Relaxed);
                return (Vec::new(), 0);
            }
        };
        // The cheap half of the indexer's test first: a large binary is given
        // up at its first NUL instead of being searched.
        if target.vet && memchr::memchr(0, &data).is_some() {
            return (Vec::new(), 0);
        }
        let found = self.bytes(&target.label, &data);
        // The other half costs more than the search does, so it is left for
        // the files where the answer makes a difference.
        if target.vet && found.1 > 0 && trigram::analyze(&data).is_err() {
            return (Vec::new(), 0);
        }
        found
    }

    /// Search a file already in memory. At most one hit is counted per line,
    /// like `grep -c`, and the output is formatted as asked.
    pub fn bytes(&self, label: &Label, data: &[u8]) -> (Vec<u8>, usize) {
        let format = &self.format;
        let limit = if format.list {
            format.max_count.unwrap_or(1).min(1)
        } else {
            format.max_count.unwrap_or(usize::MAX)
        };
        let mut out = Vec::new();
        let mut lines = Lines {
            data,
            label,
            format,
            line_no: 1,
            counted_to: 0,
            printed_to: 0,
        };
        let mut matches = 0usize;
        let mut pos = 0usize;
        // A file that is empty or ends in '\n' has no line after that final
        // newline, but the regex engine will still report an empty match
        // there for patterns like `$`, `^$` or `x*`. Such a match belongs to
        // a line that does not exist; grep never reports it, so neither do we.
        let no_line_at_end = data.is_empty() || data.ends_with(b"\n");
        while pos < data.len() && matches < limit {
            let Some(at) = self.matcher.find_end(data, pos) else {
                break;
            };
            if no_line_at_end && at >= data.len() {
                break;
            }
            // The match has no newline in it, so any offset in it, its end
            // included, gives the line.
            let start = memchr::memrchr(b'\n', &data[..at]).map_or(0, |i| i + 1);
            let end = line_end(data, at);
            matches += 1;
            if !format.count && !format.list {
                if let Some(context) = format.context {
                    let first = matches == 1;
                    lines.lead_in(&mut out, start, context, first);
                }
                lines.print(&mut out, start, end, b':');
            }
            pos = end + 1;
        }
        if matches > 0 {
            if format.list {
                label.write(&mut out);
                out.push(b'\n');
            } else if format.count {
                if format.names {
                    label.write(&mut out);
                    out.push(b':');
                }
                out.extend_from_slice(matches.to_string().as_bytes());
                out.push(b'\n');
            } else if let Some(context) = format.context {
                // After the last hit, whether it is the last there is or the
                // last that was asked for.
                lines.trail(&mut out, data.len(), context.after);
            }
        }
        (out, matches)
    }
}

/// Where the line that `at` is in ends, not counting its newline.
fn line_end(data: &[u8], at: usize) -> usize {
    memchr::memchr(b'\n', &data[at..]).map_or(data.len(), |i| at + i)
}

/// Prints lines of one file, always moving forward through it.
struct Lines<'a> {
    data: &'a [u8],
    label: &'a Label<'a>,
    format: &'a Format,
    /// The number of the line that starts at `counted_to`.
    line_no: usize,
    counted_to: usize,
    /// Where the line after the last one printed starts.
    printed_to: usize,
}

impl Lines<'_> {
    /// One line of output. `mark` follows the name and the line number: `:`
    /// for a hit, `-` for a line of context.
    fn print(&mut self, out: &mut Vec<u8>, start: usize, end: usize, mark: u8) {
        if self.format.names {
            self.label.write(out);
            out.push(mark);
        }
        if self.format.line_numbers {
            self.line_no += memchr::memchr_iter(b'\n', &self.data[self.counted_to..start]).count();
            self.counted_to = start;
            out.extend_from_slice(self.line_no.to_string().as_bytes());
            out.push(mark);
        }
        out.extend_from_slice(&self.data[start..end]);
        out.push(b'\n');
        self.printed_to = end + 1;
    }

    /// Up to `count` lines of context after what was printed last, none of
    /// them reaching `stop`.
    fn trail(&mut self, out: &mut Vec<u8>, stop: usize, count: usize) {
        for _ in 0..count {
            let start = self.printed_to;
            if start >= stop {
                break;
            }
            self.print(out, start, line_end(self.data, start), b'-');
        }
    }

    /// Everything that comes before the hit whose line starts at `hit`: the
    /// context after the hit before it, a separator if there is a gap, and
    /// the context that leads up to this one.
    fn lead_in(&mut self, out: &mut Vec<u8>, hit: usize, context: Context, first: bool) {
        if !first {
            self.trail(out, hit, context.after);
        }
        let mut start = hit;
        for _ in 0..context.before {
            if start <= self.printed_to {
                break;
            }
            let earlier = &self.data[self.printed_to..start - 1];
            start = memchr::memrchr(b'\n', earlier)
                .map_or(self.printed_to, |i| self.printed_to + i + 1);
        }
        if !first && start > self.printed_to {
            out.extend_from_slice(GROUP_SEPARATOR);
        }
        while start < hit {
            let end = line_end(self.data, start);
            self.print(out, start, end, b'-');
            start = end + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pattern: &str, data: &[u8], format: Format) -> (String, usize) {
        let grep = Grep::new(LineMatcher::new(pattern, false).unwrap(), format);
        let (out, n) = grep.bytes(&Label::whole("f"), data);
        (String::from_utf8(out).unwrap(), n)
    }

    /// The lines that match, with `-n -h`.
    fn numbered(pattern: &str, data: &[u8]) -> String {
        let format = Format {
            line_numbers: true,
            ..Format::default()
        };
        run(pattern, data, format).0
    }

    fn count(pattern: &str, data: &[u8]) -> usize {
        let format = Format {
            count: true,
            ..Format::default()
        };
        run(pattern, data, format).1
    }

    #[test]
    fn no_phantom_line_after_final_newline() {
        // Regression: the loop ran once more at pos == len, where the engine
        // reports an empty match after the trailing newline -- a line grep
        // never sees. Expected values are what `grep -Ec` prints.
        assert_eq!(count("x*", b"abc\n"), 1);
        assert_eq!(count("$", b"abc\n"), 1);
        assert_eq!(count("^$", b"abc\n"), 0);
        assert_eq!(count("^$", b"a\n\nb\n"), 1);
        assert_eq!(count("^", b"a\nb\n"), 2);
        assert_eq!(count("x*", b""), 0);
        assert_eq!(count("$", b""), 0);
        // A final line without a newline is still a line.
        assert_eq!(count("x*", b"abc"), 1);
        assert_eq!(count("$", b"abc"), 1);
        assert_eq!(count("c$", b"abc"), 1);
        assert_eq!(count("^$", b"a\n"), 0);
    }

    #[test]
    fn crlf_line_endings_anchor_correctly() {
        // Windows-edited files: `$` must match before "\r\n", as grep does.
        assert_eq!(count("foo$", b"foo\r\nbar\r\n"), 1);
        assert_eq!(count("^bar$", b"foo\r\nbar\r\n"), 1);
        assert_eq!(count("^$", b"a\r\n\r\nb\r\n"), 1);
        assert_eq!(count("^$", b"a\r\nb\r\n"), 0);
    }

    #[test]
    fn one_hit_per_line() {
        assert_eq!(count("a", b"aaa\naa\nb\n"), 2);
        assert_eq!(run("a", b"aaa\n", Format::default()).0, "aaa\n");
    }

    #[test]
    fn a_match_stays_within_its_line() {
        // Each of these used to run on into the lines that follow, and was
        // reported at the line it started on -- which may not match at all.
        let data = b"import x\n\n\ndef main():\n";
        assert_eq!(numbered(r"^\s*def main", data), "4:def main():\n");
        assert_eq!(numbered(r"\s+$", b"foo\n\nbar\n"), "");
        let calls = b"foo(a\nfoo(b\nend)\n";
        assert_eq!(numbered("foo[^)]*", calls), "1:foo(a\n2:foo(b\n");
        assert_eq!(numbered(r"(?s)foo.*", calls), "1:foo(a\n2:foo(b\n");
        assert_eq!(numbered(r"(?s)a.*end", calls), "");
        assert_eq!(numbered(r"\W+foo", b"x\nfoo\n (foo\n"), "3: (foo\n");
        assert_eq!(numbered(r"(?-u:[^x])+b", b"a\nb\nab\n"), "3:ab\n");
        // Trailing blanks are found where they are, before either ending.
        let blanks = b"a \nb\nc \r\nd\r\n";
        assert_eq!(numbered(r"[ \t]+$", blanks), "1:a \n3:c \r\n");
        assert_eq!(numbered(r"\s+$", blanks), "1:a \n3:c \r\n");
    }

    #[test]
    fn file_anchors_still_mean_the_file() {
        assert_eq!(numbered(r"\Afoo", b"foo\nfoo\n"), "1:foo\n");
        assert_eq!(numbered(r"foo\z", b"foo\nfoo"), "2:foo\n");
        assert_eq!(numbered(r"foo\z", b"foo\nfoo\n"), "");
    }

    #[test]
    fn output_formats() {
        let text = b"hit one\nmiss\nmiss\nhit four\n\n\nhit 7, hit again\nmiss\nhit nine";
        assert_eq!(
            numbered("hit", text),
            "1:hit one\n4:hit four\n7:hit 7, hit again\n9:hit nine\n"
        );
        let names = Format {
            names: true,
            ..Format::default()
        };
        let numbers = Format {
            line_numbers: true,
            ..names
        };
        assert_eq!(run("hit", b"hit\n", numbers).0, "f:1:hit\n");

        let count = Format {
            count: true,
            ..names
        };
        assert_eq!(run("hit", b"hit\nhit\n", count), ("f:2\n".into(), 2));
        // -l stops at the first hit.
        let list = Format {
            list: true,
            ..names
        };
        assert_eq!(run("hit", b"hit\nhit\n", list), ("f\n".into(), 1));
        assert_eq!(run("zzz", b"hit\n", count), (String::new(), 0));
    }

    fn with_context(before: usize, after: usize, max_count: Option<usize>) -> Format {
        Format {
            line_numbers: true,
            context: Some(Context { before, after }),
            max_count,
            ..Format::default()
        }
    }

    #[test]
    fn context_groups_touch_overlap_or_stand_apart() {
        let text = b"1\nx\n3\n4\n5\nx\n7\n8\nx\nx\n11";
        let show = |before, after| run("x", text, with_context(before, after, None)).0;
        assert_eq!(show(1, 0), "1-1\n2:x\n--\n5-5\n6:x\n--\n8-8\n9:x\n10:x\n",);
        assert_eq!(show(0, 1), "2:x\n3-3\n--\n6:x\n7-7\n--\n9:x\n10:x\n11-11\n");
        // Side by side, or sharing lines: one group, no line twice.
        let whole = "1-1\n2:x\n3-3\n4-4\n5-5\n6:x\n7-7\n8-8\n9:x\n10:x\n11-11\n";
        assert_eq!(show(2, 1), whole);
        assert_eq!(show(100, 100), whole);
        // Asked for, but none: as in grep, the groups are still set apart.
        assert_eq!(show(0, 0), "2:x\n--\n6:x\n--\n9:x\n10:x\n");
    }

    #[test]
    fn a_limit_ends_the_hits_but_not_the_context() {
        let text = b"x\nx\nx\n4\n5\n";
        let show = |after, max| run("x", text, with_context(0, after, Some(max)));
        assert_eq!(show(3, 1), ("1:x\n2-x\n3-x\n4-4\n".into(), 1));
        assert_eq!(show(1, 2), ("1:x\n2:x\n3-x\n".into(), 2));
        assert_eq!(show(9, 0), (String::new(), 0));
        let format = Format {
            max_count: Some(2),
            count: true,
            ..Format::default()
        };
        assert_eq!(run("x", text, format), ("2\n".into(), 2));
        let format = Format {
            max_count: Some(0),
            list: true,
            ..Format::default()
        };
        assert_eq!(run("x", text, format), (String::new(), 0));
    }
}
