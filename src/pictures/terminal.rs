use crate::config::ImageProtocol::{self, Halfblocks, Kitty, Sixel};
use ratatui::crossterm::{
    event::{Event, KeyCode},
    terminal::window_size,
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    io::read,
};
use std::{
    env,
    io::{Write, stdin, stdout},
    time::{Duration, Instant},
};

pub(super) type CellSize = (u32, u32);

#[derive(Default)]
pub struct Graphics {
    pub(super) protocol: ImageProtocol,
    pub(super) passthrough: bool,
    pub(super) cell: Option<CellSize>,
}

fn valid_cell((w, h): CellSize) -> Option<CellSize> {
    ((3..=64).contains(&w) && (6..=128).contains(&h)).then_some((w, h))
}

pub(super) fn window_cell() -> Option<CellSize> {
    let s = window_size().ok()?;
    valid_cell((
        u32::from(s.width.checked_div(s.columns)?),
        u32::from(s.height.checked_div(s.rows)?),
    ))
}

fn kitty_term(term: &str) -> bool {
    matches!(term, "xterm-ghostty" | "xterm-kitty" | "xterm-rex")
}

fn kitty_passthrough(client: &str, forced: bool) -> bool {
    let mut fields = client.split_whitespace();
    fields.next().is_some_and(|name| forced || kitty_term(name))
        && matches!(fields.next(), Some("on" | "all"))
}

// A multiplexer can inherit TERM_PROGRAM from its outer terminal.
#[derive(Debug, PartialEq)]
pub(super) enum Terminal {
    Kitty,
    Tmux,
    Text,
    Unknown,
}

fn classify(term: &str, program: &str, tmux: bool, screen: bool) -> Terminal {
    if tmux || term.starts_with("tmux") || program == "tmux" {
        Terminal::Tmux
    } else if term.starts_with("screen") || screen || term == "dumb" {
        Terminal::Text
    } else if program == "zellij" {
        Terminal::Unknown
    } else if kitty_term(term) || matches!(program, "ghostty" | "kitty" | "rex") {
        Terminal::Kitty
    } else {
        Terminal::Unknown
    }
}

pub(super) fn current() -> Terminal {
    classify(
        &env::var("TERM").unwrap_or_default(),
        &if env::var_os("ZELLIJ").is_some() {
            "zellij".into()
        } else {
            env::var("TERM_PROGRAM")
                .unwrap_or_default()
                .to_ascii_lowercase()
        },
        env::var_os("TMUX").is_some(),
        env::var_os("STY").is_some(),
    )
}

pub fn detect(requested: Option<ImageProtocol>, input: &mut Input) -> Graphics {
    let terminal = current();
    let mut result = Graphics {
        cell: window_cell(),
        ..Graphics::default()
    };
    if requested == Some(Halfblocks) || terminal == Terminal::Text {
        return result;
    }
    if terminal == Terminal::Tmux {
        // Never enable passthrough on the user's behalf.
        if env::var_os("TMUX").is_some()
            && requested != Some(Sixel)
            && std::process::Command::new("tmux")
                .args([
                    "display-message",
                    "-p",
                    "#{client_termname} #{allow-passthrough}",
                ])
                .output()
                .is_ok_and(|out| {
                    out.status.success()
                        && kitty_passthrough(
                            &String::from_utf8_lossy(&out.stdout),
                            requested == Some(Kitty),
                        )
                })
        {
            result.protocol = Kitty;
            result.passthrough = true;
        }
        return result;
    }
    // Known placeholder implementations include older versions without feature queries.
    if requested == Some(Kitty) || (requested.is_none() && terminal == Terminal::Kitty) {
        result.protocol = Kitty;
        if result.cell.is_none() {
            input.schedule_cell();
        }
        return result;
    }
    if requested == Some(Sixel) && result.cell.is_some() {
        result.protocol = Sixel;
        return result;
    }
    let reply = input.query().unwrap_or_default();
    input.queried_cell = reply.cell.is_some();
    select(requested, result.cell, reply)
}

fn select(
    requested: Option<ImageProtocol>,
    window: Option<CellSize>,
    mut reply: Graphics,
) -> Graphics {
    reply.cell = reply.cell.or(window);
    reply.protocol = requested.unwrap_or(reply.protocol);
    // Sixel paints pixels at the cursor. A guessed size can overwrite adjacent text.
    if reply.protocol == Sixel && reply.cell.is_none() {
        reply.protocol = Halfblocks;
    }
    reply
}

