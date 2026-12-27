.pragma library

// Pure helpers for the Reupload window: queue file in, rows out.

function parse(text) {
  var empty = { jobs: [], config: {}, channel: "" }
  try {
    var s = JSON.parse(text)
    if (!s || !Array.isArray(s.jobs)) return empty
    return { jobs: s.jobs, config: s.config || {}, channel: String(s.channel || "") }
  } catch (e) {
    return empty
  }
}

// One sent file per line, newest last in the file and first here.
function parseHistory(text) {
  var out = []
  var lines = String(text || "").split("\n")
  for (var i = lines.length - 1; i >= 0; i--) {
    if (lines[i] === "") continue
    try { out.push(JSON.parse(lines[i])) } catch (e) {}
  }
  return out
}

function parseChannels(text) {
  try {
    var list = JSON.parse(text)
    return Array.isArray(list) ? list.filter(function (c) { return c && c.id }) : []
  } catch (e) {
    return []
  }
}

function channelTitle(channels, id) {
  for (var i = 0; i < channels.length; i++) if (String(channels[i].id) === id) return String(channels[i].title || id)
  return ""
}

// tgvid's own channel first; the chosen one is there before the list is.
function channelOptions(channels, config, own) {
  var out = [{ value: "", label: own }]
  var chosen = config.channel || ""
  if (chosen !== "" && channelTitle(channels, chosen) === "")
    out.push({ value: chosen, label: config.channel_title || chosen })
  return out.concat(channels.map(function (c) { return { value: String(c.id), label: String(c.title || c.id) } }))
}

function isLink(text) {
  return /^https?:\/\/\S+$/i.test(String(text || "").trim())
}

