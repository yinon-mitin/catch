//! From an address to the media behind it.
//!
//! Order: gallery-dl, yt-dlp's own site support, what the browser saw, the
//! page itself, and last yt-dlp's guess for unknown sites.
use super::store::{address_key, media_extension, Item, Job, Via, VIDEO_EXT};
use anyhow::{bail, Result};
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub struct Found {
    pub title: String,
    pub items: Vec<Item>,
    /// The listing ended early with this error: there may be more.
    pub broken: String,
}

/// Media sites routinely refuse unknown clients, so this asks the way a
/// browser would.
pub const BROWSER: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

/// A long gallery is walked page by page with pauses.
const LISTING_LIMIT: Duration = Duration::from_secs(30 * 60);
const PAGE_LIMIT: Duration = Duration::from_secs(60);
const MAX_PAGE: usize = 8 * 1024 * 1024;

/// A command that finds tools installed for the user even when it is started
/// by a browser or the shell, and whose whole process group ends with it.
pub fn tool(name: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(name);
    let home = crate::state::home_dir();
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    for extra in [".local/bin", ".local/share/mise/shims", ".cargo/bin"] {
        path.push(":");
        path.push(home.join(extra));
    }
    cmd.env("PATH", path)
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// Kills the process group when dropped, so a cancelled yt-dlp takes its
/// ffmpeg along.
pub struct Group(Option<u32>);

impl Group {
    pub fn of(child: &tokio::process::Child) -> Group {
        Group(child.id())
    }

    /// The process ended on its own; its id may already belong to another.
    pub fn finished(mut self) {
        self.0 = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        }
    }
}

/// Hand the address over on stdin and close it. A tool that ends without
/// reading breaks the pipe; its exit status says more than that error does.
pub async fn feed(child: &mut tokio::process::Child, url: &str) {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(format!("{url}\n").as_bytes()).await;
    }
}

/// Run a tool with the address on stdin: argv is readable by every local user.
async fn ask(
    mut cmd: tokio::process::Command,
    url: &str,
    limit: Duration,
) -> Result<std::process::Output> {
    let mut child = cmd.spawn()?;
    let group = Group::of(&child);
    feed(&mut child, url).await;
    let out = tokio::time::timeout(limit, child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("no answer in {} minutes", limit.as_secs() / 60))??;
    group.finished();
    Ok(out)
}

pub async fn resolve(job: &Job) -> Result<Found> {
    if job.exact {
        return Ok(Found {
            title: job.title.clone(),
            items: job
                .media
                .iter()
                .map(|url| media_item(url, &job.source))
                .collect(),
            broken: String::new(),
        });
    }
    let mut found = page(&job.source, &job.media).await?;
    if !job.title.is_empty() && found.items.len() == 1 {
        found.title = job.title.clone();
    }
    Ok(found)
}

/// Everything behind one page address.
pub async fn page(source: &str, seen: &[String]) -> Result<Found> {
    if let Some(found) = gallery_dl(source).await? {
        return Ok(found);
    }
    if let Some(found) = yt_dlp(source, false).await? {
        return Ok(found);
    }
    let html = fetch_page(source).await;
    if let Ok(html) = &html {
        if let Some(id) = redgifs_id(html) {
            let watch = format!("https://www.redgifs.com/watch/{id}");
            if let Ok(Some(mut found)) = gallery_dl(&watch).await {
                for item in &mut found.items {
                    item.page = source.to_string();
                    item.index = 0;
                }
                found.title = title_of(html);
                return Ok(found);
            }
        }
    }
    let best = seen
        .iter()
        .find(|u| u.starts_with("http"))
        .cloned()
        .or_else(|| html.as_ref().ok().and_then(|h| media_in(h, source)));
    if let Some(url) = best {
        return Ok(Found {
            title: html.as_deref().map(title_of).unwrap_or_default(),
            items: vec![media_item(&url, source)],
            broken: String::new(),
        });
    }
    if let Some(found) = yt_dlp(source, true).await? {
        return Ok(found);
    }
    match html {
        Err(e) => Err(e),
        Ok(_) => bail!("No photo or video found on this page"),
    }
}

fn media_item(url: &str, page: &str) -> Item {
    let bare = url.split(['?', '#']).next().unwrap_or("");
    let streamed = media_extension(bare).as_deref() == Some("m3u8");
    Item {
        url: url.to_string(),
        page: page.to_string(),
        name: crate::state::filename_for_url(url, "media"),
        via: if streamed { Via::YtDlp } else { Via::Direct },
        ..Item::default()
    }
}

