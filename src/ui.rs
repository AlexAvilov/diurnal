use ratatui::{
    buffer::Buffer,
    layout::{Margin, Rect, Size},
    style::{Color, Style, Stylize},
    widgets::{Block, BorderType, Clear, Widget},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{model::{Action, Part, Reader, View}, pictures::Pictures};

const BG: Color = Color::Rgb(23, 26, 29);
const SIDE: Color = Color::Rgb(20, 23, 26);
const ACTIVE: Color = Color::Rgb(31, 42, 55);
const INK: Color = Color::Rgb(233, 236, 240);
const BODY: Color = Color::Rgb(181, 188, 196);
const MUTED: Color = Color::Rgb(142, 152, 164);
const EDGE: Color = Color::Rgb(52, 59, 68);
const BLUE: Color = Color::Rgb(101, 168, 248);
const ERROR: Color = Color::Rgb(255, 90, 114);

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
    if s.width() <= width as usize { return s.to_string(); }
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        used += ch.width().unwrap_or_default();
        if used >= usize::from(width) { break; }
        out.push(ch);
    }
    out.push('…');
    out
}

fn label(buf: &mut Buffer, r: Rect, text: &str, style: impl Into<Style>) {
    if r.is_empty() { return; }
    buf.set_stringn(r.x, r.y, clip(text, r.width), r.width as usize, style);
}

fn flow(s: &str, width: u16, limit: usize) -> Vec<String> {
    let plain = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let wrapped = textwrap::wrap(&plain, width as usize);
    let mut lines: Vec<String> = wrapped.iter().take(limit).map(ToString::to_string).collect();
    if wrapped.len() > limit && let Some(last) = lines.last_mut() {
        *last = clip(&format!("{last}…"), width);
    }
    lines
}

fn track(buf: &mut Buffer, r: Rect, top: usize, total: usize) {
    let height = r.height as usize;
    if total <= height { return; }
    let len = (height * height / total).max(1);
    let start = top.min(total - height) * (height - len) / (total - height);
    for i in start..start + len {
        buf[(r.right() - 1, r.y + i as u16)].set_char('▐').set_fg(EDGE);
    }
}

fn reveal(top: &mut usize, index: usize, count: usize, capacity: usize) {
    let capacity = capacity.max(1);
    *top = (*top).min(index).min(count.saturating_sub(capacity))
        .max((index + 1).saturating_sub(capacity));
}

#[derive(Default)]
pub struct Controls {
    pub hits: Vec<(Rect, Action)>,
    pub sidebar: Rect,
    pub timing: Option<f64>,
    pub notice: Option<&'static str>,
}

