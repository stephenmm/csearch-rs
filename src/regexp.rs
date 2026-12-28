// Copyright (c) 2011 The Go Authors. All rights reserved.
// Copyright (c) 2026 The csearch-rs Authors. All rights reserved.
//
// Derived from Russ Cox's Go implementation at
// https://github.com/google/codesearch. Use of this source code is governed
// by a BSD-style licence; see the LICENSE file at the repository root.

//! Regular-expression → trigram-query analysis, ported from Russ Cox's
//! `index/regexp.go` (see "Regular Expression Matching with a Trigram
//! Index", swtch.com/~rsc/regexp/regexp4.html).
//!
//! For every sub-expression we track: whether it can match the empty
//! string; if bounded, the exact set of strings it matches; otherwise the
//! sets of possible prefixes and suffixes; and a trigram `Query` that any
//! match must satisfy. Sets are capped at `MAX_SET` entries — when a set
//! grows past that, its trigrams are folded into the query and the set is
//! shortened, so the result is always conservative (never misses a file).

use crate::query::Query;
use crate::trigram;
use anyhow::{anyhow, bail, Result};
use regex_automata::meta;
use regex_syntax::ast::{self, Ast};
use regex_syntax::hir::translate::TranslatorBuilder;
use regex_syntax::hir::{
    Class, ClassBytes, ClassBytesRange, ClassUnicode, ClassUnicodeRange, Hir, HirKind, Repetition,
};

const MAX_SET: usize = 20;

/// How many copies of a counted repeat are analysed one after another. A
/// trigram spans three characters at most, so what `x{8}` requires is all
/// that `x{10000}` can: more copies ask for the same trigrams again.
const MAX_COPIES: u32 = 8;

/// A set of byte strings. Prefix sets are kept in lexical order, suffix sets
/// in reverse-lexical order (so redundant entries are adjacent).
type StrSet = Vec<Vec<u8>>;

fn suffix_cmp(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    a.iter().rev().cmp(b.iter().rev())
}

fn clean(s: &mut StrSet, is_suffix: bool) {
    if is_suffix {
        s.sort_unstable_by(|a, b| suffix_cmp(a, b));
    } else {
        s.sort_unstable();
    }
    s.dedup();
}

fn union(a: &StrSet, b: &StrSet, is_suffix: bool) -> StrSet {
    let mut out = a.clone();
    out.extend(b.iter().cloned());
    clean(&mut out, is_suffix);
    out
}

fn cross(a: &StrSet, b: &StrSet, is_suffix: bool) -> StrSet {
    let mut out = Vec::with_capacity(a.len() * b.len());
    for x in a {
        for y in b {
            let mut s = Vec::with_capacity(x.len() + y.len());
            s.extend_from_slice(x);
            s.extend_from_slice(y);
            out.push(s);
        }
    }
    clean(&mut out, is_suffix);
    out
}

fn min_len(s: &StrSet) -> usize {
    s.iter().map(Vec::len).min().unwrap_or(0)
}

/// OR over the set of (AND of each string's trigrams). Any string shorter
/// than three bytes contributes no constraint, making the whole thing `All`.
fn set_trigrams(s: &StrSet) -> Query {
    let mut q = Query::none();
    for str in s {
        if str.len() < 3 {
            return Query::all();
        }
        let t: Vec<u32> = str.windows(3).map(trigram::pack).collect();
        q = q.or(Query::and_trigrams(t));
    }
    q
}

#[derive(Clone, Debug)]
struct Info {
    can_empty: bool,
    exact: Option<StrSet>,
    prefix: StrSet,
    suffix: StrSet,
    m: Query,
}

/// Matches nothing: exactly the strings of an empty set.
fn no_match() -> Info {
    Info {
        can_empty: false,
        exact: Some(vec![]),
        prefix: vec![],
        suffix: vec![],
        m: Query::none(),
    }
}
fn empty_string() -> Info {
    Info {
        can_empty: true,
        exact: Some(vec![vec![]]),
        prefix: vec![],
        suffix: vec![],
        m: Query::all(),
    }
}
fn any_char() -> Info {
    Info {
        can_empty: false,
        exact: None,
        prefix: vec![vec![]],
        suffix: vec![vec![]],
        m: Query::all(),
    }
}
fn any_match() -> Info {
    Info {
        can_empty: true,
        exact: None,
        prefix: vec![vec![]],
        suffix: vec![vec![]],
        m: Query::all(),
    }
}
fn literal(bytes: Vec<u8>) -> Info {
    let can_empty = bytes.is_empty();
    Info {
        can_empty,
        exact: Some(vec![bytes]),
        prefix: vec![],
        suffix: vec![],
        m: Query::all(),
    }
}

