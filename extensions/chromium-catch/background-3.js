// Catch menu: one parent with everything downloadable.
// Single items act on what was right-clicked; the "all …" items scrape the
// page (links, images incl. srcset, videos/audios incl. <source> children).
// The native host owns queueing, downloading, clipboard, and toasts.
const HOST = "io.github.tahadx.catch";

// One long-lived native process, not one per message.
//
// sendNativeMessage execs catch-host for every message, so each click paid a
// process spawn before Catch could answer — and the answer is what releases
// the browser's download. connectNative keeps one host alive and correlates
// replies with a `req` id, so the handoff is a postMessage away.
let nativePort = null;
let nextReq = 1;
const waiting = new Map();

function port() {
  if (nativePort) return nativePort;
  try {
    nativePort = chrome.runtime.connectNative(HOST);
  } catch (e) {
    nativePort = null;
    return null;
  }
  nativePort.onMessage.addListener((reply) => {
    const cb = waiting.get(reply && reply.req);
    if (cb) {
      waiting.delete(reply.req);
      cb(reply);
    }
  });
  // The browser drops the host when the extension idles or on browser exit.
  // Forget it so the next message reconnects instead of writing into a dead
  // port and failing silently forever.
  nativePort.onDisconnect.addListener(() => {
    // Chrome flags any unread lastError as "Unchecked runtime.lastError:
    // Native host has exited", so it must be read even though a disconnect is
    // expected here.
    void chrome.runtime.lastError;
    nativePort = null;
    for (const cb of waiting.values()) cb(null);
    waiting.clear();
  });
  return nativePort;
}

// Chrome suspends an idle MV3 service worker after roughly 30 seconds, which
// closes the native port and kills catch-host with it. The user then clicks
// and gets "Native host has exited" on a port that no longer exists. Pinging
// on an alarm keeps the worker and the port alive, so a click costs the same
// whether it comes a second or an hour after the last one.
const KEEPALIVE = "catch-keepalive";
let lastPing = 0;
function startKeepalive() {
  chrome.alarms.create(KEEPALIVE, { periodInMinutes: 1 / 3 });
}
chrome.alarms.onAlarm.addListener((a) => {
  if (a.name !== KEEPALIVE) return;
  const now = Date.now();
  if (now - lastPing < 20000) return; // Chrome's floor is one alarm per minute
  lastPing = now;
  ask({ action: "ping" }, null);
});
chrome.runtime.onStartup.addListener(startKeepalive);
chrome.runtime.onInstalled.addListener(startKeepalive);
startKeepalive();

// Send and (optionally) wait for the reply. cb(null) means Catch is not
// reachable, which every caller treats as "let the browser have it".
function ask(msg, cb) {
  const p = port();
  if (!p) {
    if (cb) cb(null);
    return false;
  }
  const req = nextReq++;
  if (cb) waiting.set(req, cb);
  try {
    p.postMessage(Object.assign({ req }, msg));
    return true;
  } catch (e) {
    waiting.delete(req);
    if (cb) cb(null);
    return false;
  }
}

// A page batch is handed over in one native message (chunked to stay well
// under Chrome's 1 MiB host limit), not one process-round-trip per link.
// The host accepts all of a chunk under a single state lock and wakes one
// drainer, so a thousand-link page is cheap.
const BATCH_LIMIT = 200;
// Build batches by serialized UTF-8 size, not only by count: a handful of
// very long URLs can exceed Chromium's 1 MiB native-messaging limit even
// with few items. Leave a safe margin.
const BATCH_BYTE_LIMIT = 900 * 1024;

function markUnreachable() {
  try {
    chrome.action.setBadgeText({ text: "!" });
    chrome.action.setBadgeBackgroundColor({ color: "#c0392b" });
    chrome.action.setTitle({ title: "Catch is not reachable — links were not queued" });
  } catch (e) {}
}

function clearUnreachable() {
  try {
    chrome.action.setBadgeText({ text: "" });
    chrome.action.setTitle({ title: "Catch this download" });
  } catch (e) {}
}

function send(msg) {
  ask(msg, null);
}

