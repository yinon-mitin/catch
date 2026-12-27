//! Reupload: from a page on the web to a private Telegram channel.
//!
//! Has its own queue, worker, and history so the download manager beside it
//! stays what it was. Telegram itself is tgvid's business.
mod fetch;
mod resolve;
mod store;
mod worker;

use anyhow::{Context, Result};
use clap::Subcommand;
use serde::Deserialize;
use store::{Item, ItemStatus, Job, JobStatus, Known, Via};

#[derive(Subcommand)]
pub enum Action {
    /// Reupload what is behind a page address (`-` reads it from stdin).
    Add {
        url: String,
        /// Only download; the files stay on disk.
        #[arg(long)]
        keep: bool,
    },
    /// Print the reupload queue as JSON.
    List {},
    /// Agree to a question: send a gallery, or send again.
    Confirm {
        job: String,
    },
    Pause {
        job: String,
    },
    Resume {
        job: String,
    },
    Stop {
        job: String,
    },
    /// Try failed items again. One item, or all that failed. An item whose
    /// outcome is unknown is repeated only when it is named.
    Retry {
        job: String,
        item: Option<String>,
    },
    /// The post with an unknown outcome is in the channel: record it as sent
    /// and delete the original.
    Settle {
        job: String,
        item: String,
    },
    /// Send downloaded files to the channel.
    Send {
        job: String,
        item: Option<String>,
    },
    /// Take a job off the list. Downloaded files are deleted only with
    /// --files; files waiting to be sent are always deleted.
    Remove {
        job: String,
        #[arg(long)]
        files: bool,
    },
    /// Show or change the settings.
    Config {
        /// Path to tgvid.py.
        #[arg(long)]
        tgvid: Option<String>,
        /// Put the source link under each post: on or off.
        #[arg(long, value_parser = ["on", "off"])]
        caption_source: Option<String>,
        /// Chat id of the channel to send to; empty for tgvid's own setting.
        #[arg(long, allow_hyphen_values = true)]
        channel: Option<String>,
        /// Its name, for the window.
        #[arg(long, requires = "channel", allow_hyphen_values = true)]
        channel_title: Option<String>,
    },
    /// Print the channels you can post to, as JSON.
    Channels {},
    /// Work through the queue until it is empty.
    Run {},
}

/// What the browser sends.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Request {
    pub page: String,
    pub title: String,
    /// Media seen on the page, best first.
    pub media: Vec<String>,
    /// Exactly `media`, no search on the page.
    pub exact: bool,
    /// Posts collected from a listing.
    pub posts: Vec<String>,
    pub keep: bool,
}

fn is_web(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
        && !url.contains(char::is_whitespace)
}

/// Queue a request and wake the worker. Returns the job id.
pub fn accept(mut request: Request) -> Result<String> {
    request.media.retain(|u| is_web(u));
    let mut seen = std::collections::HashSet::new();
    request
        .posts
        .retain(|u| is_web(u) && seen.insert(store::address_key(u)));
    let source = request
        .page
        .trim()
        .split('#')
        .next()
        .unwrap_or("")
        .to_string();
    anyhow::ensure!(is_web(&source), "only http(s) pages can be reuploaded");
    anyhow::ensure!(
        !request.exact || !request.media.is_empty(),
        "there is no media at this address"
    );
    let id = store::update(|s| {
        // The key pressed twice is one request.
        if let Some(job) = s.jobs.iter().find(|j| {
            j.source == source
                && j.send != request.keep
                && j.exact == request.exact
                && (!j.exact || j.media == request.media)
                && matches!(
                    j.status,
                    JobStatus::Resolving | JobStatus::Active | JobStatus::Confirm
                )
        }) {
            return Ok(job.id.clone());
        }
        let mut job = Job {
            id: crate::state::new_id(),
            source,
            title: crate::state::truncate_bytes(request.title.trim(), 200).to_string(),
            created: crate::state::now_secs(),
            send: !request.keep,
            media: request.media,
            exact: request.exact,
            ..Job::default()
        };
        if !request.posts.is_empty() {
            let items = request
                .posts
                .iter()
                .map(|url| Item {
                    url: url.clone(),
                    page: url.clone(),
                    via: Via::Page,
                    name: url.clone(),
                    ..Item::default()
                })
                .collect();
            settle_items(&mut job, items, &s.config.channel);
        }
        let id = job.id.clone();
        s.jobs.insert(0, job);
        Ok(id)
    })?;
    worker::spawn();
    Ok(id)
}

