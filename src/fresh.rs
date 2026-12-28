//! `csearch-rs --fresh`: the files as they are now, not as they were indexed.
//!
//! The roots are listed again and compared with the index. A file that has
//! not been touched since is searched only if the index picks it, as always;
//! one the index does not know, or knows from before a change, is searched
//! whatever the index says. Nothing is written.

use crate::listing::{snapshot_for, stored_roots, ListOptions, Root};
use crate::names::CSEARCH;
use crate::paths::strip_verbatim;
use crate::read::Index;
use crate::stamp::Stamp;
use crate::trigram::MAX_FILE_LEN;
use crate::write::{plan_roots, Request};
use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// One file under the roots of an index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshFile {
    /// The name, spelled as the index spells it.
    pub name: String,
    /// The file's id, if the index still describes what is in it; `None` for
    /// a file that is new or may have changed.
    pub id: Option<u32>,
}

/// The files under the roots of an index at this moment.
#[derive(Debug)]
pub struct Fresh {
    pub roots: Vec<String>,
    /// In the order an index built now would have them.
    pub files: Vec<FreshFile>,
}

impl Fresh {
    /// How many files the index does not describe as they are.
    pub fn changed(&self) -> usize {
        self.files.iter().filter(|f| f.id.is_none()).count()
    }
}

/// The roots to list: those of the index that are still there. The indexer
/// drops one that has vanished, and says so; so does this, for one search.
fn current_roots(index: &Index, index_path: &Path) -> Result<Vec<Root>> {
    let (there, gone): (Vec<Root>, Vec<Root>) = stored_roots(index, index_path)?
        .into_iter()
        .partition(|r| Path::new(&r.path).is_dir());
    for root in gone {
        eprintln!("{CSEARCH}: {}: no longer exists", root.path);
    }
    let plan = plan_roots(&Request {
        stored: &there,
        ..Default::default()
    })?;
    if plan.roots.is_empty() {
        bail!("no root of {} exists any more", index_path.display());
    }
    Ok(plan.roots)
}

/// List the roots of `index`, each the way the index lists it, and tell the
/// files it describes from those that are new or were modified since `stamp`
/// was written. Without a stamp for this very index, that is every file.
pub fn list(index: &Index, index_path: &Path, stamp: Option<&Stamp>) -> Result<Fresh> {
    let roots = current_roots(index, index_path)?;
    for root in &roots {
        // A directory that cannot be entered is passed over when it turns up
        // in a walk. When it is the root, there is no listing.
        fs::read_dir(&root.path).map_err(|e| anyhow!("{}: {e}", root.path))?;
    }
    let options = ListOptions {
        max_file_bytes: MAX_FILE_LEN,
        // Walking where git should have answered would search the files that
        // git was asked to keep out.
        strict: true,
    };
    let snap = snapshot_for(CSEARCH, &roots, &options)?;

    let stamp = stamp.filter(|s| s.index_bytes == index.num_bytes());
    let ids: HashMap<&str, u32> = match stamp {
        Some(_) => (0..index.num_files())
            .map(|id| (index.name(id), id))
            .collect(),
        None => HashMap::new(),
    };
    let files = snap
        .files
        .iter()
        .map(|file| {
            let name = strip_verbatim(&file.path.to_string_lossy());
            let id = ids.get(name.as_str()).copied();
            FreshFile {
                id: id.filter(|_| stamp.is_some_and(|s| !s.is_older_than(file))),
                name,
            }
        })
        .collect();
    Ok(Fresh {
        roots: roots.into_iter().map(|r| r.path).collect(),
        files,
    })
}