function httpUrl(u) {
  return typeof u === "string" && /^https?:/i.test(u) ? u : "";
}

function sendUrl(url, title) {
  url = httpUrl(url);
  if (!url) return;
  send(title ? { url, title } : { url });
}

function sendVideo(url, title, audioOnly) {
  url = httpUrl(url);
  if (!url) return;
  const msg = { video: url, title: title || "" };
  if (audioOnly) msg.audioOnly = true;
  send(msg);
}

function copyUrl(url) {
  url = httpUrl(url);
  if (!url) return;
  send({ copy: url });
}

function sendAll(urls) {
  const seen = new Set();
  let batch = [];
  let batchSize = 0;
  const serializedSize = (items) => {
    try { return new TextEncoder().encode(JSON.stringify({ urls: items })).length; }
    catch (e) { return items.length * 256; }
  };
  const flush = () => {
    if (batch.length === 0) return;
    const chunk = batch;
    batch = [];
    batchSize = 0;
    ask({ urls: chunk }, (reply) => {
      if (!reply || !reply.ok) markUnreachable();
      else clearUnreachable();
    });
  };
  for (const u of urls || []) {
    const clean = httpUrl(u);
    if (!clean || seen.has(clean)) continue;
    seen.add(clean);
    const candidate = batch.concat([clean]);
    const candidateSize = serializedSize(candidate);
    if (batch.length > 0 && (batch.length >= BATCH_LIMIT || candidateSize > BATCH_BYTE_LIMIT)) {
      flush();
    }
    batch.push(clean);
    batchSize = serializedSize(batch);
  }
  flush();
}

