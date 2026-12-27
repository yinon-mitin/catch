#!/usr/bin/env node
// Pure helpers and catalogs of the Reupload window. Usage: node tests/reupload.test.js
"use strict"

const assert = require("node:assert")
const fs = require("node:fs")
const path = require("node:path")

const dir = path.join(__dirname, "..", "reupload")
const src = fs.readFileSync(path.join(dir, "Reupload.js"), "utf8").replace(/^\.pragma library\s*$/m, "")
const R = new Function(src + "\nreturn { parse, parseHistory, isLink, host, rows, counts, actions, argv, parseChannels, channelTitle, channelOptions, jobFraction, size, SECTIONS }")()

const item = (id, status, more) => Object.assign({ id, name: id + ".jpg", url: "https://a/" + id, status, files: [] }, more)
const single = { id: "s", source: "https://www.site.test/p", title: "One", status: "active", send: true, items: [item("1", "sending", { bytes: 5, total: 10 })] }
const album = { id: "a", source: "https://site.test/g", title: "Trip", status: "error", send: true, items: [item("1", "sent"), item("2", "error", { error: "no" }), item("3", "unsure")] }
const kept = { id: "k", source: "https://site.test/k", title: "Kept", status: "done", send: false, items: [item("1", "kept")] }
const jobs = [single, album, kept]

// Damaged or missing files show an empty window, not an exception.
assert.deepStrictEqual(R.parse("{oops").jobs, [])
assert.deepStrictEqual(R.parse("").jobs, [])
assert.deepStrictEqual(R.parseHistory('{"name":"a"}\n{bro\n{"name":"b"}\n').map((e) => e.name), ["b", "a"])

assert.ok(R.isLink(" https://a.test/x "))
assert.ok(!R.isLink("javascript:alert(1)") && !R.isLink("https://a b") && !R.isLink("cats"))
assert.strictEqual(R.host("https://www.site.test:80/x"), "site.test")

assert.deepStrictEqual(R.counts(jobs, [1, 2]), { queue: 1, disk: 1, sent: 2, failed: 2 })
assert.strictEqual(R.jobFraction(single), 0.75)

const rows = (section, open, needle) => R.rows(section, jobs, [], open || {}, needle || "", 100)
assert.deepStrictEqual(rows("queue").map((r) => [r.key, r.status, r.nested]), [["s/1", "sending", false]])
assert.strictEqual(rows("failed").length, 1)
assert.deepStrictEqual(rows("failed", { a: true }).map((r) => r.status), ["error", "error", "unsure"])
assert.deepStrictEqual(rows("queue", {}, "trip"), [])

// An unknown outcome is never repeated by the row of the whole gallery.
const [head, failed, unsure] = rows("failed", { a: true })
assert.deepStrictEqual(R.argv("retry", head), ["retry", "a"])
assert.deepStrictEqual(R.argv("retry", failed), ["retry", "a", "2"])
assert.strictEqual(R.actions(unsure)[0], "settle")

// Only files the user kept are named for deletion.
const [disk] = rows("disk")
assert.deepStrictEqual(R.argv("remove", disk), ["remove", "--files", "k"])
assert.deepStrictEqual(R.argv("remove", head), ["remove", "a"])

const channels = R.parseChannels('[{"id":"-1001","title":"One"},{"title":"no id"}]')
assert.deepStrictEqual(R.parseChannels("oops"), [])
assert.strictEqual(R.channelTitle(channels, "-1001"), "One")
assert.deepStrictEqual(R.channelOptions(channels, {}, "own").map((o) => o.value), ["", "-1001"])
// A chosen channel stays visible while the list is loading, and is not doubled after.
assert.deepStrictEqual(R.channelOptions([], { channel: "-1001", channel_title: "One" }, "own")[1], { value: "-1001", label: "One" })
assert.strictEqual(R.channelOptions(channels, { channel: "-1001" }, "own").length, 2)

// Both languages say the same things, and every action and status has a name.
const read = (n) => JSON.parse(fs.readFileSync(path.join(dir, "i18n", n + ".json"), "utf8"))
const [en, ru] = [read("en"), read("ru")]
for (const key of Object.keys(en)) {
  assert.ok(ru[key], `ru.json lacks ${key}`)
  assert.strictEqual((en[key].match(/%\d/g) || []).length, (ru[key].match(/%\d/g) || []).length, key)
}
for (const s of ["resolving", "confirm", "active", "paused", "stopped", "error", "done", "waiting", "downloading", "ready", "sending", "sent", "kept", "duplicate", "unsure"]) {
  assert.ok(en["status." + s], s)
  for (const a of R.actions({ kind: "item", status: s, nested: false, link: "x" })) assert.ok(en["action." + a], a)
}
// A translated error must still be one the backend can say.
const rust = fs.readdirSync(path.join(dir, "../crates/catch/src/reupload"))
  .map((f) => fs.readFileSync(path.join(dir, "../crates/catch/src/reupload", f), "utf8")).join("")
for (const key of Object.keys(ru).filter((k) => k.startsWith("error:")))
  assert.ok(rust.includes(key.slice(6)), `the backend no longer says: ${key.slice(6)}`)
console.log("reupload helpers: ok")
