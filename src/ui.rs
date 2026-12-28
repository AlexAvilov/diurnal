use ratatui::{
    buffer::Buffer,
    layout::{Margin, Rect},
    style::{Color, Style, Stylize},
    widgets::{Block, BorderType, Clear, Widget},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    model::{Action, ArticleMode, Part, Reader, View},
    pictures::Pictures,
};

const BG: Color = Color::Rgb(23, 26, 29);
const SIDE: Color = Color::Rgb(20, 23, 26);
const ACTIVE: Color = Color::Rgb(31, 42, 55);
const INK: Color = Color::Rgb(233, 236, 240);
const BODY: Color = Color::Rgb(181, 188, 196);
const MUTED: Color = Color::Rgb(142, 152, 164);
const EDGE: Color = Color::Rgb(52, 59, 68);
const BLUE: Color = Color::Rgb(101, 168, 248);
const GOLD: Color = Color::Rgb(242, 183, 90);
const ERROR: Color = Color::Rgb(255, 90, 114);

fn feed_mark(feed: i64, name: &str) -> (char, Color) {
    const COLORS: [Color; 5] = [
        BLUE,
        Color::Rgb(231, 125, 116),
        Color::Rgb(135, 191, 166),
        Color::Rgb(199, 161, 230),
        GOLD,
    ];
    let initial = name.chars().find(|c| c.width() == Some(1)).unwrap_or('●');
    (
        initial.to_ascii_uppercase(),
        COLORS[feed as usize % COLORS.len()],
    )
}

fn inset(r: Rect, x: u16, y: u16) -> Rect {
    r.inner(Margin::new(x, y))
}

fn line(r: Rect, y: u16) -> Rect {
    Rect::new(r.x, r.y + y, r.width, u16::from(y < r.height))
}

fn center(r: Rect, width: u16, height: u16) -> Rect {
    let (w, h) = (r.width.min(width), r.height.min(height));
    Rect::new(r.x + (r.width - w) / 2, r.y + (r.height - h) / 2, w, h)
}

