// Fetch only after Read more. An article id accompanies each reply so that
// navigating away cannot replace a different story with a late response.
use anyhow::{Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use dom_query::{Document, NodeRef};
use dom_smoothie::{Config, Readability};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    thread,
};
use url::Url;

use crate::{
    model::Part,
    net,
    parse::{self, FeedOrigin, Resource},
};

// Readability can drop a standalone figure while keeping both surrounding
// paragraphs. Mark the source order before cleanup, within each story only.
// A surviving paragraph anchors missing images from its own article. Never
// collect every image on the publisher's page.
const ORDER: &str = "data-diurnal-order";
const MAX_IMAGES: usize = 80;
const MAX_ELEMENTS: usize = 60_000;
#[derive(Default)]
struct Originals {
    groups: Vec<VecDeque<(usize, String)>>,
    // A picture's fallback URL can also be the feed or Open Graph cover.
    alternatives: HashMap<String, String>,
}

#[derive(Clone, Copy, Default)]
struct Context {
    group: Option<usize>,
    scope: parse::MediaScope,
    figure: bool,
    linked_story: bool,
}

// Handle the common lazy placeholder + noscript pair before Readability can
// replace an already checked image with an unchecked fallback.
fn fallback(node: &NodeRef<'_>, base: &Url) -> Option<String> {
    let wrapper = node.next_element_sibling().or_else(|| {
        // Some lazy loaders put only the placeholder inside a wrapper.
        let parent = node.parent()?;
        if node.prev_element_sibling().is_some()
            || !matches!(
                parent.node_name().as_deref(),
                Some("span" | "div" | "picture" | "a" | "figure")
            )
        {
            return None;
        }
        parent.next_element_sibling()
    })?;
    if wrapper.node_name().as_deref() != Some("noscript") {
        return None;
    }
    let mut scope = parse::MediaScope::Visible;
    let mut current = wrapper;
    // Follow only a single fallback, optionally wrapped in a picture.
    for _ in 0..3 {
        let name = current.node_name()?;
        scope = scope.enter(&current, &name, &current.attr("class").unwrap_or_default());
        if scope != parse::MediaScope::Visible {
            return None;
        }
        match name.as_ref() {
            "img" => return parse::image_src(&current, base),
            "noscript" | "picture" => {
                let mut children = current
                    .children_it(false)
                    .filter(|n| n.is_element() && n.node_name().as_deref() != Some("source"));
                current = children.next()?;
                if children.next().is_some() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    None
}

fn prepare_images(doc: &Document, base: &Url) -> Originals {
    doc.select(
        r##"a.sr-only[href^="#"], a.skip-link[href^="#"], .author-mini-bio, .component-most-read"##,
    )
    .remove();
    let mut originals = Originals::default();
    let mut stack = vec![(doc.root(), Context::default())];
    let mut order = 0;
    // Bound expansion of very short relative paths against a long base URL.
    let mut url_budget = 8 * 1024 * 1024;
    while let Some((node, mut ctx)) = stack.pop() {
        if node.is_element() {
            node.remove_attr(ORDER);
            let name = node.node_name().unwrap_or_default();
            if matches!(
                name.as_ref(),
                "script" | "style" | "template" | "svg" | "noscript"
            ) {
                continue;
            }
            let class = node.attr("class").unwrap_or_default();
            ctx.scope = ctx.scope.enter(&node, &name, &class);
            if name.as_ref() == "article"
                || node.attr("role").as_deref() == Some("article")
                || (ctx.group.is_none() && parse::story_body(&node, &class))
            {
                ctx.group = Some(originals.groups.len());
                originals.groups.push(VecDeque::new());
            }
            ctx.figure |= matches!(name.as_ref(), "figure" | "picture");
            if name.as_ref() == "a"
                && let Some(href) = node.attr("href")
            {
                let path = href.split(['?', '#']).next().unwrap_or_default();
                ctx.linked_story = !path.is_empty()
                    && !matches!(
                        path.rsplit('.')
                            .next()
                            .unwrap_or_default()
                            .to_ascii_lowercase()
                            .as_str(),
                        "png" | "gif" | "jpg" | "jpeg" | "webp"
                    );
            }
            if name.as_ref() == "picture"
                && node
                    .children_it(false)
                    .any(|n| n.node_name().as_deref() == Some("source"))
                && !node
                    .children_it(false)
                    .any(|n| n.node_name().as_deref() == Some("img"))
            {
                node.append_html("<img>");
            }
            if name.as_ref() == "img" {
                if ctx.scope != parse::MediaScope::Visible || url_budget == 0 {
                    node.remove_from_parent();
                    continue;
                }
                let Some(src) = parse::image_src(&node, base).or_else(|| fallback(&node, base))
                else {
                    node.remove_from_parent();
                    continue;
                };
                let alternative = node
                    .attr("src")
                    .and_then(|raw| parse::image_link(base, &raw));
                url_budget = usize::saturating_sub(
                    url_budget,
                    src.len() + alternative.as_ref().map_or(0, String::len),
                );
                if let Some(alt) = alternative
                    && alt != src
                {
                    originals
                        .alternatives
                        .insert(image_key(&alt), image_key(&src));
                }
                let direct = node.parent().is_some_and(|parent| {
                    matches!(parent.node_name().as_deref(), Some("article" | "header"))
                        || parse::story_body(&parent, &parent.attr("class").unwrap_or_default())
                });
                // Inline images survive with their text. Only recover standalone
                // editorial media, never an image from a discarded link card.
                if let Some(g) = ctx.group
                    && !ctx.linked_story
                    && (ctx.figure || direct || node.attr("itemprop").as_deref() == Some("image"))
                {
                    originals.groups[g].push_back((order + 1, src.clone()));
                }
                node.remove_all_attrs();
                node.set_attr("src", &src);
            }
            if matches!(
                name.as_ref(),
                "p" | "img" | "figcaption" | "h2" | "h3" | "blockquote"
            ) {
                order += 1;
                if let Some(g) = ctx.group {
                    node.set_attr(ORDER, &format!("{g}-{order}"));
                }
            }
        }
        stack.extend(node.children_it(true).map(|child| (child, ctx)));
    }
    doc.select("noscript, picture source").remove();
    originals
}

fn anchor(node: &NodeRef<'_>) -> Option<(usize, usize)> {
    let raw = node.attr(ORDER)?;
    let (g, pos) = raw.split_once('-')?;
    Some((g.parse().ok()?, pos.parse().ok()?))
}

// Compare resizing variants without discarding query parameters that
// identify distinct photos served from the same endpoint.
fn image_key(src: &str) -> String {
    let src = src.split('#').next().unwrap_or_default();
    let (path, params) = src.split_once('?').unwrap_or((src, ""));
    let mut key = path.to_owned();
    // BBC feeds and pages use different size directories for the same photo.
    if let Some(rest) = path.strip_prefix("https://ichef.bbci.co.uk/ace/")
        && let Some((variant, photo)) = rest.split_once("/cpsprodpb/")
        && let Some(("standard" | "branded_news", width)) = variant.split_once('/')
        && width.parse::<u32>().is_ok()
    {
        key = format!("https://ichef.bbci.co.uk/ace/cpsprodpb/{photo}");
    }
    // WordPress stores crops of the same upload as separate files.
    if path.contains("/wp-content/uploads/")
        && let Some((mut stem, ext)) = path.rsplit_once('.')
        && matches!(
            ext.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "gif"
        )
    {
        let mut ext = ext.to_ascii_lowercase();
        if ext == "webp"
            && let Some((original, format)) = stem.rsplit_once('.')
            && matches!(format.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg")
        {
            stem = original;
            ext = format.to_ascii_lowercase();
        }
        if let Some((original, size)) = stem.rsplit_once('-')
            && let Some((width, height)) = size.split_once('x')
            && [width, height]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            stem = original;
        }
        key.truncate(stem.strip_suffix("-scaled").unwrap_or(stem).len());
        key.push('.');
        key.push_str(&ext);
    }
    let mut fields = params
        .split('&')
        .filter(|param| {
            let (name, value) = param.split_once('=').unwrap_or((param, ""));
            !param.is_empty()
                && !match name.to_ascii_lowercase().as_str() {
                    "w" | "width" | "h" | "height" | "resize" | "fit" | "crop" | "quality"
                    | "format" | "fm" | "dpr" | "auto" => true,
                    "ssl" => matches!(value, "1" | "0"),
                    "strip" => matches!(value, "all" | "info" | "color"),
                    "q" => value.parse::<u8>().is_ok(),
                    _ => false,
                }
        })
        .collect::<Vec<_>>();
    if !fields.is_empty() {
        fields.sort_unstable();
        key.push('?');
        key.push_str(&fields.join("&"));
    }
    key
}

pub fn add_lead(
    parts: &mut Vec<Part>,
    lead: Option<&Resource>,
    alternatives: &HashMap<String, String>,
) {
    let Some(lead) = lead else {
        return;
    };
    if matches!(parts.first(), Some(Part::Image { .. })) {
        return;
    }
    let key = image_key(&lead.url);
    let mut count = 0;
    for part in &*parts {
        if let Part::Image { src } = part {
            count += 1;
            let id = image_key(&src.url);
            if id == key || alternatives.get(&key) == Some(&id) {
                return;
            }
        }
    }
    if count < MAX_IMAGES
        && let Ok(url) = lead.target()
        && parse::image_link(&url, &lead.url).is_some()
    {
        parts.insert(0, Part::Image { src: lead.clone() });
    }
}

pub fn extract(
    html: &str,
    base: &Url,
    feed: &Arc<FeedOrigin>,
    feed_lead: Option<&Resource>,
) -> Result<Vec<Part>> {
    let config = Config {
        max_elements_to_parse: MAX_ELEMENTS,
        ..Config::default()
    };
    let mut reader = Readability::new(html, Some(base.as_str()), Some(config))?;
    ensure!(
        reader
            .doc
            .root()
            .descendants_it()
            .filter(|node| node.is_element())
            .count()
            <= MAX_ELEMENTS,
        "Article too large"
    );
    let mut originals = prepare_images(&reader.doc, base);
    let article = reader.parse()?;
    let doc = Document::fragment(article.content);
    doc.select("script, style, noscript, iframe, svg, form, nav, template")
        .remove();
    let mut parts = vec![];
    let mut text = String::new();
    let mut images = HashSet::new();
    let mut used = HashSet::new();
    let flush = |parts: &mut Vec<Part>, text: &mut String| {
        let content = parse::clean(text);
        text.clear();
        if !content.is_empty() {
            parts.push(Part::Text { text: content });
        }
    };

    let mut image = |parts: &mut Vec<Part>, text: &mut String, url: String| {
        if images.len() < MAX_IMAGES
            && let Some(src) = feed.resource(url)
            && images.insert(image_key(&src.url))
        {
            flush(parts, text);
            parts.push(Part::Image { src });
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
        if !closing
            && let Some((g, pos)) = anchor(&node)
            && let Some(group) = originals.groups.get_mut(g)
        {
            used.insert(g);
            while let Some((_, url)) = group.pop_front_if(|(order, _)| *order <= pos) {
                image(&mut parts, &mut text, url);
            }
        }
        match name.as_ref() {
            "p" | "div" | "figure" | "figcaption" | "br" | "hr" | "pre" | "blockquote" | "li"
            | "section" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" => {
                flush(&mut parts, &mut text);
            }
            "img" if !closing => {
                if let Some(url) = node.attr("src").and_then(|s| parse::image_link(base, &s)) {
                    image(&mut parts, &mut text, url);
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
    for (g, group) in originals.groups.into_iter().enumerate() {
        if used.contains(&g) {
            for (_, url) in group {
                image(&mut parts, &mut text, url);
            }
        }
    }
    let lead = article
        .image
        .and_then(|v| parse::image_link(base, &v))
        .and_then(|url| feed.resource(url));
    add_lead(&mut parts, lead.as_ref(), &originals.alternatives);
    add_lead(&mut parts, feed_lead, &originals.alternatives);
    let length: usize = parts
        .iter()
        .map(|p| match p {
            Part::Text { text } => text.chars().count(),
            _ => 0,
        })
        .sum();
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

fn fetch(article: &Resource, lead: Option<&Resource>) -> Result<Vec<Part>> {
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
    extract(&charset.decode(&bytes).0, &base, &article.feed, lead)
}

pub enum Event {
    Loaded(i64, Result<Vec<Part>>),
    Browser(i64, bool),
}

pub struct Pages {
    jobs: Sender<(i64, Resource, Option<Resource>)>,
    reply: Sender<Event>,
    opening: bool,
    events: Receiver<Event>,
}

impl Pages {
    pub fn new() -> Self {
        let (jobs, todo) = bounded::<(i64, Resource, Option<Resource>)>(2);
        let (reply, events) = bounded(4);
        for _ in 0..2 {
            let todo = todo.clone();
            let reply = reply.clone();
            thread::spawn(move || {
                for (id, url, lead) in todo {
                    let result = std::panic::catch_unwind(|| fetch(&url, lead.as_ref()))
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

    pub fn request(&self, id: i64, url: Resource, lead: Option<Resource>) -> bool {
        self.jobs.try_send((id, url, lead)).is_ok()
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
