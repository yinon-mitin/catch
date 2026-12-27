//! The one process that downloads and sends. It ends when nothing is left to
//! do and is started again by the next request.
use super::store::{self, Item, ItemStatus, Job, JobStatus, Known, Sent, StagedFile, Store};
use super::{fetch, resolve};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio::task::JoinSet;

const DOWNLOADS: usize = 3;
/// More than one, so a long listing does not hold up a single post.
const RESOLVES: usize = 3;
const ALBUM: usize = 10;
const GIB: u64 = 1 << 30;

pub fn staging(base: &Path) -> PathBuf {
    base.join(".reupload")
}

fn limit(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

pub fn free_space(dir: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return u64::MAX;
    };
    let mut info: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut info) } != 0 {
        return u64::MAX; // unknown: the write itself will tell
    }
    #[allow(clippy::unnecessary_cast)] // the field types differ between CPUs
    let bytes = info.f_bavail as u64 * info.f_frsize as u64;
    bytes
}

/// Start the worker unless one is running; that one sees the new work itself.
pub fn spawn() {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if std::env::var_os("CATCH_REUPLOAD_NO_WORKER").is_some() {
        return;
    }
    let _ = std::process::Command::new(exe)
        .args(["reupload", "run"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn();
}

/// `None` when another worker holds the lock. The kernel frees it when the
/// process ends, however it ends.
fn lock() -> Result<Option<std::fs::File>> {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(crate::state::ensure_state_dir()?.join("reupload-worker.lock"))?;
    let got = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(got.then_some(file))
}

pub async fn run() -> Result<()> {
    loop {
        let Some(held) = lock()? else { return Ok(()) };
        recover()?;
        work().await?;
        drop(held);
        // A request that arrived while the lock was still held started no
        // worker of its own, so look once more.
        if next(&store::load()?, &Busy::default()).is_none() {
            return Ok(());
        }
    }
}

/// Put right what a killed worker left behind.
fn recover() -> Result<()> {
    store::update(|s| {
        for job in &mut s.jobs {
            for item in &mut job.items {
                match item.status {
                    ItemStatus::Downloading => item.status = ItemStatus::Waiting,
                    ItemStatus::Sending if item.publishing => {
                        item.status = ItemStatus::Unsure;
                        item.error = "Interrupted while publishing. Check the channel".into();
                    }
                    ItemStatus::Sending => item.status = ItemStatus::Ready,
                    _ => {}
                }
            }
        }
        Ok(())
    })
}

#[derive(Default)]
struct Busy {
    resolving: HashSet<String>,
    sending: bool,
    downloads: usize,
}

enum Step {
    Resolve(Box<Job>),
    Download(String, Box<Item>),
    Send(String, Vec<Item>),
    /// Nothing can move until space is freed.
    NoSpace(Vec<String>),
}

fn staged_bytes(store: &Store) -> u64 {
    store
        .jobs
        .iter()
        .flat_map(|j| &j.items)
        .filter(|i| i.status != ItemStatus::Kept)
        .flat_map(|i| &i.files)
        .filter(|f| !f.sent)
        .map(|f| f.bytes)
        .sum()
}

fn next(store: &Store, busy: &Busy) -> Option<Step> {
    if busy.resolving.len() < RESOLVES {
        if let Some(job) = store
            .jobs
            .iter()
            .find(|j| j.status == JobStatus::Resolving && !busy.resolving.contains(&j.id))
        {
            return Some(Step::Resolve(Box::new(job.clone())));
        }
    }
    let base = crate::state::resolve_download_dir(None);
    let _ = std::fs::create_dir_all(&base); // a missing folder has no known space
    let free = free_space(&base) >= limit("CATCH_REUPLOAD_FREE_MIN", 3 * GIB);
    let staged = staged_bytes(store) < limit("CATCH_REUPLOAD_STAGE_MAX", 3 * GIB);
    let active = || store.jobs.iter().filter(|j| j.status == JobStatus::Active);
    let mut blocked = Vec::new();

    if busy.downloads < DOWNLOADS {
        for job in active() {
            let Some(item) = job.items.iter().find(|i| i.status == ItemStatus::Waiting) else {
                continue;
            };
            if free && (staged || !job.send) {
                return Some(Step::Download(job.id.clone(), Box::new(item.clone())));
            }
            blocked.push(job.id.clone());
        }
    }
    if !busy.sending {
        for job in active().filter(|j| j.send) {
            let ready: Vec<&Item> = job
                .items
                .iter()
                .filter(|i| i.status == ItemStatus::Ready)
                .collect();
            let more = job.items.iter().any(|i| {
                i.status == ItemStatus::Downloading
                    || (i.status == ItemStatus::Waiting && !blocked.contains(&job.id))
            });
            let files: usize = ready.iter().map(|i| i.files.len()).sum();
            if ready.is_empty() || (more && files < ALBUM) {
                continue;
            }
            let mut count = 0;
            let batch = ready
                .into_iter()
                .take_while(|i| {
                    count += i.files.len();
                    count <= ALBUM || count == i.files.len()
                })
                .cloned()
                .collect();
            return Some(Step::Send(job.id.clone(), batch));
        }
    }
    let idle = !busy.sending && busy.downloads == 0;
    (idle && !blocked.is_empty()).then_some(Step::NoSpace(blocked))
}

enum Finished {
    Resolve(String),
    Send,
    Download,
}

async fn work() -> Result<()> {
    finish_jobs()?; // a paused job may have ended while its last files were sent
    let mut busy = Busy::default();
    let mut tasks: JoinSet<Finished> = JoinSet::new();
    loop {
        while let Some(step) = next(&store::load()?, &busy) {
            match step {
                Step::Resolve(job) => {
                    busy.resolving.insert(job.id.clone());
                    let id = job.id.clone();
                    tasks.spawn(async move {
                        resolve_job(*job).await;
                        Finished::Resolve(id)
                    });
                    // The job stays "resolving" until the task ends.
                }
                Step::Download(job, item) => {
                    set_status(
                        &job,
                        std::slice::from_ref(&item.id),
                        ItemStatus::Downloading,
                    )?;
                    busy.downloads += 1;
                    tasks.spawn(async move {
                        download_item(&job, &item).await;
                        Finished::Download
                    });
                }
                Step::Send(job, items) => {
                    let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
                    set_status(&job, &ids, ItemStatus::Sending)?;
                    busy.sending = true;
                    tasks.spawn(async move {
                        send_items(&job, items).await;
                        Finished::Send
                    });
                }
                Step::NoSpace(jobs) => store::update(|s| {
                    for id in &jobs {
                        let job = s.job_mut(id)?;
                        job.status = JobStatus::Paused;
                        job.error = "Not enough disk space. Free some, then resume".into();
                    }
                    Ok(())
                })?,
            }
        }
        if tasks.is_empty() {
            return Ok(());
        }
        // New requests are noticed within a second while something runs.
        match tokio::time::timeout(Duration::from_secs(1), tasks.join_next()).await {
            Err(_) => {}
            Ok(Some(done)) => {
                match done? {
                    Finished::Resolve(id) => {
                        busy.resolving.remove(&id);
                    }
                    Finished::Send => busy.sending = false,
                    Finished::Download => busy.downloads -= 1,
                }
                finish_jobs()?;
            }
            Ok(None) => {}
        }
    }
}

fn set_status(job: &str, items: &[String], status: ItemStatus) -> Result<()> {
    store::update(|s| {
        for id in items {
            let item = s.item_mut(job, id)?;
            item.status = status;
            item.bytes = 0;
            item.error.clear();
            item.publishing = false;
        }
        Ok(())
    })
}

/// Resolves when the user stops, pauses, or removes the work.
async fn halted(job: &str, item: Option<&str>) {
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let Ok(s) = store::load() else { continue };
        let Some(j) = s.jobs.iter().find(|j| j.id == job) else {
            return;
        };
        match item {
            None if j.status != JobStatus::Resolving => return,
            Some(id) if j.status != JobStatus::Active || !j.items.iter().any(|i| i.id == id) => {
                return
            }
            _ => {}
        }
    }
}

async fn resolve_job(job: Job) {
    let found = tokio::select! {
        found = resolve::resolve(&job) => found,
        () = halted(&job.id, None) => return,
    };
    let result = store::update(|s| {
        let j = s.job_mut(&job.id)?;
        if j.status != JobStatus::Resolving {
            return Ok(());
        }
        match found {
            Err(e) => {
                j.status = JobStatus::Error;
                j.error = format!("{e:#}");
            }
            Ok(found) => {
                if !found.title.is_empty() {
                    j.title = found.title;
                }
                super::settle_items(j, found.items);
                if !found.broken.is_empty() {
                    j.status = JobStatus::Confirm;
                    j.question = "partial".into();
                    j.error = found.broken;
                }
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        eprintln!("catch: reupload {}: {e:#}", job.id);
    }
    announce(&job.id);
}

/// Tell the user about a question or a failure that needs the window.
fn announce(job: &str) {
    let Ok(s) = store::load() else { return };
    let Some(j) = s.jobs.iter().find(|j| j.id == job) else {
        return;
    };
    let title = if j.title.is_empty() {
        &j.source
    } else {
        &j.title
    };
    match j.status {
        JobStatus::Confirm if j.question == "repeat" => {
            super::notify("Sent before. Send again?", title)
        }
        JobStatus::Confirm if j.question == "partial" => {
            super::notify("The list is incomplete", title)
        }
        JobStatus::Confirm => super::notify(
            &format!("Found {}, new {}", j.found, j.found - j.known),
            title,
        ),
        JobStatus::Error => {
            super::notify("Reupload needs attention", &format!("{title}\n{}", j.error))
        }
        _ => {}
    }
}

async fn download_item(job: &str, item: &Item) {
    let base = crate::state::resolve_download_dir(None);
    let dir = staging(&base).join(job).join(&item.id);
    let result = tokio::select! {
        r = download_into(job, item, &dir) => r,
        () = halted(job, Some(&item.id)) => {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = store::update(|s| {
                let item = s.item_mut(job, &item.id)?;
                item.status = ItemStatus::Waiting;
                item.bytes = 0;
                Ok(())
            });
            return;
        }
    };
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&dir);
        let _ = store::update(|s| {
            let item = s.item_mut(job, &item.id)?;
            item.status = ItemStatus::Error;
            item.error = format!("{e:#}");
            Ok(())
        });
    }
}

async fn download_into(job: &str, item: &Item, dir: &Path) -> Result<()> {
    let paths = fetch::fetch(job, item, dir).await?;
    let mut files = Vec::new();
    for path in paths {
        files.push(StagedFile {
            bytes: std::fs::metadata(&path)?.len(),
            sha256: crate::download::sha256_file(&path).await?,
            path,
            ..StagedFile::default()
        });
    }
    let thumb = fetch::thumbnail(&files[0].path, &format!("{job}-{}", item.id)).await;
    let known = Known::load();
    let repeated = files.iter().all(|f| known.has_sum(&f.sha256));

    store::update(|s| {
        let j = s.job_mut(job)?;
        let (send, force, single, title) = (j.send, j.force, j.items.len() == 1, j.title.clone());
        if send && !force && repeated && single {
            j.status = JobStatus::Confirm;
            j.question = "repeat".into();
            j.known = 1;
        }
        let it = s.item_mut(job, &item.id)?;
        it.thumb = thumb;
        it.total = files.iter().map(|f| f.bytes).sum();
        it.bytes = it.total;
        if let Some(name) = files[0].path.file_name() {
            it.name = name.to_string_lossy().into_owned();
        }
        if !send {
            let base = crate::state::resolve_download_dir(None);
            for file in &mut files {
                file.path = keep(&base, &title, &file.path)?;
            }
            let _ = std::fs::remove_dir_all(dir);
            it.status = ItemStatus::Kept;
            it.files = files;
        } else if repeated && !force && !single {
            std::fs::remove_dir_all(dir)?;
            it.status = ItemStatus::Duplicate;
        } else {
            it.status = ItemStatus::Ready;
            it.files = files;
        }
        Ok(())
    })?;
    if repeated {
        announce(job);
    }
    Ok(())
}

/// Move a downloaded file to its lasting place.
fn keep(base: &Path, title: &str, file: &Path) -> Result<PathBuf> {
    let mut folder = base.join("Reupload");
    let title = crate::state::sanitize_filename(crate::state::truncate_bytes(title, 80));
    if !title.is_empty() {
        folder = folder.join(title);
    }
    std::fs::create_dir_all(&folder)?;
    let name = file.file_name().context("file without a name")?;
    let dest = crate::state::unique_destination(&folder, &name.to_string_lossy());
    std::fs::rename(file, &dest)?;
    Ok(dest)
}

fn finish_jobs() -> Result<()> {
    let ended = store::update(|s| {
        let mut ended = Vec::new();
        for job in &mut s.jobs {
            if job.status != JobStatus::Active
                || job.items.is_empty()
                || !job.items.iter().all(|i| i.status.finished())
            {
                continue;
            }
            let bad = job
                .items
                .iter()
                .filter(|i| matches!(i.status, ItemStatus::Error | ItemStatus::Unsure))
                .count();
            job.status = if bad > 0 {
                JobStatus::Error
            } else {
                JobStatus::Done
            };
            job.error = match (bad, job.items.len()) {
                (0, _) => String::new(),
                (_, 1) => job.items[0].error.clone(),
                (n, all) => format!("{n} of {all} need attention"),
            };
            ended.push(job.clone());
        }
        // Finished sends live on in the history; keep only the recent rows.
        let mut spare = s
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Done && j.send)
            .count()
            .saturating_sub(20);
        s.jobs.retain(|j| {
            let drop = spare > 0 && j.status == JobStatus::Done && j.send;
            spare -= usize::from(drop);
            !drop
        });
        Ok(ended)
    })?;
    for job in ended {
        let base = crate::state::resolve_download_dir(None);
        let _ = std::fs::remove_dir(staging(&base).join(&job.id)); // only when empty
        if job.status == JobStatus::Error {
            announce(&job.id);
        } else {
            let head = if job.send {
                "In the channel"
            } else {
                "Downloaded"
            };
            let what = match job.items.as_slice() {
                [one] => one.name.clone(),
                many => format!("{} · {}", job.title, many.len()),
            };
            super::notify(head, &what);
        }
    }
    Ok(())
}

async fn send_items(job: &str, items: Vec<Item>) {
    let mut heard: HashSet<PathBuf> = HashSet::new();
    let result = push(job, &items, &mut heard).await;
    let _ = store::update(|s| {
        let setup = result.as_ref().err().is_some_and(|e| e.is::<NotSetUp>());
        let why = match &result {
            Err(e) => format!("{e:#}"),
            Ok(()) => "tgvid ended without an answer".to_string(),
        };
        let j = s.job_mut(job)?;
        if setup {
            j.status = JobStatus::Paused;
            j.error = why.clone();
        }
        for item in j.items.iter_mut() {
            if item.status != ItemStatus::Sending {
                continue;
            }
            if item.files.iter().all(|f| f.sent) {
                item.status = ItemStatus::Sent;
                item.publishing = false;
            } else if setup {
                item.status = ItemStatus::Ready;
            } else if item.publishing {
                item.status = ItemStatus::Unsure;
                item.error = why.clone();
            } else {
                item.status = ItemStatus::Error;
                item.error = why.clone();
            }
        }
        Ok(())
    });
}

#[derive(Debug)]
struct NotSetUp;
impl std::fmt::Display for NotSetUp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Set the path to tgvid.py in the Reupload settings")
    }
}
impl std::error::Error for NotSetUp {}

