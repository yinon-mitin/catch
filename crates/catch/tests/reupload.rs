// The reupload queue end to end: real `catch` processes, a local web server,
// and fake gallery-dl, yt-dlp, and tgvid. Nothing reaches the network.
mod support;

use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use support::{native_frame, read_native_frame, run, wait_until, Reply, Sandbox, Server};

const LIMIT: Duration = Duration::from_secs(30);
const NO_TOOL: &str = "#!/bin/sh\necho 'ERROR: No suitable extractor' >&2\nexit 1\n";

/// Prints what tgvid prints. MODE decides the outcome.
const TGVID: &str = r#"#!/usr/bin/env python3
import json, os, sys
here = os.path.dirname(os.path.abspath(__file__))
mode = open(here + "/mode").read()
def out(**e): print(json.dumps(e), flush=True)
files = [a for a in sys.argv[1:] if a.startswith("/")]
open(here + "/calls", "a").write(json.dumps([os.path.basename(f) for f in files]) + "\n")
if mode == "login": sys.exit("log in first")
out(event="ready", channel="Test", limit=1)
for n, f in enumerate(files):
    assert os.path.isfile(f)
    if mode == "failed": out(event="failed", file=f, error="refused"); continue
    out(event="publishing", file=f)
    if mode == "crash": os._exit(9)
    out(event="sent", file=f, message_id=n, link="https://t.me/c/1/%d" % n)
"#;

struct Rig {
    sb: Sandbox,
}

impl Rig {
    fn new(name: &str, mode: &str) -> Rig {
        let rig = Rig {
            sb: Sandbox::new(name),
        };
        rig.tool("gallery-dl", "#!/bin/sh\nexit 64\n");
        rig.tool("yt-dlp", NO_TOOL);
        rig.tool("omarchy-notification-send", "#!/bin/sh\n");
        rig.tool("tgvid.py", TGVID);
        rig.mode(mode);
        let tgvid = rig.sb.bin.join("tgvid.py");
        rig.ok(&["config", "--tgvid", tgvid.to_str().unwrap()]);
        rig
    }

    /// Installed by another process: a file this one has open for writing can
    /// leak into a child another test is starting, and then "text file busy"
    /// keeps the tool from running.
    fn tool(&self, name: &str, body: &str) {
        let draft = self.sb.root.join(format!("{name}.draft"));
        std::fs::write(&draft, body).unwrap();
        let done = std::process::Command::new("install")
            .arg("-m755")
            .args([draft, self.sb.bin.join(name)])
            .status();
        assert!(done.unwrap().success());
    }

    fn mode(&self, mode: &str) {
        std::fs::write(self.sb.bin.join("mode"), mode).unwrap();
    }

    /// A gallery-dl that lists these files.
    fn gallery(&self, urls: &[String]) {
        let mut messages = vec![json!([2, {"title": "Trip"}])];
        messages.extend(urls.iter().map(|u| json!([3, u, {}])));
        std::fs::write(self.sb.bin.join("list.json"), json!(messages).to_string()).unwrap();
        self.tool(
            "gallery-dl",
            "#!/bin/sh\ncat \"$(dirname \"$0\")/list.json\"\n",
        );
    }

    fn cmd(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = self.sb.cmd();
        // The test runs the worker itself, so it knows when it has ended.
        cmd.env("CATCH_REUPLOAD_NO_WORKER", "1")
            .env("CATCH_REUPLOAD_FREE_MIN", "0")
            .arg("reupload")
            .args(args);
        cmd
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = run(self.cmd(args), LIMIT);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn work(&self) {
        self.ok(&["run"]);
    }

    fn job(&self) -> Value {
        serde_json::from_str::<Value>(&self.ok(&["list"])).unwrap()["jobs"][0].clone()
    }

    fn items(&self) -> Vec<String> {
        self.job()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["status"].as_str().unwrap().to_string())
            .collect()
    }

    fn history(&self) -> usize {
        std::fs::read_to_string(
            self.sb
                .state_home
                .join("omarchy/catch/reupload-history.jsonl"),
        )
        .map(|t| t.lines().count())
        .unwrap_or(0)
    }

