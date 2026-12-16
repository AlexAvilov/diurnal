use std::{io::Read, sync::OnceLock, time::Duration};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    StatusCode, blocking::{Client, Response},
    header::{self, HeaderMap, HeaderName},
};
use crate::{parse, store::{Refresh, Source, now}};

fn client() -> Result<&'static Client> {
    static CLIENT: OnceLock<reqwest::Result<Client>> = OnceLock::new();
    CLIENT.get_or_init(|| Client::builder()
        .user_agent("Diurnal/0.1 (terminal RSS reader)")
        .referer(false)
        .connect_timeout(Duration::from_secs(7))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || parse::url(attempt.url().as_str()).is_err()
                || attempt.previous().last().is_some_and(|prior| !parse::allowed_target(prior, attempt.url())) {
                attempt.stop()
            } else { attempt.follow() }
        })).build()
    ).as_ref().map_err(|_| anyhow::anyhow!("Cannot initialize HTTP client"))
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

pub fn get(url: &str) -> Result<Response> {
    Ok(client()?.get(parse::url(url)?).send().map_err(|e| e.without_url())?)
}

pub fn fetch(source: &Source, retry: &mut i64) -> Result<Refresh> {
    let mut req = client()?.get(parse::url(&source.url)?)
        .header(header::ACCEPT, "application/atom+xml, application/rss+xml, application/feed+json, application/xml, application/json, */*;q=0.1");
    if let Some(tag) = &source.etag { req = req.header(header::IF_NONE_MATCH, tag); }
    if let Some(date) = &source.modified { req = req.header(header::IF_MODIFIED_SINCE, date); }
    let response = req.send().map_err(|e| e.without_url())?;
    let headers = response.headers();
    let mut result = Refresh {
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