/// Hand the files to tgvid and act on each line it prints.
async fn push(job: &str, items: &[Item], heard: &mut HashSet<PathBuf>) -> Result<()> {
    let store = store::load()?;
    let program = crate::state::expand_home(store.config.tgvid.trim());
    if !program.is_file() {
        return Err(NotSetUp.into());
    }
    let j = store
        .jobs
        .iter()
        .find(|j| j.id == job)
        .context("the job is gone")?;
    let single = j.page_is_item();
    let mut owner: HashMap<PathBuf, &Item> = HashMap::new();
    let mut cmd = resolve::tool(&program.to_string_lossy());
    cmd.args(["push", "--json"])
        .stdin(std::process::Stdio::null());
    if store.config.caption_source {
        cmd.env("TGVID_CAPTION", &j.source);
    }
    for item in items {
        for file in item.files.iter().filter(|f| !f.sent) {
            cmd.arg(&file.path);
            owner.insert(file.path.clone(), item);
        }
    }
    let mut child = cmd.spawn().context("start tgvid")?;
    let group = resolve::Group::of(&child);
    let mut stderr = child.stderr.take().context("no stderr")?;
    let errors = tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text).await;
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut lines = tokio::io::BufReader::new(child.stdout.take().context("no stdout")?).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let text = |k: &str| {
            event
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let number = |k: &str| event.get(k).and_then(Value::as_u64).unwrap_or(0);
        let kind = text("event");
        if kind == "ready" {
            store::update(|s| {
                s.channel = text("channel");
                Ok(())
            })?;
            continue;
        }
        let path = PathBuf::from(text("file"));
        let Some(item) = owner.get(&path) else {
            continue;
        };
        if kind == "sent" {
            heard.insert(path.clone());
            sent(job, item, &path, single, &text("link"))?;
            continue;
        }
        store::update(|s| {
            let it = s.item_mut(job, &item.id)?;
            match kind.as_str() {
                "progress" => {
                    it.bytes = number("sent");
                    it.total = number("total");
                }
                "publishing" => it.publishing = true,
                "failed" => {
                    it.publishing = false;
                    it.status = ItemStatus::Error;
                    it.error = text("error");
                }
                "unsure" => {
                    it.status = ItemStatus::Unsure;
                    it.error = text("error");
                }
                _ => {}
            }
            Ok(())
        })?;
    }
    let status = child.wait().await?;
    group.finished();
    let errors = errors.await.unwrap_or_default();
    if !status.success() && heard.is_empty() {
        anyhow::bail!("{}", resolve::last_error(&errors, "tgvid failed"));
    }
    Ok(())
}

/// The order matters: history first, then the original goes.
fn sent(job: &str, item: &Item, path: &Path, single: bool, link: &str) -> Result<()> {
    let file = item
        .files
        .iter()
        .find(|f| f.path == path)
        .context("an answer about an unknown file")?;
    let thumb = store::load()?.item_mut(job, &item.id)?.thumb.clone();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    store::record_sent(&Sent {
        at: crate::state::now_secs(),
        name: name.into_owned(),
        page: item.page.clone(),
        keys: store::item_keys(item, single),
        sha256: file.sha256.clone(),
        bytes: file.bytes,
        link: link.to_string(),
        thumb,
    })?;
    store::update(|s| {
        let it = s.item_mut(job, &item.id)?;
        it.link = link.to_string();
        for f in it.files.iter_mut().filter(|f| f.path == path) {
            f.sent = true;
            f.link = link.to_string();
        }
        Ok(())
    })?;
    let base = crate::state::resolve_download_dir(None);
    if let Err(e) = store::delete_inside(&base, path) {
        eprintln!("catch: reupload: {e:#}");
    }
    Ok(())
}
