//! One item to files on disk, in a folder of its own.
use super::resolve::{feed, gallery_config, last_error, page, tool, Group, BROWSER};
use super::store::{self, media_extension, Item, Via};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

const IDLE: Duration = Duration::from_secs(60);
const REPORT: Duration = Duration::from_millis(400);
const ATTEMPTS: u32 = 3;

/// Writes progress to the queue file, not more often than the window needs.
struct Progress<'a> {
    job: &'a str,
    item: &'a str,
    last: Instant,
}

impl Progress<'_> {
    fn report(&mut self, bytes: u64, total: u64) {
        if self.last.elapsed() < REPORT {
            return;
        }
        self.last = Instant::now();
        let _ = store::update(|s| {
            let item = s.item_mut(self.job, self.item)?;
            item.bytes = bytes;
            item.total = total;
            Ok(())
        });
    }
}

/// `dir` must be empty or absent. On success it holds exactly the result.
pub async fn fetch(job: &str, item: &Item, dir: &Path) -> Result<Vec<PathBuf>> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    match item.via {
        Via::Page => {
            let found = page(&item.url, &[]).await?;
            if !found.broken.is_empty() {
                bail!("{}", found.broken);
            }
            for part in &found.items {
                one(job, &item.id, part, dir).await?;
            }
        }
        _ => one(job, &item.id, item, dir).await?,
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("Nothing was downloaded");
    }
    Ok(files)
}

async fn one(job: &str, id: &str, item: &Item, dir: &Path) -> Result<()> {
    let mut progress = Progress {
        job,
        item: id,
        last: Instant::now() - REPORT,
    };
    if item.via == Via::YtDlp {
        return yt_dlp(item, dir, &mut progress).await;
    }
    let mut attempt = 1;
    let error = loop {
        match direct(item, dir, &mut progress).await {
            Ok(()) => return Ok(()),
            Err(Failure::Final(e)) => break e,
            Err(Failure::Retry(e)) if attempt >= ATTEMPTS => break e,
            Err(Failure::Retry(_)) => {
                tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
                attempt += 1;
            }
        }
    };
    // The site may want headers that only gallery-dl knows.
    if item.index > 0 && gallery_dl(item, dir).await.is_ok() {
        return Ok(());
    }
    Err(error)
}

enum Failure {
    Retry(anyhow::Error),
    Final(anyhow::Error),
}

async fn direct(item: &Item, dir: &Path, progress: &mut Progress<'_>) -> Result<(), Failure> {
    let retry = |e: anyhow::Error| Failure::Retry(e);
    let stop = |e: anyhow::Error| Failure::Final(e);
    let client = crate::download::client().map_err(stop)?;
    let mut last = None;
    // Some hosts demand the page as referer and others refuse a foreign one.
    for referer in [Some(&item.page), None] {
        let mut request = client
            .get(&item.url)
            .header(reqwest::header::USER_AGENT, BROWSER);
        if let Some(page) = referer.filter(|p| p.starts_with("http")) {
            request = request.header(reqwest::header::REFERER, page.as_str());
        }
        let resp = tokio::time::timeout(IDLE, request.send())
            .await
            .map_err(|_| retry(anyhow::anyhow!("The site did not answer")))?
            .map_err(|e| retry(e.without_url().into()))?;
        let refused = matches!(resp.status().as_u16(), 401 | 403);
        last = Some(resp);
        if !refused {
            break;
        }
    }
    let mut resp = last.expect("the loop ran");
    let status = resp.status();
    if !status.is_success() {
        let e = anyhow::anyhow!("The site answered {status}");
        let passing = status.is_server_error() || status.as_u16() == 429;
        return Err(if passing { retry(e) } else { stop(e) });
    }
    let kind = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if kind.starts_with("text/") || kind == "application/json" {
        return Err(stop(anyhow::anyhow!(
            "The site answered with a page instead of a file"
        )));
    }
    let total = resp.content_length().unwrap_or(0);
    let dest = crate::state::unique_destination(dir, &file_name(&item.name, &kind));
    let part = dir.join(".part");
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| stop(e.into()))?;
    let mut bytes = 0u64;
    loop {
        let chunk = tokio::time::timeout(IDLE, resp.chunk())
            .await
            .map_err(|_| retry(anyhow::anyhow!("The transfer stalled")))?
            .map_err(|e| retry(e.without_url().into()))?;
        let Some(chunk) = chunk else { break };
        file.write_all(&chunk).await.map_err(|e| stop(e.into()))?;
        bytes += chunk.len() as u64;
        progress.report(bytes, total);
    }
    file.sync_all().await.map_err(|e| stop(e.into()))?;
    if bytes == 0 {
        return Err(retry(anyhow::anyhow!("The site sent an empty file")));
    }
    std::fs::rename(&part, &dest).map_err(|e| stop(e.into()))?;
    Ok(())
}

