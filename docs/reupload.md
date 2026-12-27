# Reupload

Reupload takes the photos, videos, and GIFs behind a web page, sends them to
your private Telegram channel, and deletes the originals. It has its own window
and queue; the Catch panel stays a download manager.

![The Reupload window](../assets/reupload.png)

## Set up

1. Install the tools: `omarchy pkg add yt-dlp ffmpeg`, and
   [gallery-dl](https://github.com/mikf/gallery-dl) so that `gallery-dl` is on
   your `PATH` or in `~/.local/bin`. Without gallery-dl, galleries and many
   sites do not work.
2. Get `tgvid.py` with its `push` command, fill in its `.env`, and log in once
   with `./tgvid.py ui <folder>`. Your keys and session stay in its folder.
3. Right-click the Catch icon, open the settings (gear), and enter the path to
   `tgvid.py`. Under **Send to**, pick one of the channels you can post to; until
   then the channel from tgvid's `.env` is used.
4. Reload the browser extension once, and check its shortcut. See
   [browser support](browsers.md#reupload).

## Use

| Where | What |
| --- | --- |
| `Alt+Shift+U` on a page | Download, send, delete |
| Right-click the extension icon | The same, or **Only download with Reupload** |
| **Catch** menu on a link, picture, or video | Reupload that one thing |
| Right-click the Catch bar icon | The Reupload window |
| A link pasted into the window | **Reupload** or **Only download** |

A single post starts at once. A gallery, profile, or list first shows how many
items it has and how many are new, and waits for **Start**. Repeated items are
skipped; a single post that was sent before asks. If the site breaks off in the
middle of a list, the window says so and offers to read it again.

Files from **Only download** go to `Reupload/<title>/` in the download folder
and are listed under **On disk**, where you can send or delete them.

### Stop and pause

Both end the download or the upload within a second or two. **Pause** keeps
finished files that wait to be sent; **Stop** deletes them, and **Resume**
downloads them again. A post that Telegram is publishing at that moment still
goes out, because cutting it off would leave nobody sure whether it exists.

### Channels

A new channel applies to everything not sent yet, including the rest of a
gallery under way. Each channel has its own history: what one has already can
be sent to another without a question.

### Keys in the window

`j`/`k` move, `h`/`l` or `1`–`4` change the section, `enter` does the first
action, `/` goes to the field, `p` pauses or resumes, `r` tries again, `s` sends
a downloaded file, `x` stops or removes, `esc` closes.

## What it can read

In this order: sites gallery-dl knows, sites yt-dlp knows, the largest photo or
video you see on the page, the page's own description of its media, and
yt-dlp's guess.

Lists are read by the extension, in your browser, page by page with pauses, on
boards running Gelbooru and on HardGIF (up to 200 posts of its endless feed).
If a site asks to check your browser, the extension stops and says so: pass the
check and start again. Nothing bypasses such checks, and cookies are never read,
so media that only your account can see does not work. Neither does DRM.

## What happens to the files

- An original is deleted only after Telegram has returned the message and the
  history is on disk.
- If the connection breaks while a post is being published, nobody knows
  whether it exists. The item waits under **Problems**: look in the channel,
  then choose **It is in the channel** or **Try again**.
- GIFs become silent animations, photos over 10 MB get a smaller copy, and
  videos are repaired or converted if Telegram could not play them. This
  happens to copies, by `tgvid`.
- Photos and videos go out in albums of up to 10, animations one by one.
- Downloads pause while 3 GB wait to be sent, or when less than 3 GB is free.
- Catch's bandwidth limit does not apply to Reupload.

The work continues when the window is closed, and after a restart of the shell.

## Commands

```bash
catch reupload add <url> [--keep]     # --keep only downloads
catch reupload list                   # the queue as JSON
catch reupload confirm <job>          # start a gallery, or send again
catch reupload pause|resume|stop <job>
catch reupload retry <job> [item]
catch reupload settle <job> <item>    # an uncertain post is in the channel
catch reupload send <job> [item]      # send downloaded files
catch reupload remove <job> [--files] # --files also deletes downloaded files
catch reupload channels               # channels you can post to, as JSON
catch reupload config [--tgvid <path>] [--caption-source on|off]
                      [--channel <id> --channel-title <name>]
```

`catch reupload add -` reads the address from standard input.

The history and thumbnails are private to your user account. To forget what was
sent, delete `reupload-history.jsonl` and `reupload-thumbs/` in
`~/.local/state/omarchy/catch/`.