function host(url) {
  var m = /^https?:\/\/(?:www\.)?([^\/?#:]+)/i.exec(String(url || ""))
  return m ? m[1] : ""
}

function matches(needle, fields) {
  var n = String(needle || "").trim().toLowerCase()
  if (n === "") return true
  for (var i = 0; i < fields.length; i++)
    if (String(fields[i] || "").toLowerCase().indexOf(n) >= 0) return true
  return false
}

function needsAttention(item) {
  return item.status === "error" || item.status === "unsure"
}

// Items that have nothing left to do, whatever the outcome.
function finished(job) {
  return (job.items || []).filter(function (i) {
    return ["sent", "kept", "duplicate", "error", "unsure"].indexOf(i.status) >= 0
  }).length
}

function fraction(row) {
  return row.total > 0 ? Math.max(0, Math.min(1, row.bytes / row.total)) : 0
}

function jobFraction(job) {
  var items = job.items || []
  if (items.length === 0) return 0
  var sum = finished(job)
  for (var i = 0; i < items.length; i++) {
    // Downloading is the first half of an item's way, sending the second.
    var part = fraction(items[i])
    if (items[i].status === "downloading") sum += job.send ? part / 2 : part
    else if (items[i].status === "ready") sum += 0.5
    else if (items[i].status === "sending") sum += 0.5 + part / 2
  }
  return Math.min(1, sum / items.length)
}

var SECTIONS = ["queue", "disk", "sent", "failed"]

function sectionOf(job) {
  if (job.status === "error") return "failed"
  if (job.status === "done") return job.send ? "" : "disk"
  return "queue"
}

function counts(jobs, history) {
  var n = { queue: 0, disk: 0, sent: history.length, failed: 0 }
  for (var i = 0; i < jobs.length; i++) {
    var s = sectionOf(jobs[i])
    if (s === "failed") n.failed += Math.max(1, (jobs[i].items || []).filter(needsAttention).length)
    else if (s === "disk") n.disk += jobs[i].items.length
    else if (s === "queue") n.queue += Math.max(1, (jobs[i].items || []).length)
  }
  return n
}

function itemRow(job, item) {
  return {
    key: job.id + "/" + item.id, kind: "item", job: job.id, item: item.id,
    title: item.name || item.url, page: item.page || job.source, status: item.status,
    error: item.error || "", bytes: item.bytes || 0, total: item.total || 0,
    thumb: item.thumb || "", link: item.link || "", send: job.send,
    path: item.files && item.files.length > 0 ? item.files[0].path : "", nested: true
  }
}

function jobRow(job) {
  var items = job.items || []
  return {
    key: job.id, kind: "job", job: job.id, item: "", title: job.title || job.source,
    page: job.source, status: job.status, question: job.question || "", error: job.error || "",
    count: items.length, done: finished(job), found: job.found || 0, known: job.known || 0,
    fraction: jobFraction(job), send: job.send, nested: false, thumb: "", link: "", path: ""
  }
}

// A job with one item is one row; a gallery is a row that opens.
function rows(section, jobs, history, open, needle, limit) {
  var out = []
  if (section === "sent") {
    for (var h = 0; h < history.length && out.length < limit; h++) {
      var e = history[h]
      if (!matches(needle, [e.name, e.page])) continue
      out.push({
        key: "h" + (history.length - h), kind: "sent", job: "", item: "", title: e.name || e.page,
        page: e.page || "", status: "sent", error: "", at: e.at || 0, total: e.bytes || 0, bytes: 0,
        thumb: e.thumb || "", link: e.link || "", path: "", nested: false, send: true
      })
    }
    return out
  }
  for (var i = 0; i < jobs.length; i++) {
    var job = jobs[i]
    if (sectionOf(job) !== section) continue
    var items = job.items || []
    if (section === "failed") items = items.filter(needsAttention)
    var hit = matches(needle, [job.title, job.source])
    var shown = hit ? items : items.filter(function (it) { return matches(needle, [it.name]) })
    if (!hit && shown.length === 0) continue
    if ((job.items || []).length === 1) {
      var one = itemRow(job, job.items[0])
      one.nested = false
      one.status = job.status === "active" || job.status === "error" || job.status === "done"
        ? one.status : job.status
      one.question = job.question || ""
      one.found = job.found || 0
      one.known = job.known || 0
      if (one.question === "partial") one.item = "" // the question is about the list
      one.error = one.error || job.error || ""
      out.push(one)
      continue
    }
    var head = jobRow(job)
    head.open = open[job.id] === true || (!hit && shown.length > 0)
    out.push(head)
    if (head.open) for (var k = 0; k < shown.length && k < limit; k++) out.push(itemRow(job, shown[k]))
  }
  return out
}

// What the user can do with a row, most likely first.
function actions(row) {
  if (row.kind === "sent") return row.link ? ["open"] : []
  switch (row.status) {
    case "confirm": return row.nested ? []
      : row.question === "partial" ? ["retry", "confirm", "remove"] : ["confirm", "remove"]
    case "resolving": return ["remove"]
    case "active": return ["pause", "stop"]
    case "paused":
    case "stopped": return row.nested ? [] : ["resume", "remove"]
    case "unsure": return ["settle", "retry"].concat(row.nested ? [] : ["remove"])
    case "error": return ["retry"].concat(row.nested ? [] : ["remove"])
    case "kept": return ["send", "file"].concat(row.nested ? [] : ["remove"])
    case "done": return ["send", "remove"]
    case "sent": return row.link ? ["open"] : []
    case "waiting":
    case "downloading":
    case "ready":
    case "sending": return row.nested ? [] : ["pause", "stop"]
  }
  return []
}

function argv(action, row) {
  var both = row.item !== "" ? [row.job, row.item] : [row.job]
  switch (action) {
    case "retry":
    case "send":
    case "settle": return [action].concat(both)
    case "remove": return row.status === "kept" || row.status === "done"
      ? ["remove", "--files", row.job] : ["remove", row.job]
  }
  return [action, row.job]
}

function size(bytes) {
  var n = Number(bytes) || 0
  var units = ["B", "KB", "MB", "GB", "TB"]
  var u = 0
  while (n >= 1000 && u < units.length - 1) { n /= 1000; u++ }
  return { value: n, decimals: u > 0 && n < 100 ? 1 : 0, unit: units[u] }
}