/// gallery-dl knows booru.org's software but not every board on it, so each
/// board is introduced by name. Returns extra arguments.
pub fn gallery_config(url: &str) -> Result<Vec<String>> {
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let Some(board) = host.strip_suffix(".booru.org") else {
        return Ok(Vec::new());
    };
    if board.is_empty() || !board.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Ok(Vec::new());
    }
    let path = crate::state::ensure_state_dir()?.join(format!("gallery-dl-{board}.json"));
    let mut boards = serde_json::Map::new();
    boards.insert(
        board.to_string(),
        serde_json::json!({ "root": format!("https://{host}") }),
    );
    let config = serde_json::json!({ "extractor": { "gelbooru_v01": boards } });
    crate::state::write_private(&path, config.to_string().as_bytes())?;
    Ok(vec!["-c".into(), path.to_string_lossy().into_owned()])
}

/// `None` when gallery-dl is missing or does not know the site.
async fn gallery_dl(source: &str) -> Result<Option<Found>> {
    let mut cmd = tool("gallery-dl");
    cmd.args(gallery_config(source)?)
        // Some sites answer 404 now and then for a post that exists, and one
        // such answer ends the whole listing.
        .args(["--retries", "3", "--option", "retry-codes=[404,429,430]"])
        .args(["--resolve-json", "--input-file", "-"]);
    let out = match ask(cmd, source, LISTING_LIMIT).await {
        Ok(out) => out,
        Err(e) if missing(&e) => return Ok(None),
        Err(e) => return Err(e.context("gallery-dl")),
    };
    parse_gallery(&String::from_utf8_lossy(&out.stdout), source)
}

fn missing(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn parse_gallery(json: &str, source: &str) -> Result<Option<Found>> {
    // Nothing on stdout is "Unsupported URL"; the exit code is not reliable.
    let Ok(Value::Array(messages)) = serde_json::from_str::<Value>(json) else {
        return Ok(None);
    };
    let mut items: Vec<Item> = Vec::new();
    let mut title = String::new();
    let mut failure = String::new();
    let mut index = 0;
    for message in &messages {
        let part = |n: usize| message.get(n);
        match part(0).and_then(Value::as_i64) {
            Some(-1) => {
                failure = part(1)
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("the site refused")
                    .to_string();
            }
            Some(2) if title.is_empty() => {
                title = part(1).map(gallery_title).unwrap_or_default();
            }
            Some(3) => {
                index += 1;
                let Some(url) = part(1).and_then(Value::as_str) else {
                    continue;
                };
                let (url, via) = match url.strip_prefix("ytdl:") {
                    Some(rest) => (rest, Via::YtDlp),
                    None => (url, Via::Direct),
                };
                // "text:" and similar are notes, not media.
                if !url.starts_with("http") {
                    continue;
                }
                let meta = part(2).cloned().unwrap_or_default();
                let field = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or("");
                let mut name = field("filename").to_string();
                if !name.is_empty() && !field("extension").is_empty() {
                    name = format!("{name}.{}", field("extension"));
                }
                let name = match crate::state::sanitize_filename(&name) {
                    clean if clean.is_empty() => crate::state::filename_for_url(url, "media"),
                    clean => clean,
                };
                items.push(Item {
                    url: url.to_string(),
                    via,
                    page: source.to_string(),
                    index,
                    name,
                    ..Item::default()
                });
            }
            _ => {}
        }
    }
    if items.is_empty() {
        if failure.is_empty() {
            return Ok(None);
        }
        bail!("{}", plain_failure(&failure));
    }
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| seen.insert(address_key(&i.url)));
    Ok(Some(Found {
        title,
        items,
        broken: failure,
    }))
}

fn plain_failure(message: &str) -> String {
    if message.contains("Cloudflare") || message.contains("challenge") {
        "The site checks for a browser here. Open the page in the browser and use the Reupload shortcut there"
            .to_string()
    } else {
        message.to_string()
    }
}

fn gallery_title(meta: &Value) -> String {
    let named = |key: &str| {
        match meta.get(key) {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Object(o)) => o
                .get("name")
                .or_else(|| o.get("title"))
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        }
        .filter(|s| !s.trim().is_empty())
    };
    [
        "title",
        "gallery",
        "album",
        "pool",
        "search_tags",
        "user",
        "uploader",
        "category",
    ]
    .iter()
    .find_map(|k| named(k))
    .unwrap_or_default()
}

