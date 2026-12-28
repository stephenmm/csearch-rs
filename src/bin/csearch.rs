//! csearch-rs — regexp search over a cindex-rs index.
//!
//!   csearch-rs [-c] [-f FILEREGEXP] [-h] [-i] [-l] [-n] [-m N]
//!              [-A N] [-B N] [-C N] [--fresh] [--brute] [--verbose]
//!              REGEXP [PATH]...

use anyhow::{Context as _, Result};
use clap::{ArgAction, Parser};
use csearch::fresh::{self, Fresh};
use csearch::grep::{Context, Format, Grep, Target, GROUP_SEPARATOR};
use csearch::names::{CINDEX, CSEARCH};
use csearch::paths::{default_index_path, with_upgrade_notes};
use csearch::read::Index;
use csearch::regexp::{self, LineMatcher};
use csearch::scope::Scope;
use csearch::stamp;
use rayon::prelude::*;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

#[derive(Parser, Debug)]
#[command(
    name = CSEARCH,
    version,
    about = "Search code with a trigram index",
    disable_help_flag = true
)]
struct Args {
    #[arg(long = "help", action = ArgAction::Help, help = "Print help")]
    help: Option<bool>,
    /// Print only a count of matching lines per file.
    #[arg(short = 'c')]
    count: bool,
    /// Only search files whose names match this regexp.
    #[arg(short = 'f', value_name = "FILEREGEXP")]
    file_regexp: Option<String>,
    /// Omit file names from output.
    #[arg(short = 'h')]
    no_names: bool,
    /// Case-insensitive match.
    #[arg(short = 'i')]
    ignore_case: bool,
    /// Print only the names of matching files.
    #[arg(short = 'l')]
    list_files: bool,
    /// Print line numbers.
    #[arg(short = 'n')]
    line_numbers: bool,
    /// Stop after N matching lines in each file.
    #[arg(short = 'm', long, value_name = "N")]
    max_count: Option<usize>,
    /// Print N lines after each matching line as well.
    #[arg(short = 'A', long, value_name = "N")]
    after_context: Option<usize>,
    /// Print N lines before each matching line as well.
    #[arg(short = 'B', long, value_name = "N")]
    before_context: Option<usize>,
    /// Print N lines on both sides of each matching line; -A or -B, if
    /// given, decides for its own side.
    #[arg(short = 'C', long, value_name = "N")]
    context: Option<usize>,
    /// Find what is in the files now, without rebuilding the index: list
    /// them again, and search the new and changed ones as well.
    #[arg(long)]
    fresh: bool,
    /// Skip the index and grep every file (for benchmarking).
    #[arg(long)]
    brute: bool,
    /// Print the trigram query and timing to stderr.
    // Deliberately no `-v` alias: to every grep user that means invert-match,
    // which a trigram index cannot do. An error beats a silent misread.
    #[arg(long)]
    verbose: bool,
    /// Index file (default: $CSEARCH_RS_INDEX, else the nearest
    /// .csearch-rs-index above the working directory, else
    /// ~/.csearch-rs-index).
    #[arg(long)]
    indexpath: Option<PathBuf>,
    /// Worker threads (default: all cores).
    #[arg(short = 'j', long)]
    threads: Option<usize>,
    /// Regular expression to search for, within one line at a time.
    regexp: String,
    /// Search only files at or below these paths, and print their names the
    /// way the path was typed (default: every file in the index).
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,
}

impl Args {
    fn format(&self) -> Format {
        let around = |side: Option<usize>| side.or(self.context);
        let (before, after) = (around(self.before_context), around(self.after_context));
        Format {
            count: self.count,
            list: self.list_files,
            names: !self.no_names,
            line_numbers: self.line_numbers,
            context: (before.is_some() || after.is_some()).then(|| Context {
                before: before.unwrap_or(0),
                after: after.unwrap_or(0),
            }),
            max_count: self.max_count,
        }
    }
}