/// Give a job its items and decide whether to start or to ask first.
fn settle_items(job: &mut Job, mut items: Vec<Item>, channel: &str) {
    let single = items.len() == 1;
    let known = Known::load(channel);
    for (n, item) in items.iter_mut().enumerate() {
        item.id = format!("{:04}", n + 1);
        if job.send && known.has_item(item, single && !job.exact) {
            job.known += 1;
            if !single {
                item.status = ItemStatus::Duplicate;
            }
        }
    }
    job.found = items.len();
    job.items = items;
    job.question = match (single, job.known) {
        (true, 0) => "",
        (true, _) => "repeat",
        _ => "many",
    }
    .to_string();
    job.status = if job.question.is_empty() {
        JobStatus::Active
    } else {
        JobStatus::Confirm
    };
}

fn notify(head: &str, body: &str) {
    let _ = std::process::Command::new("omarchy-notification-send")
        .args(["--app-name", "Catch", "-g", "󰇚", head])
        .arg(crate::state::clean_label(body, " "))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Delete those of the files that wait to be sent.
fn delete_staged<'a>(files: impl IntoIterator<Item = &'a std::path::PathBuf>) -> Result<()> {
    let root = worker::staging(&crate::state::resolve_download_dir(None));
    for path in files.into_iter().filter(|p| p.starts_with(&root)) {
        store::delete_inside(&root, path)?;
    }
    Ok(())
}

fn drop_staged(item: &Item) -> Result<()> {
    delete_staged(item.files.iter().map(|f| &f.path))
}

