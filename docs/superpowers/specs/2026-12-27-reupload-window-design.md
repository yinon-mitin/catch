# Reupload window: design

Status: approved on 2026-12-27.

## Why

The user reposts media from many websites into a private Telegram channel.
Today that is three separate jobs: save the file, run `tgvid`, delete the
original. It should be one key press on the page.

Catch itself is small and fast, and must stay that way. Reuploading therefore
gets its own window and its own queue instead of more controls in the panel.

## Goals

- One key press on a page: download, send to the channel, delete the original.
- Photos, videos, and GIFs arrive with a preview and play in the chat.
- Single posts, galleries, and whole profiles, from many sites.
- One window to watch the process and find what was already sent.

## Non-goals

- Changing how the Catch panel looks or works.
- Downloading DRM-protected media or solving site checks automatically.
- Reading browser cookies. The extension sends page and media addresses only.
- Deleting or editing posts in the channel.

It is a failure if an original is deleted before Telegram has confirmed the
post, if the same file is posted twice without asking, or if the ordinary Catch
panel becomes slower or busier.

## Approaches

1. **A window inside Catch, isolated from the panel (chosen).** One icon, one
   extension, one install. The window is loaded on first use and unloaded on
   close. The cost is more code in this repository.
2. **A separate plugin.** Cleaner boundary, but it needs its own icon or a
   cross-plugin call for the right-click, plus a second browser hand-off.
3. **Everything in the Catch panel.** Least new code, but it makes the panel
   the crowded tool the user does not want.

## What the user does

| Where | Left-click / main key | Right-click / second key |
| --- | --- | --- |
| Bar icon | Catch panel, as today | Reupload window |
| Extension icon | Send to Catch, as today | Menu with **Reupload to Telegram** |
| Page | Catch shortcut, as today | Reupload shortcut (suggested `Alt+Shift+U`) |

Right-click on the bar icon opens the download folder today. That moves to
middle-click; the folder button and the `o` key in the panel stay.

A single post starts at once. A gallery or profile first shows how many items
were found and how many are new, and waits for one confirmation.

The window also accepts a pasted link, with **Reupload** and **Only download**.

## The window

An ordinary application window that Hyprland can tile, move, and close.

    +--------------------------------------------------------------+
    | Reupload     [ paste a link                 ] [Reupload]  gear|
    +---------------+----------------------------------------------+
    | Queue      12 | author-name      84 / 180      [Pause] [Stop] |
    | On disk     3 | ~~~~~~~~~~~~~~~~~~~~------------------------- |
    | Sent      940 | [thumb] clip-01.mp4    sending       62%      |
    | Failed      1 | [thumb] photo-02.png   downloading   18%      |
    |               | [thumb] loop-03.gif    waiting                |
    +---------------+----------------------------------------------+
    | channel name             staging 1.2 GB      free 9.7 GB      |
    +--------------------------------------------------------------+

- **Queue:** jobs in progress. A gallery is one job that can be expanded.
- **On disk:** files downloaded without sending. Select, send, or delete.
- **Sent:** thumbnail, date, source page, and a link to the Telegram post.
  Originals are gone; only small thumbnails are kept.
- **Failed:** the reason in plain words and a retry button.

It uses the tokens and rules in `docs/design.md` and is fully usable from the
keyboard.

## How it works

    extension -> catch-host -> reupload queue -> worker
                                                  |- resolve
                                                  |- download
                                                  |- prepare and send (tgvid)
                                                  `- record, then delete

- **Isolation.** QML lives in `reupload/`, Rust in
  `crates/catch/src/reupload/`, state in `reupload.json`. The ordinary queue
  and `state.json` are not touched.
- **Worker.** `catch reupload run` holds a lock, so only one runs. It continues
  with the window closed and picks up unfinished work after a restart.
- **Resolve**, in order: `gallery-dl`, `yt-dlp`, then the largest media the
  extension found on the page. Listings that only work in a browser are read
  by the extension, page by page with pauses. A site check stops the scan until
  the user passes it.
- **Send.** A new non-interactive `tgvid push` takes a list of files and prints
  JSON progress and message ids. Telegram logic stays in `tgvid`; Catch stores
  only the path to it. Keys and the session never leave the `tgvid` folder.

## Rules

- **Delete** only after a message id has been received and written to history.
- **Interrupted send.** If it is unknown whether a post went through, the item
  asks the user instead of sending again.
- **Duplicates** are recognised by source post and by file checksum. A single
  repeated post asks; repeated items in a gallery are skipped and counted.
- **Batches.** Downloads pause when staged files exceed 3 GB or free space
  falls below 3 GB, and continue as files are sent and deleted.
- **Preview.** GIFs become silent MP4 animations. Photos Telegram would refuse
  or send as documents get a smaller copy. Videos are remuxed when possible and
  converted to H.264 otherwise.
- **Too large.** Files over the account's Telegram limit stay on disk, marked.
- **Albums.** Gallery photos and videos go out in tens. Animations go alone,
  because Telegram does not mix them into albums.
- **Caption** is empty by default; a setting adds the source link.
- **Rate limits.** One sender, with the waits Telegram asks for.

Staged files live in `<download folder>/.reupload/<job>/`. Files downloaded
without sending go to `<download folder>/Reupload/<title>/`.

## Stages

Each stage is usable on its own and ends with tests, documentation, and a pull
request.

1. **Single posts.** Shortcut, menu, window with all four sections, worker,
   `tgvid push`, history, safe delete.
2. **Galleries and profiles.** Confirmation, batches, albums, duplicates,
   booru-style listings read through the extension.
3. **Endless feeds** and rules for more sites.

## Tests

- Worker tests use a throwaway `HOME`, a local HTTP server, and a fake `tgvid`:
  success, failed send, crash during send, duplicate, low disk space.
- `tgvid push` tests use generated media and a fake Telegram client.
- One real run per stage against the channel, with the user's go-ahead.

## Documentation and commits

- Work happens on `feat/reupload-window` in small commits, one idea each. Source
  is committed before the rebuilt `bin/dist`.
- New guide `docs/reupload.md`; updates to the README, reference, browser
  support, design, and development guides, and to the manifest description.
- `tgvid`: README and guide in both languages.
- Screenshots use neutral demo media, never the real channel or its contents.

## Left to the builder

Exact spacing and motion within the design system, JSON field names, internal
module split, and conversion quality settings.