/// Files are searched in parallel batches, the results of one being written
/// while the next is searched. The first batch is small, so that the first
/// lines appear at once. While there is little to write, batches double in
/// size: every one of them ends with all threads waiting for the last file.
const FIRST_BATCH: usize = 64;
const LARGEST_BATCH: usize = 2048;
/// A batch with this much output or more is followed by a small one, which
/// keeps what is waiting to be written from piling up.
const PLENTY_OF_OUTPUT: usize = 1 << 20;

/// How many files to search after a batch of `size` that produced `output`
/// bytes.
fn next_batch(size: usize, output: usize) -> usize {
    if output < PLENTY_OF_OUTPUT {
        (size * 2).min(LARGEST_BATCH)
    } else {
        FIRST_BATCH
    }
}

/// Take the next `size` files off the front of `rest` and search them in
/// parallel; results come back in order. `None` when there are none left.
fn search_batch(grep: &Grep, rest: &mut &[Target], size: usize) -> Option<Vec<(Vec<u8>, usize)>> {
    let (batch, after) = rest.split_at(size.min(rest.len()));
    *rest = after;
    (!batch.is_empty()).then(|| batch.par_iter().map(|t| grep.file(t)).collect())
}

/// `csearch-rs ... | head` closes our stdout early. That is the reader being
/// done, not a failure: exit quietly and successfully, as grep and ripgrep
/// do, instead of printing "Broken pipe".
fn quiet_on_closed_pipe(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => std::process::exit(0),
        other => other,
    }
}

fn main() {
    // grep's convention, so scripts can tell a typo from an empty result:
    // 0 matched, 1 nothing matched, 2 an error. clap already exits 2 on a
    // usage error.
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("Error: {e:?}");
            2
        }
    };
    std::process::exit(code);
}

/// The files to search with --fresh, in order: those the index picked, if it
/// still describes them, and those it does not describe, which have to be
/// vetted. With --brute the index picked them all.
fn fresh_candidates<'a>(
    fresh: &'a Fresh,
    picked: &[u32],
    idx: &Index,
) -> impl Iterator<Item = (&'a str, bool)> {
    let mut is_picked = vec![false; idx.num_files() as usize];
    for &id in picked {
        is_picked[id as usize] = true;
    }
    fresh
        .files
        .iter()
        .filter(move |file| file.id.map_or(true, |id| is_picked[id as usize]))
        .map(|file| (file.name.as_str(), file.id.is_none()))
}

