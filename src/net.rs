use std::{
    io::Read, sync::{Arc, OnceLock}, time::{Duration, Instant},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    StatusCode, blocking::{Client, Response},
    dns::{Addrs, Name, Resolve, Resolving},
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use url::Url;
use crate::{parse::{self, FeedOrigin, Resource}, store::{Refresh, Source, now}};

struct SystemDns;

impl Resolve for SystemDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str().to_owned(), 0)).await?;
            Ok(Box::new(addresses) as Addrs)
        })
    }
}

struct Resolver {
    dns: Arc<dyn Resolve>,
    allow_local: bool,
}

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.dns.resolve(name);
        let allow_local = self.allow_local;
        Box::pin(async move {
            // Return only the checked sockets to the connector, including
            // every fallback address. There is no second DNS lookup.
            let mut addresses = lookup.await?
                .filter(move |addr| allow_local || !parse::restricted(addr.ip())).peekable();
            if addresses.peek().is_none() { return Err("No permitted address for host".into()); }
            Ok(Box::new(addresses) as Addrs)
        })
    }
}

// Keep separate connection pools. A public image must never reuse a socket
// opened for a user's explicit local subscription, even for the same URL.
struct Http {
    public: Client,
    subscribed: Client,
}

impl Http {
    fn new(dns: Arc<dyn Resolve>) -> reqwest::Result<Self> {
        let client = |allow_local| Client::builder()
            .user_agent("Diurnal/0.1 (terminal RSS reader)")
            .referer(false)
            .no_proxy() // A proxy could resolve the destination independently.
            .dns_resolver(Arc::new(Resolver { dns: dns.clone(), allow_local }))
            .connect_timeout(Duration::from_secs(7))
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build();
        Ok(Self { public: client(false)?, subscribed: client(true)? })
    }

    fn get(&self, resource: &Resource) -> Result<Response> {
        let (response, _) = self.request(resource.target()?, Some(&resource.feed), HeaderMap::new())?;
        Ok(response)
    }

    // Only the initial, operator-supplied feed URL has no origin yet.
    // Follow redirects here so even the first hop off that URL must use the
    // correct pool and resolver. A redirect never grants a new exception.
    fn request(&self, mut url: Url, origin: Option<&FeedOrigin>, mut headers: HeaderMap)
        -> Result<(Response, bool)> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut origin = origin.cloned();
        let mut redirects = 0;
        loop {
            let client = if origin.as_ref().is_none_or(|feed| feed.local) {
                &self.subscribed
            } else {
                &self.public
            };
            let response = client.get(url.clone()).headers(headers.clone())
                .timeout(deadline.saturating_duration_since(Instant::now()))
                .send().map_err(|e| e.without_url())?;
            let feed = if let Some(feed) = &origin {
                feed
            } else {
                let peer = response.remote_addr().context("Missing feed peer address")?;
                origin.insert(FeedOrigin::new(&url, parse::restricted(peer.ip())))
            };
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok((response, feed.local));
            }
            redirects += 1;
            ensure!(redirects < 5, "Too many redirects");
            let location = response.headers().get(header::LOCATION).context("Missing redirect URL")?.to_str()?;
            let next = redirect(&url, location, feed)?;
            if url.origin() != next.origin() {
                headers.remove(header::IF_NONE_MATCH);
                headers.remove(header::IF_MODIFIED_SINCE);
            }
            url = next;
        }
    }
}

fn redirect(previous: &Url, location: &str, feed: &FeedOrigin) -> Result<Url> {
    let next = parse::url(previous.join(location)?.as_str())?;
    ensure!(parse::allowed_target(previous, &next) && feed.allows(&next), "Blocked redirect target");
    Ok(next)
}

fn http() -> Result<&'static Http> {
    static HTTP: OnceLock<reqwest::Result<Http>> = OnceLock::new();
    HTTP.get_or_init(|| Http::new(Arc::new(SystemDns))).as_ref()
        .map_err(|_| anyhow::anyhow!("Cannot initialize HTTP client"))
}

fn header(map: &HeaderMap, name: HeaderName) -> Option<String> {
    map.get(name)?.to_str().ok().map(str::to_owned)
}

pub fn bytes(response: Response, max: u64) -> Result<Vec<u8>> {
    ensure!(response.status().is_success(), "HTTP {}", response.status());
    ensure!(response.content_length().unwrap_or(0) <= max, "Response too large");
    let mut buf = Vec::new();
    response.take(max+1).read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 <= max, "Response too large");
    Ok(buf)
}

pub fn get(resource: &Resource) -> Result<Response> {
    http()?.get(resource)
}

pub fn fetch(source: &Source, retry: &mut i64) -> Result<Refresh> {
    fetch_with(http()?, source, retry)
}

fn fetch_with(http: &Http, source: &Source, retry: &mut i64) -> Result<Refresh> {
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT, HeaderValue::from_static(
        "application/atom+xml, application/rss+xml, application/feed+json, application/xml, application/json, */*;q=0.1"));
    if let Some(tag) = &source.etag { headers.insert(header::IF_NONE_MATCH, tag.parse()?); }
    if let Some(date) = &source.modified { headers.insert(header::IF_MODIFIED_SINCE, date.parse()?); }
    let (response, local) = http.request(parse::url(&source.url)?, None, headers)?;
    let headers = response.headers();
    let mut result = Refresh {
        local,
        etag: header(headers, header::ETAG),
        modified: header(headers, header::LAST_MODIFIED),
        parsed: None,
        delay: 900,
    };
    if let Some(cache) = header(headers, header::CACHE_CONTROL) {
        for dir in cache.to_ascii_lowercase().split(',') {
            if let Some(age) = dir.trim().strip_prefix("max-age=").and_then(|s| s.parse::<u32>().ok()) {
                result.delay = result.delay.max(i64::from(age));
            }
        }
    }
    match response.status() {
        StatusCode::NOT_MODIFIED => return Ok(result),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
            *retry = header(headers, header::RETRY_AFTER).and_then(|value| {
                if let Ok(seconds) = value.parse::<u32>() { return Some(now() + i64::from(seconds)); }
                let target = httpdate::parse_http_date(&value).ok()?;
                Some(target.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
            }).unwrap_or_else(|| now() + 900);
            bail!("HTTP {} · try later", response.status());
        }
        _ => {}
    }
    let base = response.url().clone();
    let body = bytes(response, 16 * 1024 * 1024)?;
    let feed = parse::feed(&body, &base).context("Invalid or unsupported feed")?;
    result.delay = result.delay.max(i64::from(feed.ttl));
    result.parsed = Some(feed);
    Ok(result)
}

#[cfg(test)]
mod tests;