impl Info {
    fn add_exact(&mut self) {
        if let Some(e) = &self.exact {
            let t = set_trigrams(e);
            self.m = std::mem::take(&mut self.m).and(t);
        }
    }

    fn simplify(&mut self, force: bool) {
        let too_big = match &self.exact {
            Some(e) => e.len() > MAX_SET || (force && e.len() > 1),
            None => false,
        };
        if too_big {
            self.add_exact();
            let exact = self.exact.take().unwrap();
            for s in exact {
                let n = s.len();
                if n < 3 {
                    self.prefix.push(s.clone());
                    self.suffix.push(s);
                } else {
                    self.prefix.push(s[..2].to_vec());
                    self.suffix.push(s[n - 2..].to_vec());
                }
            }
            clean(&mut self.prefix, false);
            clean(&mut self.suffix, true);
        }
        if self.exact.is_none() {
            self.simplify_set(true);
            self.simplify_set(false);
        }
    }

    /// Fold the set's trigrams into the query, then shrink the set to at
    /// most two-byte strings (fewer if it is still too large) and drop
    /// entries made redundant by a shorter prefix/suffix already present.
    fn simplify_set(&mut self, is_prefix: bool) {
        let mut t = std::mem::take(if is_prefix {
            &mut self.prefix
        } else {
            &mut self.suffix
        });
        clean(&mut t, !is_prefix);
        self.m = std::mem::take(&mut self.m).and(set_trigrams(&t));

        let mut n = 3usize;
        while n == 3 || t.len() > MAX_SET {
            let keep = n - 1;
            for s in t.iter_mut() {
                if s.len() >= n {
                    if is_prefix {
                        s.truncate(keep);
                    } else {
                        let start = s.len() - keep;
                        s.drain(..start);
                    }
                }
            }
            clean(&mut t, !is_prefix);
            if n == 1 {
                break;
            }
            n -= 1;
        }

        let mut out: StrSet = Vec::with_capacity(t.len());
        for s in t {
            if let Some(last) = out.last() {
                let redundant = if is_prefix {
                    s.starts_with(last)
                } else {
                    s.ends_with(last)
                };
                if redundant {
                    continue;
                }
            }
            out.push(s);
        }
        if is_prefix {
            self.prefix = out;
        } else {
            self.suffix = out;
        }
    }
}

fn concat(mut x: Info, mut y: Info) -> Info {
    let mut xy = Info {
        can_empty: x.can_empty && y.can_empty,
        exact: None,
        prefix: vec![],
        suffix: vec![],
        m: std::mem::take(&mut x.m).and(std::mem::take(&mut y.m)),
    };
    match (&x.exact, &y.exact) {
        (Some(xe), Some(ye)) => xy.exact = Some(cross(xe, ye, false)),
        _ => {
            if let Some(xe) = &x.exact {
                xy.prefix = cross(xe, &y.prefix, false);
            } else {
                xy.prefix = x.prefix.clone();
                if x.can_empty {
                    xy.prefix = union(&xy.prefix, &y.prefix, false);
                }
            }
            if let Some(ye) = &y.exact {
                xy.suffix = cross(&x.suffix, ye, true);
            } else {
                xy.suffix = y.suffix.clone();
                if y.can_empty {
                    xy.suffix = union(&xy.suffix, &x.suffix, true);
                }
            }
        }
    }

    // If every string in x.suffix × y.prefix is at least three bytes, one of
    // those trigrams must appear, and it may not be captured by xy.prefix or
    // xy.suffix.
    if x.exact.is_none()
        && y.exact.is_none()
        && x.suffix.len() <= MAX_SET
        && y.prefix.len() <= MAX_SET
        && min_len(&x.suffix) + min_len(&y.prefix) >= 3
    {
        let t = set_trigrams(&cross(&x.suffix, &y.prefix, false));
        xy.m = xy.m.and(t);
    }

    xy.simplify(false);
    xy
}

