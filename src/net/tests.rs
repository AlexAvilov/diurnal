use std::{
    io::{BufRead, BufReader, ErrorKind, Write},
    net::{IpAddr, SocketAddr, TcpListener},
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use super::*;
use crate::{parse::Outline, store::Store};

#[test]
fn release_redirects_stay_on_github_https() -> Result<()> {
    let api = parse::url("https://api.github.com/repos/AlexAvilov/diurnal/releases/latest")?;
    let asset = parse::url("https://release-assets.githubusercontent.com/asset")?;
    assert!(release_host(&api, false) && !release_host(&api, true));
    assert!(release_host(&asset, true) && !release_host(&asset, false));
    for url in [
        "http://github.com/asset",
        "https://github.com:8080/asset",
        "https://github.com.example/asset",
        "https://127.0.0.1/asset",
    ] {
        let url = parse::url(url)?;
        assert!(!release_host(&url, false) && !release_host(&url, true));
    }
    Ok(())
}

struct FixedDns {
    answers: Vec<SocketAddr>,
    calls: AtomicUsize,
}

impl FixedDns {
    fn new(ips: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: ips
                .iter()
                .map(|s| SocketAddr::new(s.parse().unwrap(), 0))
                .collect(),
            calls: AtomicUsize::new(0),
        })
    }
}

impl Resolve for FixedDns {
    fn resolve(&self, _: Name) -> Resolving {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let answers = self.answers.clone();
        Box::pin(async move { Ok(Box::new(answers.into_iter()) as Addrs) })
    }
}

#[test]
fn resolver_and_literal_filter_block_the_same_ranges() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let lookup = |ips: &[&str]| {
        let resolver = Resolver {
            dns: FixedDns::new(ips),
            allow_local: false,
        };
        runtime.block_on(resolver.resolve("image.example".parse().unwrap()))
    };
    let base = parse::url("http://news.example/feed")?;
    let blocked = |ip: IpAddr| {
        let literal = format!("http://{}/image", SocketAddr::new(ip, 80));
        assert!(parse::link(&base, &literal).is_none(), "{literal}");
        assert!(lookup(&[&ip.to_string()]).is_err(), "{ip}");
    };
    for addr in [
        "0.0.0.0",
        "0.255.255.255",
        "127.0.0.1",
        "127.255.0.2",
        "10.1.2.3",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.2",
        "169.254.1.2",
        "100.64.0.0",
        "100.127.255.255",
        "224.0.0.1",
        "255.255.255.255",
        "192.0.0.9",
        "192.0.2.1",
        "198.18.0.1",
        "198.19.255.255",
        "198.51.100.7",
        "203.0.113.1",
        "240.0.0.1",
        "254.255.255.255",
        "::",
        "::1",
        "fc00::1",
        "fdff::1",
        "fe80::1",
        "febf::1",
        "fec0::1",
        "feff::1",
        "ff02::1",
        "2001:db8::1",
        "100::1",
        "::192.168.1.2",
        "64:ff9b::10.0.0.1",
        "64:ff9b:1:1234::1",
        "2002:7f00:1::5",
        "2001:0:808:808:0:fffe:3f57:fefe",
    ] {
        let ip = addr.parse()?;
        blocked(ip);
        if let IpAddr::V4(ip) = ip {
            blocked(ip.to_ipv6_mapped().into());
        }
    }
    for name in ["localhost", "localhost.", "host.localhost", "thing.local."] {
        assert!(parse::link(&base, &format!("https://{name}/")).is_none());
    }
    assert!(lookup(&[]).is_err());
    for addr in [
        "2001:4860:4860::8888",
        "::8.8.8.8",
        "64:ff9b::8.8.8.8",
        "2002:808:808::1",
        "2001:0:101:101:0:fffe:f7f7:f7f7",
    ] {
        let ip: IpAddr = addr.parse()?;
        let literal = format!("http://{}/image", SocketAddr::new(ip, 80));
        assert!(parse::link(&base, &literal).is_some(), "{literal}");
        assert_eq!(lookup(&[addr]).unwrap().next().unwrap().ip(), ip);
    }
    let allowed = lookup(&[
        "::1",
        "1.1.1.1",
        "100.63.255.255",
        "10.0.0.1",
        "100.128.0.0",
        "2606:4700:4700::1111",
        "::ffff:127.0.0.1",
    ])
    .unwrap();
    assert_eq!(
        allowed.map(|a| a.ip().to_string()).collect::<Vec<_>>(),
        [
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.0",
            "2606:4700:4700::1111"
        ]
    );
    Ok(())
}

