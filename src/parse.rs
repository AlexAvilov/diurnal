use std::{
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use dom_query::{Document, NodeRef};
use feed_rs::{model::Entry, parser};
use sha2::{Digest, Sha256};
use url::Url;

// Only printable glyphs reach the widget buffer. Parse whole escape sequences
// before normalizing whitespace, including OSC hyperlinks and DCS payloads.
#[derive(Default)]
struct Printable(String);

impl vte::Perform for Printable {
    fn print(&mut self, ch: char) {
        if !ch.is_control() && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            self.0.push(ch);
        }
    }

    fn execute(&mut self, ch: u8) {
        if ch.is_ascii_whitespace() {
            self.0.push(' ');
        }
    }
}

fn printable(input: &str) -> String {
    let mut out = Printable::default();
    vte::Parser::new().advance(&mut out, input.as_bytes());
    out.0
}

pub fn clean(input: &str) -> String {
    printable(input)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// Keep both the cause and the literal spaces in file names on both output paths.
pub fn diagnostic(error: &anyhow::Error) -> String {
    printable(&format!("{error:#}"))
}

pub fn url(value: &str) -> Result<Url> {
    ensure!(
        value.len() <= 8192 && !value.chars().any(char::is_control),
        "Invalid URL"
    );
    let url = Url::parse(value.trim()).context("Enter an absolute feed URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "Use an HTTP or HTTPS URL without embedded credentials"
    );
    ensure!(url.as_str().len() <= 8192, "Invalid URL");
    Ok(url)
}

fn restricted_v4(ip: Ipv4Addr) -> bool {
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_documentation()
        || matches!(
            ip.octets(),
            [0, ..] | [100, 64..=127, ..] | [192, 0, 0, _] | [198, 18..=19, ..] | [240..=255, ..]
        )
}

// The literal URL check and the connector's DNS filter must agree.
pub fn restricted(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => restricted_v4(ip),
        IpAddr::V6(ip) => {
            if ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_multicast()
            {
                return true;
            }
            let (high, low) = match ip.segments() {
                [0xfec0..=0xfeff, ..] | [0x2001, 0xdb8, ..] | [0x100, 0, 0, 0, ..] => return true,
                // RFC 8215 allows multiple translation layouts within this local-use /48.
                [0x64, 0xff9b, 1, ..] => return true,
                [0, 0, 0, 0, 0, 0, hi, lo] => (hi, lo), // IPv4-compatible
                [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => (hi, lo), // NAT64 well-known /96
                [0x2002, hi, lo, ..] => (hi, lo),       // 6to4
                [0x2001, 0, .., hi, lo] => (!hi, !lo),  // Teredo client
                _ => return false,
            };
            restricted_v4(Ipv4Addr::from_bits(
                (u32::from(high) << 16) | u32::from(low),
            ))
        }
    }
}

fn public_target(target: &Url) -> bool {
    match target.host() {
        Some(url::Host::Ipv4(ip)) => !restricted(ip.into()),
        Some(url::Host::Ipv6(ip)) => !restricted(ip.into()),
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            !matches!(name, "" | "localhost" | "local")
                && !name.ends_with(".localhost")
                && !name.ends_with(".local")
        }
        None => false,
    }
}

pub fn allowed_target(base: &Url, target: &Url) -> bool {
    if base.scheme() == "https" && target.scheme() == "http" {
        return false;
    }
    base.origin() == target.origin() || (public_target(base) && public_target(target))
}

// Only a subscription can grant local access. Article URLs, redirects and
// HTML base URLs must never become the source of that permission.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FeedOrigin {
    origin: url::Origin,
    pub local: bool,
}

impl FeedOrigin {
    pub fn new(subscription: &Url, local: bool) -> Self {
        Self {
            origin: subscription.origin(),
            local: local || !public_target(subscription),
        }
    }

    pub fn allows(&self, target: &Url) -> bool {
        if self.local {
            self.origin == target.origin()
        } else {
            public_target(target)
                && !matches!(&self.origin, url::Origin::Tuple(scheme, _, _) if scheme == "https" && target.scheme() == "http")
        }
    }

