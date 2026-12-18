# Why Diurnal

I wanted to read my RSS feeds in the terminal instead of opening a browser. I tried about a dozen terminal readers and couldn’t find one that made a whole article easy to read. I wanted something simple, good-looking and easy to read. So I built Diurnal.

## What shaped the reader

- **Start with the story.** A headline, a picture and a short preview help you decide what to open. Press **Enter** to start reading the feed text immediately. For a short excerpt, **f** asks Diurnal to extract the article from the publisher’s page. If that fails, **b** opens the link in your browser.
- **Keep reading and saving separate.** Opening an article marks it read. Press **s** to keep it in [Saved](docs/guide.md#save-for-later). One list covers both favorites and reading later. At 200 stories, a configurable reminder offers to show the oldest. Diurnal never removes stars automatically.
- **Keep the library local.** Diurnal fetches feeds directly and stores subscriptions, feed text, stars and read marks in SQLite. You can read downloaded feed text offline and take your subscriptions to another reader with OPML.
- **Use the terminal’s graphics support.** Diurnal tries Kitty graphics, then Sixel, then colored half blocks. [Image settings](docs/settings.md#images-and-layout) let you turn pictures off.

## Implementation

Diurnal started with prototypes in Go and Rust. Rust’s Ratatui and ratatui-image libraries made it easier to display pictures alongside text in a terminal. The reader focuses on subscriptions and reading. Search, rules and account sync are outside its current scope.

[Back to Diurnal](README.md) · [Development](docs/development.md)
