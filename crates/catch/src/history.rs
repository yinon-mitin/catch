//! What Catch has saved: the index by link, which outlives the queue rows.
use crate::state::{self, DownloadKind, State, Status};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
struct Entry {
    url: String,
    /// Relative to the download folder.
    path: String,
    file: PathBuf,
    kind: DownloadKind,
    bytes: u64,
    /// Unix seconds, 0 when it was not recorded.
    at: u64,
    missing: bool,
}

fn entries(state: &State, base: &Path) -> Vec<Entry> {
    let entry = |url: &str, path: String, kind, bytes, at| {
        let file = base.join(&path);
        Entry {
            url: url.to_string(),
            missing: state::resolve_inside(base, &file.to_string_lossy()).is_none(),
            path,
            file,
            kind,
            bytes,
            at,
        }
    };
    let mut list: Vec<Entry> = state
        .saved
        .iter()
        .map(|(url, s)| entry(url, s.path.clone(), s.kind, s.bytes, s.at))
        .collect();
    // Finished before the index existed.
    for d in &state.downloads {
        if d.status == Status::Done && !list.iter().any(|e| e.url == d.url) {
            if let Some(found) = state::locate_saved(state, base, &d.url) {
                list.push(entry(&d.url, found.path, d.kind, found.bytes, 0));
            }
        }
    }
    list.sort_by_key(|e| std::cmp::Reverse(e.at));
    list
}

pub fn print(json: bool) -> Result<()> {
    let base = state::resolve_download_dir(None);
    let list = entries(&state::load_state()?, &base);
    if json {
        println!("{}", serde_json::to_string(&list)?);
        return Ok(());
    }
    for e in &list {
        let gone = if e.missing { "  (file is gone)" } else { "" };
        println!("{}  {}{gone}", e.path, e.url);
    }
    Ok(())
}

pub enum Which {
    All,
    Missing,
    Links(Vec<String>),
}

/// Returns how many links were dropped. A file that cannot be deleted keeps
/// its record, so the history never hides what is still on disk.
pub fn forget(which: Which, delete_file: bool) -> Result<usize> {
    let base = state::resolve_download_dir(None);
    let list = entries(&state::load_state()?, &base);
    let urls: Vec<String> = match which {
        Which::Links(urls) => urls,
        Which::All => list.iter().map(|e| e.url.clone()).collect(),
        Which::Missing => {
            // An unplugged disk is not a reason to lose the history.
            if !base.is_dir() {
                bail!("the download folder {} is not there", base.display());
            }
            let gone = list.iter().filter(|e| e.missing);
            gone.map(|e| e.url.clone()).collect()
        }
    };
    let mut done = Vec::new();
    let mut failure = None;
    for url in urls {
        let Some(e) = list.iter().find(|e| e.url == url) else {
            continue;
        };
        if delete_file {
            // Never outside the download folder, whatever the record says.
            if let Some(file) = state::resolve_inside(&base, &e.file.to_string_lossy()) {
                let gone =
                    std::fs::remove_file(&file).with_context(|| format!("delete {}", e.path));
                if let Err(e) = gone {
                    failure.get_or_insert(e);
                    continue;
                }
            }
        }
        done.push(url);
    }
    state::update_state(|state| {
        for url in &done {
            state.saved.remove(url);
            state::clear_ask(state, url);
        }
        state
            .downloads
            .retain(|d| d.status != Status::Done || !done.contains(&d.url));
        Ok(())
    })?;
    match failure {
        Some(e) => Err(e),
        None => Ok(done.len()),
    }
}