fn run() -> Result<i32> {
    let args = Args::parse();
    let t0 = Instant::now();
    if let Some(n) = args.threads {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build_global()?;
    }

    let matcher = LineMatcher::new(&args.regexp, args.ignore_case)
        .with_context(|| format!("bad regexp {:?}", args.regexp))?;
    let file_re = match &args.file_regexp {
        Some(f) => Some(regex::Regex::new(f).with_context(|| format!("bad -f regexp {f:?}"))?),
        None => None,
    };

    let index_path = args.indexpath.clone().unwrap_or_else(default_index_path);
    if args.verbose {
        eprintln!("index: {}", index_path.display());
    }
    // Read before the index is opened. If a build replaces both in between,
    // this stamp is the older of the two, and older only means that more
    // files count as changed.
    let stamp = args.fresh.then(|| stamp::read(&index_path)).flatten();
    let idx = Index::open(&index_path).map_err(|e| {
        // No index at all is how an upgrade from 0.2 first shows itself: the
        // old one is still there, under the original csearch's file name.
        if index_path.exists() {
            e
        } else {
            with_upgrade_notes(e)
        }
    })?;
    // One line if a git root has moved since the index was built, so a stale
    // result set is never silently trusted. HEAD only, and read from the
    // repository's files: no process is started on the way to a search.
    // --fresh makes up for whatever happened since, so there it means nothing.
    if !args.fresh {
        if let Some(msg) = stamp::staleness(&index_path) {
            eprintln!("{msg}");
        }
    }

    let picked: Vec<u32> = if args.brute {
        (0..idx.num_files()).collect()
    } else {
        let hir = regexp::parse(&args.regexp, args.ignore_case)?;
        let q = regexp::query_for(&hir);
        if args.verbose {
            eprintln!("query: {q}");
        }
        idx.posting_query(&q)
    };
    let fresh = if args.fresh {
        let fresh = fresh::list(&idx, &index_path, stamp.as_ref())?;
        if args.verbose {
            eprintln!("fresh: {} new or changed files", fresh.changed());
        }
        Some(fresh)
    } else {
        None
    };
    let roots = match &fresh {
        Some(fresh) => fresh.roots.clone(),
        None => idx.roots().into_iter().map(|r| r.path).collect(),
    };
    let scope = Scope::new(&args.paths, &roots, &index_path)?;
    let wanted = |name: &str| file_re.as_ref().map_or(true, |r| r.is_match(name));
    let target = |(name, vet)| {
        let label = scope.label(name).filter(|_| wanted(name))?;
        Some(Target { name, label, vet })
    };
    let candidates: Vec<Target> = match &fresh {
        Some(fresh) => fresh_candidates(fresh, &picked, &idx)
            .filter_map(target)
            .collect(),
        None => picked
            .iter()
            .map(|&id| (idx.name(id), false))
            .filter_map(target)
            .collect(),
    };
    if args.verbose {
        eprintln!(
            "candidates: {} of {} files ({:.2?})",
            candidates.len(),
            fresh
                .as_ref()
                .map_or(idx.num_files() as usize, |f| f.files.len()),
            t0.elapsed()
        );
    }

    let grep = Grep::new(matcher, args.format());
    // Search in batches, in candidate (path) order, writing each batch while
    // rayon searches the next one. Memory is bounded by two batches of output
    // rather than every match in the corpus, and the first lines appear as
    // soon as the first batch is done -- both matter for `csearch-rs . | head`.
    // Stdout is not locked across the loop: a lock guard is not Send, and the
    // writer runs inside rayon::join.
    let mut w = io::BufWriter::with_capacity(1 << 16, io::stdout());
    let mut total = 0usize;
    let mut files = 0usize;
    // With `-m 0` there is nothing to find, and no reason to open a file.
    let mut rest = match args.max_count {
        Some(0) => &[][..],
        _ => &candidates[..],
    };
    let mut size = FIRST_BATCH;
    let mut pending = search_batch(&grep, &mut rest, size);
    while let Some(done) = pending.take() {
        size = next_batch(size, done.iter().map(|(out, _)| out.len()).sum());
        let (written, following) = rayon::join(
            || -> io::Result<()> {
                for (out, n) in &done {
                    if *n == 0 {
                        continue;
                    }
                    if files > 0 && grep.separates_files() {
                        quiet_on_closed_pipe(w.write_all(GROUP_SEPARATOR))?;
                    }
                    files += 1;
                    total += n;
                    quiet_on_closed_pipe(w.write_all(out))?;
                }
                // What was found is of use now, not when the buffer is full.
                quiet_on_closed_pipe(w.flush())
            },
            || search_batch(&grep, &mut rest, size),
        );
        written?;
        pending = following;
    }
    let missing = grep.missing.load(Ordering::Relaxed);
    let unreadable = grep.unreadable.load(Ordering::Relaxed);
    // With --fresh a file that is missing went away a moment ago, and one that
    // could not be read may well not be in the index.
    if missing > 0 && !args.fresh {
        eprintln!(
            "{CSEARCH}: {missing} indexed file(s) no longer exist -- run {CINDEX} to refresh the index"
        );
    }
    if unreadable > 0 {
        let which = if args.fresh { "" } else { "indexed " };
        eprintln!("{CSEARCH}: {unreadable} {which}file(s) could not be read");
    }
    if args.verbose {
        eprintln!("{total} matches in {files} files ({:.2?})", t0.elapsed());
    }
    Ok(if total == 0 { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_grow_until_there_is_much_to_write() {
        let mut sizes = vec![FIRST_BATCH];
        for _ in 0..7 {
            sizes.push(next_batch(*sizes.last().unwrap(), 0));
        }
        assert_eq!(sizes, [64, 128, 256, 512, 1024, 2048, 2048, 2048]);
        assert_eq!(next_batch(512, (1 << 20) - 1), 1024);
        assert_eq!(next_batch(512, 1 << 20), 64);
        assert_eq!(next_batch(2048, 5 << 20), 64);
    }
}