/// `guess` allows yt-dlp's generic extractor, which takes the first thing that
/// looks like a video. Without it only sites yt-dlp really knows count.
async fn yt_dlp(source: &str, guess: bool) -> Result<Option<Found>> {
    let mut cmd = tool("yt-dlp");
    if !guess {
        cmd.args(["--ies", "default,-generic"]);
    }
    cmd.args([
        "--dump-single-json",
        "--flat-playlist",
        "--no-warnings",
        "--no-exec",
        "--batch-file",
        "-",
    ]);
    let out = match ask(cmd, source, LISTING_LIMIT).await {
        Ok(out) => out,
        Err(e) if missing(&e) => return Ok(None),
        Err(e) => return Err(e.context("yt-dlp")),
    };
    let info: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    if !info.is_object() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if guess || stderr.contains("No suitable extractor") || stderr.contains("Unsupported URL") {
            return Ok(None);
        }
        bail!("{}", last_error(&stderr, "yt-dlp could not read this page"));
    }
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let item = |url: String, name: String| Item {
        url,
        via: Via::YtDlp,
        page: source.to_string(),
        name,
        ..Item::default()
    };
    let items = match info.get("entries").and_then(Value::as_array) {
        Some(entries) => entries
            .iter()
            .filter_map(|e| {
                let url = [text(e, "url"), text(e, "webpage_url")]
                    .into_iter()
                    .find(|u| u.starts_with("http"))?;
                Some(item(url, text(e, "title")))
            })
            .collect(),
        None => vec![item(source.to_string(), text(&info, "title"))],
    };
    Ok((!items.is_empty()).then(|| Found {
        title: text(&info, "title"),
        items,
        broken: String::new(),
    }))
}

/// The most telling line of a tool's error output.
pub fn last_error(stderr: &str, fallback: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.contains("ERROR") || l.contains("[error]"))
        .or_else(|| stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or(fallback);
    crate::state::truncate_bytes(line, 300).to_string()
}

async fn fetch_page(url: &str) -> Result<String> {
    let work = async {
        let mut resp = crate::download::client()?
            .get(url)
            .header(reqwest::header::USER_AGENT, BROWSER)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("The site answered {}", resp.status());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_PAGE {
                break;
            }
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    };
    tokio::time::timeout(PAGE_LIMIT, work)
        .await
        .map_err(|_| anyhow::anyhow!("The site did not answer"))?
}

/// The attributes of every `<name …>` tag. Enough for `meta`, `video`, and
/// `source`; this is not an HTML parser.
fn tags(html: &str, name: &str) -> Vec<std::collections::HashMap<String, String>> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{name}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(&open) {
        let start = from + at + open.len();
        from = start;
        if !lower[start..].starts_with([' ', '\n', '\t', '\r', '>', '/']) {
            continue;
        }
        let mut attrs = std::collections::HashMap::new();
        let mut rest = &html[start..];
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
            if rest.is_empty() || rest.starts_with('>') {
                break;
            }
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '=' || c == '>')
                .unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            let key = rest[..end].to_ascii_lowercase();
            rest = rest[end..].trim_start();
            let mut value = "";
            if let Some(after) = rest.strip_prefix('=') {
                let after = after.trim_start();
                let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'');
                let (v, r) = match quote {
                    Some(q) => {
                        let body = &after[1..];
                        let end = body.find(q).unwrap_or(body.len());
                        (&body[..end], body.get(end + 1..).unwrap_or(""))
                    }
                    None => {
                        let end = after
                            .find(|c: char| c.is_whitespace() || c == '>')
                            .unwrap_or(after.len());
                        (&after[..end], &after[end..])
                    }
                };
                value = v;
                rest = r;
            }
            attrs.entry(key).or_insert_with(|| {
                value
                    .replace("&amp;", "&")
                    .replace("&quot;", "\"")
                    .replace("&#39;", "'")
            });
        }
        out.push(attrs);
    }
    out
}

fn meta(html: &str, names: &[&str]) -> Vec<String> {
    let metas = tags(html, "meta");
    names
        .iter()
        .flat_map(|name| {
            metas.iter().filter_map(move |m| {
                let key = m.get("property").or_else(|| m.get("name"))?;
                key.eq_ignore_ascii_case(name)
                    .then(|| m.get("content").cloned())
                    .flatten()
            })
        })
        .filter(|v| !v.is_empty())
        .collect()
}