    pub fn resource(self: &Arc<Self>, url: String) -> Option<Resource> {
        let resource = Resource {
            url,
            feed: self.clone(),
        };
        // Older library rows can predate the current fetch policy.
        resource.target().ok()?;
        Some(resource)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Resource {
    pub url: String,
    pub feed: Arc<FeedOrigin>,
}

impl Resource {
    pub fn target(&self) -> Result<Url> {
        let target = url(&self.url)?;
        ensure!(self.feed.allows(&target), "Blocked feed resource");
        Ok(target)
    }
}

pub fn link(base: &Url, value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('#') || value.chars().any(char::is_control) {
        return None;
    }
    let parsed = base.join(value).ok()?;
    if !allowed_target(base, &parsed) {
        return None;
    }
    url(parsed.as_str()).ok().map(Into::into)
}

pub fn hash(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

#[derive(Debug)]
pub enum Outline {
    Folder(String, Vec<Outline>),
    Feed(String, String),
    LocalFeed(String, String),
}

pub struct Subscriptions {
    pub outlines: Vec<Outline>,
    pub skipped: usize,
}

pub fn opml(input: &str) -> Result<Subscriptions> {
    fn children(
        node: roxmltree::Node<'_, '_>,
        depth: usize,
        skipped: &mut usize,
    ) -> Result<Vec<Outline>> {
        ensure!(depth <= 64, "OPML folders exceed 64 levels");
        let mut list = Vec::new();
        for item in node.children().filter(|n| n.has_tag_name("outline")) {
            let attr = |key: &str| {
                item.attributes()
                    .find(|a| a.name().eq_ignore_ascii_case(key))
                    .map(|a| a.value().trim())
            };
            let title = clean(
                attr("title")
                    .filter(|s| !s.is_empty())
                    .or_else(|| attr("text"))
                    .unwrap_or_default(),
            );
            if let Some(raw) = attr("xmlUrl") {
                match url(raw) {
                    Ok(feed) if public_target(&feed) => {
                        list.push(Outline::Feed(title, feed.into()))
                    }
                    _ => *skipped += 1,
                }
            } else if attr("type").is_some_and(|s| s.eq_ignore_ascii_case("rss")) {
                *skipped += 1;
            } else if attr("url").is_none() {
                let nested = children(item, depth + 1, skipped)?;
                if title.is_empty() {
                    list.extend(nested);
                } else {
                    list.push(Outline::Folder(title, nested));
                }
            }
        }
        Ok(list)
    }
    let doc = roxmltree::Document::parse(input.trim_start_matches('\u{feff}'))?;
    let root = doc.root_element();
    ensure!(root.has_tag_name("opml"), "Expected OPML");
    let body = root
        .children()
        .find(|n| n.has_tag_name("body"))
        .context("OPML has no body")?;
    let mut skipped = 0;
    let outlines = children(body, 0, &mut skipped)?;
    fn has_feed(items: &[Outline]) -> bool {
        items.iter().any(|item| match item {
            Outline::Feed(..) | Outline::LocalFeed(..) => true,
            Outline::Folder(_, nested) => has_feed(nested),
        })
    }
    ensure!(
        skipped == 0 || has_feed(&outlines),
        "No valid feeds in OPML ({skipped} invalid)"
    );
    Ok(Subscriptions { outlines, skipped })
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum MediaScope {
    #[default]
    Visible,
    Decorative,
    Blocked,
}

pub fn story_body(node: &NodeRef<'_>, class: &str) -> bool {
    node.attr("itemprop").as_deref() == Some("articleBody")
        || class.split_ascii_whitespace().any(|s| {
            matches!(
                s,
                "entry-content"
                    | "article-body"
                    | "article-content"
                    | "post-content"
                    | "story-body"
                    | "story-content"
            )
        })
}

fn tiny(value: &str) -> bool {
    let size = value.trim().to_ascii_lowercase();
    size.strip_suffix("px")
        .unwrap_or(&size)
        .trim()
        .parse::<f32>()
        .is_ok_and(|n| n <= 2.)
}

fn declarations(style: &str) -> impl Iterator<Item = (&str, &str)> {
    style
        .split(';')
        .filter_map(|field| field.split_once(':'))
        .map(|(key, value)| {
            (
                key.trim(),
                value.split('!').next().unwrap_or_default().trim(),
            )
        })
}

// Aspect-ratio wrappers often have height zero. Check the actual image,
// accounting for publishers that stretch a 0 x 0 box with min-width/height.
fn tiny_image(img: &NodeRef<'_>) -> bool {
    let style = img.attr("style").unwrap_or_default();
    [("width", "min-width"), ("height", "min-height")]
        .iter()
        .any(|(dimension, minimum)| {
            let mut small = img.attr(dimension).is_some_and(|n| tiny(&n));
            for (key, value) in declarations(&style) {
                if key.eq_ignore_ascii_case(dimension) {
                    small = tiny(value);
                } else if key.eq_ignore_ascii_case(minimum) && !value.is_empty() && !tiny(value) {
                    return false;
                }
            }
            small
        })
}

fn hidden_class(class: &str) -> bool {
    let mut hidden = false;
    let mut responsive = false;
    for token in class.split_ascii_whitespace() {
        match token {
            "visually-hidden" | "sr-only" => return true,
            "hidden" => hidden = true,
            _ => {
                responsive |= matches!(
                    token.rsplit_once(':'),
                    Some((
                        _,
                        "block" | "flex" | "grid" | "inline" | "inline-block" | "inline-flex"
                    ))
                )
            }
        }
    }
    hidden && !responsive
}

impl MediaScope {
    pub fn enter(self, node: &NodeRef<'_>, name: &str, class: &str) -> Self {
        if self == Self::Blocked
            || matches!(name, "nav" | "aside" | "footer" | "form" | "iframe")
            || node.has_attr("hidden")
            || node.has_attr("data-ad-slot")
            || node
                .attr("aria-hidden")
                .is_some_and(|s| s.eq_ignore_ascii_case("true"))
            || node
                .attr("aria-label")
                .is_some_and(|s| s.eq_ignore_ascii_case("advertisement"))
            || hidden_class(class)
            || node.attr("style").is_some_and(|style| {
                declarations(&style).any(|(key, value)| {
                    (key.eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("none"))
                        || (key.eq_ignore_ascii_case("visibility")
                            && value.eq_ignore_ascii_case("hidden"))
                })
            })
        {
            return Self::Blocked;
        }
        // Layout names and tags on a story can describe its topic. Only
        // reset class-name guesses here, never an explicit ad or hidden parent.
        if matches!(name, "html" | "body" | "main") {
            return Self::Visible;
        }
        let boundary = name == "article"
            || node.attr("role").as_deref() == Some("article")
            || story_body(node, class);
        let mut scope = if boundary { Self::Visible } else { self };
        for attr in [class, &node.attr("id").unwrap_or_default()] {
            for word in attr.split_ascii_whitespace() {
                let word = word.to_ascii_lowercase();
                if matches!(
                    word.as_str(),
                    "ad-unit"
                        | "ad-slot"
                        | "ad-container"
                        | "adslot"
                        | "adunit"
                        | "adsbygoogle"
                        | "more-stories"
                        | "popular-stories"
                        | "popular-posts"
                        | "most-read"
                        | "read-next"
                        | "also-read"
                        | "related-posts"
                        | "related-stories"
                        | "recommended-posts"
                ) {
                    return Self::Blocked;
                }
                if boundary
                    || word.starts_with("category-")
                    || word.starts_with("tag-")
                    || matches!(
                        word.as_str(),
                        "has-sidebar"
                            | "no-sidebar"
                            | "content-sidebar-wrap"
                            | "no-ads"
                            | "has-ads"
                            | "ad-free"
                            | "without-ads"
                            | "hide-ads"
                            | "ads-disabled"
                            | "promo-image"
                            | "article-teaser-image"
                    )
                {
                    continue;
                }
                if word
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|part| {
                        matches!(
                            part,
                            "ad" | "ads"
                                | "advert"
                                | "advertising"
                                | "advertisement"
                                | "adslot"
                                | "adunit"
                                | "adsbygoogle"
                                | "sponsored"
                                | "promo"
                                | "tracking"
                                | "related"
                                | "recommended"
                                | "recommendations"
                                | "sidebar"
                                | "avatar"
                                | "comments"
                                | "social"
                                | "share"
                                | "sharing"
                                | "newsletter"
                                | "byline"
                                | "author"
                                | "bio"
                                | "trending"
                                | "teaser"
                        )
                    })
                {
                    scope = Self::Decorative;
                }
            }
        }
        scope
    }
}

fn supported_image_type(mime: &str) -> bool {
    matches!(
        mime.split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "image/jpg"
            | "image/jpeg"
            | "image/png"
            | "image/webp"
            | "image/gif"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
    )
}

fn feed_image_link(base: &Url, value: &str) -> Option<String> {
    let link = link(base, value)?;
    let target = url(&link).ok()?;
    let host = target.host_str()?.trim_end_matches('.');
    if [
        "doubleclick.net",
        "googlesyndication.com",
        "google-analytics.com",
        "gravatar.com",
        "scorecardresearch.com",
        "taboola.com",
        "outbrain.com",
    ]
    .iter()
    .any(|domain| host == *domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.')))
    {
        return None;
    }
    let path = target.path().to_ascii_lowercase();
    if path.split('/').any(|s| {
        matches!(
            s,
            "ad" | "ads" | "adserver" | "advertising" | "tracking" | "pixel"
        )
    }) {
        return None;
    }
    let file = path.rsplit('/').next()?;
    if file.ends_with(".svg")
        || matches!(file.rsplit('.').next()?, "avif" | "jxl" | "heic" | "heif")
        || matches!(
            file.split('.').next()?,
            "pixel"
                | "spacer"
                | "transparent"
                | "blank"
                | "placeholder"
                | "loading"
                | "spinner"
                | "1x1"
                | "tracking"
                | "beacon"
        )
    {
        return None;
    }
    Some(link)
}

// Explicit media in a feed can legitimately use e.g. /avatars/ or logo.png.
// Ignore those decorative names only when inferring images from page HTML.
pub fn image_link(base: &Url, value: &str) -> Option<String> {
    let link = feed_image_link(base, value)?;
    let path = link.split(['?', '#']).next()?.to_ascii_lowercase();
    let file = path.rsplit('/').next()?;
    if path.split('/').any(|s| matches!(s, "avatar" | "avatars"))
        || file.starts_with("share_")
        || file.split('.').next() == Some("logo")
    {
        return None;
    }
    Some(link)
}

fn responsive(node: &NodeRef<'_>, base: &Url, attr: &str) -> Option<String> {
    // Prefer the smallest source that covers the renderer's 1000px width.
    let set = node.attr(attr)?;
    // A comma can be part of the URL (e.g. ?resize=1024,600).
    let mut remaining = set.as_ref();
    let mut best = None;
    while !remaining.is_empty() {
        remaining = remaining.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        let end = remaining
            .find(char::is_whitespace)
            .unwrap_or(remaining.len());
        // Some feeds omit the space between descriptorless candidates.
        // Do not split CDN transforms or comma-separated query parameters.
        let end = remaining[..end]
            .find(',')
            .filter(|&i| {
                let first = &remaining[..i];
                !first.contains('?')
                    && matches!(
                        first.rsplit('.').next(),
                        Some("jpg" | "png" | "webp" | "jpeg" | "gif")
                    )
            })
            .map_or(end, |i| i + 1);
        let (src, tail) = remaining.split_at(end);
        let (descriptor, rest) = if src.ends_with(',') {
            ("", tail)
        } else {
            tail.split_once(',').unwrap_or((tail, ""))
        };
        remaining = rest;
        let width = descriptor
            .trim()
            .strip_suffix('w')
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1000);
        let key = (width < 1000, width.abs_diff(1000));
        if best.as_ref().is_none_or(|(prev, _)| key < *prev)
            && let Some(url) = image_link(base, src.trim_end_matches(','))
        {
            best = Some((key, url));
        }
    }
    best.map(|(_, url)| url)
}

pub fn image_src(node: &NodeRef<'_>, base: &Url) -> Option<String> {
    if tiny_image(node) {
        return None;
    }
    let single = |attr: &str| {
        let raw = node.attr(attr)?;
        if attr == "data-lazy"
            && matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "true" | "false" | "1" | "0"
            )
        {
            return None;
        }
        image_link(base, &raw)
    };
    if let Some(src) = [
        "data-src",
        "data-original",
        "data-lazy-src",
        "data-original-src",
        "data-lazy",
    ]
    .into_iter()
    .find_map(single)
    {
        return Some(src);
    }
    if let Some(src) =
        responsive(node, base, "data-srcset").or_else(|| responsive(node, base, "data-lazy-srcset"))
    {
        return Some(src);
    }
    let fallback = single("src");
    // A responsive still must not replace an animated original.
    if fallback.as_ref().is_some_and(|s| {
        s.split('?')
            .next()
            .is_some_and(|p| p.to_ascii_lowercase().ends_with(".gif"))
    }) {
        return fallback;
    }
    responsive(node, base, "srcset")
        .or_else(|| {
            let parent = node.parent()?;
            if parent.node_name().as_deref() != Some("picture") {
                return None;
            }
            parent
                .children_it(false)
                .filter(|child| {
                    child.node_name().as_deref() == Some("source")
                        && MediaScope::Visible.enter(
                            child,
                            "source",
                            &child.attr("class").unwrap_or_default(),
                        ) == MediaScope::Visible
                        && child.attr("type").is_none_or(|mime| {
                            mime.trim().is_empty() || supported_image_type(&mime)
                        })
                })
                .find_map(|source| {
                    responsive(&source, base, "data-srcset")
                        .or_else(|| responsive(&source, base, "data-lazy-srcset"))
                        .or_else(|| responsive(&source, base, "srcset"))
                        .or_else(|| image_link(base, &source.attr("src")?))
                })
        })
        .or(fallback)
}

fn paragraphs(text: &str) -> String {
    // Newlines delimit stored paragraphs. Each displayed line is clean text.
    text.lines()
        .map(clean)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn fragment(html: &str, base: &Url) -> (String, Option<String>) {
    if !html.contains(['<', '&']) {
        return (paragraphs(html), None);
    }
    let doc = Document::fragment(html);
    doc.select("script, style, noscript, svg, template, iframe")
        .remove();
    let image = doc
        .select("img")
        .nodes()
        .iter()
        .filter(|node| {
            node.ancestors_it(Some(16))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .chain([**node])
                .fold(MediaScope::Visible, |scope, n| {
                    scope.enter(
                        &n,
                        &n.node_name().unwrap_or_default(),
                        &n.attr("class").unwrap_or_default(),
                    )
                })
                == MediaScope::Visible
        })
        .find_map(|n| image_src(n, base));
    (paragraphs(&doc.formatted_text()), image)
}

#[derive(Default, Debug)]
pub struct Parsed {
    pub title: String,
    pub icon: Option<String>,
    pub entries: Vec<Item>,
    pub ttl: u32,
}

#[derive(Default, Debug)]
pub struct Item {
    pub key: String,
    pub title: String,
    pub author: String,
    pub link: Option<String>,
    pub excerpt: String,
    pub thumb: Option<String>,
    pub lead: Option<String>,
    pub published: Option<i64>,
}

fn item(entry: Entry, base: &Url) -> Item {
    let page = entry
        .links
        .iter()
        .filter(|l| matches!(l.rel.as_deref(), None | Some("alternate")))
        .find_map(|l| link(base, &l.href));
    let article_base = page.as_deref().and_then(|s| url(s).ok());
    let raw = entry
        .content
        .as_ref()
        .and_then(|c| c.body.as_deref())
        .unwrap_or_default();
    let summary = entry
        .summary
        .as_ref()
        .map(|s| s.content.as_str())
        .unwrap_or_default();
    let (body, image) = fragment(raw, article_base.as_ref().unwrap_or(base));
    let (summary, extra) = fragment(summary, article_base.as_ref().unwrap_or(base));
    let excerpt = if body.is_empty() { summary } else { body };
    let title = entry
        .title
        .as_ref()
        .map(|t| fragment(&t.content, base).0)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| {
            if excerpt.is_empty() {
                "Untitled".into()
            } else {
                excerpt.chars().take(120).collect()
            }
        });
    let author = entry
        .authors
        .iter()
        .filter_map(|p| p.name.as_deref())
        .map(clean)
        .collect::<Vec<_>>()
        .join(", ");
    let thumb = entry
        .media
        .iter()
        .flat_map(|m| &m.thumbnails)
        .find_map(|t| feed_image_link(base, &t.image.uri));
    let media = entry.media.iter().flat_map(|m| &m.content).find_map(|m| {
        let src = m.url.as_ref()?;
        if let Some(kind) = &m.content_type {
            if !supported_image_type(kind.as_ref()) {
                return None;
            }
        } else if matches!(
            src.path().rsplit('.').next(),
            Some("mp3" | "ogg" | "mp4" | "m4a" | "webm")
        ) {
            return None;
        }
        feed_image_link(base, src.as_str())
    });
    let enclosure = entry
        .links
        .iter()
        .filter(|l| {
            l.rel.as_deref() == Some("enclosure")
                && l.media_type.as_deref().is_some_and(supported_image_type)
        })
        .find_map(|l| feed_image_link(base, &l.href));
    let large = media.or(enclosure).or(image).or(extra);
    let published = entry
        .published
        .or(entry.updated)
        .map(|t| t.timestamp().as_second());
    Item {
        key: hash(&entry.id),
        title: clean(&title).chars().take(512).collect(),
        author: author.chars().take(256).collect(),
        link: page,
        excerpt: excerpt.chars().take(32768).collect(),
        thumb: thumb.clone().or_else(|| large.clone()),
        lead: large.or(thumb),
        published,
    }
}

pub fn feed(bytes: &[u8], base: &Url) -> Result<Parsed> {
    let feed = parser::Builder::new()
        .base_uri(Some(base.as_str()))
        .build()
        .parse(bytes)?;
    ensure!(
        feed.entries.len() <= 5000,
        "Feed exceeds 5,000 entries per refresh"
    );
    let title = feed
        .title
        .map(|t| fragment(&t.content, base).0)
        .unwrap_or_default();
    let icon = feed.icon.or(feed.logo).and_then(|i| link(base, &i.uri));
    Ok(Parsed {
        title: clean(&title).chars().take(256).collect(),
        icon,
        ttl: feed.ttl.unwrap_or(0).saturating_mul(60),
        entries: feed.entries.into_iter().map(|e| item(e, base)).collect(),
    })
}
