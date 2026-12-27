#!/usr/bin/env node
// The browser hand-off for Reupload in a real, headless Chromium: the unpacked
// extension, the real catch-host, a throwaway home, and local pages. Skipped
// when Chromium is missing. Build first: cargo build -p catch --bins
// Usage: node tests/extension.test.js
"use strict"

const assert = require("node:assert")
const { spawn, spawnSync } = require("node:child_process")
const fs = require("node:fs")
const http = require("node:http")
const os = require("node:os")
const path = require("node:path")

const root = path.join(__dirname, "..")
const chromium = ["chromium", "chromium-browser"].find(
  (name) => spawnSync("which", [name]).status === 0)
if (!chromium || typeof WebSocket === "undefined") {
  console.log("extension test: skipped (needs chromium and node 22+)")
  process.exit(0)
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const home = fs.mkdtempSync(path.join(os.tmpdir(), "catch-ext-"))
const profile = path.join(home, "profile")
const stateFile = path.join(home, "state/omarchy/catch/reupload.json")

const svg = "<svg xmlns='http://www.w3.org/2000/svg' width='600' height='600'><rect width='600' height='600'/></svg>"
let blocked = false
const server = http.createServer((req, res) => {
  const url = new URL(req.url, "http://x")
  const q = url.searchParams
  const html = (body) => { res.setHeader("Content-Type", "text/html"); res.end(`<title>Test page</title>${body}`) }
  if (q.get("s") === "list") {
    const pid = Number(q.get("pid") || 0)
    if (blocked && pid > 0) { res.statusCode = 403; return res.end("check") }
    const posts = [1, 2].map((n) =>
      `<a href="index.php?page=post&amp;s=view&amp;id=${pid + n}&amp;tags=x">p</a>`).join("")
    const pages = [0, 2, 4].map((n) =>
      `<a href="?page=post&amp;s=list&amp;tags=x&amp;pid=${n}">${n}</a>`).join("")
    return html(posts + pages + `<a href="index.php?page=post&amp;s=random">r</a>`)
  }
  // A feed: more posts appear when the reader reaches the end.
  if (url.pathname === "/r/feed") return html(`<div id="f"></div><a href="/r/other">o</a><script>
    let n = 0
    const more = () => { for (let i = 0; i < 3 && n < 9; i++) f.insertAdjacentHTML("beforeend",
      '<p style="height:900px"><a href="/gif/' + (++n) + '">g</a></p>') }
    more(); addEventListener("scroll", () => { if (innerHeight + scrollY > document.body.scrollHeight - 50) more() })
  </script>`)
  if (url.pathname === "/photo") return html(`<img src="/small.svg" width="50" height="50"><img src="/large.svg" width="600" height="600">`)
  if (url.pathname.endsWith(".svg")) { res.setHeader("Content-Type", "image/svg+xml"); return res.end(svg) }
  html("")
})

// A DevTools connection to one target.
async function connect(url) {
  const ws = new WebSocket(url)
  await new Promise((ok, bad) => { ws.onopen = ok; ws.onerror = bad })
  let next = 1
  const waiting = new Map()
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data)
    if (waiting.has(msg.id)) { waiting.get(msg.id)(msg); waiting.delete(msg.id) }
  }
  return {
    close: () => ws.close(),
    async run(expression) {
      const reply = await new Promise((ok) => {
        waiting.set(next, ok)
        ws.send(JSON.stringify({ id: next++, method: "Runtime.evaluate",
          params: { expression, awaitPromise: true, returnByValue: true } }))
      })
      assert.ok(!reply.result.exceptionDetails, JSON.stringify(reply.result.exceptionDetails))
      return reply.result.result.value
    }
  }
}

async function until(what, f, ms = 15000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    const v = await f()
    if (v) return v
    await sleep(100)
  }
  throw new Error(`timed out: ${what}`)
}

const jobs = () => fs.existsSync(stateFile) ? JSON.parse(fs.readFileSync(stateFile, "utf8")).jobs : []