pub fn render(buf: &mut Buffer, state: &mut Reader, pics: &mut Pictures, ui: &mut Controls) {
    let mut area = buf.area;
    ui.hits.clear();
    ui.sidebar = Rect::default();
    buf.set_style(area, Style::new().bg(BG).fg(BODY));
    if area.width < 34 || area.height < 12 {
        label(buf, area,"Expand to 34 × 12  ·  q Quit", MUTED);
        return;
    }
    // Use the full footer width for import errors. Reserve extra lines so
    // the path and cause can wrap without covering any image cells.
    let error_lines = state.input_error.as_deref()
        .filter(|_| state.view != View::Reading && state.prompt.is_none())
        .map(|message| textwrap::wrap(message, usize::from(area.width - 2))
            .into_iter().take(usize::from(area.height - 11))
            .map(|s| s.into_owned()).collect::<Vec<_>>())
        .unwrap_or_default();
    area.height -= error_lines.len().saturating_sub(1) as u16;
    let mut main = area;
    if state.view != View::Reading {
        let width = if area.width >= 72 { (area.width / 5).max(19) }
            else if state.view == View::Tree { area.width } else { 0 };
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
        let error = state.sections[state.section].error.as_deref();
        let status = ui.notice.or(error).unwrap_or(&state.status);
        let mut top = if main.width == 0 { line(area, 0) } else { line(main, 0) };
        if ui.timing.is_some() { top.width = (area.width/2).saturating_sub(14 + top.x); }
        let color = if ui.notice.is_some() { BLUE } else if error.is_some() { ERROR } else { MUTED };
        label(buf, inset(top, 2, 0), status, color);
        let bottom = line(area, area.height - 1);
        buf.set_style(bottom, Style::new().bg(SIDE));
        let hint = if area.width < 67 { " Tab  Switch   a  Add   i  Import   r  Refresh   q  Quit" }
            else if state.view == View::Tree { " Tab  Stories   Enter  Select/expand   a  Add   i  Import   r  Refresh   m  Mark read   q  Quit" }
            else { " Tab  Feeds   Enter  Read   u  Unread   r  Refresh   m  Mark read   a  Add   i  Import   q  Quit" };
        if error_lines.is_empty() {
            label(buf, bottom, hint, MUTED);
        } else {
            for (i, message) in error_lines.iter().enumerate() {
                let row = line(buf.area, bottom.y + i as u16);
                buf.set_style(row, Style::new().bg(SIDE));
                label(buf, inset(row, 1, 0), message, ERROR);
            }
        }
    }
    if let Some((kind, value)) = &state.prompt {
        let bottom = line(area, area.height - 1);
        Clear.render(bottom, buf);
        buf.set_style(bottom, Style::new().bg(ACTIVE));
        let prompt = match kind {
            'a' => " Feed URL  ",
            'i' => " OPML path  ",
            _ => " Mark section read?  y / n ",
        };
        let tail = value.chars().rev().take((bottom.width as usize).saturating_sub(prompt.len()+2))
            .collect::<Vec<_>>().into_iter().rev().collect::<String>();
        label(buf, bottom, &format!("{prompt}{tail}▏"), INK);
    }
    if let Some(ms) = ui.timing {
        let s = if area.width < 55 { format!(" {ms:.2} ms ") }
            else { format!(" {}  {:.2} ms ", pics.mode(), ms) };
        let r = center(line(area, 0), s.len() as u16, 1);
        label(buf, r, &s, Style::new().bg(BLUE).fg(BG).bold());
    }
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
    label(buf, line(r, 1)," Feeds", Style::new().fg(accent).bold());
    let visible = state.visible();
    let gap = if side.height >= 26 { 2 } else { 1 };
    let capacity = (side.height - 3).div_ceil(gap) as usize;
    let cursor = visible.iter().position(|&i| i == state.section).unwrap_or(0);
    reveal(&mut state.tree_top, cursor, visible.len(), capacity);
    let colors = [BLUE, Color::Rgb(231, 125, 116), Color::Rgb(135, 191, 166), Color::Rgb(199, 161, 230), Color::Rgb(242, 183, 90)];
    for (n, &i) in visible.iter().skip(state.tree_top).take(capacity).enumerate() {
        let item = &state.sections[i];
        let row = line(r, 3 + n as u16 * gap);
        let selected = i == state.section;
        if selected {
            buf.set_style(row, Style::new().bg(if focused {ACTIVE} else { Color::Rgb(8, 11, 14) }));
        }
        let left = row.x + 1 + (item.depth * 2).min(row.width.saturating_sub(12));
        let mut name_x = left + 2;
        if let Some(expanded) = item.expanded {
            buf[(left, row.y)].set_char(if expanded { 'v' } else { '>' }).set_fg(BODY);
        } else if i == 0 {
            buf[(left, row.y)].set_char('▤').set_fg(BLUE);
        } else {
            let icon_area = Rect::new(left, row.y, 2, 1);
            name_x += 1;
            if !item.icon.as_ref().is_some_and(|path|
                pics.icon(buf, path, icon_area)
            ) {
                let initial = item.name.chars().find(|c| c.width() == Some(1)).unwrap_or('●');
                buf[(left, row.y)].set_char(initial.to_ascii_uppercase())
                    .set_bg(colors[i % colors.len()]).set_fg(BG);
            }
        }
        let color = if item.error.is_some() { ERROR } else if selected { BLUE } else { BODY };
        let mut style = Style::new().fg(color);
        let mut end = row.right() - 1;
        if item.unread > 0 {
            style = style.bold();
            let count = item.unread.to_string();
            let x = end.saturating_sub(count.len() as u16).max(name_x + 1);
            label(buf, Rect::new(x, row.y, end - x, 1), &count, if item.error.is_some() { ERROR } else { MUTED });
            end = x - 1;
        }
        label(buf, Rect::new(name_x, row.y, end - name_x, 1), &item.name, style);
        ui.hits.push((Rect::new(0, row.y, side.width, gap.min(side.bottom() - row.y)), Action::Section(i)));
    }
}