fn title_of(html: &str) -> String {
    meta(html, &["og:title", "twitter:title"])
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// The page's main photo or video. A page that says it is about a video never
/// answers with its preview picture.
fn media_in(html: &str, base: &str) -> Option<String> {
    let absolute = |url: String| {
        reqwest::Url::parse(base)
            .ok()?
            .join(&url)
            .ok()
            .filter(|u| u.scheme().starts_with("http"))
            .map(String::from)
    };
    let is_video = |url: &String| {
        media_extension(url.split(['?', '#']).next().unwrap_or(""))
            .is_some_and(|e| VIDEO_EXT.contains(&e.as_str()))
    };
    let mut videos = meta(
        html,
        &[
            "og:video:secure_url",
            "og:video:url",
            "og:video",
            "twitter:player:stream",
        ],
    );
    for tag in ["video", "source"] {
        videos.extend(
            tags(html, tag)
                .into_iter()
                .filter_map(|mut t| t.remove("src")),
        );
    }
    videos.extend(
        html.split("\"contentUrl\":")
            .skip(1)
            .filter_map(|r| r.trim_start().strip_prefix('"')?.split('"').next())
            .map(|u| u.replace("\\/", "/")),
    );
    if let Some(url) = videos.into_iter().find(is_video) {
        return absolute(url);
    }
    let kind = meta(html, &["og:type"]).into_iter().next();
    if kind.is_some_and(|k| k.starts_with("video")) || !tags(html, "video").is_empty() {
        return None;
    }
    meta(html, &["og:image:secure_url", "og:image", "twitter:image"])
        .into_iter()
        .next()
        .and_then(absolute)
}

/// Sites that show RedGifs videos offer the version without sound. When a page
/// is about exactly one of them, RedGifs itself has the full one.
fn redgifs_id(html: &str) -> Option<String> {
    let html = html.replace("\\/", "/");
    let mut ids: Vec<String> = html
        .split("media.redgifs.com/")
        .skip(1)
        .map(|rest| {
            rest.chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_lowercase()
        })
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort();
    ids.dedup();
    (ids.len() == 1).then(|| ids.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gallery_errors_arrive_inside_a_successful_answer() {
        let blocked = r#"[[-1,{"error":"ChallengeError","message":"Cloudflare challenge"}]]"#;
        let err = parse_gallery(blocked, "https://a/").err().unwrap();
        assert!(err.to_string().contains("Open the page in the browser"));
        assert!(parse_gallery("", "https://a/").unwrap().is_none());
    }

    #[test]
    fn gallery_items_keep_their_position_and_lose_repeats() {
        let json = r#"[[2,{"title":"Trip"}],
          [3,"https://a/1.jpg?x=1",{"filename":"1","extension":"jpg"}],
          [3,"https://a/1.jpg?x=2",{"filename":"1","extension":"jpg"}],
          [3,"text:note",{}],
          [3,"ytdl:https://a/v",{"filename":"../v","extension":"mp4"}]]"#;
        let found = parse_gallery(json, "https://a/g").unwrap().unwrap();
        assert_eq!(found.title, "Trip");
        assert_eq!(found.items.len(), 2);
        assert_eq!(found.items[1].index, 4);
        assert_eq!(found.items[1].via, Via::YtDlp);
        assert!(!found.items[1].name.contains('/'));
    }

    #[test]
    fn a_listing_that_broke_off_says_so() {
        let json = r#"[[3,"https://a/1.jpg",{}],[-1,{"error":"HttpError","message":"404"}]]"#;
        let found = parse_gallery(json, "https://a/g").unwrap().unwrap();
        assert_eq!((found.items.len(), found.broken.as_str()), (1, "404"));
    }

    #[test]
    fn a_video_page_never_yields_its_poster() {
        let page = r#"<meta property="og:type" content="video.other">
          <meta property="og:image" content="/shot.jpg">"#;
        assert_eq!(media_in(page, "https://a/p"), None);
        let page = format!("{page}<video><source src='/v.mp4?a=1&amp;b=2'></video>");
        assert_eq!(
            media_in(&page, "https://a/p").unwrap(),
            "https://a/v.mp4?a=1&b=2"
        );
    }

    #[test]
    fn a_photo_page_yields_its_picture() {
        let page = r#"<META content='https://a/p.jpg' property=og:image>"#;
        assert_eq!(media_in(page, "https://a/").unwrap(), "https://a/p.jpg");
    }

    #[test]
    fn broken_markup_does_not_hang_or_panic() {
        for page in [
            "<meta",
            "<meta =",
            "<video src=",
            "<video src='x",
            "<source <source \u{442}=\u{44f}>",
        ] {
            media_in(page, "https://a/");
        }
    }

    #[test]
    fn redgifs_needs_exactly_one_video() {
        let one =
            r#""https:\/\/media.redgifs.com\/AbC-silent.mp4" media.redgifs.com/AbC-poster.jpg"#;
        assert_eq!(redgifs_id(one).unwrap(), "abc");
        assert!(redgifs_id("media.redgifs.com/A.mp4 media.redgifs.com/B.mp4").is_none());
    }
}
