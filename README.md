# Diurnal

*diurnal: an old word for a daily newsbook*

A standalone terminal reader for RSS, Atom and JSON Feed. Launch from the project root in Ghostty.

```sh
./run.sh
./run.sh --import "$HOME/Downloads/subscriptions.opml"
./run.sh --add https://feeds.bbci.co.uk/news/rss.xml
```

The first run builds the `diurnal` release binary with Cargo. This Linux build uses the system GIO development libraries for the desktop browser action, a C compiler for bundled SQLite, and pkg-config. The launcher looks for Cargo on PATH and in `~/.cargo/bin`.

## Start reading

Press **i** and paste the path to an OPML export, or **a** and paste a direct feed URL. Press Enter to confirm. Nested folders and repeated folder memberships are preserved. Every URL has one shared read state, including feeds listed in several folders. Reimporting merges subscriptions. The file supplies subscriptions only. Diurnal starts newly discovered articles as unread.

| Keys | Action |
| --- | --- |
| Tab, h/l, left/right | Switch between feeds and headlines |
| j/k, down/up, wheel | Move the selection or scroll the article |
| Home, End, PgUp, PgDn | Jump to the ends or move eight rows |
| Enter or click | Expand a folder, select a feed or open a story and mark it read |
| u | Toggle unread and all articles |
| m then y | Mark the current section read and focus it in the feed tree. Newsfeed covers every feed |
| r | Refresh all subscriptions in the background |
| f, Enter, or click Read more | Fetch and extract the publisher page in the open article |
| n/p | Next or previous article |
| b | Open the article URL in the default desktop browser |
| Esc | Return to headlines or cancel a prompt |
| F2 | Show the image mode and previous application frame time |
| q | Quit |

Opening a story shows saved feed text immediately. Images load separately. Only Read more requests the publisher page for extraction. If a page requires scripts, login or a subscription, extraction may fail. The feed text remains available. Esc returns directly to the list. In unread mode the open set remains navigable until you return.

## Refresh and storage

Close the previous version before starting Diurnal for the first time. Diurnal moves the existing library and image cache once and reports the move on startup. Each folder moves only if its new location is absent.

On launch Diurnal displays the local library and refreshes feeds that are due. It checks for due feeds each minute, normally allowing at least 15 minutes between requests. It uses ETag and Last-Modified when available and respects publisher cache intervals and Retry-After. A red feed has a refresh error. Select it for details. Run `./run.sh --refresh-only` to refresh once and exit, optionally combined with `--add` or `--import`.

- SQLite lives in `$XDG_DATA_HOME/diurnal/diurnal.sqlite3`, normally `~/.local/share/diurnal/diurnal.sqlite3`. Articles and read marks persist. Full publisher extractions are temporary.
- Image files live in `$XDG_CACHE_HOME/diurnal/images`, normally `~/.cache/diurnal/images`. Files expire after seven days. Visible images may contact their hosts. Use OPML from a source you trust.
- Network safety: content from a public feed can never make Diurnal contact loopback, private or link-local addresses, including through DNS or redirects. A feed you subscribe to on your own machine or network works, but its images and articles load only from that same host. System proxy settings are ignored so that address checks stay inside the reader.
- Direct Ghostty uses Kitty graphics. Inside tmux, Kitty graphics require a detected Ghostty or Kitty client with passthrough already enabled. Otherwise Diurnal uses colored half blocks. Below 72 columns, Tab switches between full-width panels.

Run the tests from the project root with `cargo test --locked --release`. The tests use temporary databases and a loopback HTTP server.