fn list(buf: &mut Buffer, main: Rect, state: &mut Reader, pics: &mut Pictures, ui: &mut Controls) {
    let r = center(inset(main, 1, 0), 102, main.height);
    let section = &state.sections[state.section];
    let tabs = [format!(" {} Unread ", section.unread), " All articles ".to_string()];
    let mut head = inset(line(r, 1), 1, 0);
    for (i, tab) in tabs.iter().enumerate().rev() {
        let width = (tab.len() as u16).min(head.width);
        let rect = Rect::new(head.right() - width, head.y, width, 1);
        let style = if state.unread_only != (i == 0) {
            ui.hits.push((rect, Action::ToggleUnread));
            Style::new().bg(SIDE).fg(MUTED)
        } else { Style::new().bg(ACTIVE).fg(BLUE).bold() };
        label(buf, rect, tab, style);
        head.width -= width;
    }
    head.width = head.width.saturating_sub(1);
    label(buf, head, &section.name, Style::new().fg(INK).bold());
    let body = Rect::new(r.x, 3, r.width, r.height - 4);
    if state.rows.is_empty() {
        let msg = if state.loading { "Opening library…" }
            else if section.error.is_some() { "This feed could not refresh" }
            else if state.sections.len() == 1 { "Welcome to Diurnal" }
            else if state.status.starts_with("Refreshing") { "Checking for stories…" }
            else if state.unread_only { "All caught up" }
            else { "No articles in this section" };
        let content = inset(body, 2, 1);
        label(buf, content, msg, Style::new().fg(INK).bold());
        let help = if state.sections.len() == 1 {
            "a  Add a feed URL    i  Import an OPML file"
        } else if state.unread_only { "u  Show all articles" } else { "r  Refresh feeds" };
        if !state.loading {
            for (i, text) in flow(help, content.width, 3).iter().enumerate() {
                label(buf, line(content, 2 + i as u16), text, BLUE);
            }
        }
        return;
    }
    let rows = if body.height >= 40 { 10 } else { body.height.min(9) };
    let height = rows - 2;
    let width = pics.thumb_width(height).min((r.width / 3).max(10));
    let capacity = (body.height / rows).max(1) as usize;
    reveal(&mut state.list_top, state.row, state.rows.len(), capacity);
    for (i, &key) in state.rows.iter().enumerate().skip(state.list_top)
        .take(body.height.div_ceil(rows) as usize) {
        let article = &state.articles[key];
        let y = body.y + (i - state.list_top) as u16 * rows;
        let row = Rect::new(r.x, y, r.width, rows.min(body.bottom() - y));
        let selected = state.row == i && state.view != View::Tree;
        if selected {
            Block::bordered().border_type(BorderType::Rounded)
                .border_style(Style::new().fg(BLUE)).bg(ACTIVE).render(row, buf);
        }
        let mut copy = inset(row, 2, 0);
        if let Some(path) = article.thumb.as_ref() {
            let picture = Rect::new(copy.x, copy.y, width, copy.height);
            pics.paint(buf, path, Size::new(width, height), picture, 1);
            copy.x += width + 2;
            copy.width -= width + 2;
        }
        let mut pos = 1;
        for title in flow(&article.title, copy.width, (height - 4).min(3) as usize) {
            let color = if article.unread { INK } else { MUTED };
            label(buf, line(copy, pos), &title, Style::new().fg(color).bold());
            pos += 1;
        }
        label(buf, line(copy, pos), &article.feed_title, if selected { BLUE } else { MUTED });
        for snippet in flow(&article.snippet, copy.width, 2) {
            pos += 1;
            label(buf, line(copy, pos), &snippet, BODY);
        }
        label(buf, line(copy, height), &article.age, MUTED);
        ui.hits.push((row, Action::Row(i)));
    }
    track(buf, Rect::new(main.x, body.y, main.width, body.height),
        state.list_top * rows as usize, state.rows.len() * rows as usize);
}

enum Piece<'a> {
    Copy(String, Style),
    Picture(&'a crate::parse::Resource, Size),
    More,
    Gap,
}
impl Piece<'_> {
    fn height(&self) -> usize {
        match self {
            Self::Picture(_, size) => size.height as usize,
            _ => 1,
        }
    }
}