fn alternate(mut x: Info, mut y: Info) -> Info {
    let mut xy = Info {
        can_empty: false,
        exact: None,
        prefix: vec![],
        suffix: vec![],
        m: Query::all(),
    };
    match (&x.exact, &y.exact) {
        (Some(xe), Some(ye)) => xy.exact = Some(union(xe, ye, false)),
        (Some(xe), None) => {
            xy.prefix = union(xe, &y.prefix, false);
            xy.suffix = union(xe, &y.suffix, true);
            x.add_exact();
        }
        (None, Some(ye)) => {
            xy.prefix = union(&x.prefix, ye, false);
            xy.suffix = union(&x.suffix, ye, true);
            y.add_exact();
        }
        (None, None) => {
            xy.prefix = union(&x.prefix, &y.prefix, false);
            xy.suffix = union(&x.suffix, &y.suffix, true);
        }
    }
    xy.can_empty = x.can_empty || y.can_empty;
    xy.m = x.m.or(y.m);
    xy.simplify(false);
    xy
}

/// `x{n}`, for `n` of at least one.
///
/// Up to [`MAX_COPIES`] that is `x` so many times over. A longer repeat begins
/// with `x{8}` and ends with `x{8}`, and what lies between is left open. The
/// two may overlap in a repeat of nine, so nothing is said about its length.
fn power(x: &Info, n: u32) -> Info {
    let mut copies = x.clone();
    for _ in 1..n.min(MAX_COPIES) {
        copies = concat(copies, x.clone());
    }
    if n > MAX_COPIES {
        plus(copies)
    } else {
        copies
    }
}

/// Strings that begin with an x and end with an x -- `x+`, or any repeat that
/// starts from x: prefixes and suffixes stay, exactness is lost.
fn plus(mut x: Info) -> Info {
    if let Some(e) = x.exact.take() {
        x.prefix = e.clone();
        x.suffix = e;
        clean(&mut x.suffix, true);
    }
    x
}

fn class_strings(class: &Class) -> Option<StrSet> {
    let mut out: StrSet = Vec::new();
    match class {
        Class::Unicode(c) => {
            for r in c.iter() {
                let (lo, hi) = (r.start() as u32, r.end() as u32);
                if (hi - lo) as usize >= MAX_SET {
                    return None;
                }
                for cp in lo..=hi {
                    if let Some(ch) = char::from_u32(cp) {
                        out.push(ch.to_string().into_bytes());
                        if out.len() > MAX_SET {
                            return None;
                        }
                    }
                }
            }
        }
        Class::Bytes(c) => {
            for r in c.iter() {
                for b in r.start()..=r.end() {
                    out.push(vec![b]);
                    if out.len() > MAX_SET {
                        return None;
                    }
                }
            }
        }
    }
    Some(out)
}

fn analyze(hir: &Hir) -> Info {
    match hir.kind() {
        HirKind::Empty => empty_string(),
        HirKind::Literal(lit) => literal(lit.0.to_vec()),
        HirKind::Class(class) => match class_strings(class) {
            Some(set) if set.is_empty() => no_match(),
            Some(mut set) => {
                clean(&mut set, false);
                Info {
                    can_empty: false,
                    exact: Some(set),
                    prefix: vec![],
                    suffix: vec![],
                    m: Query::all(),
                }
            }
            None => any_char(),
        },
        HirKind::Look(_) => empty_string(),
        HirKind::Capture(c) => analyze(&c.sub),
        HirKind::Repetition(rep) => {
            let (min, max) = (rep.min, rep.max);
            if min == 0 {
                if max == Some(1) {
                    return alternate(analyze(&rep.sub), empty_string());
                }
                return any_match();
            }
            let least = power(&analyze(&rep.sub), min);
            if max == Some(min) {
                least
            } else {
                // More copies than `min` still begin and end with that many.
                plus(least)
            }
        }
        HirKind::Concat(subs) => {
            let mut info = empty_string();
            for s in subs {
                info = concat(info, analyze(s));
            }
            info
        }
        HirKind::Alternation(subs) => {
            // Starting from the empty set, not from "anything", is what lets
            // an alternation of plain strings stay an exact set of strings.
            let mut info = no_match();
            for s in subs {
                info = alternate(info, analyze(s));
            }
            info
        }
    }
}

/// The newline that a pattern for a single line cannot ask for.
const NEWLINE: u8 = b'\n';

fn asks_for_newline() -> anyhow::Error {
    anyhow!("a search looks at one line at a time, so the pattern cannot contain a newline")
}