/// The name with an extension that matches what the site sent, when the name
/// itself does not say.
fn file_name(name: &str, kind: &str) -> String {
    let name = match crate::state::sanitize_filename(name) {
        n if n.is_empty() => "media".to_string(),
        n => n,
    };
    if media_extension(&name).is_some() {
        return name;
    }
    let ext = match kind {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/avif" => "avif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        _ => return name,
    };
    format!("{name}.{ext}")
}

async fn gallery_dl(item: &Item, dir: &Path) -> Result<()> {
    let mut cmd = tool("gallery-dl");
    cmd.args(gallery_config(&item.page)?)
        .args(["--quiet", "--no-part", "--no-mtime", "--range"])
        .arg(item.index.to_string())
        .arg("--directory")
        .arg(dir)
        .args(["--input-file", "-"]);
    let mut child = cmd.spawn()?;
    let group = Group::of(&child);
    feed(&mut child, &item.page).await;
    let out =
        tokio::time::timeout(Duration::from_secs(30 * 60), child.wait_with_output()).await??;
    group.finished();
    let some = std::fs::read_dir(dir)?
        .flatten()
        .any(|e| e.path().is_file());
    if !out.status.success() || !some {
        bail!(
            "{}",
            last_error(&String::from_utf8_lossy(&out.stderr), "gallery-dl failed")
        );
    }
    Ok(())
}

async fn yt_dlp(item: &Item, dir: &Path, progress: &mut Progress<'_>) -> Result<()> {
    let mut cmd = tool("yt-dlp");
    cmd.args([
        "--no-playlist",
        "--quiet",
        "--no-warnings",
        "--no-exec",
        "--no-mtime",
        "--socket-timeout",
        "30",
        "--concurrent-fragments",
        "4",
        // What Telegram plays without converting, when the site offers it.
        "--format-sort",
        "vcodec:h264,acodec:aac",
        "--merge-output-format",
        "mp4",
        "--progress",
        "--newline",
        "--progress-template",
        "P\t%(progress.downloaded_bytes)s\t%(progress.total_bytes,progress.total_bytes_estimate)s",
        "--output",
        "%(title).120B [%(id).40B].%(ext)s",
        "--paths",
    ])
    .arg(dir)
    .arg("--referer")
    .arg(&item.page)
    .args(["--batch-file", "-"]);
    let mut child = cmd
        .spawn()
        .context("yt-dlp is not installed: omarchy pkg add yt-dlp")?;
    let group = Group::of(&child);
    feed(&mut child, &item.url).await;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let errors = tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text).await;
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut lines = tokio::io::BufReader::new(child.stdout.take().context("no stdout")?).lines();
    while let Some(line) = tokio::time::timeout(Duration::from_secs(10 * 60), lines.next_line())
        .await
        .context("The transfer stalled")??
    {
        let mut parts = line.split('\t');
        if parts.next() == Some("P") {
            let mut number = || {
                parts
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(0.0) as u64
            };
            let (bytes, total) = (number(), number());
            progress.report(bytes, total);
        }
    }
    let status = child.wait().await?;
    group.finished();
    if !status.success() {
        bail!(
            "{}",
            last_error(&errors.await.unwrap_or_default(), "yt-dlp failed")
        );
    }
    Ok(())
}

/// A small picture of the file for the window. Absence is not an error.
pub async fn thumbnail(file: &Path, id: &str) -> String {
    let dir = store::thumbs_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return String::new();
    }
    let out = dir.join(format!("{id}.jpg"));
    let mut cmd = tool("ffmpeg");
    cmd.args(["-y", "-nostdin", "-loglevel", "error", "-i"])
        .arg(file)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "thumbnail=10,scale=320:320:force_original_aspect_ratio=decrease",
            "-q:v",
            "5",
        ])
        .arg(&out);
    let done = tokio::time::timeout(Duration::from_secs(30), cmd.output()).await;
    match done {
        Ok(Ok(o)) if o.status.success() && out.is_file() => out.to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn the_answer_names_a_file_that_has_no_extension() {
        assert_eq!(file_name("clip", "video/mp4"), "clip.mp4");
        assert_eq!(file_name("clip.webm", "video/mp4"), "clip.webm");
        assert_eq!(file_name("", "image/png"), "media.png");
    }
}
