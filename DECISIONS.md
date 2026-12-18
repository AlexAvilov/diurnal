# Decisions

Short record of what was looked at and decided on 14–18 December 2026. The research reports and mockups behind these were deleted once the decisions were made.

## What we are building
A standalone terminal RSS reader (Diurnal, command `diurnal`) for one habit: open it, scan headlines, read an article here and there. It fetches feeds itself and stores them locally.

## Looked at and decided against
- **A client for a hosted feed service.** Dropped early: a standalone reader was wanted, not a service or its features.
- **Using an existing terminal reader.** About fourteen were surveyed (eilmeldung, feedr, Brochure, newsraft, newsboat, bulletty, nom and others). None combined a feed tree, a list with a thumbnail on every row, and a full illustrated article in the terminal.
- **Forking one** (eilmeldung or Brochure were the closest). Rejected: we keep our own visual design and are not bound by another project's choices.
- **Go (Bubble Tea).** The same interface mockup was built in Go and in Rust. Go needed hand-written terminal image handling: about 2,350 lines against 905, 192 MB peak memory against 30 MB, and slower first screen and key response. Go built faster. Rust won on the visual side.
- **A pop-up preview** between the list and the article. Dropped: a row opens the article directly.
- **Search, rules, sync.** Out of scope.

## Decided
- **Saved** combines favorites and reading later in one local list. A configurable reminder at 200 stories offers to review the oldest. Diurnal never removes stars automatically.
- **Stack:** Rust, ratatui, ratatui-image, SQLite.
- **Layout:** left feed tree (loose feeds, collapsible folders, unread counts, bold when unread, red when a feed is broken); main list of rows with thumbnail, title, feed name, two-line snippet, age; selected row outlined, read titles dimmed.
- **Article view:** opens at once with the feed's own content. "Read more" fetches the publisher page and shows the full article with inline images in the same view. Manual for now; a per-feed "always load full article" setting may come later. A key opens the browser as fallback.
- **Terminal graphics** — Diurnal prefers Kitty graphics, then Sixel, then colored half blocks. See [supported terminals and tmux settings](docs/settings.md#images-and-layout).
- **Name:** Diurnal, an old word for a daily newsbook. `simplerss` was rejected because a paid web product, a browser extension and a .NET library already use it; `courant` because two active tools already install that command and a feed reader of that name exists.