    fn calls(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.sb.bin.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn files(&self) -> Vec<PathBuf> {
        fn walk(dir: PathBuf, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if e.path().is_dir() {
                    walk(e.path(), out)
                } else {
                    out.push(e.path())
                }
            }
        }
        let mut out = Vec::new();
        walk(self.sb.base(), &mut out);
        out
    }
}

/// `/x.jpg` is a picture with its own content, `/post` a page about `/x.jpg`.
fn site() -> Server {
    Server::start(|req, _| {
        if req.target.starts_with("/post") {
            Reply::ok(b"<meta property='og:image' content='/x.jpg'>".to_vec())
                .header("Content-Type", "text/html")
        } else if req.target.starts_with("/wall") {
            Reply::ok(b"<html>sign in</html>".to_vec()).header("Content-Type", "text/html")
        } else {
            Reply::ok(req.target.clone().into_bytes()).header("Content-Type", "image/jpeg")
        }
    })
}

#[test]
fn a_post_is_sent_recorded_and_deleted() {
    let (rig, web) = (Rig::new("re-send", "ok"), site());
    rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(rig.job()["status"], "done");
    assert_eq!(rig.items(), ["sent"]);
    assert_eq!(rig.job()["items"][0]["link"], "https://t.me/c/1/0");
    assert_eq!(rig.history(), 1);
    assert!(rig.files().is_empty(), "{:?}", rig.files());
    assert!(
        !rig.sb.state_path().exists(),
        "the download queue is untouched"
    );
}

#[test]
fn only_download_keeps_the_file_and_can_send_it_later() {
    let (rig, web) = (Rig::new("re-keep", "ok"), site());
    let id = rig.ok(&["add", "--keep", &web.url("post")]);
    rig.work();
    assert_eq!(rig.items(), ["kept"]);
    assert!(rig.calls().is_empty(), "tgvid must not run");
    let files = rig.files();
    assert_eq!(files.len(), 1);
    assert!(files[0].starts_with(rig.sb.base().join("Reupload")));

    rig.ok(&["send", &id]);
    rig.work();
    assert_eq!(rig.items(), ["sent"]);
    assert!(rig.files().is_empty());
}

#[test]
fn a_refused_post_keeps_the_original_for_another_try() {
    let (rig, web) = (Rig::new("re-refused", "failed"), site());
    let id = rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(rig.items(), ["error"]);
    assert_eq!((rig.files().len(), rig.history()), (1, 0));
    rig.mode("ok");
    rig.ok(&["retry", &id]);
    rig.work();
    assert_eq!(rig.items(), ["sent"]);
}

#[test]
fn an_interrupted_post_is_not_repeated_without_asking() {
    let (rig, web) = (Rig::new("re-crash", "crash"), site());
    let id = rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(rig.items(), ["unsure"]);
    assert_eq!(rig.files().len(), 1);
    let blind = run(rig.cmd(&["retry", &id]), LIMIT);
    assert!(
        !blind.status.success(),
        "a general retry must leave it alone"
    );
    rig.ok(&["settle", &id, "0001"]);
    assert_eq!((rig.items(), rig.history()), (vec!["sent".into()], 1));
    assert!(rig.files().is_empty());
}

#[test]
fn a_worker_killed_while_publishing_leaves_a_question() {
    let (rig, web) = (Rig::new("re-killed", "failed"), site());
    rig.ok(&["add", &web.url("post")]);
    rig.work();
    let path = rig.sb.state_home.join("omarchy/catch/reupload.json");
    let mut store: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    store["jobs"][0]["status"] = json!("active");
    store["jobs"][0]["items"][0]["status"] = json!("sending");
    store["jobs"][0]["items"][0]["publishing"] = json!(true);
    std::fs::write(&path, store.to_string()).unwrap();
    rig.work();
    assert_eq!(rig.items(), ["unsure"]);
    assert_eq!(rig.calls().len(), 1);
}