/// Whether the pattern, as written, asks for a newline: a literal one, or a
/// class with nothing else in it.
///
/// This looks at the pattern before it is translated, because translating
/// loses the difference between `[a\n]`, where the newline is one possibility
/// a class happens to include, and `a|\n`, where somebody asked for it: both
/// come out as the same class.
fn mentions_newline(pattern: &str, ast: &Ast) -> bool {
    match ast {
        Ast::Literal(lit) => lit.c == '\n',
        Ast::ClassBracketed(_) => TranslatorBuilder::new()
            .utf8(false)
            .build()
            .translate(pattern, ast)
            .is_ok_and(|class| is_newline(&class)),
        Ast::Repetition(rep) => mentions_newline(pattern, &rep.ast),
        Ast::Group(group) => mentions_newline(pattern, &group.ast),
        Ast::Alternation(alt) => alt.asts.iter().any(|a| mentions_newline(pattern, a)),
        Ast::Concat(concat) => concat.asts.iter().any(|a| mentions_newline(pattern, a)),
        Ast::Empty(_)
        | Ast::Flags(_)
        | Ast::Dot(_)
        | Ast::Assertion(_)
        | Ast::ClassUnicode(_)
        | Ast::ClassPerl(_) => false,
    }
}

/// A class of one character is translated to a literal.
fn is_newline(hir: &Hir) -> bool {
    matches!(hir.kind(), HirKind::Literal(lit) if *lit.0 == [NEWLINE])
}

/// `hir` with the newline taken out of every class, so that no match can
/// contain one. That is what makes a search of the whole file a search of
/// each line: `\s+` or `[^x]*` stops at the end of the line by itself, and the
/// file is still gone through once, not line by line.
///
/// Groups are dropped on the way. Nothing asks what they matched, and a
/// pattern without them is easier on the engine and on the analysis here.
fn within_a_line(hir: &Hir) -> Result<Hir> {
    let all = |subs: &[Hir]| subs.iter().map(within_a_line).collect::<Result<Vec<Hir>>>();
    Ok(match hir.kind() {
        HirKind::Empty => Hir::empty(),
        HirKind::Look(look) => Hir::look(*look),
        HirKind::Literal(lit) => {
            if lit.0.contains(&NEWLINE) {
                return Err(asks_for_newline());
            }
            Hir::literal(lit.0.clone())
        }
        HirKind::Class(Class::Unicode(class)) => {
            let mut class = class.clone();
            class.difference(&ClassUnicode::new([ClassUnicodeRange::new('\n', '\n')]));
            Hir::class(Class::Unicode(class))
        }
        HirKind::Class(Class::Bytes(class)) => {
            let mut class = class.clone();
            class.difference(&ClassBytes::new([ClassBytesRange::new(NEWLINE, NEWLINE)]));
            Hir::class(Class::Bytes(class))
        }
        HirKind::Repetition(rep) => Hir::repetition(Repetition {
            sub: Box::new(within_a_line(&rep.sub)?),
            ..rep.clone()
        }),
        HirKind::Capture(group) => within_a_line(&group.sub)?,
        HirKind::Concat(subs) => Hir::concat(all(subs)?),
        HirKind::Alternation(subs) => Hir::alternation(all(subs)?),
    })
}

/// Parse a pattern with the syntax the `regex` crate uses, to be matched
/// within a line. `utf8` refuses a pattern that could match part of a
/// character, such as `(?-u:\xff)`.
fn parse_line(pattern: &str, case_insensitive: bool, utf8: bool) -> Result<Hir> {
    let syntax = |e: regex_syntax::Error| anyhow!("{e}");
    let ast = ast::parse::Parser::new()
        .parse(pattern)
        .map_err(|e| syntax(e.into()))?;
    let hir = TranslatorBuilder::new()
        .utf8(utf8)
        .case_insensitive(case_insensitive)
        .multi_line(true)
        // `$` must match before "\r\n" as well as "\n", or every end-of-line
        // anchor silently fails on Windows-edited files.
        .crlf(true)
        .build()
        .translate(pattern, &ast)
        .map_err(|e| syntax(e.into()))?;
    if mentions_newline(pattern, &ast) {
        return Err(asks_for_newline());
    }
    within_a_line(&hir)
}

/// Parse a pattern for [`query_for`]. It is the pattern [`LineMatcher`]
/// matches, so the query asks for nothing a matching line could lack.
pub fn parse(pattern: &str, case_insensitive: bool) -> Result<Hir> {
    parse_line(pattern, case_insensitive, true).map_err(|e| anyhow!("bad regexp: {e}"))
}