pub async fn run(action: Action) -> Result<()> {
    match action {
        Action::Add { url, keep } => {
            let id = accept(Request {
                page: crate::url_argument(&url)?,
                keep,
                ..Request::default()
            })?;
            println!("{id}");
            return Ok(());
        }
        Action::List {} => {
            println!("{}", serde_json::to_string_pretty(&store::load()?)?);
            return Ok(());
        }
        Action::Run {} => return worker::run().await,
        Action::Channels {} => {
            println!("{}", worker::channels().await?);
            return Ok(());
        }
        Action::Config {
            tgvid,
            caption_source,
            channel,
            channel_title,
        } => {
            if let Some(id) = channel.as_deref().filter(|c| !c.is_empty()) {
                anyhow::ensure!(id.parse::<i64>().is_ok(), "a channel id is a number");
            }
            if let Some(path) = &tgvid {
                let full = crate::state::expand_home(path.trim());
                anyhow::ensure!(
                    path.trim().is_empty() || full.is_file(),
                    "there is no file {}",
                    full.display()
                );
            }
            let config = store::update(|s| {
                if let Some(path) = tgvid {
                    s.config.tgvid = path.trim().to_string();
                }
                if let Some(on) = caption_source {
                    s.config.caption_source = on == "on";
                }
                if let Some(id) = channel {
                    s.config.channel = id;
                    s.config.channel_title = channel_title.unwrap_or_default();
                    s.channel.clear(); // the name of the previous one
                }
                Ok(s.config.clone())
            })?;
            println!("{}", serde_json::to_string_pretty(&config)?);
            return Ok(());
        }
        Action::Confirm { job } => store::update(|s| {
            let job = s.job_mut(&job)?;
            anyhow::ensure!(job.status == JobStatus::Confirm, "nothing to confirm");
            // Agreeing to a repeat means "send it again"; agreeing to a gallery
            // does not, its repeated items stay skipped.
            job.force = job.question == "repeat";
            job.question.clear();
            job.error.clear();
            job.status = JobStatus::Active;
            if job.items.iter().all(|i| i.status == ItemStatus::Duplicate) {
                job.status = JobStatus::Done;
            }
            Ok(())
        })?,
        Action::Pause { job } => store::update(|s| {
            let job = s.job_mut(&job)?;
            anyhow::ensure!(job.status == JobStatus::Active, "the job is not running");
            job.status = JobStatus::Paused;
            job.error.clear();
            Ok(())
        })?,
        // What is running now is ended by the worker, which sees the status.
        Action::Stop { job } => {
            let gone = store::update(|s| {
                let job = s.job_mut(&job)?;
                anyhow::ensure!(job.status != JobStatus::Done, "the job is already done");
                job.status = JobStatus::Stopped;
                job.error.clear();
                Ok(job.discard_ready())
            })?;
            delete_staged(&gone)?;
        }
        Action::Resume { job } => store::update(|s| {
            let job = s.job_mut(&job)?;
            anyhow::ensure!(
                matches!(job.status, JobStatus::Paused | JobStatus::Stopped),
                "the job is not paused"
            );
            job.error.clear();
            job.status = if job.items.is_empty() {
                JobStatus::Resolving
            } else if job.question.is_empty() {
                JobStatus::Active
            } else {
                JobStatus::Confirm
            };
            Ok(())
        })?,
        Action::Retry { job, item } => store::update(|s| {
            let job = s.job_mut(&job)?;
            job.error.clear();
            let partial = job.status == JobStatus::Confirm && job.question == "partial";
            if job.items.is_empty() || partial {
                job.items.clear();
                job.known = 0;
                job.question.clear();
                job.status = JobStatus::Resolving;
                return Ok(());
            }
            let mut touched = false;
            for it in &mut job.items {
                let named = item.as_ref() == Some(&it.id);
                let again = match it.status {
                    ItemStatus::Error => named || item.is_none(),
                    ItemStatus::Unsure => named,
                    _ => false,
                };
                if !again {
                    continue;
                }
                touched = true;
                it.error.clear();
                it.publishing = false;
                it.status = if !it.files.is_empty()
                    && it.files.iter().all(|f| f.sent || f.path.is_file())
                {
                    ItemStatus::Ready
                } else {
                    it.files.clear();
                    ItemStatus::Waiting
                };
            }
            anyhow::ensure!(touched, "nothing here can be tried again");
            job.status = JobStatus::Active;
            Ok(())
        })?,
        Action::Settle { job, item } => {
            let store = store::load()?;
            let j = store
                .jobs
                .iter()
                .find(|j| j.id == job)
                .context("no such job")?;
            let it = j
                .items
                .iter()
                .find(|i| i.id == item && i.status == ItemStatus::Unsure)
                .context("this item is not in question")?;
            for file in it.files.iter().filter(|f| !f.sent) {
                store::record_sent(&store::Sent {
                    at: crate::state::now_secs(),
                    name: it.name.clone(),
                    page: it.page.clone(),
                    keys: store::item_keys(it, j.page_is_item()),
                    sha256: file.sha256.clone(),
                    bytes: file.bytes,
                    thumb: it.thumb.clone(),
                    link: String::new(),
                    channel: store.config.channel.clone(),
                })?;
            }
            drop_staged(it)?;
            store::update(|s| {
                let it = s.item_mut(&job, &item)?;
                it.status = ItemStatus::Sent;
                it.publishing = false;
                it.error.clear();
                let j = s.job_mut(&job)?;
                if j.status == JobStatus::Error
                    && j.items
                        .iter()
                        .all(|i| !matches!(i.status, ItemStatus::Error | ItemStatus::Unsure))
                {
                    j.status = JobStatus::Done;
                    j.error.clear();
                }
                Ok(())
            })?;
        }
        Action::Send { job, item } => store::update(|s| {
            let job = s.job_mut(&job)?;
            let mut any = false;
            for it in &mut job.items {
                if it.status == ItemStatus::Kept && item.as_ref().is_none_or(|i| *i == it.id) {
                    it.status = ItemStatus::Ready;
                    any = true;
                }
            }
            anyhow::ensure!(any, "there is nothing downloaded to send");
            job.send = true;
            job.force = true; // the user picked these files
            job.status = JobStatus::Active;
            Ok(())
        })?,
        Action::Remove { job, files } => {
            let gone = store::update(|s| {
                let at = s
                    .jobs
                    .iter()
                    .position(|j| j.id == job)
                    .context("no such job")?;
                anyhow::ensure!(
                    !s.jobs[at]
                        .items
                        .iter()
                        .any(|i| i.status == ItemStatus::Sending),
                    "files are being sent right now; stop the job and wait a moment"
                );
                Ok(s.jobs.remove(at))
            })?;
            let base = crate::state::resolve_download_dir(None);
            for item in &gone.items {
                drop_staged(item)?;
                if files && item.status == ItemStatus::Kept {
                    for file in &item.files {
                        store::delete_inside(&base.join("Reupload"), &file.path)?;
                    }
                }
            }
            let _ = std::fs::remove_dir(worker::staging(&base).join(&gone.id));
        }
    }
    worker::spawn();
    Ok(())
}