async function main() {
  await new Promise((r) => server.listen(0, "127.0.0.1", r))
  const site = `http://127.0.0.1:${server.address().port}`
  const hosts = path.join(profile, "NativeMessagingHosts")
  fs.mkdirSync(hosts, { recursive: true })
  const key = JSON.parse(fs.readFileSync(path.join(root, "extensions/chromium-catch/manifest.json"))).key
  const id = require("node:crypto").createHash("sha256").update(Buffer.from(key, "base64")).digest("hex")
    .slice(0, 32).replace(/./g, (c) => String.fromCharCode(97 + parseInt(c, 16)))
  fs.writeFileSync(path.join(hosts, "io.github.tahadx.catch.json"), JSON.stringify({
    name: "io.github.tahadx.catch", description: "test", type: "stdio",
    path: path.join(root, "target/debug/catch-host"), allowed_origins: [`chrome-extension://${id}/`] }))

  const browser = spawn(chromium, ["--headless=new", "--no-first-run", "--disable-gpu",
    "--remote-debugging-port=0", "--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable",
    `--host-resolver-rules=MAP hardgif.com:80 127.0.0.1:${server.address().port}`, `--user-data-dir=${profile}`,
    `--load-extension=${path.join(root, "extensions/chromium-catch")}`, "about:blank"], {
    stdio: "ignore",
    env: { ...process.env, HOME: home, XDG_STATE_HOME: path.join(home, "state"),
      XDG_CONFIG_HOME: path.join(home, "config"), XDG_DOWNLOAD_DIR: path.join(home, "downloads"),
      CATCH_NO_SELF_CONFIGURE: "1", CATCH_REUPLOAD_NO_WORKER: "1" }
  })
  try {
    const portFile = path.join(profile, "DevToolsActivePort")
    const port = await until("browser", () =>
      fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").split("\n")[0])
    const targets = async () => (await fetch(`http://127.0.0.1:${port}/json`)).json()
    const worker = await until("extension", async () =>
      (await targets()).find((t) => t.type === "service_worker" && t.url.includes(id)))
    const ext = await connect(worker.webSocketDebuggerUrl)
    await ext.run("SCAN_LIMITS.pause = 20")

    const press = (address) => ext.run(`(async () => {
      const tab = await chrome.tabs.create({ url: ${JSON.stringify(address)} })
      while ((await chrome.tabs.get(tab.id)).status !== "complete") await new Promise((r) => setTimeout(r, 50))
      reuploadPage(await chrome.tabs.get(tab.id), false)
    })()`)

    await press(`${site}/photo`)
    const photo = await until("photo job", () => jobs().find((j) => j.source.endsWith("/photo")))
    assert.deepStrictEqual(photo.media, [`${site}/large.svg`])
    assert.strictEqual(photo.title, "Test page")
    assert.strictEqual(photo.send, true)

    const list = `${site}/index.php?page=post&s=list&tags=x`
    await press(list)
    const board = await until("list job", () => jobs().find((j) => j.source === list))
    assert.deepStrictEqual(board.items.map((i) => new URL(i.url).searchParams.get("id")).sort(),
      ["1", "2", "3", "4", "5", "6"], "every page, each post once")
    assert.strictEqual(board.status, "confirm")

    await press("http://hardgif.com/r/feed")
    const feed = await until("feed job", () => jobs().find((j) => j.source.endsWith("/r/feed")))
    assert.strictEqual(feed.items.length, 9, "scrolls to the end of the feed")
    assert.ok(feed.items.every((i) => /\/gif\/\d$/.test(i.url)))

    blocked = true
    const count = jobs().length
    await press(`${list}2`)
    const title = await until("blocked notice", async () => {
      const t = await ext.run("chrome.action.getTitle({})")
      return t.includes("check your browser") && t
    })
    assert.ok(title)
    assert.strictEqual(jobs().length, count, "a blocked list queues nothing")
    ext.close()
    console.log("extension test: ok")
  } finally {
    browser.kill()
    await new Promise((r) => browser.exitCode === null ? browser.once("exit", r) : r())
    server.close()
    server.closeAllConnections()
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
  }
}

main().catch((e) => { console.error(e); process.exitCode = 1 })
