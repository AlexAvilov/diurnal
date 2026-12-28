# Settings and storage

On first interactive launch, Diurnal contacts the five [starter feeds](../starter-feeds.opml) unless you supply your own subscriptions or already have a library. It connects directly, ignoring system proxies. As you browse, image requests can reach other hosts. See [network and privacy](#network-and-privacy).

Diurnal creates [config.toml](../config.example.toml) on the first interactive launch. It lives in `~/.config/diurnal/` by default. Edit it and restart the reader. All settings are optional.

```toml
auto_update = true
unread_only = false
saved_reminder = 200
preview_lines = 10
images = true
animate_gifs = true
```

- Set `auto_update = false` to disable automatic checks and downloads. You can still press **F5** while browsing or run `diurnal update`. [Built-in updates](install.md#update-or-remove) apply to release installer copies.
- `unread_only` starts your feeds with the unread filter enabled when set to `true`. [Saved](guide.md#save-for-later) starts with all stories.
- `saved_reminder` sets how many stories trigger a reminder inside Saved. Set it to `500` to wait until 500 stories or `0` to turn it off. The reminder never blocks a save or deletes a story.
- Set `images = false` to read without pictures, feed icons or image requests.
- Set `animate_gifs = false` to keep GIFs still while reading.
- `preview_lines` reserves room for this many lines of feed text when sizing the lead image. Choose a positive number. In a short window the image may move below the text. Scroll to see the rest of the story.

Use `diurnal -c ~/reading.toml` or `diurnal --config ~/reading.toml` to load another file. It must already exist. Your feeds, sidebar order and read state stay in the same library.

## Images and layout

Diurnal uses **Kitty graphics** in iTerm2, Ghostty, Kitty and Rex, and **Sixel** in foot and Sixel-enabled XTerm. Press **F2** to see the mode. At 55 columns or wider it also shows draw time.

With Kitty graphics or Sixel, one visible GIF plays at a time in an open story, at up to 15 frames per second. Diurnal skips frames in fast animations and gives your keystrokes priority on slow connections. When a GIF finishes, its last frame stays visible and the next GIF can play. Scrolling it out of view stops playback. Thumbnails, half blocks and GIFs above four megapixels show a still frame.

Full articles can include up to 80 pictures. Diurnal requests them as they come into view. Filtering catches common ads and tracking pixels, but a publisher can serve both ads and photos from the same place. For no image requests, use `images = false`.

Diurnal recognizes Ghostty, Kitty and Rex immediately. In other direct terminals it checks once at startup, waiting up to 100 ms. It prefers Kitty graphics with Unicode placeholders, then Sixel with a known cell size. Otherwise it uses colored half blocks.

We tested both protocols in iTerm2 3.7.10. To try Sixel there, set `image_protocol = "sixel"` in `config.toml` and restart Diurnal. Other choices are `"kitty"` and `"halfblocks"`. Remove the line to restore automatic detection.

Inside tmux, Kitty graphics require passthrough already enabled and either a recognized client or an explicit `image_protocol = "kitty"` setting. Diurnal leaves tmux settings alone. Sixel is disabled inside tmux. GNU Screen uses colored half blocks.

Below 72 columns, **Tab** switches between full-width panels. The minimum window size is 34 columns by 12 rows.

## Refresh

You can open the same library in two windows or run a separate refresh. Each window keeps its own view and may show older stars and read marks until it reloads the library. If another window trims an old story, opening it returns you to the updated list.

Diurnal opens your local library immediately, then refreshes feeds that are due. Each minute it checks whether another refresh is due, normally allowing at least 15 minutes between requests. Diurnal uses ETag and Last-Modified when available. It caps publisher cache intervals, feed TTL and Retry-After at 24 hours.

Press **r** to request a refresh. Run `diurnal --refresh-only` to refresh once and exit. You can combine it with `--add` or `--import`. Both manual options check feeds before the next scheduled refresh but still honor Retry-After. The refresh summary shows how many feeds are on hold and when the first can retry. Select a feed marked in red to see its error.

Diurnal rejects a refresh with more than 5,000 entries or one that would leave a feed with more than 10,000 unread stories. It keeps all existing stories and reports the error on the feed. For an unread backlog, mark some stories read and press **r** to try again.

## Local files

| File | Default location | Base directory override |
| --- | --- | --- |
| Settings | `~/.config/diurnal/config.toml` | `XDG_CONFIG_HOME` |
| SQLite library | `~/.local/share/diurnal/diurnal.sqlite3` | `XDG_DATA_HOME` |
| Image cache | `~/.cache/diurnal/images/` | `XDG_CACHE_HOME` |

Use absolute paths for the XDG variables. Diurnal restricts the database and SQLite side files to the owner. Use regular files for them. To relocate the library, point `XDG_DATA_HOME` at the new location or link the parent directory.

On normal exit Diurnal keeps every starred or unread story, plus the 500 most recent unstarred read stories per feed. For older unstarred read stories it keeps the feed and a hashed article ID so repeated entries stay read. Diurnal loads headline details near the selection. Full articles fetched with **Read more** are temporary. It keeps up to 2 MiB of recent article text and always keeps the current story open.

Close older versions of Diurnal before using Saved. Versions without this feature can discard starred stories during history cleanup.

Images expire after seven days. When the cache exceeds 256 MiB, Diurnal removes the oldest images first.

## Network and privacy

With automatic updates enabled, release installer copies contact GitHub up to once a day while the reader is open and download newer releases from GitHub’s asset servers. Running `--refresh-only` or exporting OPML never triggers an update.

Diurnal contacts feed publishers during refresh. **Read more** requests the linked page from the publisher. Pressing **b** sends the URL to your browser, which uses its own network settings.

Only import OPML files you trust. Diurnal skips local addresses in OPML. For public feeds, Diurnal checks resolved addresses before connecting and checks redirect destinations again. It blocks redirects from HTTPS to HTTP and skips insecure HTTP links and images from HTTPS feeds.

To subscribe to a local feed, use **a** or `--add` with a local IP address, `localhost` or a `.local` name. For a private server with an ordinary DNS name, use `diurnal --add-local https://news.example.org/feed`. This grants that subscription local access. If an earlier build inferred local access for an ordinary hostname from DNS, add that URL again with `--add-local` to confirm it. OPML exports contain URLs only and cannot grant this permission. Local feeds can only load articles and pictures from the same scheme, host and port. Starred stories from a removed feed keep that permission and the same restrictions.

[Reader guide](guide.md) · [Back to Diurnal](../README.md)