#[test]
fn public_feed_image_cannot_connect_to_a_loopback_dns_answer() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let base = parse::url("http://news.example/feed")?;
    let rss = format!(
        r#"<rss version="2.0"><channel><title>News</title>
        <item><guid>1</guid><title>One</title><link>http://news.example/one</link>
        <description><![CDATA[<img src="http://images.example:{port}/photo">]]></description>
        </item></channel></rss>"#
    );
    let store = Store::open(Path::new(":memory:"))?;
    store.import(&[Outline::Feed("Test".into(), base.to_string())])?;
    let id = store.sources(true)?[0].id;
    store.save(
        id,
        Refresh {
            parsed: Some(parse::feed(rss.as_bytes(), &base)?),
            etag: None,
            modified: None,
            delay: 900,
        },
    )?;
    let snapshot = store.load()?;
    let article = store.details(snapshot.articles[0].id)?;
    let dns = FixedDns::new(&["127.0.0.1"]);
    let http = Http::new(dns.clone())?;
    // A public-looking redirect must still pass DNS filtering at connect
    // time. The feed's own public name may also have changed address.
    let image = article.thumb.as_ref().unwrap();
    let next = redirect(
        &image.target()?,
        &format!("//cdn.example:{port}/photo"),
        &image.feed,
    )?;
    let redirected = image.feed.resource(next.into()).unwrap();
    for item in [image, &redirected, article.link.as_ref().unwrap()] {
        let err = http.get(item).unwrap_err();
        assert!(
            format!("{err:#}").contains("No permitted address"),
            "{err:#}"
        );
    }
    assert_eq!(dns.calls.load(Ordering::Relaxed), 3);
    listener.set_nonblocking(true)?;
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    Ok(())
}