// One round trip. Request Kitty Unicode placeholders, cell size and finally
// primary device attributes (DA1), whose option 4 means Sixel.
const QUERY: &[u8] = b"\x1b_Ga=q,i=31,e=T,U=1\x1b\\\x1b[16t\x1b[c";

// One parser owns stdin for the whole session. Keep fragmented terminal replies
// separate from keyboard, mouse and paste events, even after the probe times out.
#[derive(Default)]
pub struct Input {
    bytes: Vec<u8>,
    reply: Vec<u8>,
    events: std::collections::VecDeque<Event>,
    resized: std::sync::Arc<std::sync::atomic::AtomicBool>,
    oversized_paste: bool,
    partial_since: Option<Instant>,
    pub(super) queried_cell: bool,
    resize_at: Option<Instant>,
    cell_requested: bool,
    updated_cell: Option<CellSize>,
}

impl Input {
    pub fn new() -> std::io::Result<Self> {
        let input = Self::default();
        signal_hook::flag::register(signal_hook::consts::SIGWINCH, input.resized.clone())?;
        Ok(input)
    }

    fn push(&mut self, byte: u8) {
        let buf = &mut self.bytes;
        if byte == 3 && !buf.starts_with(b"\x1b[200~") {
            // Ctrl+C remains available even if a terminal reply was truncated.
            buf.clear();
        }
        if buf == b"\x1b" && byte == 0x1b {
            self.events.push_back(Event::Key(KeyCode::Esc.into()));
            return;
        }
        buf.push(byte);
        if buf == b"\x1b" {
            return;
        }
        if buf.starts_with(b"\x1b[200~") {
            // Discard oversized pastes through their terminator, never as shortcuts.
            if buf.len() > 8192 + 12 {
                self.oversized_paste = true;
            }
            if !buf.ends_with(b"\x1b[201~") {
                if self.oversized_paste && buf.len() > 24 {
                    buf.drain(6..buf.len() - 5);
                }
                return;
            }
            if std::mem::take(&mut self.oversized_paste) {
                self.events.push_back(Event::Paste(String::from("\0")));
                buf.clear();
                return;
            }
        }
        if buf.starts_with(b"\x1b_") {
            if matches!(byte, 0x07 | 0x9c) {
                buf.pop();
                buf.extend_from_slice(b"\x1b\\");
            }
            if buf.ends_with(b"\x1b\\") {
                if self.reply.len() + buf.len() <= 1024 {
                    self.reply.extend_from_slice(buf);
                }
                buf.clear();
            } else if buf.len() > 3 && buf[buf.len() - 2] == 0x1b {
                // A new sequence interrupts an unfinished APC.
                buf.clear();
                buf.extend_from_slice(&[0x1b, byte]);
            } else if buf.len() >= 1024 {
                buf.clear();
            }
            return;
        }
        if buf.starts_with(b"\x1b[?") {
            if (0x40..=0x7e).contains(&byte) {
                if byte == b'c' && self.reply.len() + buf.len() <= 1024 {
                    self.reply.extend_from_slice(buf);
                }
                buf.clear();
            } else if !(0x20..=0x3f).contains(&byte) || buf.len() >= 1024 {
                buf.clear();
                self.push(byte);
            }
            return;
        }
        if buf.starts_with(b"\x1b[6;") && byte == b't' {
            if self.cell_requested {
                self.updated_cell = std::str::from_utf8(&buf[1..]).ok().and_then(parse_cell);
                self.cell_requested = false;
            } else if self.reply.len() + buf.len() <= 1024 {
                self.reply.extend_from_slice(buf);
            }
            buf.clear();
            return;
        }
        match terminput::Event::parse_from(buf) {
            Ok(Some(input)) => {
                if let Ok(event) = terminput_crossterm::to_crossterm(input) {
                    self.events.push_back(event);
                }
            }
            Ok(None) if buf.len() < 1024 => return,
            _ => {}
        }
        buf.clear();
    }