#[test]
fn tgvid_without_a_login_says_so() {
    let (rig, web) = (Rig::new("re-login", "login"), site());
    rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(rig.items(), ["error"]);
    assert_eq!(rig.job()["error"], "log in first");
    assert_eq!(rig.files().len(), 1);
}

#[test]
fn a_missing_tgvid_pauses_with_the_file_ready() {
    let (rig, web) = (Rig::new("re-setup", "ok"), site());
    rig.ok(&["config", "--tgvid", ""]);
    let id = rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(
        (rig.job()["status"].as_str(), rig.items()),
        (Some("paused"), vec!["ready".into()])
    );
    let tgvid = rig.sb.bin.join("tgvid.py");
    rig.ok(&["config", "--tgvid", tgvid.to_str().unwrap()]);
    rig.ok(&["resume", &id]);
    rig.work();
    assert_eq!(rig.items(), ["sent"]);
}

#[test]
fn a_repeated_post_asks_first() {
    let (rig, web) = (Rig::new("re-repeat", "ok"), site());
    rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(rig.items(), ["sent"]);
    // Another address, the same picture: known by its content.
    let id = rig.ok(&["add", &web.url("post?again")]);
    rig.work();
    assert_eq!(
        (rig.job()["status"].as_str(), rig.job()["question"].as_str()),
        (Some("confirm"), Some("repeat"))
    );
    assert_eq!(rig.history(), 1);
    rig.ok(&["confirm", &id]);
    rig.work();
    assert_eq!((rig.items(), rig.history()), (vec!["sent".into()], 2));
}

#[test]
fn an_album_waits_for_consent_goes_out_in_tens_and_skips_what_was_sent() {
    let (rig, web) = (Rig::new("re-album", "ok"), site());
    rig.gallery(&[web.url("0.jpg")]);
    rig.ok(&["add", &web.url("first")]);
    rig.work();
    let urls: Vec<String> = (0..13).map(|n| web.url(&format!("{n}.jpg"))).collect();
    rig.gallery(&urls);
    let id = rig.ok(&["add", &web.url("album")]);
    rig.work();
    let job = rig.job();
    assert_eq!(
        (&job["status"], &job["found"], &job["known"]),
        (&json!("confirm"), &json!(13), &json!(1))
    );
    assert_eq!(rig.calls().len(), 1, "nothing is sent before the answer");
    rig.ok(&["confirm", &id]);
    rig.work();
    assert_eq!(rig.job()["status"], "done");
    assert_eq!(rig.items().iter().filter(|s| *s == "sent").count(), 12);
    let sizes: Vec<usize> = rig.calls().iter().map(Vec::len).collect();
    assert_eq!(sizes.iter().sum::<usize>(), 13);
    assert!(sizes.iter().all(|n| *n <= 10));
    assert!(rig.files().is_empty());
}

#[test]
fn a_full_staging_area_sends_before_it_downloads_more() {
    let (rig, web) = (Rig::new("re-stage", "ok"), site());
    let urls: Vec<String> = (0..6).map(|n| web.url(&format!("{n}.jpg"))).collect();
    rig.gallery(&urls);
    let id = rig.ok(&["add", &web.url("album")]);
    rig.work();
    rig.ok(&["confirm", &id]);
    let mut cmd = rig.cmd(&["run"]);
    cmd.env("CATCH_REUPLOAD_STAGE_MAX", "1");
    assert!(run(cmd, LIMIT).status.success());
    assert_eq!(rig.job()["status"], "done");
    assert!(rig.calls().len() > 1, "sent in parts: {:?}", rig.calls());
}

#[test]
fn no_free_space_pauses_instead_of_filling_the_disk() {
    let (rig, web) = (Rig::new("re-space", "ok"), site());
    rig.ok(&["add", &web.url("post")]);
    let mut cmd = rig.cmd(&["run"]);
    cmd.env("CATCH_REUPLOAD_FREE_MIN", u64::MAX.to_string());
    assert!(run(cmd, LIMIT).status.success());
    assert_eq!(rig.job()["status"], "paused");
    assert!(rig.job()["error"].as_str().unwrap().contains("disk space"));
}

