# csearch-rs

[![build](https://github.com/stephenmm/csearch-rs/actions/workflows/build.yml/badge.svg)](https://github.com/stephenmm/csearch-rs/actions/workflows/build.yml)

**Regular-expression search across a large codebase, fast.** Index the tree
once; after that every search consults a trigram index to work out the handful
of files that *could* contain a match, and greps only those.

`grep -r` and `ripgrep` read every file every time. csearch-rs reads a few.

```console
$ cindex-rs /usr/include
cindex-rs: 4905 files indexed (5 skipped), 148595 trigrams, 7390023 posting entries, index 10517262 bytes

$ csearch-rs -n 'pthread_mutex_t'
/usr/include/pthread.h:781:extern int pthread_mutex_init (pthread_mutex_t *__mutex,
/usr/include/pthread.h:786:extern int pthread_mutex_destroy (pthread_mutex_t *__mutex)
/usr/include/pthread.h:790:extern int pthread_mutex_trylock (pthread_mutex_t *__mutex)
...
```

`--verbose` shows why that is quick — 63 MB of headers, and the regexp only
had to be run against twelve files:

```console
$ csearch-rs --verbose 'pthread_mutex_t'
query: _mu ad_ d_m ead ex_ hre mut pth rea tex thr ute x_t
candidates: 12 of 4905 files (2.28ms)
58 matches in 7 files (5.85ms)
```

The index is built once (1.5 s for those 4,905 files) and reused by every
search until the files change.

## Install

**Prebuilt binaries** — [latest release](https://github.com/stephenmm/csearch-rs/releases/latest),
for Linux, Windows, and macOS (Apple Silicon and Intel, as separate downloads —
no universal binary). No installer or redistributable is needed on any of them:
the Linux build is musl-linked and runs on any x86-64 distribution, the Windows
build needs no Visual C++ redistributable, and macOS links only the system
libraries every Mac already has. Unpack the one for your platform anywhere on
your `PATH`.

The macOS binaries are not code-signed, so Gatekeeper will refuse to run them
on first launch. Right-click the binary and choose **Open** once (or run
`xattr -d com.apple.quarantine <path>`), and it runs normally after that.

**From source** — Rust 1.75 or newer:

```
cargo build --release      # target/release/{cindex-rs,csearch-rs}
```

Dependencies are caret ranges; `Cargo.lock` records a set verified to build on
1.75, so use `cargo build --locked` if you want exactly that set.

**Next to the original.** The two programs are `cindex-rs` and `csearch-rs`,
the index is a file called `.csearch-rs-index`, and the one environment
variable is `$CSEARCH_RS_INDEX`. None of those is a name
[Google's codesearch](https://github.com/google/codesearch) uses, so both can
be installed on one machine and neither will read, overwrite or delete the
other's index — see [Compared with Google's codesearch](#compared-with-googles-codesearch).
If this is the only one you have and you would rather type the short names,
alias them. (Releases before 0.3 did use the original's names; see
[Upgrading from 0.2](#upgrading-from-02).)

## Using it

### Index a tree — `cindex-rs`

```
cindex-rs --local               # index this repository into .csearch-rs-index at its root
cindex-rs ~/src                 # or: index a tree into the shared index (added to any existing roots)
cindex-rs                       # re-index whichever index applies here
cindex-rs --list                # show the indexed roots
cindex-rs --remove ~/src/old    # drop one root and rebuild
cindex-rs --reset               # delete the index
```

`cindex-rs --local` is the simplest way to start: it finds the enclosing
repository, indexes it into a `.csearch-rs-index` file at the root (kept out of
`git status` via `info/exclude`), and takes the file list from git so ignored
files are never indexed. From then on `cindex-rs` and `csearch-rs` anywhere
inside that repository use that index with no configuration.

Adding a path to the shared index indexes it *and* everything already there,
so that index always covers every root you have added.

### Keeping the index fresh

An index reflects the files as they were at the last `cindex-rs`. One command
brings it up to date, and it is made to be run by something other than you:

```
cindex-rs --hook                # refresh the index that covers this directory, if anything changed
```

It prints nothing, returns at once and always exits 0, so it cannot slow down
or break whatever ran it. It does nothing where there is no index. And it
rebuilds only if a file has been added, removed or modified — an unchanged
tree costs one listing and no file is opened — so it can be fired after every
command of a version-control client. Anything that can run a command can keep
the index fresh with it.

**git** has hooks, and one command installs them:

```
cindex-rs --install-hooks       # build the index now, and refresh it on every git event
```

That builds the local index and installs `post-checkout`, `post-merge`,
`post-commit` and `post-rewrite` hooks, so a checkout, pull, commit or rebase
refreshes it — from the command line, a GUI or an IDE alike. Hooks already
there that are not ours, or that you have changed, are left alone;
`--uninstall-hooks` removes only ours.

**Mercurial** has hooks too. In the repository's `.hg/hgrc` — or in `~/.hgrc`,
to cover every repository that has an index:

```ini
[hooks]
update.csearch-rs = cindex-rs --hook
commit.csearch-rs = cindex-rs --hook
```

**Subversion, Perforce, Jujutsu and others run no hooks on your machine.**
For those, wrap the command in your shell. `cindex-rs --print-hook TOOL`
prints a function named `TOOL` that runs the real one and then
`cindex-rs --hook`; one line in the shell's startup file switches it on:

```sh
eval "$(cindex-rs --print-hook svn --shell bash)"      # bash, zsh, ksh, sh, dash
cindex-rs --print-hook svn --shell fish | source       # fish
eval "`cindex-rs --print-hook svn --shell tcsh`"       # tcsh, csh
cindex-rs --print-hook svn --shell powershell | Out-String | Invoke-Expression   # PowerShell 5 and 7
```

The wrapped command behaves as it did: same arguments, same exit status,
pipes and redirections where you put them, nothing extra printed. Three
things to know:

- A wrapper sees only what is typed in that shell. A GUI client or an IDE
  plugin goes round it; for those, use the scheduled job below.
- In PowerShell the exit status is in `$LASTEXITCODE`, as always. `$?` is
  true after any function, whatever happened inside it.
- There is no wrapper for `cmd.exe`: neither a doskey macro nor a batch file
  can pass a command line through unharmed. PowerShell and Git Bash both work
  on Windows.

**Perforce**, start to finish. It runs no hooks on your machine, so this is
the wrapper above, plus a file list taken from Perforce itself:

```sh
cd ~/ws/project
cindex-rs --local --p4                                 # index the workspace, at its root
eval "$(cindex-rs --print-hook p4 --shell bash)"       # in ~/.bashrc; see above for other shells
```

From then on a `p4 sync`, a `p4 submit`, a `p4 revert`, an unshelve — any p4
command that can change a file — is followed by a refresh in the background.
Commands that only report (`p4 opened`, `p4 changes`, `p4 diff`, …) are
recognised, and nothing is started after them.

- `--p4` lists what Perforce holds in the workspace: the files synced from
  the depot, plus the files you have opened. That keeps build output out, as
  `--git` does. It also means a new file is indexed once it is `p4 add`ed,
  not before; `--walk` indexes everything instead.
- The listing needs the server. If it cannot be reached, or your ticket has
  run out, the index is left as it is and `cindex-rs` says why. It does not
  fall back to walking the directory.
- Add the line `.csearch-rs-index*` to your `P4IGNORE` file, or
  `p4 reconcile` will offer the index to the depot. (`cindex-rs` says so
  when it first builds one.)
- P4V does not go through your shell. For that, schedule `cindex-rs --hook`
  as below.

**Anything else** — a GUI client, a sync tool, a build that generates code —
can be covered by running the same command in the tree on a schedule, or from
a file watcher or an editor:

```
# crontab: every five minutes. cron's PATH is short, so spell the path out.
*/5 * * * *  cd ~/src/project && ~/bin/cindex-rs --hook
```

A burst of them is harmless: refreshes of one index take turns, and while one
is running and another is waiting, any more simply exit.

If the index does not seem to be keeping up, `cindex-rs --hook --verbose` runs
in the foreground and says what it decided and why. Between events — an edit
you have not committed yet — search with `csearch-rs --fresh`, or run
`cindex-rs` yourself. `csearch-rs` prints a
one-line note when it searches an index whose `HEAD` has since moved, so a
stale result is never silently trusted.

| Flag | Meaning |
|---|---|
| `--indexpath FILE` | use a different index file |
| `-j N` | worker threads (default: all cores) |
| `--batch-mib N` | source bytes buffered per batch (default 256) |
| `--verbose` | list every skipped file and progress |
| `--git` | take the file list from `git ls-files`, so ignored files are never indexed |
| `--p4` | take the file list from Perforce: what the workspace has synced, plus opened files |
| `--walk` | list by walking the directory instead (`--no-git` is the older spelling) |
| `--local` | per-project index at the repository root (listed through git), or with `--p4` at the workspace root |
| `--if-changed` | rebuild only if a file was added, removed or modified since the last build |
| `--background` | do the work in a detached process and return immediately |
| `--hook` | refresh the index that covers this directory: `--if-changed` and `--background`, silent, always exit 0, and a no-op where there is no index |
| `--print-hook TOOL` | print a shell wrapper that runs `TOOL` and then `--hook` |
| `--shell SHELL` | the shell to write that wrapper for (default: from `$SHELL`) |
| `--install-hooks` | install git hooks that refresh the local index on every git event (implies `--local`) |
| `--uninstall-hooks` | remove those hooks |

`--git`, `--p4` and `--walk` say how a root's files are listed, and the index
remembers the answer for each root: a later `cindex-rs` lists every root the
way it was listed before. Given with paths, a flag applies to those paths;
given alone, to every root. `cindex-rs --list --verbose` shows which is in
force.

### Search — `csearch-rs`

```
csearch-rs 'unsafe impl Send'             # plain search
csearch-rs -n 'fn main'                   # with line numbers
csearch-rs -l -f '\.rs$' 'TODO|FIXME'     # file names only, limited to .rs files
csearch-rs -i -c deprecated               # case-insensitive, count per file
csearch-rs -n 'fn main' src tests         # only below these paths, named as typed
csearch-rs -C 2 -m 1 'fn main'            # two lines around the first hit in each file
csearch-rs --fresh TODO                   # as the files are now, not as they were indexed
csearch-rs --verbose 'foo.*bar'           # show the trigram query and timings
```

| Flag | Meaning |
|---|---|
| `-c` | print only a count of matching lines per file |
| `-f REGEXP` | only search files whose *name* matches |
| `-h` | omit file names from the output |
| `-i` | case-insensitive |
| `-l` | print only the names of matching files |
| `-n` | print line numbers |
| `-A N`, `-B N`, `-C N` | also print N lines after, before, or on both sides of each hit (`--after-context`, `--before-context`, `--context`) |
| `-m N` | stop after N matching lines in each file (`--max-count`) |
| `--fresh` | search the files as they are now: see [below](#new-in-06) |
| `--brute` | ignore the index and search every file |
| `--verbose` | print the trigram query and timings to stderr |
| `--indexpath FILE` | use a different index file |
| `-j N` | worker threads (default: all cores) |

Syntax is the [`regex` crate's](https://docs.rs/regex/latest/regex/#syntax) —
Perl-like, but with no backtracking, so matching is linear-time and cannot blow
up on a pathological pattern. A pattern is matched within one line at a time,
as in grep: `\s` or `[^x]` stops at the end of the line, and a pattern that
asks for a newline is an error.

Which index is used, in order: `--indexpath`; then `$CSEARCH_RS_INDEX`; then
the nearest `.csearch-rs-index` at or above the working directory (a project
index from `cindex-rs --local`); then `~/.csearch-rs-index`
(`%USERPROFILE%\.csearch-rs-index` on Windows). `--verbose` prints the one
chosen. Exit status follows grep: **0** matched, **1** nothing matched, **2**
an error.

## New in 0.6

- **A match stays within its line.** `^\s*def main` used to be reported at the
  blank line above the one it is on, and `foo[^)]*` could swallow the next hit.
  Now a line is printed if, and only if, the pattern matches in that line. A
  pattern with a newline in it (`foo\n`) is an error instead of a search that
  cannot be answered line by line.
- **`csearch-rs --fresh`** finds text in files that changed after the index was
  built. It lists the index's roots again, the way each is listed (walk, git or
  Perforce), and searches the files the index picks plus every one that is new
  or was modified since. The result is what `cindex-rs` and then the same
  search would print, but nothing is rebuilt or written. It costs one listing;
  if that fails, so does the search. One exception, on Windows only: an indexed
  file that was replaced by one with an older modification time (a restored
  backup, say) counts as unchanged until the next `cindex-rs`.
- **`csearch-rs REGEXP PATH...`** searches only at or below the given paths,
  and prints names the way `grep -r` does: `csearch-rs foo src` prints
  `src/a.c:...`.
- **`-A`, `-B`, `-C` and `-m`** print context lines and limit the hits per file,
  with the output of GNU grep.
- **Better queries.** An alternation of strings, such as `u(8|16)\(`, now
  narrows the search instead of reading every file, and a long counted repeat
  no longer takes seconds to plan.
- **Searches with many candidates are faster** on machines with many cores:
  files are handed out in batches that grow from 64 to 2,048 while there is
  little to print.
- **A file that could not be read is tried again.** `cindex-rs` says how many
  there were, and `--if-changed` and `--hook` do not take the index to be up to
  date until they have been read.
- **`--install-hooks` and `--uninstall-hooks` touch only hooks that are exactly
  what this tool writes.** One that you have added a line to, or that merely
  mentions csearch-rs, is yours.

The index format has not changed; there is nothing to rebuild.

## Good to know

- **Results reflect the last `cindex-rs` run**, unless you search with
  `--fresh`. Without it, a file edited since is found only if the index has a
  reason to look at it, and a new one not at all; deleted files are reported
  once on stderr.
- **Not everything is indexed.** Skipped, as in the original: names beginning
  `.`, `#` or `~` or ending in `~`; files containing NUL; invalid UTF-8; lines
  over 2000 bytes; more than 20,000 distinct trigrams; larger than 1 GiB.
  Read and permission errors are always reported; the routine skips need
  `--verbose`. With `--git`, the file list comes from git — tracked files plus
  untracked ones that are not ignored — so `.gitignore` is honoured and build
  output never enters the index, on that run and on every re-index after it.
  Roots outside a repository fall back to walking, with a note.
- **There is no `-v`.** Everywhere else it means invert-match, which a trigram
  index fundamentally cannot do — the index finds files that *may* contain a
  match, not files that do not. Use `--verbose` for verbose output.
- **Some patterns cannot be narrowed.** `[a-z]+` or `.` yield no usable
  trigrams, so every file becomes a candidate and the search degrades to a
  parallel grep. `--verbose` prints `query: +` when that happens.
- **Output matches grep** where the two overlap: one match counted per line,
  CRLF-aware `^` and `$`, and no phantom line after a file's final newline.
- **Results stream** in path order as they are found, so `csearch-rs pattern | head`
  produces output immediately and exits quietly when the reader goes away.
- **The index is replaced atomically.** A search running during a rebuild keeps
  reading the old index; a failed rebuild leaves the previous one intact. A
  damaged index is reported rather than crashing. Two `cindex-rs` runs on the
  same index take turns rather than writing over each other.
- **A few small files sit beside the index**: `.meta` (what it was built from),
  `.lock` and `.queue` (how refreshes take turns), and during a build `.tmp`.
  `cindex-rs --reset` removes them with it.

## How it works

A *trigram* is three consecutive bytes. `cindex-rs` records, for every trigram,
the sorted list of files containing it.

`csearch-rs` compiles your regexp into a boolean query over trigrams — searching
for `pthread_mutex_t` requires `pth`, `thr`, `hre` … `x_t`, all of them — and
intersects those posting lists to get a candidate set. Only the candidates are
then matched with the real regexp. The saving is in what is never read: twelve
files instead of 4,905 in the example above.

This is Russ Cox's design, described in
[Regular Expression Matching with a Trigram Index](https://swtch.com/~rsc/regexp/regexp4.html).
The query analysis here is a direct port of his `index/regexp.go`; the index
format, the trigram extraction and both engines are new.

```
src/trigram.rs   AVX2/scalar trigram packing, file validation, dedup
src/query.rs     boolean trigram Query (And/Or/All/None) + simplification
src/regexp.rs    regexp -> Query analysis
src/write.rs     parallel index builder + on-disk format
src/read.rs      mmap reader, posting lists, query evaluation
src/grep.rs      matching and output, a file at a time
```

## csearch-rs and ripgrep

[ripgrep](https://github.com/BurntSushi/ripgrep) showed what modern hardware
does for brute-force search: SIMD in the inner loops and every core busy.
csearch-rs applies that same thinking *on top of* Cox's index rather than
instead of it.

The sharing is literal rather than spiritual. ripgrep matches through its
`grep-regex` crate, which is built on `regex-automata` and `regex-syntax` — the
same crates csearch-rs uses directly, by the same author, both bottoming out in
`memchr` and `aho-corasick`'s Teddy SIMD prefilters. Cox's Go original had
neither: a scalar byte loop for trigram extraction and a single-threaded custom
matcher. So csearch-rs is close to ripgrep's matching engine aimed at a
candidate set instead of at the whole tree, with AVX2 and rayon in the indexer
as well.

That does not make it strictly better. Which tool wins depends on two things,
and both were measured on the Linux kernel source — 94,842 files, 1.6 GB,
against ripgrep 15.2.0.

### What the pattern looks like

What matters is not how many lines match. It is how much of the tree the
trigram query can rule out before a single file is read:

| pattern | files left as candidates | vs ripgrep |
|---|---|---|
| `pthread_mutex_t` | 140 (0.1%) | **14.0x faster** |
| `foo.*bar` | 421 (0.4%) | **8.2x faster** |
| `kmem_cache_alloc` | 557 (0.6%) | **4.8x faster** |
| `struct task_struct` | 2,989 (3.2%) | 1.2x |
| `spin_lock_irqsave` | 3,746 (4.0%) | 1.0x |
| `devm_kzalloc` | 5,731 (6.1%) | 0.9x |
| `^static inline` | 16,055 (17.0%) | 0.5x — slower |
| `[0-9]{4}-[0-9]{2}-[0-9]{2}` | 22,739 (24.1%) | 0.4x — slower |
| `[a-z]+` | 94,274 (100%) | 0.5x — slower |

Grouped: pruning to **under 1%** of files gives a median **8.2x**; 1–20% is a
wash at 0.9x; above 20% ripgrep wins at 0.4x. The date regexp is the instructive
one — only 1,073 lines match, but digit classes produce common trigrams that
rule almost nothing out, so the index is paid for and then most of the kernel is
grepped anyway.

The rule of thumb: **a distinctive literal substring wins big; a class-heavy
regexp with no literal in it loses.** Symbol searches are the former.

### Whether the tree is in the page cache

The table above is warm-cache — the kernel had already been read and 1.6 GB
fits in this machine's RAM. That is the *worst* case for an index, because
ripgrep's reads are nearly free. Cold, the picture changes completely:

| pattern | ripgrep cold | csearch-rs cold | cold | (warm) |
|---|---|---|---|---|
| `pthread_mutex_t` | 17,049 ms | 533 ms | **32.0x** | 13.0x |
| `kmem_cache_alloc` | 13,119 ms | 574 ms | **22.8x** | 4.1x |
| `spin_lock_irqsave` | 13,181 ms | 1,469 ms | **9.0x** | 1.0x |
| `^static inline` | 14,456 ms | 3,437 ms | **4.2x** | 0.5x |

Cold, csearch-rs is faster on *every* pattern — including the one it loses on
warm — because ripgrep must read 1.6 GB from disk while csearch-rs reads a
175 MB index plus a handful of candidate files.

That gap is not an artifact of slow storage. Measured on the same machine,
reading many small files cold runs at 24 MB/s against 203 MB/s sequential — 12%
— because of per-file metadata and seek cost, which is why ripgrep's cold time
is dominated by first-touch I/O rather than by matching. Any tree larger than
RAM is permanently in this regime, and even one that fits gets evicted by other
work.

### Which to use

**For a large tree you search repeatedly, default to csearch-rs.** The wins and
losses are lopsided: where the index helps it is 4x–32x faster, where it hurts
it is 2x–3x slower, and the cases where it hurts are mostly patterns returning
tens of thousands of matches — not searches anyone runs to read the output.
Cold, it is faster on everything. ripgrep only draws level when the entire tree
is already sitting in the page cache.

**Reach for ripgrep when:**

- **Your pattern has no literal substring in it.** `[0-9]{4}-[0-9]{2}-[0-9]{2}`
  returns just 1,073 matches on the kernel yet leaves 24% of files as
  candidates, and runs at 0.35x. Character classes and bare quantifiers give the
  index nothing to prune with, so you pay for it and grep most of the tree
  anyway. This is a real query shape, not a straw man.
- **You have just edited files** and no hook has run. csearch-rs answers from the
  last `cindex-rs` run; ripgrep reads what is on disk now. That is a correctness
  difference rather than a speed one. `csearch-rs --fresh` closes the gap, for
  the price of listing the tree.
- **The tree is small, or you will search it once.** Below a few hundred MB both
  finish fast enough that maintaining an index is not worth the trouble, and
  ripgrep needs no setup at all.

The index costs 21 s and 175 MB for the kernel, paid once and reused by every
search until the files change.

One caveat when comparing results: the two do not search identical file sets.
csearch-rs omits files it declined to index — very long lines, more than 20,000
distinct trigrams, invalid UTF-8 — which ripgrep still reads. Invisible for a
selective pattern; on `[a-z]+` over the whole kernel it is a 0.2% difference in
match count. In the other direction, a plain `cindex-rs` indexes files ripgrep
would skip via `.gitignore`; `cindex-rs --git` closes that gap.

## Compared with Google's codesearch

This is a rewrite of [google/codesearch](https://github.com/google/codesearch)
rather than a translation. The design is the same; the machinery underneath is
not:

| Piece | Go original | csearch-rs |
|---|---|---|
| Trigram extraction | scalar byte loop | AVX2 kernel, 8 trigrams/iteration, runtime-detected with a scalar fallback |
| Per-file dedup | sparse set | 16M-bit thread-local bitmap, cleared selectively; only the ≤20k distinct values are sorted |
| Binary / long-line / UTF-8 checks | byte loop | `memchr` SIMD scans + `std::str::from_utf8` |
| Indexing | single-threaded, 3-way merge on disk | rayon across files; postings appended through a dense trigram→slot table (no hashing, no global sort) |
| Query analysis | `regexp.go` | full port (exact/prefix/suffix sets, MAX_SET=20, common-trigram factoring) on the `regex-syntax` HIR |
| Grep phase | sequential, custom RE2-lite | rayon across candidates; the `regex` crate (Teddy/Aho-Corasick SIMD prefilters) |
| Index format | custom | custom, mmap'd; delta-varint postings, 16-byte binary-searchable posting index |

The trade-off: the Go version merges postings on disk and can index
incrementally, so its memory use is bounded by the merge rather than the
corpus. This one holds postings in memory until the index is written, and
rebuilds every root each time.

### Installed side by side

The two share no name anywhere, so both can live on one machine — on the same
`PATH` and in the same home directory:

| | Go original | csearch-rs |
|---|---|---|
| Indexer | `cindex` | `cindex-rs` |
| Search | `csearch` | `csearch-rs` |
| Index file | `~/.csearchindex` | `~/.csearch-rs-index`, or one per project |
| Variable | `$CSEARCHINDEX` | `$CSEARCH_RS_INDEX` |

They have to be separate files: the two index formats are unrelated, and each
tool would report the other's index as corrupt. csearch-rs never reads
`$CSEARCHINDEX` and never opens, writes or deletes a `.csearchindex`.
`tests/coexist.rs` runs both in one home directory and checks that every
build, refresh and reset by either leaves the other's index byte-for-byte
alone.

Worth knowing if you run both on Windows: the original cannot replace an index
it has mapped, so there a bare `cindex` reports "done" and leaves the old index
untouched, with `.csearchindex~` files beside it (v1.2.0). `cindex -reset
<path>` is the way to refresh it on that platform.

**Results are identical.** `compare_csearch.py` indexes a corpus with both
implementations and checks that the per-file match counts agree exactly:

```
py compare_csearch.py --corpus /path/to/some/code
```

It fetches or builds both, runs a pattern set through each, prints a timing
table and exits non-zero on any mismatch. `--patterns FILE` for your own list,
`--runs N`, `--go-bin DIR`, `--no-build`.

### Benchmarks

Windows 10, Skylake i7 (8 cores), Go codesearch v1.2.0, rustc 1.98.0. Corpus:
6,022 files / 720 MB of mixed Python, C++, CUDA and Markdown; 9.1 MB index.

```
pattern                              go ms (min/med) rust ms (min/med)  speedup  parity
fn main                               17.0 /    18.7     9.6 /    11.1    1.77x  OK (24 files)
unsafe impl Send                       9.4 /     9.5     7.2 /     7.7    1.30x  OK (4 files)
TODO|FIXME                            25.0 /    27.8    13.6 /    14.4    1.83x  OK (178 files)
foo.*bar                              26.6 /    27.3    12.8 /    14.2    2.07x  OK (101 files)
hello                                 33.5 /    36.1    15.4 /    17.3    2.17x  OK (72 files)
Hello.*[Ww]orld                       12.9 /    13.7     9.1 /     9.6    1.41x  OK (28 files)
^use std::                            20.5 /    23.3    12.0 /    13.6    1.72x  OK (98 files)
impl<[A-Z]> .* for                     8.7 /    10.1     6.6 /     6.7    1.31x  OK (0 files)
[0-9]{4}-[0-9]{2}-[0-9]{2}            62.2 /    64.8    31.4 /    33.3    1.98x  OK (178 files)
-i license                            68.3 /    72.8    33.8 /    36.9    2.02x  OK (647 files)
-i deprecated                         47.7 /    48.7    19.6 /    23.3    2.43x  OK (225 files)

index build (best): go 1.710s / 9.1 MB   rust 0.924s / 9.3 MB   (1.85x)
```

**11/11 patterns, per-file counts identical to the Go original**, and faster on
every pattern of every run. Expect **1.3x–2.4x** on search for a corpus like
this: much of each measurement is process startup and index load — the floor
for a query with no candidates is ~6.6 ms against ~8.7 ms — which compresses
the ratio. Indexing is 1.85x faster because it uses every core.

<details>
<summary>The original author's corpus (reported, not reproduced here)</summary>

The first cut was benchmarked on a 41 MB / 2,482-file Rust-heavy corpus that is
not available in this repository, so these are the author's numbers rather than
something verified here. They run higher because that corpus hits much larger
candidate sets (`^use std::` matched 295 files there against 98 above;
`impl<[A-Z]> .* for ` matched 212 against 0), so the grep phase — where the SIMD
prefilters and rayon actually pay — dominates.

```
pattern                              go ms (min/med) rust ms (min/med)  speedup  parity
fn main                               17.7 /    18.1     3.8 /     4.1    4.66x  OK (149 files)
unsafe impl Send                       2.5 /     3.0     1.7 /     1.8    1.46x  OK (12 files)
TODO|FIXME                            12.1 /    13.1     3.1 /     3.2    3.91x  OK (165 files)
foo.*bar                              10.5 /    11.1     3.0 /     3.1    3.47x  OK (91 files)
^use std::                            21.0 /    21.5     4.6 /     4.7    4.59x  OK (295 files)
impl<[A-Z]> .* for                    34.7 /    36.7     5.7 /     6.0    6.05x  OK (212 files)
-i deprecated                         29.1 /    31.0     5.8 /     6.4    5.00x  OK (174 files)

index build (best): go 0.309s / 5.7 MB   rust 0.327s / 5.8 MB
```

</details>

## Testing

`cargo test` covers the AVX2 kernel against the scalar path, the bitmap dedup
against a naive set, varints, Cox's original regexp test vectors, an end-to-end
index/query round trip, the grep loop (line numbers, every output format, CRLF,
files with and without a final newline), an index damaged in every field, a
rebuild while the index is memory-mapped, and the real binaries end to end
(nested roots, vanished roots, `--remove`, a closed pipe, a missing index, exit
codes, deleted and unreadable files).

`tests/superset.rs` is a randomised property test of the guarantee the whole
design rests on: **every file a regexp matches must be among the candidates the
index returns.** A false negative there would be invisible in normal use — the
file simply never appears. 40,000 checks over random corpora and patterns have
produced none. `CSEARCH_RS_PROP_ITERS=40 cargo test --test superset` runs it
hard. The same file checks that searching a file in one pass finds the lines
that match when each is tried by itself.

`tests/search.rs` covers what `csearch-rs` prints -- lines, paths, context,
order -- and `tests/fresh.rs` that `--fresh` prints what a rebuild followed by
the same search does, over a tree that keeps changing.

`tests/hooks.rs` runs what the section on keeping the index fresh promises,
for real: git's own hooks through a checkout, a commit and a `git clean`; the
Mercurial recipe in a Mercurial repository; and the `--print-hook` wrapper in
every shell it is written for, checking exit status, arguments with spaces,
redirections, pipes in both directions, and that the index followed. CI names
the shells each platform must have — sh, bash, dash, zsh, ksh, fish and tcsh
on Linux; sh, bash, dash, zsh, ksh, tcsh and csh on macOS; both PowerShells
and Git's bash on Windows — and fails if one is missing. Elsewhere a shell
that is not installed is skipped with a message.

`tests/p4.rs` does the same for Perforce, against Perforce's own `p4` and
`p4d`: an empty server per test, real workspaces, a sync, a submit, a server
that cannot be reached. CI downloads both programs on every platform and
fails without them; elsewhere the tests skip with a message.

`tests/coexist.rs` and `tests/names.rs` hold the project to not sharing a name
with the original: the binaries, index file and variable are checked against
upstream's, and the two tools are run side by side in one home directory. That
last test uses Google's real `cindex` and `csearch` — CI installs them on every
platform and fails if they are missing; elsewhere it skips with a message when
they are not installed.

Beyond the suite: 11/11 parity with the Go original on two corpora,
`csearch-rs -c` matching `grep -Ec` per file on every pattern tried, and
identical results from the Linux and Windows builds. CI runs the suite,
`rustfmt` and `clippy -D warnings` on Linux, Windows and macOS (Apple Silicon
and Intel) for every push, and a pull request cannot merge unless
`Cargo.toml`'s version has moved.

## Upgrading from 0.3

0.4 changes the index format: an index now records how each of its roots is
listed. An index is only a cache, so nothing is migrated.

- A project index looks after itself. The next `cindex-rs --local` — or the
  next git event, where the hooks are installed — builds it again in the new
  format.
- The shared index in the home directory has to be rebuilt by hand, because
  its list of roots is in the file that can no longer be read:
  `cindex-rs --reset`, then `cindex-rs <dirs>`. Until then both programs say
  so.
- Hooks installed by 0.3 go on working. `cindex-rs --install-hooks` rewrites
  them to run the new `cindex-rs --local --hook`.

## Upgrading from 0.2

0.3 renamed everything that used to share a name with the original codesearch,
so that the two can be installed together:

| 0.2 | 0.3 |
|---|---|
| `cindex`, `csearch` | `cindex-rs`, `csearch-rs` |
| `.csearchindex` (and its `.meta`) | `.csearch-rs-index` (and its `.meta`) |
| `$CSEARCHINDEX` | `$CSEARCH_RS_INDEX` |

Nothing is migrated, because an index is only a cache: run `cindex-rs --local`
(or `cindex-rs <dir>`) again and delete the old files. Until you do, both
programs point out an old index when they come across one — recognised by its
contents, so an index that belongs to the original csearch is never mistaken
for a leftover, and never touched. `cindex-rs --install-hooks` rewrites hooks
installed by 0.2, which would otherwise go on calling the old binary. The old
`cindex` and `csearch` binaries are yours to remove; `setup_csearch.py` reports
them and leaves them alone.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security issues: [SECURITY.md](SECURITY.md).

## Licence and attribution

csearch-rs is a Rust port of **Google Code Search**
([github.com/google/codesearch](https://github.com/google/codesearch)) by Russ
Cox, and is distributed under the same 3-clause BSD licence as the original.
The upstream copyright notice is retained in [LICENSE](LICENSE) as that licence
requires; [NOTICE](NOTICE) records which files are derived from it.

`src/regexp.rs` and `src/query.rs` are ports of upstream's `index/regexp.go`;
the trigram extraction, index format, and the parallel indexing and search
engines are new work. Every runtime dependency is permissively licensed
(MIT / Apache-2.0 / Unlicense / Unicode-3.0) — there is no copyleft in the tree.

This project is not affiliated with or endorsed by Google.
