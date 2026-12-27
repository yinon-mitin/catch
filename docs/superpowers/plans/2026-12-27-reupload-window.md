# Reupload window: implementation plan

**Goal:** One key press on a page downloads the media, sends it to a private
Telegram channel, and deletes the original, with a window to watch it.

**Spec:** `docs/superpowers/specs/2026-12-27-reupload-window-design.md`

**Architecture:** A separate queue file and worker (`catch reupload run`) beside
the ordinary download queue. `tgvid push` owns everything about Telegram. A lazily
loaded QML window reads the queue file and calls the CLI.

**Execution:** inline, task by task, tests first where there is behaviour.

## Constraints

- An original is deleted only after its message id is in the history file.
- A post whose outcome is unknown is never sent again without asking.
- `state.json` and the ordinary panel are not touched.
- URLs go over stdin, never argv. Cookies are never read.
- Staging limit 3 GB, free-space floor 3 GB, albums of at most 10.

## Files

| File | Responsibility |
| --- | --- |
| `crates/catch/src/reupload/mod.rs` | CLI actions and accepting requests |
| `crates/catch/src/reupload/store.rs` | `reupload.json`, history, locking |
| `crates/catch/src/reupload/resolve.rs` | Page address to a list of items |
| `crates/catch/src/reupload/fetch.rs` | One item to files on disk |
| `crates/catch/src/reupload/worker.rs` | Download and send loops, disk limit |
| `crates/catch/tests/reupload.rs` | End-to-end tests with fake tools |
| `reupload/ReuploadWindow.qml`, `Reupload.js`, `i18n/` | The window |
| `extensions/*/background-3.js` | Shortcut, menu, page and listing scan |

## Tasks

- [ ] **1. `tgvid push`.** `push --json [--caption TEXT] FILE...` prints JSON
  lines: `ready`, `progress`, `sent` (file, message_id, link), `failed`,
  `unsure`. Tests: GIF becomes an animation, large photo is reduced, WebM is
  converted, albums of ten, lost connection while publishing gives `unsure`.
- [ ] **2. Queue, resolve, fetch, worker.** Tests: single file kept; album from
  `gallery-dl`; send deletes the original; failed send keeps it; crash while
  sending asks; repeated link asks; repeated gallery item is skipped; low disk
  pauses; an HTML answer is not saved as media.
- [ ] **3. Browser hand-off.** Native message `reupload`; shortcut
  `Alt+Shift+U`; menu on the page, link, media, and extension icon; listing scan
  for booru pages and endless feeds. Tests run the collectors on small pages.
- [ ] **4. Window.** Right-click opens it, middle-click opens the folder.
  Checked by rendering it with example data in both languages.
- [ ] **5. Documentation and binaries.** `docs/reupload.md`, README, reference,
  browsers, design, development, manifest; then `bin/refresh-dist`.
- [ ] **6. Real downloads.** Single posts and albums with **Only download**.
  Nothing is sent to Telegram.