#[test]
fn subscribed_local_name_refreshes_and_only_its_own_origin_is_allowed() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://home.example:{}", server.local_addr()?.port());
    let feed = format!(
        r#"<rss version="2.0"><channel><title>Home</title>
        <item><guid>1</guid><title>One</title><link>https://other.example/page</link>
        <enclosure type="image/png" url="{base}/thumb" length="3"/></item>
        </channel></rss>"#
    );
    let handle = thread::spawn(move || {
        for (path, status, body) in [
            ("/start", "302 Found\r\nLocation: /feed", ""),
            ("/feed", "200 OK", feed.as_str()),
            ("/thumb", "200 OK", "img"),
            ("/thumb", "302 Found\r\nLocation: /next", ""),
            (
                "/next",
                "307 Temporary Redirect\r\nLocation: //other.example/private",
                "",
            ),
        ] {
            let (mut stream, _) = server.accept().unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            assert_eq!(lines.next().unwrap(), format!("GET {path} HTTP/1.1"));
            for line in lines {
                if line.is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let dns = FixedDns::new(&["127.0.0.1"]);
    let http = Http::new(dns.clone())?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reader.db");
    let store = Store::open(&path)?;
    store.import(&[Outline::LocalFeed("Local".into(), format!("{base}/start"))])?;
    let source = store.sources(true)?.remove(0);
    let result = fetch_with(&http, &source, &mut 0)?;
    assert!(source.local);
    store.save(source.id, result)?;
    drop(store);
    let store = Store::open(&path)?;
    let snapshot = store.load()?;
    let article = store.details(snapshot.articles[0].id)?;
    assert!(article.link.is_none());
    let thumb = article.thumb.as_ref().unwrap();
    assert_eq!(bytes(http.get(thumb)?, 32)?, b"img");
    let err = http.get(thumb).unwrap_err();
    assert!(
        err.to_string().contains("Blocked redirect target"),
        "{err:#}"
    );
    handle.join().unwrap();
    assert_eq!(dns.calls.load(Ordering::Relaxed), 5);
    // The same image named by another subscription gets no local access.
    let other = Arc::new(FeedOrigin::new(
        &parse::url("http://public.example/")?,
        false,
    ));
    let err = http
        .get(&other.resource(thumb.url.clone()).unwrap())
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("No permitted address"),
        "{err:#}"
    );
    Ok(())
}

#[test]
fn redirects_never_change_the_subscription_exception() -> Result<()> {
    let start = parse::url("https://news.example/start")?;
    let public = FeedOrigin::new(&start, false);
    assert!(parse::link(&start, "http://example.org/article").is_none());
    assert!(!public.allows(&parse::url("http://example.org/image")?));
    assert!(redirect(&start, "http://news.example/a", &public).is_err());
    let second = redirect(&start, "//other.example/a", &public)?;
    assert!(redirect(&second, "https://127.0.0.1/", &public).is_err());
    assert!(redirect(&second, "https://server.local/", &public).is_err());
    assert!(redirect(&second, "file:///page", &public).is_err());
    assert!(redirect(&second, "https://user@host.example/", &public).is_err());
    let local = FeedOrigin::new(&start, true);
    let second = redirect(&start, "/next", &local)?;
    for target in [
        "http://news.example/",
        "//news.example:444/",
        "//other.example/",
        "//[::1]/",
    ] {
        assert!(redirect(&second, target, &local).is_err(), "{target}");
    }
    Ok(())
}

#[test]
fn public_subscription_filters_all_dns_answers_even_after_reopening() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://news.example:{}/feed", listener.local_addr()?.port());
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reader.db");
    let store = Store::open(&path)?;
    store.import(
        &parse::opml(&format!(
            "<opml><body><outline xmlUrl='{url}'/></body></opml>"
        ))?
        .outlines,
    )?;
    let source = store.sources(true)?.remove(0);
    store.save(
        source.id,
        Refresh {
            etag: Some("abc".into()),
            modified: None,
            parsed: None,
            delay: 900,
        },
    )?;
    drop(store);
    let saved = Store::open(&path)?.sources(true)?.remove(0);
    let http = Http::new(FixedDns::new(&["127.0.0.1", "::1", "10.0.0.2"]))?;
    for src in [source, saved] {
        let error = fetch_with(&http, &src, &mut 0).err().unwrap();
        assert!(format!("{error:#}").contains("No permitted address"));
    }
    listener.set_nonblocking(true)?;
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    Ok(())
}

#[test]
fn publisher_waits_are_bounded_and_normal_retry_after_is_honored() -> Result<()> {
    for (status, header, seconds) in [
        ("429 Too Many Requests", "Retry-After: 2592000", MAX_WAIT),
        ("503 Service Unavailable", "Retry-After: 600", 600),
        (
            "304 Not Modified",
            "Cache-Control: max-age=2592000",
            MAX_WAIT,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let source = Source {
            id: 1,
            url: format!("http://{}/", listener.local_addr()?),
            local: true,
            etag: None,
            modified: None,
        };
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for line in BufReader::new(&stream).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\n{header}\r\nContent-Length: 0\r\n\r\n"
            )
            .unwrap();
        });
        let mut retry = 0;
        let before = now();
        match fetch(&source, &mut retry) {
            Ok(result) => assert_eq!(result.delay, seconds),
            Err(e) => {
                assert!(e.to_string().contains("retry after"));
                assert!((before + seconds..=now() + seconds).contains(&retry));
            }
        }
        handle.join().unwrap();
    }
    Ok(())
}