#[test]
fn a_sign_in_page_is_not_saved_as_a_picture() {
    let (rig, web) = (Rig::new("re-wall", "ok"), site());
    rig.gallery(&[web.url("wall.jpg")]);
    rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(rig.items(), ["error"]);
    assert!(rig.job()["error"]
        .as_str()
        .unwrap()
        .contains("page instead of a file"));
    assert!(rig.files().is_empty() && rig.calls().is_empty());
}

#[test]
fn removing_a_job_deletes_what_was_waiting() {
    let (rig, web) = (Rig::new("re-remove", "failed"), site());
    let id = rig.ok(&["add", &web.url("post")]);
    rig.work();
    assert_eq!(rig.files().len(), 1);
    rig.ok(&["remove", &id]);
    assert!(rig.files().is_empty());
    assert!(rig.job().is_null());
}

#[test]
fn the_browser_hands_over_a_listing_and_a_worker_starts_on_its_own() {
    let (rig, web) = (Rig::new("re-host", "ok"), site());
    let mut cmd = rig.sb.host_cmd();
    let mut child = cmd
        .env("CATCH_REUPLOAD_FREE_MIN", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"req": 5, "reupload": {
        "page": web.url("listing"), "keep": true, "title": "Author",
        "posts": [web.url("post?1"), web.url("post?1"), "javascript:alert(1)", web.url("post?2")]}});
    let mut stdin = child.stdin.take().unwrap();
    std::io::Write::write_all(&mut stdin, &native_frame(&request)).unwrap();
    let reply = read_native_frame(child.stdout.as_mut().unwrap());
    assert_eq!((&reply["ok"], &reply["req"]), (&json!(true), &json!(5)));
    drop(stdin);
    child.wait().unwrap();
    let id = reply["id"].as_str().unwrap();
    assert_eq!(
        (&rig.job()["found"], &rig.job()["status"]),
        (&json!(2), &json!("confirm"))
    );
    let mut confirm = rig.cmd(&["confirm", id]);
    confirm.env_remove("CATCH_REUPLOAD_NO_WORKER");
    assert!(run(confirm, LIMIT).status.success());
    wait_until("the worker finishes", LIMIT, || {
        rig.job()["status"] == "done"
    });
    assert_eq!(rig.files().len(), 2);
}

#[test]
fn two_pictures_picked_on_one_page_are_not_a_repeat() {
    let (rig, web) = (Rig::new("re-exact", "ok"), site());
    for picture in ["a.jpg", "b.jpg"] {
        let mut child = rig
            .sb
            .host_cmd()
            .env("CATCH_REUPLOAD_NO_WORKER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = json!({"reupload": {
            "page": web.url("post"), "media": [web.url(picture)], "exact": true}});
        let mut stdin = child.stdin.take().unwrap();
        std::io::Write::write_all(&mut stdin, &native_frame(&request)).unwrap();
        read_native_frame(child.stdout.as_mut().unwrap());
        drop(stdin);
        child.wait().unwrap();
        rig.work();
        assert_eq!(rig.items(), ["sent"], "{picture}");
    }
    assert_eq!(rig.history(), 2);
}

#[test]
fn a_broken_off_listing_asks_and_can_be_read_again() {
    let (rig, web) = (Rig::new("re-partial", "ok"), site());
    let broken = json!([[3, web.url("1.jpg"), {}], [-1, {"message": "404 Not Found"}]]);
    rig.gallery(&[]);
    std::fs::write(rig.sb.bin.join("list.json"), broken.to_string()).unwrap();
    let id = rig.ok(&["add", &web.url("album")]);
    rig.work();
    let job = rig.job();
    assert_eq!(
        (&job["status"], &job["question"]),
        (&json!("confirm"), &json!("partial"))
    );
    assert!(
        rig.calls().is_empty(),
        "an incomplete list is not sent by itself"
    );
    rig.gallery(&[web.url("1.jpg"), web.url("2.jpg")]);
    rig.ok(&["retry", &id]);
    rig.work();
    let job = rig.job();
    assert_eq!(
        (&job["question"], &job["found"]),
        (&json!("many"), &json!(2))
    );
}