    fn pump(&mut self, wait: Duration) -> std::io::Result<()> {
        let input = stdin();
        let mut fds = [PollFd::new(&input, PollFlags::IN)];
        let timeout = wait.try_into().expect("short input timeout");
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => {
                if self.bytes == b"\x1b" {
                    self.bytes.clear();
                    self.events.push_back(Event::Key(KeyCode::Esc.into()));
                } else if self
                    .partial_since
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(250))
                    && !self.bytes.starts_with(b"\x1b[200~")
                {
                    self.bytes.clear();
                }
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
            Ok(_) => {
                let mut chunk = [0; 4096];
                let count = read(&input, &mut chunk)?;
                if count == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                for &byte in &chunk[..count] {
                    self.push(byte);
                }
                self.partial_since = (!self.bytes.is_empty()).then(Instant::now);
            }
        }
        Ok(())
    }

    pub fn discard_typeahead(&mut self) {
        self.events.retain(|event| {
            matches!(event, Event::Key(key) if key.code == KeyCode::Char('c')
                && key.modifiers.contains(ratatui::crossterm::event::KeyModifiers::CONTROL))
        });
    }

    pub(super) fn pending(&self) -> bool {
        if !self.events.is_empty()
            || !self.bytes.is_empty()
            || self.resized.load(std::sync::atomic::Ordering::Relaxed)
        {
            return true;
        }
        let input = stdin();
        let mut fds = [PollFd::new(&input, PollFlags::IN)];
        !matches!(poll(&mut fds, Some(&Default::default())), Ok(0))
    }

    pub fn next(&mut self, wait: Duration) -> std::io::Result<Option<Event>> {
        if self
            .resized
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            let s = window_size()?;
            return Ok(Some(Event::Resize(s.columns, s.rows)));
        }
        if self.events.is_empty() {
            // Do not shorten the disambiguation timeout for an ESC sequence.
            self.pump(if self.bytes.is_empty() {
                wait
            } else {
                Duration::from_millis(25)
            })?;
        }
        Ok(self.events.pop_front())
    }

    pub(super) fn schedule_cell(&mut self) {
        self.resize_at = Some(Instant::now());
        self.cell_requested = false;
        self.updated_cell = None;
    }

    pub(super) fn poll_cell(&mut self) -> std::io::Result<Option<CellSize>> {
        if self
            .resize_at
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(80))
        {
            self.resize_at = None;
            let mut out = stdout().lock();
            out.write_all(b"\x1b[16t")?;
            out.flush()?;
            self.cell_requested = true;
        }
        if self.updated_cell.is_some() {
            self.queried_cell = true;
        }
        Ok(self.updated_cell.take())
    }

    fn query(&mut self) -> Option<Graphics> {
        self.reply.clear();
        let mut output = stdout().lock();
        output.write_all(QUERY).ok()?;
        output.flush().ok()?;
        let deadline = Instant::now() + Duration::from_millis(100);
        while self.events.len() < 4096 {
            self.pump(deadline.checked_duration_since(Instant::now())?)
                .ok()?;
            if let Some(graphics) = parse_reply(&self.reply) {
                return Some(graphics);
            }
        }
        None
    }
}

fn parse_cell(part: &str) -> Option<CellSize> {
    let (h, w) = part
        .strip_prefix("[6;")?
        .strip_suffix('t')?
        .split_once(';')?;
    valid_cell((w.parse().ok()?, h.parse().ok()?))
}

