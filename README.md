# Diurnal

**Read your feeds in the terminal, pictures and all.**

Diurnal is a simple RSS reader for macOS and Linux. Press **Enter** to read what the feed includes. If it’s just an excerpt, press **f** to try loading the article without leaving the terminal.

![Diurnal showing feed folders, illustrated headlines and a story about a spacecraft over Mars](docs/diurnal.gif)

<sub>[Mars story](https://arstechnica.com/space/2026/12/everyones-pivoting-to-military-space-except-this-deep-space-startup/) by Eric Berger for Ars Technica · Illustration by Lore Space</sub>

## Install

On macOS or Linux, run

```sh
curl -fsSL --proto '=https' --proto-redir '=https' https://github.com/AlexAvilov/diurnal/releases/latest/download/install.sh | sh
```

Run `diurnal` to start reading. If your shell can’t find it, run `~/.local/bin/diurnal`.

Installer copies check for updates daily while you read. Restart Diurnal to use an update. Press **F5** or run `diurnal update` to check now. [Manage updates](docs/install.md#update-or-remove)

[Download a binary](https://github.com/AlexAvilov/diurnal/releases/latest) · [Build from source](docs/install.md#from-a-checkout)

## Start reading

Explore the five sample feeds. Press **a** to add your own, **s** to save a story or **?** for help.

Diurnal supports [Kitty graphics and Sixel](docs/settings.md#images-and-layout) in terminals including iTerm2, Ghostty, Kitty, Rex and foot. Press **F2** to see your image mode.

[Installation](docs/install.md) · [Reader guide](docs/guide.md) · [Settings](docs/settings.md) · [Why Diurnal](DECISIONS.md) · [Development](docs/development.md)

Diurnal’s code is [MIT licensed](LICENSE). [Third-party notices](THIRD-PARTY-NOTICES.txt) are also available with `diurnal --licenses`.

*[Diurnal](https://www.merriam-webster.com/dictionary/diurnal) means “daily.” It’s also an old word for a journal.*