/// A compiled pattern that finds matching lines in a whole file at once.
pub struct LineMatcher(meta::Regex);

/// What the `regex` crate allows a compiled pattern and its cache.
const COMPILED_LIMIT: usize = 10 << 20;
const CACHE_CAPACITY: usize = 2 << 20;

impl LineMatcher {
    pub fn new(pattern: &str, case_insensitive: bool) -> Result<LineMatcher> {
        let hir = parse_line(pattern, case_insensitive, false)?;
        let built = meta::Builder::new()
            .configure(
                meta::Config::new()
                    .nfa_size_limit(Some(COMPILED_LIMIT))
                    .hybrid_cache_capacity(CACHE_CAPACITY)
                    // Files are searched as bytes, whatever is in them.
                    .utf8_empty(false),
            )
            .build_from_hir(&hir);
        match built {
            Ok(re) => Ok(LineMatcher(re)),
            Err(e) => match e.size_limit() {
                Some(limit) => bail!("Compiled regex exceeds size limit of {limit} bytes."),
                None => Err(e.into()),
            },
        }
    }

    /// The next match in `data` at or after `from`, as the offset it ends at.
    /// A match lies within one line, so that is enough to tell which.
    pub fn find_end(&self, data: &[u8], from: usize) -> Option<usize> {
        let input = regex_automata::Input::new(data).range(from..);
        self.0.search_half(&input).map(|m| m.offset())
    }
}

/// Compute the trigram query for a parsed regular expression.
pub fn query_for(hir: &Hir) -> Query {
    let mut info = analyze(hir);
    info.simplify(true);
    info.add_exact();
    info.m
}