fn parse_reply(bytes: &[u8]) -> Option<Graphics> {
    let reply = std::str::from_utf8(bytes).ok()?;
    let (before, attrs) = reply.strip_suffix('c')?.rsplit_once("\x1b[?")?;
    if !attrs.bytes().all(|b| b.is_ascii_digit() || b == b';') {
        return None;
    }
    let mut attrs = attrs.split(';');
    attrs.next()?.parse::<u16>().ok()?; // Terminal class, not a feature.
    let mut result = Graphics::default();
    if attrs.any(|option| option == "4") {
        result.protocol = Sixel;
    }
    for part in before.split('\x1b') {
        if let Some(keys) = part.strip_prefix("_G").and_then(|s| s.strip_suffix(";OK"))
            && ["i=31", "e=T", "U=1"]
                .iter()
                .all(|k| keys.split(',').any(|field| field == *k))
        {
            result.protocol = Kitty;
        }
        if let Some(cell) = parse_cell(part) {
            result.cell = Some(cell);
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_kitty_terminals_and_multiplexers() {
        assert_eq!(
            classify("xterm-256color", "rex", false, false),
            Terminal::Kitty
        );
        for term in ["xterm-rex", "xterm-ghostty", "xterm-kitty"] {
            assert_eq!(classify(term, "", false, false), Terminal::Kitty);
        }
        assert_eq!(
            classify("xterm-256color", "", false, false),
            Terminal::Unknown
        );
        assert_eq!(
            classify("xterm-256color", "rex", true, false),
            Terminal::Tmux
        );
        assert_eq!(
            classify("tmux-256color", "rex", false, false),
            Terminal::Tmux
        );
        assert_eq!(classify("screen", "rex", false, false), Terminal::Text);
        assert_eq!(
            classify("xterm-kitty", "kitty", false, true),
            Terminal::Text
        );
        assert_eq!(classify("dumb", "kitty", false, false), Terminal::Text);
        assert!(kitty_passthrough("xterm-ghostty on\n", false));
        assert!(kitty_passthrough("xterm-kitty all", false));
        assert!(!kitty_passthrough("xterm-rex off", false));
        assert!(!kitty_passthrough("xterm-256color on", false));
        assert!(kitty_passthrough("xterm-256color on", true));
        assert!(!kitty_passthrough("xterm-256color off", true));
    }

    #[test]
    fn kitty_needs_placeholders_and_takes_priority_over_sixel() {
        let reply = parse_reply(b"\x1b_GU=1,i=31,e=T;OK\x1b\\\x1b[6;21;11t\x1b[?62;4;22c").unwrap();
        assert_eq!(reply.protocol, Kitty);
        assert_eq!(reply.cell, Some((11, 21)));
        for response in [
            "i=31;OK",
            "i=31,e=T;OK",
            "i=19,e=T,U=1;OK",
            "i=31,e=T,U=1;ERROR",
        ] {
            let bytes = format!("\x1b_G{response}\x1b\\\x1b[?62;4;22c");
            assert_eq!(parse_reply(bytes.as_bytes()).unwrap().protocol, Sixel);
        }
    }

    #[test]
    fn sixel_requires_da_option_four_and_a_measured_cell() {
        let xterm = || parse_reply(b"\x1b[?63;1;2;4;6;9;15;16;22;28c").unwrap();
        assert_eq!(select(None, Some((9, 19)), xterm()).protocol, Sixel);
        assert_eq!(select(None, None, xterm()).protocol, Halfblocks);
        let reply = parse_reply(b"\x1b[6;20;10t\x1b[?62;4c").unwrap();
        assert_eq!(select(None, Some((9, 19)), reply).cell, Some((10, 20)));
        let reply = parse_reply(b"\x1b[6;0;10t\x1b[?4;14;24c").unwrap();
        assert_eq!(reply.protocol, Halfblocks);
        assert_eq!(reply.cell, None);
        assert!(parse_reply(b"\x1b[?62;4").is_none());
        assert!(parse_reply(b"\x1b[?62;4;wrongc").is_none());
        assert!(parse_reply(b"\x1b[>62;4c").is_none());
        assert_eq!(
            select(None, Some((9, 19)), Graphics::default()).protocol,
            Halfblocks
        );
    }
}

#[test]
fn fragmented_probe_and_typed_events_stay_separate() {
    use ratatui::crossterm::event::KeyModifiers;
    let mut input = Input::default();
    for &b in b"q\x1b_Gi=31,e=T,U=1;OK\x1b\\\x1b[B\x1b[6;18;9t\x1b[?62;4c\x1bOQ\x1b[15~" {
        input.push(b);
    }
    let graphics = parse_reply(&input.reply).unwrap();
    assert_eq!(graphics.cell, Some((9, 18)));
    assert_eq!(graphics.protocol, Kitty);
    for code in [
        KeyCode::Char('q'),
        KeyCode::Down,
        KeyCode::F(2),
        KeyCode::F(5),
    ] {
        assert_eq!(input.events.pop_front(), Some(Event::Key(code.into())));
    }
    for b in "\x1b[200~🍋\x1b[201~\x1b[1;2B".bytes() {
        input.push(b);
    }
    assert_eq!(input.events.pop_front(), Some(Event::Paste("🍋".into())));
    assert!(
        matches!(input.events.pop_front(), Some(Event::Key(k)) if k.code == KeyCode::Down && k.modifiers == KeyModifiers::SHIFT)
    );
    assert!(input.events.is_empty());
}

#[test]
fn terminal_reports_do_not_consume_quit_or_interrupt() {
    for sequence in [
        b"\x1b[?2026;2$y".as_slice(),
        b"\x1b[?0u",
        b"\x1b_Gi=31,e=T,U=1;OK\x07",
        b"\x1b_Gi=31,e=T,U=1;OK\x9c",
    ] {
        let mut input = Input::default();
        for &byte in sequence.iter().chain(b"q\x03") {
            input.push(byte);
        }
        assert_eq!(
            input.events.pop_front(),
            Some(Event::Key(KeyCode::Char('q').into()))
        );
        assert!(
            matches!(input.events.pop_front(), Some(Event::Key(k)) if k.code == KeyCode::Char('c'))
        );
    }
    for sequence in [b"\x1b[?12\x03".as_slice(), b"\x1b_Gi=31\x03"] {
        let mut input = Input::default();
        for &byte in sequence {
            input.push(byte);
        }
        assert!(
            matches!(input.events.pop_front(), Some(Event::Key(k)) if k.code == KeyCode::Char('c'))
        );
    }
}