fn clip(s: &str, width: u16) -> String {
    if width == 0 {
        return String::new();
    }
    if s.width() <= width as usize {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        used += ch.width().unwrap_or_default();
        if used >= usize::from(width) {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

fn label(buf: &mut Buffer, r: Rect, text: &str, style: impl Into<Style>) {
    if r.is_empty() {
        return;
    }
    buf.set_stringn(r.x, r.y, clip(text, r.width), r.width as usize, style);
}

fn flow(s: &str, width: u16, limit: usize) -> Vec<String> {
    let plain = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let wrapped = textwrap::wrap(&plain, width as usize);
    let mut lines: Vec<String> = wrapped
        .iter()
        .take(limit)
        .map(ToString::to_string)
        .collect();
    if wrapped.len() > limit
        && let Some(last) = lines.last_mut()
    {
        *last = clip(&format!("{last}…"), width);
    }
    lines
}

fn track(buf: &mut Buffer, r: Rect, top: usize, total: usize) {
    let height = r.height as usize;
    if total <= height {
        return;
    }
    let len = (height * height / total).max(1);
    let start = top.min(total - height) * (height - len) / (total - height);
    for i in start..start + len {
        buf[(r.right() - 1, r.y + i as u16)]
            .set_char('▐')
            .set_fg(EDGE);
    }
}

fn reveal(top: &mut usize, index: usize, count: usize, capacity: usize) {
    let capacity = capacity.max(1);
    *top = (*top)
        .min(index)
        .min(count.saturating_sub(capacity))
        .max((index + 1).saturating_sub(capacity));
}

pub struct Wrapped {
    id: i64,
    width: u16,
    full: bool,
    preview: String,
    lines: Vec<Vec<String>>,
}

#[derive(Default)]
pub struct Controls {
    pub config: crate::config::Config,
    pub hits: Vec<(Rect, Action)>,
    pub sidebar: Rect,
    pub timing: Option<f64>,
    pub notice: Option<&'static str>,
    pub update_notice: Option<&'static str>,
    pub wrapped: Option<Wrapped>,
}

impl Controls {
    pub fn reminder_visible(&self) -> bool {
        self.hits
            .iter()
            .any(|(_, action)| matches!(action, Action::ReviewOldest))
    }
}

pub fn render(buf: &mut Buffer, state: &mut Reader, pics: &mut Pictures, ui: &mut Controls) {
    if state.view != View::Reading {
        ui.wrapped = None;
    }
    let mut area = buf.area;
    ui.hits.clear();
    ui.sidebar = Rect::default();
    buf.set_style(area, Style::new().bg(BG).fg(BODY));
    if area.width < 34 || area.height < 12 {
        label(buf, area, "Expand to 34 × 12  ·  q Quit", MUTED);
        return;
    }
    if matches!(state.prompt, Some(('?', _))) {
        shortcuts(buf, state, ui);
        return;
    }
    // Use the full footer width for import errors. Reserve extra lines so
    // the path and cause can wrap without covering any image cells.
    let error_lines = state
        .input_error
        .as_deref()
        .filter(|_| state.view != View::Reading && state.prompt.is_none())
        .map(|message| {
            textwrap::wrap(message, usize::from(area.width - 2))
                .into_iter()
                .take(usize::from(area.height - 11))
                .map(|s| s.into_owned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    area.height -= error_lines.len().saturating_sub(1) as u16;
    if matches!(state.prompt, Some(('i' | 'e', _))) && state.input_error.is_some() {
        area.height -= 1;
    }
    let mut main = area;
    if state.view != View::Reading {
        let width = if area.width >= 72 {
            (area.width / 5).max(25)
        } else if state.view == View::Tree {
            area.width
        } else {
            0
        };
        if width > 0 {
            ui.sidebar = Rect::new(0, 0, width, area.height - 1);
            tree(buf, state, pics, ui);
            main.x += width;
            main.width -= width;
        }
        if main.width > 0 {
            list(buf, main, state, pics, ui);
        }
    }
    if state.view == View::Reading {
        story(buf, area, state, pics, ui);
    }
    if matches!(state.view, View::List | View::Tree) {
        // Keep a completed update pending while a story or dialog hides
        // the status line. The key that closes it clears ordinary notices.
        if state.prompt.is_none() && ui.update_notice.is_some() {
            ui.notice = ui.update_notice.take();
        }
        let error = state.sections[state.section].error.as_deref();
        let status = ui.notice.or(error).unwrap_or(&state.status);
        let mut top = if main.width == 0 {
            line(area, 0)
        } else {
            line(main, 0)
        };
        if ui.timing.is_some() && ui.notice.is_none() {
            top.width = (area.width / 2).saturating_sub(14 + top.x);
        }
        let color = if ui.notice.is_some() {
            BLUE
        } else if error.is_some() {
            ERROR
        } else {
            MUTED
        };
        label(buf, inset(top, 2, 0), status, color);
        let bottom = line(area, area.height - 1);
        buf.set_style(bottom, Style::new().bg(SIDE));
        if error_lines.is_empty() {
            let tree = state.view == View::Tree;
            let mut footer = inset(bottom, 1, 0);
            let save = if state.current().is_some_and(|a| a.saved_at.is_some()) {
                "Unsave"
            } else {
                "Save"
            };
            let hints: &[(&str, &str)] = if tree {
                &[
                    ("Tab", "Stories"),
                    ("↵", "Select"),
                    ("J/K", "Move"),
                    ("a", "Subscribe"),
                    ("c", "Folder"),
                    ("R", "Rename"),
                    ("d", "Remove"),
                    ("m", "Mark read"),
                    ("i", "Import"),
                    ("r", "Refresh"),
                ]
            } else if state.holding_unsaved() {
                &[("s", "Restore"), ("Esc", "Done"), ("Tab", "Feeds")]
            } else if state.in_saved() && state.saved_count == 0 {
                &[("Tab", "Feeds")]
            } else if state.in_saved() {
                &[
                    ("s", save),
                    (
                        "o",
                        if state.oldest_first {
                            "Newest first"
                        } else {
                            "Oldest first"
                        },
                    ),
                    ("Tab", "Feeds"),
                    ("↵", "Read"),
                    ("u", "Unread"),
                    ("m", "Mark read"),
                ]
            } else {
                &[
                    ("Tab", "Feeds"),
                    ("↵", "Read"),
                    ("s", save),
                    ("u", "Unread"),
                    ("r", "Refresh"),
                    ("m", "Mark read"),
                    ("a", "Add"),
                    ("i", "Import"),
                ]
            };
            for &(key, name) in hints {
                let width = (key.width() + name.len() + 3) as u16;
                if width + 14 > footer.width {
                    continue;
                }
                label(buf, footer, &format!("{key} {name}"), MUTED);
                label(buf, footer, key, BLUE);
                footer.x += width;
                footer.width -= width;
            }
            label(buf, footer, "? Help  q Quit", MUTED);
            label(buf, footer, "?", BLUE);
            label(buf, Rect::new(footer.x + 8, footer.y, 1, 1), "q", BLUE);
        } else {
            for (i, message) in error_lines.iter().enumerate() {
                let row = line(buf.area, bottom.y + i as u16);
                buf.set_style(row, Style::new().bg(SIDE));
                label(buf, inset(row, 1, 0), message, ERROR);
            }
        }
    }
    if let Some((kind, value)) = &state.prompt {
        ui.hits.clear();
        if matches!(kind, 'a' | 'c' | 'R') {
            input_dialog(buf, state, ui, *kind, value);
            return;
        }
        let bottom = line(buf.area, buf.area.height - 1);
        Clear.render(bottom, buf);
        buf.set_style(bottom, Style::new().bg(ACTIVE));
        let confirmation;
        let prompt = match kind {
            'i' => " OPML path  ",
            'e' => " Export to  ",
            'd' if state.sections[state.section].expanded.is_some() && bottom.width < 47 => {
                " Delete folder? y/n · Keep feeds"
            }
            'd' if state.sections[state.section].expanded.is_some() => {
                confirmation = format!(
                    " Delete folder? y/n · Move contents up · {}",
                    state.sections[state.section].name
                );
                &confirmation
            }
            'd' => {
                confirmation = format!(
                    " Remove feed?  y/n  ·  {} ",
                    state.sections[state.section].name
                );
                &confirmation
            }
            _ => {
                let section = &state.sections[state.section];
                confirmation = format!(" Mark {} read?  y/n  ·  {} ", section.unread, section.name);
                &confirmation
            }
        };
        if matches!(kind, 'i' | 'e')
            && let Some(error) = &state.input_error
        {
            let row = line(buf.area, buf.area.height - 2);
            Clear.render(row, buf);
            buf.set_style(row, Style::new().bg(SIDE));
            label(buf, inset(row, 1, 0), error, ERROR);
        }
        let tail = field_tail(
            value,
            (bottom.width as usize).saturating_sub(prompt.width() + 2),
        );
        let cursor = if matches!(kind, 'i' | 'e') { "▏" } else { "" };
        label(buf, bottom, &format!("{prompt}{tail}{cursor}"), INK);
    }
    if let Some(ms) = ui.timing
        && (state.view == View::Reading || ui.notice.is_none())
    {
        let mode = if ui.config.images {
            pics.mode()
        } else {
            "Images off"
        };
        let s = if area.width < 55 {
            format!(" {mode} ")
        } else {
            format!(" {mode}  {ms:.2} ms ")
        };
        let r = center(line(area, 0), s.len() as u16, 1);
        label(buf, r, &s, Style::new().bg(BLUE).fg(BG).bold());
    }
}

fn shortcuts(buf: &mut Buffer, state: &mut Reader, ui: &mut Controls) {
    let keys: &[(&str, &str)] = if state.view == View::Reading {
        &[
            ("↑ ↓  k j", "Scroll"),
            ("n / p", "Next / previous"),
            ("s", "Save / unsave"),
            ("U", "Mark unread"),
            ("f  Enter", "Read more"),
            ("b", "Open in browser"),
            ("Esc", "Back to headlines"),
            ("F2", "Image mode & timing"),
            ("q", "Quit"),
        ]
    } else {
        &[
            ("Tab  ← →", "Switch panels"),
            ("↑ ↓  k j", "Move selection"),
            ("Enter", "Open / expand"),
            ("s", "Save / unsave"),
            ("o", "Sort Saved by age"),
            ("a", "Subscribe"),
            ("c / R", "Create / rename folder in Feeds"),
            ("d", "Remove feed / delete folder"),
            ("i / e", "Import / export OPML"),
            ("u / U", "Filter / mark unread"),
            ("m", "Mark section read"),
            ("J/K  ⇧↑↓", "Move feed or folder"),
            ("r", "Refresh feeds"),
            ("F5", "Update Diurnal"),
            ("Home/End", "First / last"),
            ("PgUp/Dn", "Jump eight rows"),
            ("F2", "Image mode & timing"),
            ("q", "Quit"),
        ]
    };
    let dialog = center(buf.area, 46, keys.len() as u16 + 4);
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BLUE))
        .bg(SIDE)
        .render(dialog, buf);
    let r = inset(dialog, 2, 0);
    label(buf, line(r, 1), "Shortcuts", Style::new().fg(INK).bold());
    let close = Rect::new(r.right() - 9, r.y + 1, 9, 1);
    label(buf, close, "Esc Close", MUTED);
    ui.hits.push((close, Action::Back));
    let capacity = usize::from(r.height - 4);
    let scrolling = &keys[..keys.len() - 2];
    let pinned = &keys[keys.len() - 2..];
    state.help_top = state.help_top.min(keys.len().saturating_sub(capacity));
    if capacity < keys.len() {
        label(buf, line(r, 2), "↑↓ Scroll", MUTED);
    }
    for (i, &(key, description)) in scrolling
        .iter()
        .skip(state.help_top)
        .take(capacity - 2)
        .chain(pinned)
        .enumerate()
    {
        let mut row = line(r, 3 + i as u16);
        label(buf, row, key, Style::new().fg(BLUE).bold());
        row.x += 10;
        row.width -= 10;
        label(buf, row, description, BODY);
    }
}

fn field_tail(value: &str, mut width: usize) -> &str {
    let mut start = value.len();
    for (pos, ch) in value.char_indices().rev() {
        let Some(left) = width.checked_sub(ch.width().unwrap_or_default()) else {
            break;
        };
        width = left;
        start = pos;
    }
    &value[start..]
}

fn input_dialog(buf: &mut Buffer, state: &Reader, ui: &mut Controls, kind: char, value: &str) {
    let dialog = center(inset(buf.area, 1, 0), 66, 10);
    Clear.render(dialog, buf);
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BLUE))
        .bg(SIDE)
        .render(dialog, buf);
    let r = inset(dialog, 2, 0);
    let (title, button, placeholder, hint) = match kind {
        'c' => (
            "Create folder",
            " ↵ Create     ",
            "▏Folder name",
            "Folder name",
        ),
        'R' => (
            "Rename folder",
            " ↵ Rename     ",
            "▏Folder name",
            "Folder name",
        ),
        _ => (
            "Subscribe",
            " ↵ Subscribe  ",
            "▏https://example.org/feed",
            "Feed URL",
        ),
    };
    label(buf, line(r, 1), title, Style::new().fg(INK).bold());
    let dest = format!(
        "{}  ·  {}",
        if kind == 'R' { "Current" } else { "Add to" },
        state.folder().name
    );
    label(buf, line(r, 2), &dest, MUTED);
    let field = line(r, 4);
    buf.set_style(field, Style::new().bg(ACTIVE));
    if value.is_empty() {
        label(buf, inset(field, 1, 0), placeholder, MUTED);
    } else {
        let tail = field_tail(value, usize::from(field.width - 3));
        label(buf, inset(field, 1, 0), &format!("{tail}▏"), INK);
    }
    if state.saving_folder {
        label(buf, line(r, 5), "Saving…", MUTED);
        return;
    } else if let Some(error) = &state.input_error {
        for (i, text) in flow(error, r.width, 2).iter().enumerate() {
            label(buf, line(r, 5 + i as u16), text, ERROR);
        }
    } else {
        label(buf, line(r, 5), &format!("{hint}  ·  Ctrl+U clears"), MUTED);
    }
    let submit = Rect::new(r.x, r.y + 8, 14, 1);
    let cancel = Rect::new(r.right() - 12, r.y + 8, 12, 1);
    label(buf, submit, button, Style::new().bg(BLUE).fg(BG).bold());
    label(buf, cancel, " Esc Cancel ", BODY);
    ui.hits
        .extend([(submit, Action::Open), (cancel, Action::Back)]);
}

fn tree(buf: &mut Buffer, state: &mut Reader, pics: &mut Pictures, ui: &mut Controls) {
    let side = ui.sidebar;
    buf.set_style(side, Style::new().bg(SIDE));
    for y in 0..side.height {
        buf[(side.right() - 1, y)].set_char('│').set_fg(EDGE);
    }
    let r = inset(side, 1, 0);
    let focused = state.view == View::Tree;
    let accent = if focused { BLUE } else { MUTED };
    label(buf, line(r, 1), " Feeds", Style::new().fg(accent).bold());
    for (offset, text, action) in [
        (9, " ↑ ", Action::Move(false)),
        (6, " ↓ ", Action::Move(true)),
        (3, " + ", Action::Subscribe),
    ] {
        if state.sections[state.section].id <= 0 && matches!(action, Action::Move(_)) {
            continue;
        }
        let button = Rect::new(r.right() - offset, 1, 3, 1);
        label(buf, button, text, BLUE);
        ui.hits.push((button, action));
    }
    let visible = state.visible();
    let gap = if side.height >= 26 { 2 } else { 1 };
    let capacity = (side.height - 3).div_ceil(gap) as usize;
    let cursor = visible
        .iter()
        .position(|&i| i == state.section)
        .unwrap_or(0);
    reveal(&mut state.tree_top, cursor, visible.len(), capacity);
    for (n, &i) in visible
        .iter()
        .skip(state.tree_top)
        .take(capacity)
        .enumerate()
    {
        let item = &state.sections[i];
        let row = line(r, 3 + n as u16 * gap);
        let selected = i == state.section;
        if selected {
            buf.set_style(
                row,
                Style::new().bg(if focused {
                    ACTIVE
                } else {
                    Color::Rgb(8, 11, 14)
                }),
            );
        }
        let left = row.x + 1 + (item.depth * 2).min(row.width.saturating_sub(12));
        let mut name_x = left + 2;
        if let Some(expanded) = item.expanded {
            buf[(left, row.y)]
                .set_char(if expanded { '▾' } else { '▸' })
                .set_fg(if expanded { BLUE } else { BODY });
        } else if i == 0 {
            buf[(left, row.y)].set_char('▤').set_fg(BLUE);
        } else if item.is_saved() {
            buf[(left, row.y)].set_char('★').set_fg(GOLD);
        } else {
            let icon_area = Rect::new(left, row.y, 2, 1);
            name_x += 1;
            if !ui.config.images
                || !item
                    .icon
                    .as_ref()
                    .is_some_and(|path| pics.tile(buf, path, icon_area, SIDE))
            {
                let feed = item.feeds.iter().copied().next().unwrap_or(item.id);
                let (initial, color) = feed_mark(feed, &item.name);
                buf[(left, row.y)]
                    .set_char(initial)
                    .set_bg(color)
                    .set_fg(BG);
            }
        }
        let color = if item.error.is_some() {
            ERROR
        } else if selected {
            BLUE
        } else {
            BODY
        };
        let mut style = Style::new().fg(color);
        let mut end = row.right() - 1;
        let total = if item.is_saved() {
            state.saved_count
        } else {
            item.unread
        };
        if total > 0 {
            if item.unread > 0 {
                style = style.bold();
            }
            let count = total.to_string();
            let x = end.saturating_sub(count.len() as u16).max(name_x + 1);
            label(
                buf,
                Rect::new(x, row.y, end - x, 1),
                &count,
                if item.error.is_some() { ERROR } else { MUTED },
            );
            end = x - 1;
        }
        label(
            buf,
            Rect::new(name_x, row.y, end - name_x, 1),
            &item.name,
            style,
        );
        ui.hits.push((
            Rect::new(0, row.y, side.width, gap.min(side.bottom() - row.y)),
            Action::Section(i),
        ));
    }
}

fn saved_reminder(buf: &mut Buffer, r: Rect, state: &Reader, ui: &mut Controls) {
    let band = Rect::new(r.x, 2, r.width, 2);
    buf.set_style(band, Style::new().bg(ACTIVE));
    let mut summary = format!("{} saved", state.saved_count);
    if state.saved_over_year > 0 {
        summary.push_str(&format!(" · {} over a year old", state.saved_over_year));
        if summary.width() + 2 > usize::from(r.width) {
            summary = format!(
                "{} saved · {} over 1 year",
                state.saved_count, state.saved_over_year
            );
        }
    }
    label(buf, inset(line(band, 0), 1, 0), &summary, INK);
    let mut buttons = inset(line(band, 1), 1, 0);
    for (text, action) in [
        ("o Review oldest", Action::ReviewOldest),
        ("Esc Dismiss", Action::DismissReminder),
    ] {
        let width = text.len() as u16;
        let button = Rect::new(buttons.x, buttons.y, width, 1);
        label(buf, button, text, BLUE);
        ui.hits.push((button, action));
        buttons.x += width + 3;
    }
}

fn list(buf: &mut Buffer, main: Rect, state: &mut Reader, pics: &mut Pictures, ui: &mut Controls) {
    let r = center(inset(main, 1, 0), 102, main.height);
    let section = &state.sections[state.section];
    let mut head = inset(line(r, 1), 1, 0);
    let tabs = if section.is_saved() && head.width < 50 {
        [" Unread ".to_string(), " All ".to_string()]
    } else {
        [
            format!(" {} Unread ", section.unread),
            " All articles ".to_string(),
        ]
    };
    for (i, tab) in tabs.iter().enumerate().rev() {
        let width = (tab.len() as u16).min(head.width);
        let rect = Rect::new(head.right() - width, head.y, width, 1);
        let style = if state.only_unread() != (i == 0) {
            ui.hits.push((rect, Action::ToggleUnread));
            Style::new().bg(SIDE).fg(MUTED)
        } else {
            Style::new().bg(ACTIVE).fg(BLUE).bold()
        };
        label(buf, rect, tab, style);
        head.width -= width;
    }
    head.width = head.width.saturating_sub(1);
    let title = if state.in_saved() && state.oldest_first && head.width < 20 {
        "Saved · Oldest"
    } else if state.in_saved() && state.oldest_first {
        "Saved · Oldest first"
    } else {
        &section.name
    };
    label(buf, head, title, Style::new().fg(INK).bold());
    let mut body = Rect::new(r.x, 3, r.width, r.height - 4);
    if state.show_reminder(ui.config.saved_reminder) {
        saved_reminder(buf, r, state, ui);
        body.y += 2;
        body.height -= 2;
    }
    if state.rows.is_empty() {
        let no_saves = state.in_saved() && state.saved_count == 0;
        let empty_folder = section.expanded.is_some() && section.feeds.is_empty();
        let no_feeds = !state.in_saved() && state.sections.len() <= 2;
        let msg = if state.loading {
            "Opening library…"
        } else if no_saves {
            "No saved stories yet"
        } else if empty_folder {
            "This folder is empty"
        } else if section.error.is_some() {
            "This feed could not refresh"
        } else if no_feeds {
            "Welcome to Diurnal"
        } else if state.status.starts_with("Refreshing") {
            "Checking for stories…"
        } else if state.only_unread() {
            "All caught up"
        } else {
            "No articles in this section"
        };
        let content = inset(body, 2, 1);
        label(buf, content, msg, Style::new().fg(INK).bold());
        let help = if no_saves {
            "Press s on a headline or in a story to save it here."
        } else if empty_folder {
            "a  Add a feed to this folder"
        } else if no_feeds {
            "a  Add a feed URL    i  Import an OPML file"
        } else if state.only_unread() {
            "u  Show all articles"
        } else {
            "r  Refresh feeds"
        };
        if !state.loading {
            for (i, text) in flow(help, content.width, 3).iter().enumerate() {
                label(buf, line(content, 2 + i as u16), text, BLUE);
            }
        }
        return;
    }
    // Fit three six-line cards on a 24-line screen. Give images more room
    // on taller screens, and only make complete stories clickable.
    let slots = (body.height / 6).clamp(1, 3).max(body.height / 8);
    let rows = body.height / slots;
    let height = rows - 2;
    let width = pics.thumb_width(height).min((r.width / 3).max(10));
    let capacity = slots as usize;
    reveal(&mut state.list_top, state.row, state.rows.len(), capacity);
    for (i, &key) in state
        .rows
        .iter()
        .enumerate()
        .skip(state.list_top)
        .take(capacity)
    {
        let article = &state.articles[key];
        let Some(details) = article.details.as_deref() else {
            continue;
        };
        let y = body.y + (i - state.list_top) as u16 * rows;
        let row = Rect::new(r.x, y, r.width, rows);
        let selected = state.row == i && state.view != View::Tree;
        if selected {
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(BLUE))
                .bg(ACTIVE)
                .render(row, buf);
        }
        let mut copy = inset(row, 2, 0);
        let (initial, color) = feed_mark(article.feed, &details.feed_title);
        if ui.config.images && (r.width >= 50 || details.thumb.is_some()) {
            let picture = Rect::new(copy.x, copy.y + 1, width, height);
            if !details
                .thumb
                .as_ref()
                .is_some_and(|path| pics.tile(buf, path, picture, BG))
            {
                buf.set_style(picture, Style::new().bg(SIDE));
                label(
                    buf,
                    center(picture, 1, 1),
                    &initial.to_string(),
                    Style::new().fg(color).bold(),
                );
            }
            copy.x += width + 2;
            copy.width -= width + 2;
        }
        let mut pos = 1;
        for title in flow(&details.title, copy.width, (height - 2).min(3) as usize) {
            let color = if article.unread { INK } else { MUTED };
            label(buf, line(copy, pos), &title, Style::new().fg(color).bold());
            pos += 1;
        }
        let mut meta = line(copy, pos);
        if article.saved_at.is_some() {
            label(buf, meta, "★", GOLD);
            meta.x += 2;
            meta.width -= 2;
        }
        if article.unread {
            label(buf, meta, "●", BLUE);
            meta.x += 2;
            meta.width -= 2;
        }
        let age = if let Some(time) = article.saved_at.filter(|_| state.in_saved()) {
            let age = crate::store::age(time / 1000);
            if meta.width < 16 {
                format!(" · {age}")
            } else {
                format!(" · saved {age}")
            }
        } else {
            format!(" · {}", crate::store::age(article.published))
        };
        let source = clip(
            &details.feed_title,
            meta.width.saturating_sub(age.width() as u16),
        );
        label(
            buf,
            meta,
            &format!("{source}{age}"),
            if selected { BLUE } else { MUTED },
        );
        for snippet in flow(&details.snippet, copy.width, (height - pos).min(2) as usize) {
            pos += 1;
            label(buf, line(copy, pos), &snippet, BODY);
        }
        ui.hits.push((row, Action::Row(i)));
    }
    track(
        buf,
        Rect::new(main.x, body.y, main.width, body.height),
        state.list_top * rows as usize,
        state.rows.len() * rows as usize,
    );
}

enum Piece<'a> {
    Copy(String, Style),
    Lines(&'a [String]),
    Picture(&'a crate::parse::Resource, crate::pictures::Fit),
    More,
    Gap,
}
impl Piece<'_> {
    fn height(&self) -> usize {
        match self {
            Self::Lines(lines) => lines.len(),
            Self::Picture(_, fit) => fit.size.height as usize,
            _ => 1,
        }
    }
}

fn story(buf: &mut Buffer, area: Rect, state: &mut Reader, pics: &mut Pictures, ui: &mut Controls) {
    let full = state.article_mode == ArticleMode::Full;
    let fetching = state.article_mode == ArticleMode::Loading;
    let article = &state.articles[state.rows[state.row]];
    let Some(details) = article.details.as_deref() else {
        return;
    };
    let page = center(inset(area, 2, 0), 86, area.height);
    let viewport = Rect::new(page.x, page.y + 2, page.width, page.height - 4);
    let mut parts = vec![];
    let mut paragraph = |s: &str, style| {
        parts.extend(
            flow(s, page.width, usize::MAX)
                .into_iter()
                .map(|s| Piece::Copy(s, style)),
        );
    };
    paragraph(&details.title, Style::new().fg(INK).bold());
    let age = crate::store::age(article.published);
    let marker = if article.unread { "● Unread" } else { "" };
    let star = if article.saved_at.is_some() {
        "★ Saved"
    } else {
        ""
    };
    let byline = [star, marker, &details.feed_title, &details.author, &age]
        .into_iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ");
    paragraph(&byline, Style::new().fg(BLUE));
    parts.push(Piece::Gap);
    // Cache paragraph wrapping across scroll and image frames. The saved
    // excerpt can arrive after the snippet, even for the same article ID.
    if ui.wrapped.as_ref().is_none_or(|cache| {
        cache.id != article.id
            || cache.width != page.width
            || cache.full != full
            || (!full && cache.preview != details.excerpt)
    }) {
        let lines = if full {
            details
                .full
                .iter()
                .map(|part| match part {
                    Part::Text { text } => flow(text, page.width, usize::MAX),
                    Part::Image { .. } => Vec::new(),
                })
                .collect()
        } else {
            details
                .excerpt
                .lines()
                .map(|s| flow(s, page.width, usize::MAX))
                .collect()
        };
        ui.wrapped = Some(Wrapped {
            id: article.id,
            width: page.width,
            full,
            preview: if full {
                String::new()
            } else {
                details.excerpt.clone()
            },
            lines,
        });
    }
    let lines = &ui.wrapped.as_ref().unwrap().lines;
    if full {
        for (part, wrapped) in details.full.iter().zip(lines) {
            match part {
                Part::Text { .. } => parts.push(Piece::Lines(wrapped)),
                Part::Image { .. } if !ui.config.images => continue,
                Part::Image { src } => {
                    parts.push(Piece::Picture(src, pics.fit(src, page.width, 70)))
                }
            }
            parts.push(Piece::Gap);
        }
    } else {
        let start = parts.len();
        if details.excerpt.is_empty() {
            parts.push(Piece::Copy(
                "No text in this feed item.".into(),
                Style::new().fg(MUTED),
            ));
        }
        for (i, paragraph) in lines.iter().enumerate() {
            if i > 0 {
                parts.push(Piece::Gap);
            }
            parts.push(Piece::Lines(paragraph));
        }
        if ui.config.images
            && let Some(path) = &details.lead_image
        {
            // Count actual wrapped lines, including the space between paragraphs.
            let mut remaining = usize::from(ui.config.preview_lines);
            let mut reserved = start + 1;
            for piece in &parts[start..] {
                if matches!(piece, Piece::Gap) {
                    reserved += 1;
                } else {
                    let count = remaining.min(piece.height());
                    reserved += count;
                    remaining -= count;
                    if remaining == 0 {
                        break;
                    }
                }
            }
            let available = (viewport.height as usize).saturating_sub(reserved) as u16;
            let cap = (viewport.height * 3 / 5).max(3);
            if available >= 3 {
                let size = pics.fit(path, page.width, available.min(cap));
                parts.splice(start..start, [Piece::Picture(path, size), Piece::Gap]);
            } else {
                parts.push(Piece::Gap);
                parts.push(Piece::Picture(path, pics.fit(path, page.width, cap)));
            }
        }
        if details.link.is_some() {
            parts.push(Piece::Gap);
            parts.push(Piece::More);
        }
    }
    let total = parts.iter().map(Piece::height).sum::<usize>();
    let top = &mut state.full_top;
    *top = (*top).min(total.saturating_sub(viewport.height as usize));
    let mut y = -(*top as i32);
    for piece in &parts {
        if y >= viewport.height as i32 {
            break;
        }
        match piece {
            Piece::Lines(lines) => {
                let start = (-y).max(0) as usize;
                let count = (i32::from(viewport.height) - y.max(0)) as usize;
                for (j, text) in lines.iter().skip(start).take(count).enumerate() {
                    label(buf, line(viewport, y.max(0) as u16 + j as u16), text, INK);
                }
            }
            Piece::Copy(s, style) if y >= 0 => label(buf, line(viewport, y as u16), s, *style),
            Piece::More if y >= 0 => {
                let r = line(viewport, y as u16);
                let button = Rect::new(r.x, r.y, 16, 1);
                let caption = if fetching {
                    " Loading… "
                } else {
                    " Read more  ↵ "
                };
                label(buf, button, caption, Style::new().fg(BG).bg(BLUE).bold());
                ui.hits.push((button, Action::More));
            }
            Piece::Picture(path, size) => pics.paint(buf, path, *size, viewport, y),
            _ => {}
        }
        y += piece.height() as i32;
    }
    if total > viewport.height as usize {
        let shown = (*top + viewport.height as usize) * page.width as usize / total;
        for i in 0..page.width {
            let color = if usize::from(i) < shown { BLUE } else { EDGE };
            buf[(page.x + i, page.y + 1)].set_char('─').set_fg(color);
        }
    }
    let back = " Esc  Back ";
    let header = line(page, 0);
    label(buf, header, back, BLUE);
    ui.hits.push((
        Rect::new(header.x, header.y, back.len() as u16, 1),
        Action::Back,
    ));
    let position = format!("{} / {}", state.row + 1, state.rows.len());
    if page.width > 42 && ui.timing.is_none() {
        label(
            buf,
            center(header, position.len() as u16, 1),
            &position,
            MUTED,
        );
    }
    for (offset, text, delta) in [(16, " p Prev", -1), (7, "Next n ", 1)] {
        let button = Rect::new(page.right() - offset, page.y, 7, 1);
        label(buf, button, text, BODY);
        ui.hits.push((button, Action::Story(delta)));
    }
    let footer = line(page, page.height - 1);
    let status = if fetching {
        "Loading full article…"
    } else {
        &state.article_status
    };
    if let Some(message) = &state.input_error {
        label(buf, footer, message, ERROR);
    } else if !status.is_empty() {
        label(buf, footer, status, if fetching { BLUE } else { BODY });
    } else {
        let save = if article.saved_at.is_some() {
            "s Unsave"
        } else {
            "s Save"
        };
        let hint = if details.link.is_none() && page.width < 32 {
            "Feed text  ? Help"
        } else if details.link.is_none() {
            "Feed text only  ? Help"
        } else if page.width < 58 && !full {
            "f More  b Open  ?"
        } else if page.width < 58 {
            "b Browser  ? Help"
        } else if full {
            "b Browser   U Mark unread   ↑↓ Scroll   ? Help"
        } else {
            "f Read more   b Browser   U Mark unread   ? Help"
        };
        label(buf, footer, &format!("{save}  {hint}"), MUTED);
    }
}