// Page scrapers run in the page, so srcset/currentSrc resolve to real URLs.
const SCRAPERS = {
  links: () => Array.from(document.links || []).map((a) => a.href),
  images: () => {
    const out = [];
    for (const img of document.images || []) {
      // Prefer the largest srcset candidate (originals over thumbnails);
      // fall back to what the browser actually rendered.
      let best = "", bestW = -1;
      const srcset = img.srcset || "";
      for (const part of srcset.split(",")) {
        const bits = part.trim().split(/\s+/);
        const u = bits[0] || "", d = bits[1] || "";
        if (!u) continue;
        let w = -1;
        if (d.endsWith("w")) w = parseInt(d, 10) || -1;
        else if (d.endsWith("x")) w = (parseFloat(d) || 0) * 1000;
        if (w >= bestW) { bestW = w; best = u; }
      }
      const picks = best ? [best] : [img.currentSrc, img.src].filter(Boolean);
      for (const u of picks) {
        try { out.push(new URL(u, document.baseURI).href); } catch (e) {}
      }
    }
    return out;
  },
  videos: () => {
    const out = [];
    for (const m of document.querySelectorAll("video, audio")) {
      if (m.currentSrc) out.push(m.currentSrc);
      if (m.src) out.push(m.src);
      for (const s of m.querySelectorAll("source")) {
        if (s.src) out.push(s.src);
      }
      const set = m.poster || "";
      if (set) out.push(new URL(set, document.baseURI).href);
    }
    return out;
  },
  selected: () => {
    const out = [];
    const addText = (text) => {
      const links = String(text || "").match(/https?:\/\/[^\s<>"'()\[\]]+/gi) || [];
      for (const link of links) out.push(link.replace(/[.,;:!?]+$/, ""));
    };
    // A text box keeps its own selection, so the page selection can be
    // collapsed while a list of URLs is highlighted in an input.
    const active = document.activeElement;
    if (active && (active.tagName === "TEXTAREA" ||
        (active.tagName === "INPUT" && active.type !== "password"))) {
      const start = active.selectionStart;
      const end = active.selectionEnd;
      if (typeof start === "number" && typeof end === "number" && end > start) {
        addText(String(active.value || "").slice(start, end));
      }
    }
    const sel = window.getSelection();
    if (sel && !sel.isCollapsed && sel.rangeCount > 0) {
      const range = sel.getRangeAt(0);
      const take = (el, url) => {
        try {
          if (url && range.intersectsNode(el)) out.push(url);
        } catch (e) {}
      };
      for (const a of document.links || []) take(a, a.href);
      for (const img of document.images || []) {
        take(img, img.currentSrc);
        take(img, img.src);
      }
      for (const m of document.querySelectorAll("video, audio")) {
        take(m, m.currentSrc || m.src);
        for (const s of m.querySelectorAll("source")) take(s, s.src);
      }
      // Plain-text links too: a selection can be a chat line, a numbered
      // list of URLs, or a text box. Anchors above cover real links; this
      // keeps typed ones from being lost. sendAll() removes repeats.
      addText(sel.toString());
    }
    return out;
  }
};

function scrape(tab, kind) {
  if (!tab || tab.id === undefined) return;
  chrome.scripting
    .executeScript({ target: { tabId: tab.id }, func: SCRAPERS[kind] })
    .then((results) => sendAll(results && results[0] && results[0].result))
    .catch(() => {});
}

function scrapeFiles(tab) {
  if (!tab || tab.id === undefined) return;
  chrome.scripting
    .executeScript({
      target: { tabId: tab.id },
      func: (re) => {
        const out = [];
        const rx = new RegExp(re);
        for (const a of document.links || []) {
          if (a.href && rx.test(a.href.split("?")[0].split("#")[0])) out.push(a.href);
        }
        return out;
      },
      args: ["\\.(pdf|docx?|xlsx?|pptx?|txt|odt|zip|rar|7z|tar|gz|bz2|xz|mp4|mkv|avi|webm|mov|flv|m4v|mp3|flac|wav|m4a|ogg|aac|appimage|deb|rpm|exe|bin)(\\?|#|$)"]
    })
    .then((results) => sendAll(results && results[0] && results[0].result))
    .catch(() => {});
}

// Reupload: hand the page to Catch's second queue, which downloads it, sends
// it to Telegram, and deletes the original. The page is read by one function
// that runs inside it, because only the browser sees what the user sees:
// players built by scripts, endless feeds, and listings behind a site check.
//
// It reports with messages instead of a return value. A long listing takes
// minutes, and the background worker may be restarted meanwhile.
function scanPage(keep, limits) {
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  const web = (u, base) => {
    try {
      const url = new URL(u, base || document.baseURI);
      return /^https?:$/.test(url.protocol) ? url.href : "";
    } catch (e) { return ""; }
  };
  const tell = (msg) => {
    try { chrome.runtime.sendMessage(Object.assign({ reuploadScan: true }, msg)); } catch (e) {}
  };

  // Boards running Gelbooru: every page of the list links to its posts and to
  // the next page.
  const board = () => {
    const q = new URLSearchParams(location.search);
    return q.get("page") === "post" && q.get("s") === "list";
  };
  const boardPosts = (doc, base) => Array.from(doc.querySelectorAll("a[href]"))
    .map((a) => web(a.getAttribute("href"), base))
    .filter((u) => {
      if (!u) return false;
      const q = new URL(u);
      return q.host === location.host && q.searchParams.get("page") === "post" &&
        q.searchParams.get("s") === "view" && /^\d+$/.test(q.searchParams.get("id") || "");
    })
    .map((u) => {
      const q = new URL(u);
      return q.origin + q.pathname + "?page=post&s=view&id=" + q.searchParams.get("id");
    });
  const nextPage = (doc, base) => {
    const here = Number(new URL(base).searchParams.get("pid") || 0);
    const pids = Array.from(doc.querySelectorAll("a[href*='pid=']"))
      .map((a) => web(a.getAttribute("href"), base))
      .filter((u) => u && new URL(u).host === location.host &&
        new URL(u).searchParams.get("s") === "list")
      .filter((u) => Number(new URL(u).searchParams.get("pid")) > here)
      .sort((a, b) => new URL(a).searchParams.get("pid") - new URL(b).searchParams.get("pid"));
    return pids[0] || "";
  };
  async function walkBoard() {
    const posts = new Set(boardPosts(document, location.href));
    let next = nextPage(document, location.href);
    while (next && posts.size < limits.posts) {
      tell({ found: posts.size });
      await pause(limits.pause);
      const res = await fetch(next, { credentials: "same-origin" });
      if (!res.ok) return { posts, blocked: true };
      const doc = new DOMParser().parseFromString(await res.text(), "text/html");
      const before = posts.size;
      for (const u of boardPosts(doc, next)) posts.add(u);
      if (posts.size === before) break;
      next = nextPage(doc, next);
    }
    return { posts };
  }

  // Feeds that grow while you scroll.
  const FEEDS = { "hardgif.com": /^\/gif\/\d+/ };
  const feedRule = () => {
    const rule = FEEDS[location.hostname.replace(/^www\./, "")];
    return rule && !rule.test(location.pathname) ? rule : null;
  };
  async function walkFeed(rule) {
    const posts = new Set();
    const collect = () => {
      for (const a of document.links) {
        if (a.host === location.host && rule.test(a.pathname)) posts.add(a.origin + a.pathname);
      }
    };
    collect();
    const top = window.scrollY;
    for (let still = 0; still < 3 && posts.size < limits.feed;) {
      const before = posts.size;
      window.scrollTo(0, document.documentElement.scrollHeight);
      await pause(limits.pause);
      collect();
      still = posts.size === before ? still + 1 : 0;
      tell({ found: posts.size });
    }
    window.scrollTo(0, top);
    return { posts: new Set(Array.from(posts).slice(0, limits.feed)) };
  }

  // One post: what is largest on the screen. A player fed by a script has no
  // address of its own; then nothing is offered and yt-dlp gets its turn.
  const seen = () => {
    const area = (el) => {
      const r = el.getBoundingClientRect();
      return r.width * r.height;
    };
    const large = (list) => Array.from(list).filter((el) => area(el) > 40000)
      .sort((a, b) => area(b) - area(a));
    const players = large(document.querySelectorAll("video"));
    if (players.length > 0) {
      const v = players[0];
      const from = [v.currentSrc, v.src].concat(Array.from(v.querySelectorAll("source"), (s) => s.src));
      return from.map((u) => (u ? web(u) : "")).filter(Boolean).slice(0, 1);
    }
    const picture = large(document.images)[0];
    if (!picture) return [];
    // The picture often links to its full-size file.
    const link = picture.closest("a[href]");
    if (link && /\.(jpe?g|png|webp|gif|avif)$/i.test(link.pathname)) return [web(link.href)];
    return [web(picture.currentSrc || picture.src)].filter(Boolean);
  };

  (async () => {
    const request = { page: location.href, title: document.title, keep, media: [], posts: [] };
    try {
      const rule = feedRule();
      const walk = board() ? await walkBoard() : rule ? await walkFeed(rule) : null;
      if (!walk) request.media = seen();
      else if (walk.blocked) return tell({ failed: "The site wants to check your browser. Reload the page, pass the check, and try again" });
      else if (walk.posts.size === 0) {
        const check = document.querySelector("script[src*='/cdn-cgi/challenge-platform/']");
        return tell({ failed: check
          ? "The site wants to check your browser. Pass the check, then try again"
          : "No posts found in this list" });
      }
      else request.posts = Array.from(walk.posts);
      tell({ request });
    } catch (e) {
      tell({ failed: String((e && e.message) || e) });
    }
  })();
}

const SCAN_LIMITS = { posts: 5000, feed: 200, pause: 1200 };

function badge(text, title, bad) {
  try {
    chrome.action.setBadgeText({ text });
    chrome.action.setBadgeBackgroundColor({ color: bad ? "#c0392b" : "#4a4a4a" });
    chrome.action.setTitle({ title: title || "Catch this download" });
  } catch (e) {}
}

function sendReupload(request) {
  ask({ reupload: request }, (reply) => {
    if (!reply) return markUnreachable();
    if (!reply.ok) return badge("!", reply.error || "Catch refused this page", true);
    badge("✓", "Handed to Reupload", false);
    setTimeout(clearUnreachable, 2500);
  });
}

function reuploadPage(tab, keep) {
  if (!tab || tab.id === undefined || !httpUrl(tab.url)) return;
  badge("…", "Reading the page", false);
  chrome.scripting
    .executeScript({ target: { tabId: tab.id }, func: scanPage, args: [keep, SCAN_LIMITS] })
    // A page the browser protects from scripts: Catch can still try its address.
    .catch(() => sendReupload({ page: tab.url, title: pageTitle(tab), keep }));
}

chrome.runtime.onMessage.addListener((msg, sender) => {
  if (!msg || !msg.reuploadScan || sender.id !== chrome.runtime.id) return;
  if (msg.failed) badge("!", msg.failed, true);
  else if (msg.request) sendReupload(msg.request);
  else badge(String(msg.found), "Reading the list", false);
});

// A link leads to a post. A picture or video without a link is taken as it is.
function reuploadItem(info, tab) {
  const link = httpUrl(info.linkUrl);
  const src = httpUrl(info.srcUrl);
  if (link) sendReupload({ page: link });
  else if (src) sendReupload({ page: httpUrl(pageUrl(tab)) || src, title: pageTitle(tab), media: [src], exact: true });
  else reuploadPage(tab, false);
}

function pageUrl(tab) {
  return tab && typeof tab.url === "string" ? tab.url : "";
}

function pageTitle(tab) {
  return tab && typeof tab.title === "string" ? tab.title : "";
}

// IDM-style takeover: a plain left-click lands here first. Hand it to
// Catch; if the native host is missing or refuses, leave the browser
// download running so nothing is ever swallowed.
//
// Account-bound Google downloads. The browser's request carries the session
// cookies that Catch (a native process) does not have, so taking one of these
// over cancels the only request that can succeed and leaves Catch with a
// sign-in redirect. Let the browser keep them.
const AUTH_GATED_HOSTS = [
  "contribution.usercontent.google.com",
  "drive.usercontent.google.com",
  "docs.google.com",
  "drive.google.com",
  "mail.google.com",
];

function authGated(url) {
  try {
    const host = new URL(url).hostname.toLowerCase();
    return AUTH_GATED_HOSTS.some((h) => host === h || host.endsWith("." + h));
  } catch (e) {
    return false;
  }
}

// Canceling a download a click started makes Chromium re-navigate to the
// URL and fetch the file again, which is why a click can look like it is
// "not working" and then take a while. Catch still has the row and the file
// in about 35 ms; the second fetch is Chromium's, and it only costs what the
// file costs. Dropping this makes clicks instant but sends them to the
// browser instead of Catch, which is not what Catch is for.
function intercept(item) {
  const url = httpUrl(item && item.url);
  if (!url) return; // blob:, data:, chrome: stay in the browser
  if (authGated(url)) return; // the browser has the account session
  if (item.state && item.state !== "in_progress") return; // too late, browser won
  if (bypassed(url)) return;
  const msg = { url, title: "", filenameHint: item.filename || "" };
  ask(msg, (reply) => {
    if (!reply || !reply.ok) return;
    chrome.downloads.cancel(item.id, () => {
      chrome.downloads.erase({ id: item.id }, () => {
        void chrome.runtime.lastError;
      });
    });
  });
}

chrome.downloads.onCreated.addListener(intercept);

// URLs the user explicitly asked the browser to take (bypass interception).
// Bounded: without a cap every "Download with browser" click that never
// reached intercept (different URL, browser restart, canceled download)
// leaked a map entry for the life of the service worker.
const browserBypass = new Map();
const BYPASS_TTL = 30000;
const BYPASS_MAX = 64;

function bypassed(url) {
  const t = browserBypass.get(url);
  if (t === undefined) return false;
  browserBypass.delete(url);
  return Date.now() - t < BYPASS_TTL;
}

function rememberBypass(url) {
  const now = Date.now();
  for (const [u, t] of browserBypass) {
    if (now - t > BYPASS_TTL) browserBypass.delete(u);
  }
  browserBypass.set(url, now);
  while (browserBypass.size > BYPASS_MAX) {
    browserBypass.delete(browserBypass.keys().next().value);
  }
}

// Worker restarts lose menus; onInstalled alone misses reloads.
function buildMenus() {
  chrome.contextMenus.removeAll(() => {
    try {
      chrome.contextMenus.create({ id: "catch", title: "Catch",
        contexts: ["page", "link", "image", "video", "audio", "selection"] });
      const kids = [
        // Video and audio only. On every other link these two used to show
        // up, which was noise: a .zip or .apk has no "catch as video" and the
        // backend routes a watch link to yt-dlp on its own.
        ["catch-video", "Catch as video", ["video", "audio"]],
        ["catch-audio", "Catch audio only", ["video", "audio"]],
        ["sep-top", "", []],
        ["catch-all-links", "Catch links", ["page"]],
        ["catch-all-images", "Catch images", ["page"]],
        ["catch-all-videos", "Catch videos", ["page"]],
        ["catch-all-files", "Catch documents & archives", ["page"]],
        ["catch-selected", "Catch selected links", ["selection"]],
        ["sep-bottom", "", []],
        ["reupload-item", "Reupload to Telegram", ["link", "image", "video"]],
        ["reupload-page", "Reupload this page to Telegram", ["page"]],
        ["catch-this", "Catch this", ["link", "image", "video", "audio"]],
        ["browser-download", "Download with browser", ["link"]],
        ["open-folder", "Open Catch folder", ["page", "link"]],
        ["copy-page", "Copy page URL", ["page"]]
      ];
      for (const [id, title, contexts] of kids) {
        if (title === "") chrome.contextMenus.create({ id, parentId: "catch", type: "separator", contexts: ["page", "link", "image", "video", "audio", "selection"] });
        else chrome.contextMenus.create({ id, parentId: "catch", title, contexts });
      }
      // On the extension's own icon.
      chrome.contextMenus.create({ id: "reupload-send", title: "Reupload to Telegram", contexts: ["action"] });
      chrome.contextMenus.create({ id: "reupload-keep", title: "Only download with Reupload", contexts: ["action"] });
    } catch (e) {}
  });
}

// Worker restarts lose menus; onInstalled alone misses reloads.
buildMenus();
chrome.runtime.onInstalled.addListener(buildMenus);
chrome.runtime.onStartup.addListener(buildMenus);

function targetUrl(info) {
  // Strict: item actions only ever use the item's own URL. Falling back to
  // the page here once saved release pages as files.
  return httpUrl(info.linkUrl) || httpUrl(info.srcUrl);
}

chrome.contextMenus.onClicked.addListener((info, tab) => {
  const url = targetUrl(info);
  const page = httpUrl(pageUrl(tab));
  switch (info.menuItemId) {
    case "catch-video": sendVideo(url || page, pageTitle(tab), false); break;
    case "catch-audio": sendVideo(url || page, pageTitle(tab), true); break;
    case "reupload-item": reuploadItem(info, tab); break;
    case "reupload-page":
    case "reupload-send": reuploadPage(tab, false); break;
    case "reupload-keep": reuploadPage(tab, true); break;
    case "open-folder": send({ action: "open-folder" }); break;
    case "catch-this": sendUrl(url || page, pageTitle(tab)); break;
    case "catch-all-links": scrape(tab, "links"); break;
    case "catch-all-images": scrape(tab, "images"); break;
    case "catch-all-videos": scrape(tab, "videos"); break;
    case "catch-all-files": scrapeFiles(tab); break;
    case "catch-selected": scrape(tab, "selected"); break;
    case "browser-download": {
      const burl = httpUrl(info.linkUrl);
      if (burl) {
        rememberBypass(burl);
        chrome.downloads.download({ url: burl }, () => {
          void chrome.runtime.lastError;
        });
      }
      break;
    }
    case "copy-page": copyUrl(pageUrl(tab)); break;
  }
});

chrome.commands.onCommand.addListener((command) => {
  if (command !== "catch-download" && command !== "reupload") return;
  chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    const tab = tabs[0];
    if (command === "reupload") return reuploadPage(tab, false);
    sendUrl(pageUrl(tab), pageTitle(tab));
  });
});

chrome.action.onClicked.addListener((tab) => {
  sendUrl(pageUrl(tab), pageTitle(tab));
});