/// Convenience: parse and analyze.
pub fn regexp_query(pattern: &str, case_insensitive: bool) -> Result<Query> {
    Ok(query_for(&parse(pattern, case_insensitive)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(p: &str) -> String {
        regexp_query(p, false).unwrap().to_string()
    }

    #[test]
    fn cox_cases() {
        // Same cases as the Go test-suite (index/regexp_test.go); the
        // printed form differs slightly where common trigrams are factored.
        assert_eq!(q("Abcdef"), "Abc bcd cde def");
        assert_eq!(q("(abc)(def)"), "abc bcd cde def");
        assert_eq!(q("abc.*(def|ghi)"), "abc (def|ghi)");
        assert_eq!(q("abc(def|ghi)"), "abc (bcd cde def)|(bcg cgh ghi)");
        assert_eq!(q("a+hello"), "ahe ell hel llo");
        assert_eq!(q("a*hello"), "ell hel llo");
        assert_eq!(q("def|abc"), "(abc|def)");
        assert_eq!(q("abc|def"), "(abc|def)");
        assert_eq!(q("ab[cde]"), "(abc|abd|abe)");
        assert_eq!(
            q("ab[cde]fgh"),
            "fgh (abc bcf cfg)|(abd bdf dfg)|(abe bef efg)"
        );
        assert_eq!(q("."), "+");
        assert_eq!(q("(abc)+"), "abc");
        assert_eq!(q("(abc)*"), "+");
        assert_eq!(q("(abc)?"), "+");
        assert_eq!(q("(abc){2}"), "abc bca cab");
        assert_eq!(q("(abc){2,}"), "abc bca cab");
        assert_eq!(q("(abc){1,3}"), "abc");
        assert_eq!(q("hello.*hello"), "ell hel llo");
        assert_eq!(q("^abcd$"), "abc bcd");
        assert_eq!(q("[a-z]+"), "+");
        assert_eq!(q("abc\\z"), "abc");
        assert_eq!(q("abc?def"), "def (abc bcd cde)|(abd bde)");
        assert_eq!(q("(foo|bar)baz"), "baz (arb bar rba)|(foo oba oob)");
        assert_eq!(q("x(abc|abd)y"), "xab (abc bcy)|(abd bdy)");
        assert_eq!(q("\\bfoobar\\b"), "bar foo oba oob");
        assert_eq!(q("fo+bar"), "bar oba");
    }

    #[test]
    fn an_alternation_keeps_its_branches_whole() {
        // These used to come out as `+`: every branch was reduced to what it
        // begins and ends with, and two letters make no trigram.
        assert_eq!(q(r"u(8|16)\("), "(u8()|(16( u16)");
        assert_eq!(q("x(y|zw)z"), "(xyz)|(xzw zwz)");
        assert_eq!(
            q("(ab|cd)(ef|gh)"),
            "(abe bef)|(abg bgh)|(cde def)|(cdg dgh)"
        );
        // A branch that matches nothing adds nothing.
        assert_eq!(q(r"x(y|[^\s\S])z"), "xyz");
        // One that is not a plain string still leaves the others something.
        assert_eq!(q("abc(d|e.*f)gh"), "abc (bcd|bce) (dgh|fgh)");
    }

    #[test]
    fn a_repeat_asks_for_what_joins_its_copies() {
        assert_eq!(q("(abc){1,3}def"), "abc bcd cde def");
        assert_eq!(q("(abc){2,}def"), "abc bca bcd cab cde def");
        assert_eq!(q("a{3,}b"), "aaa aab");
        // The same for a long one as for a short one.
        assert_eq!(q("x(abc){9}y"), q("x(abc){4}y"));
        assert_eq!(q("x(abc){9000}y"), q("x(abc){4}y"));
        assert_eq!(q("xa{9000}y"), "aaa aay xaa");
        assert_eq!(q("x(ab|cd){9000}y"), q("x(ab|cd){9}y"));
    }

    #[test]
    fn long_repeats_are_planned_at_once() {
        // The first of these took 20 seconds and more, in a release build.
        let start = std::time::Instant::now();
        for p in [
            "(abc){10000}",
            "((abc){100}){100}",
            "((((abc){10}){10}){10}){10}",
            "(abc|de|f.*g){10000}",
            "([ab]{50}x?){500,}",
        ] {
            let query = regexp_query(p, true).unwrap().to_string();
            assert!(query.len() < 100_000, "{p}: {} bytes", query.len());
        }
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }

    #[test]
    fn the_query_is_for_one_line() {
        // The newline is out of the class, so what is left is one string.
        assert_eq!(q(r"foo[\r\n]bar"), "\rba bar foo o\rb oo\r");
    }

    #[test]
    fn asking_for_a_newline_is_an_error() {
        let why = "a search looks at one line at a time, so the pattern cannot contain a newline";
        for p in [
            r"\n",
            r"\x0A",
            r"\u{a}",
            r"foo\n",
            r"a\nb",
            "a\nb",
            r"(a|\n)b",
            r"a|\n",
            r"foo\n?",
            r"[\n]",
            r"[\n]|a",
            r"[\s&&[^ \t\r\f\v\u{85}\u{a0}\u{1680}\u{2000}-\u{3000}]]",
            r"(?-u:[\x0A])",
            r"(?i)foo\nbar",
        ] {
            for case in [false, true] {
                let from_query = regexp_query(p, case).unwrap_err().to_string();
                assert_eq!(from_query, format!("bad regexp: {why}"), "{p}");
                let from_matcher = LineMatcher::new(p, case).err().unwrap().to_string();
                assert_eq!(from_matcher, why, "{p}");
            }
        }
        // A class that has something else in it is fine, and so is a newline
        // that is no part of the pattern.
        for p in [
            r"[\r\n]",
            r"[a\n]",
            r"[^x]",
            r"\s",
            r"(?s).",
            "(?x) a\n b",
            r"\\n",
            r"[^\n]",
        ] {
            assert!(regexp_query(p, false).is_ok(), "{p}");
            assert!(LineMatcher::new(p, false).is_ok(), "{p}");
        }
    }

    #[test]
    fn a_bad_pattern_is_described_as_the_regex_crate_does() {
        for p in ["(", "a{5000}{5000}", "[z-a]", r"\p{nope}", "*"] {
            let ours = LineMatcher::new(p, false).err().unwrap().to_string();
            let theirs = regex::bytes::RegexBuilder::new(p)
                .multi_line(true)
                .crlf(true)
                .build()
                .unwrap_err()
                .to_string();
            assert_eq!(ours, theirs, "{p}");
        }
    }

    #[test]
    fn case_folding() {
        assert_eq!(
            regexp_query("abc", true).unwrap().to_string(),
            "(ABC|ABc|AbC|Abc|aBC|aBc|abC|abc)"
        );
    }

    #[test]
    fn big_class_is_any() {
        assert_eq!(q("[a-zA-Z]bcdef"), "bcd cde def");
    }
}
