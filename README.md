# Diurnal

**Read your feeds in the terminal, pictures and all.**

Diurnal is a simple RSS reader for macOS and Linux. Press **Enter** to read what the feed includes. If it’s just an excerpt, press **f** to try loading the article without leaving the terminal.

![Diurnal showing feed folders, illustrated headlines and a story about a spacecraft over Mars](docs/diurnal.gif)

<sub>[Mars story](https://arstechnica.com/space/2026/12/everyones-pivoting-to-military-space-except-this-deep-space-startup/) by Eric Berger for Ars Technica · Illustration by Lore Space</sub>

## Install

Until the first release, [build from source](docs/install.md#from-a-checkout) with Rust, Cargo and a C compiler. Run `./run.sh` to try Diurnal or `./install.sh --local` to install it.

Start with five sample feeds. Press **a** to add your own, **s** to save a story or **?** for help.

Diurnal supports [Kitty graphics and Sixel](docs/settings.md#images-and-layout) in terminals including iTerm2, Ghostty, Kitty, Rex and foot. Press **F2** to see your image mode.

[Installation](docs/install.md) · [Reader guide](docs/guide.md) · [Settings](docs/settings.md) · [Why Diurnal](DECISIONS.md) · [Development](docs/development.md)

Diurnal’s code is [MIT licensed](LICENSE). [Third-party notices](THIRD-PARTY-NOTICES.txt) are also available with `diurnal --licenses`.

*[Diurnal](https://www.merriam-webster.com/dictionary/diurnal) means “daily.” It’s also an old word for a journal.*
