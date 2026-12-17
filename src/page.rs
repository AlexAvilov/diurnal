// Fetch only after Read more. An article id accompanies each reply so that
// navigating away cannot replace a different story with a late response.
use anyhow::{Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use dom_query::Document;
use dom_smoothie::{Config, Readability};
use std::{sync::Arc, thread};
use url::Url;

use crate::{
    model::Part,
    net,
    parse::{self, FeedOrigin, Resource},
};

pub fn extract(html: &str, base: &Url, feed: &Arc<FeedOrigin>) -> Result<Vec<Part>> {
    let config = Config {
        max_elements_to_parse: 60_000,
        ..Config::default()
    };
    let article = Readability::new(html, Some(base.as_str()), Some(config))?.parse()?;
    let doc = Document::fragment(article.content);
    doc.select("script, style, noscript, iframe, svg, form, nav, template")
        .remove();
    let mut parts = vec![];
    let mut text = String::new();
    let mut length = 0;
    let mut images = 0;
    let mut flush = |parts: &mut Vec<Part>, text: &mut String| {
        let content = parse::clean(text);
        text.clear();
        if !content.is_empty() {
            length += content.chars().count();
            parts.push(Part::Text { text: content });
        }
    };

    // Visit both ends of each block. Inline links and emphasis stay in their
    // surrounding paragraph, while an image can split a paragraph in two.
    let mut stack = vec![(doc.root(), false)];
    while let Some((node, closing)) = stack.pop() {
        if node.is_text() {
            text.push_str(&node.text());
            continue;
        }
        let name = node.node_name().unwrap_or_default();
        match name.as_ref() {
            "p" | "div" | "figure" | "figcaption" | "br" | "hr" | "pre" | "blockquote" | "li"
            | "section" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" => {
                flush(&mut parts, &mut text);
            }
            "img" if !closing && images < 80 => {
                if let Some(src) = parse::image_src(&node, base).and_then(|url| feed.resource(url))
                {
                    flush(&mut parts, &mut text);
                    parts.push(Part::Image { src });
                    images += 1;
                }
            }
            "td" | "th" => text.push(' '),
            _ => {}
        }
        if !closing {
            stack.push((node, true));
            stack.extend(node.children_it(true).map(|node| (node, false)));
        }
    }
    flush(&mut parts, &mut text);
    ensure!(length >= 80, "No readable article found");
    Ok(parts)
}

fn encoding(content_type: &str) -> &'static encoding_rs::Encoding {
    content_type
        .parse::<mime::Mime>()
        .ok()
        .and_then(|mime| {
            encoding_rs::Encoding::for_label(mime.get_param(mime::CHARSET)?.as_str().as_bytes())
        })
        .unwrap_or(encoding_rs::UTF_8)
}

fn fetch(article: &Resource) -> Result<Vec<Part>> {
    let response = net::get(article)?;
    let base = response.url().clone();
    let charset = encoding(
        response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default(),
    );
    let bytes = net::bytes(response, 5 * 1024 * 1024)?;
    extract(&charset.decode(&bytes).0, &base, &article.feed)
}

pub enum Event {
    Loaded(i64, Result<Vec<Part>>),
    Browser(i64, bool),
}

pub struct Pages {
    jobs: Sender<(i64, Resource)>,
    reply: Sender<Event>,
    opening: bool,
    events: Receiver<Event>,
}

impl Pages {
    pub fn new() -> Self {
        let (jobs, todo) = bounded::<(i64, Resource)>(2);
        let (reply, events) = bounded(4);
        for _ in 0..2 {
            let todo = todo.clone();
            let reply = reply.clone();
            thread::spawn(move || {
                for (id, url) in todo {
                    let result = std::panic::catch_unwind(|| fetch(&url))
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("Extraction failed")));
                    if reply.send(Event::Loaded(id, result)).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            jobs,
            opening: false,
            reply,
            events,
        }
    }

    pub fn request(&self, id: i64, url: Resource) -> bool {
        self.jobs.try_send((id, url)).is_ok()
    }

    pub fn poll(&mut self) -> Option<Event> {
        let event = self.events.try_recv().ok()?;
        if matches!(event, Event::Browser(..)) {
            self.opening = false;
        }
        Some(event)
    }

    pub fn browser(&mut self, id: i64, url: Resource) -> bool {
        if self.opening {
            return false;
        }
        self.opening = true;
        let reply = self.reply.clone();
        thread::spawn(move || {
            // Use the desktop URI handler, without a shell or command string.
            use std::process::{Command, Stdio};
            let opener = if cfg!(target_os = "macos") {
                "/usr/bin/open"
            } else {
                "xdg-open"
            };
            let opened = url.target().is_ok_and(|link| {
                Command::new(opener)
                    .arg(link.as_str())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            });
            let _ = reply.send(Event::Browser(id, opened));
        });
        true
    }
}

#[test]
fn decodes_declared_charsets_and_respects_a_bom() {
    let legacy = encoding("text/html; Charset=\"windows-1252\"");
    assert_eq!(legacy.decode(b"Caf\xe9 d\xe9j\xe0 vu").0, "Café déjà vu");
    assert_eq!(legacy.decode(b"\xef\xbb\xbfCaf\xc3\xa9").0, "Café");
    assert_eq!(
        encoding("text/html").decode("日本語".as_bytes()).0,
        "日本語"
    );
}