fn story(buf: &mut Buffer, area: Rect, state: &mut Reader, pics: &mut Pictures, ui: &mut Controls) {
    let full = !state.articles[state.rows[state.row]].full.is_empty();
    let article = &state.articles[state.rows[state.row]];
    let page = center(inset(area, 2, 0), 86, area.height);
    let viewport = Rect::new(page.x, page.y + 2, page.width, page.height - 4);
    let mut parts = vec![];
    let mut paragraph = |s: &str, style| {
        parts.extend(flow(s, page.width, usize::MAX).into_iter().map(|s| Piece::Copy(s, style)));
    };
    paragraph(&article.title, Style::new().fg(INK).bold());
    let byline = [&article.feed_title, &article.author, &article.age].into_iter()
        .map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("   ·   ");
    paragraph(&byline, Style::new().fg(BLUE));
    parts.push(Piece::Gap);
    let text = |s: &str| flow(s, page.width, usize::MAX).into_iter().map(|s| Piece::Copy(s, Style::new().fg(INK)));
    if full {
        for part in &article.full {
            match part {
                Part::Text { text: s } => parts.extend(text(s)),
                Part::Image { src } => parts.push(Piece::Picture(src, pics.fit(src, page.width, 70))),
            }
            parts.push(Piece::Gap);
        }
    } else {
        if let Some(path) = &article.lead_image {
            let height = (viewport.height * 3 / 5).max(4);
            parts.push(Piece::Picture(path, pics.fit(path, page.width, height)));
            parts.push(Piece::Gap);
        }
        if article.excerpt.is_empty() {
            parts.push(Piece::Copy("No text in this feed item.".into(), Style::new().fg(MUTED)));
        }
        for (i, paragraph) in article.excerpt.lines().enumerate() {
            if i > 0 { parts.push(Piece::Gap); }
            parts.extend(text(paragraph));
        }
        if article.link.is_some() {
            parts.push(Piece::Gap);
            parts.push(Piece::More);
        }
    }
    let total = parts.iter().map(Piece::height).sum::<usize>();
    let top = &mut state.full_top;
    *top = (*top).min(total.saturating_sub(viewport.height as usize));
    let mut y = -(*top as i32);
    for piece in &parts {
        if y >= viewport.height as i32 { break; }
        match piece {
            Piece::Copy(s, style) if y>=0 => label(buf, line(viewport, y as u16), s, *style),
            Piece::More if y >= 0 => {
                let r = line(viewport, y as u16);
                let button = Rect::new(r.x, r.y, 16, 1);
                let caption = if state.fetching { " Loading… " } else { " Read more  ↵ " };
                label(buf, button, caption, Style::new().fg(BG).bg(BLUE).bold());
                ui.hits.push((button, Action::More));
            }
            Piece::Picture(path, size) => pics.paint(buf, path, *size, viewport, y),
            _ => {}
        }
        y += piece.height() as i32;
    }
    track(buf, Rect::new(area.x, viewport.y, area.width, viewport.height), *top, total);
    let back = " Esc  Back ";
    let header = line(page, 0);
    label(buf, header, back, BLUE);
    ui.hits.push((Rect::new(header.x, header.y, back.len() as u16, 1), Action::Back));
    let position = format!("{} / {}", state.row + 1, state.rows.len());
    if page.width > 42 && ui.timing.is_none() {
        label(buf, center(header, position.len() as u16, 1), &position, MUTED);
    }
    for (offset, text, delta) in [(14, " p Prev", -1), (7, "Next n ", 1)] {
        let button = Rect::new(page.right() - offset, page.y, 7, 1);
        label(buf, button, text, BODY);
        ui.hits.push((button, Action::Story(delta)));
    }
    let footer = line(page, page.height - 1);
    let status = if state.fetching { "Loading full article…" } else { &state.article_status };
    if !status.is_empty() {
        label(buf, footer, status, if state.fetching { BLUE } else { BODY });
    } else if article.link.is_none() {
        label(buf, footer, "Feed text only  ·  No publisher link", MUTED);
    } else {
        let hint = if full { "b  Browser    ↑ ↓  Scroll    Esc  Back" }
            else if page.width < 50 { "f  Read more   b  Browser" }
            else { "f  Read more    b  Browser    ↑ ↓  Scroll    Esc  Back" };
        label(buf, footer, hint, MUTED);
    }
}
