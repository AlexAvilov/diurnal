use super::*;
use crate::store::Refresh;
use std::{fs, sync::Arc};
use tempfile::tempdir;

const RSS: &str = r#"<rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"
 xmlns:content="http://purl.org/rss/1.0/modules/content/"><channel>
 <title>Diurnal News</title><link>https://example.org/</link><description>Demo</description>
 <item><guid>1</guid><title>First</title><link>https://example.org/news/first</link>
 <media:thumbnail url="https://example.org/mini.jpg"/>
 <media:content url="https://example.org/hero.jpg" type="image/jpeg"/>
 <description>short</description><content:encoded><![CDATA[<p>Body &amp; more</p>
 <script>bad()</script><img src="/fallback.jpg">]]></content:encoded></item>
 <item><guid>2</guid><title>Second</title>
 <enclosure url="https://example.org/photo.png" length="233" type="image/png"/></item>
 <item><guid>3</guid><title>Third</title><description><![CDATA[<img width="1" src="/pixel">
 <img data-src="/actual.jpg">Hello]]></description></item>
 </channel></rss>"#;

#[test]
fn rss_media_enclosure_and_inline_image() {
    let parsed = parse::feed(RSS.as_bytes(), &parse::url("https://example.org/feed").unwrap()).unwrap();
    let items = &parsed.entries;
    assert_eq!(items[0].thumb.as_deref(), Some("https://example.org/mini.jpg"));
    assert_eq!(items[0].lead.as_deref(), Some("https://example.org/hero.jpg"));
    assert_eq!(items[0].excerpt, "Body & more");
    assert_eq!(items[1].thumb.as_deref(), Some("https://example.org/photo.png"));
    assert_eq!(items[2].thumb.as_deref(), Some("https://example.org/actual.jpg"));
}

#[test]
fn atom_and_json() {
    let base = parse::url("https://example.org/feed").unwrap();
    let atom = br#"<feed xmlns="http://www.w3.org/2005/Atom"><id>urn:x</id><title>Test</title>
       <entry><id>urn:1</id><title>Example</title><updated>2024-01-01T00:00:00Z</updated>
       <link href="/post"/><author><name>Sam</name></author><summary>Text</summary></entry></feed>"#;
    let item = parse::feed(atom, &base).unwrap().entries.remove(0);
    assert_eq!(item.author, "Sam");
    assert_eq!(item.link.as_deref(), Some("https://example.org/post"));
    assert_eq!(item.published, Some(1704067200));
    let json = br#"{"version":"https://jsonfeed.org/version/1.1","title":"JSON",
        "items":[{"id":"post","content_text":"Hello","image":"https://example.org/im.jpg"}]}"#;
    let item = parse::feed(json, &base).unwrap().entries.remove(0);
    assert_eq!(item.excerpt, "Hello");
    assert_eq!(item.thumb.as_deref(), Some("https://example.org/im.jpg"));
}

#[test]
fn control_sequences_and_unsafe_links_are_rejected() {
    assert_eq!(parse::clean("hi\x1b[31m!\x1b[0m\n\tworld\x07"), "hi! world");
    assert_eq!(parse::clean("a\x1b]52;c;GVzdA==\x07b\x1bPqstuff\x1b\\c\u{202e}"), "abc");
    assert!(!parse::clean("\0\u{9b}31m").chars().any(char::is_control));
    for url in ["file:///tmp/private", "data:text/plain,x", "javascript:alert(1)",
                "https://user:pass@foo.test", "https://example.org/\x1b"] {
        assert!(parse::url(url).is_err());
    }
}

const OPML: &str = r#"<opml version="2.0"><body>
 <outline text="Work"><outline text="Tech &amp; Design">
 <outline text="Daily" xmlUrl="https://example.org/feed"/></outline></outline>
 <outline text="Other"><outline text="Same" xmlUrl="https://example.org/feed"/></outline>
 <outline text="Loose" xmlUrl="https://example.com/news"/></body></opml>"#;

#[test]
fn nested_opml_preserves_multiple_memberships_and_read_state() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("test.db");
    let db = Store::open(&path)?;
    let outlines = parse::opml(OPML)?;
    assert_eq!(db.import(&outlines)?, 2);
    assert_eq!(db.import(&outlines)?, 0);
    let source = db.sources(true)?.remove(0);
    let response = || Refresh {
        local: false,
        parsed: Some(parse::feed(RSS.as_bytes(), &parse::url(&source.url).unwrap()).unwrap()),
        etag: Some("e1".into()), modified: Some("date".into()), delay: 900,
    };
    db.save(source.id, response())?;
    let mut reader = Reader::new();
    reader.update(db.load()?);
    assert_eq!(reader.sections[2].name, "Tech & Design");
    assert_eq!(reader.sections[3].depth, 2);
    assert_eq!(reader.visible(), [0,1,4,6]);
    assert_eq!(reader.sections[0].unread, 3);
    reader.act(Action::Section(1));
    reader.act(Action::Section(2));
    assert_eq!(reader.visible(), [0,1,2,3,4,6]);
    reader.act(Action::Section(3));
    reader.act(Action::ToggleUnread);
    reader.act(Action::Open);
    assert!(reader.view == View::Reading);
    db.mark(&reader.mark(false))?;
    reader.act(Action::Back);
    assert_eq!(reader.rows.len(), 2);
    assert_eq!(reader.sections[4].unread, 2);
    db.save(source.id, response())?;
    db.failure(source.id, "HTTP 404", 0)?;
    drop(db);
    let db = Store::open(&path)?;
    let data = db.load()?;
    assert_eq!(data.articles.len(), 3);
    assert!(!data.articles[0].unread);
    assert_eq!(data.sections[3].error.as_deref(), Some("HTTP 404"));
    reader.update(data);
    db.mark(&reader.mark(true))?;
    assert_eq!(reader.sections[0].unread, 0);
    db.save(source.id, Refresh { local: false, parsed: None, etag: None, modified: None, delay: 900 })?;
    assert_eq!(db.sources(true)?.iter().find(|s| s.id == source.id).unwrap().etag.as_deref(), Some("e1"));
    assert!(db.load()?.sections[3].error.is_none());
    assert!(parse::opml("<opml><body><outline xmlUrl='file:///etc'/></body></opml>").is_err());
    Ok(())
}

#[test]
fn sends_validators_and_accepts_not_modified() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let source = store::Source {
        id: 1, url: format!("http://{}/feed", server.local_addr()?),
        etag: Some("\"v1\"".into()), modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".into()),
    };
    let thread = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let headers: Vec<_> = BufReader::new(&stream).lines().map(|l| l.unwrap().to_lowercase())
            .take_while(|l| !l.is_empty()).collect();
        stream.write_all(b"HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=3600\r\n\r\n").unwrap();
        headers
    });
    let result = net::fetch(&source, &mut 0)?;
    let headers = thread.join().unwrap();
    assert!(headers.iter().any(|s| s.starts_with("user-agent: diurnal/")));
    assert!(headers.contains(&"if-none-match: \"v1\"".to_string()));
    assert!(headers.iter().any(|s| s.starts_with("if-modified-since: wed,")));
    assert!(result.parsed.is_none());
    assert_eq!(result.delay, 3600);
    Ok(())
}

#[test]
fn readability_preserves_paragraph_and_picture_order() -> Result<()> {
    let words = "This is a fairly ordinary sentence, with enough content to make a paragraph. ".repeat(5);
    let html = format!(r#"<html><title>Test</title><article><h1>Test</h1>
        <p>Opening <strong>line</strong>. {words}</p>
        <img src="/first.jpg" width="640" height="400">
        <p>Middle. {words}</p><script>bad()</script>
        <figure><img src="two.png" width="640" height="400"></figure>
        <p>Closing. {words}</p></article></html>"#);
    let base = parse::url("https://example.org/path/story")?;
    let origin = Arc::new(parse::FeedOrigin::new(&base, false));
    let parts = page::extract(&html, &base, &origin)?;
    let order: Vec<_> = parts.iter().filter_map(|part| match part {
        model::Part::Image { src } => Some(src.url.as_str()),
        model::Part::Text { text } => {
            assert!(!text.contains("bad()"));
            ["Opening line.", "Middle.", "Closing."].into_iter().find(|s| text.contains(s))
        }
    }).collect();
    assert_eq!(order, ["Opening line.", "https://example.org/first.jpg",
        "Middle.", "https://example.org/path/two.png", "Closing."]);
    assert!(page::extract("<html><body></body></html>", &base, &origin).is_err());

    let local = Arc::new(parse::FeedOrigin::new(&base, true));
    let html = html.replace("/first.jpg", "https://other.example/first.jpg");
    let parts = page::extract(&html, &base, &local)?;
    let pictures: Vec<_> = parts.iter().filter_map(|part| match part {
        model::Part::Image { src } => Some(src.url.as_str()),
        _ => None,
    }).collect();
    assert_eq!(pictures, ["https://example.org/path/two.png"]);
    Ok(())
}

#[test]
fn read_more_is_clickable_and_not_a_popup() {
    let mut reader = Reader::new();
    let url = parse::url("https://example.org/").unwrap();
    let origin = Arc::new(parse::FeedOrigin::new(&url, false));
    reader.articles.push(model::Article {
        title: "Safe story".into(), excerpt: "Local text".into(),
        link: origin.resource(url.into()), ..Default::default()
    });
    reader.rows.push(0);
    reader.act(Action::Open);
    let mut pics = Pictures::new(PathBuf::new());
    let mut controls = Controls::default();
    let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0,0,80,24));
    ui::render(&mut buf, &mut reader, &mut pics, &mut controls);
    let (rect,_) = controls.hits.iter().find(|(_,a)| matches!(a, Action::More)).unwrap();
    assert_eq!(buf[(rect.x+1,rect.y)].symbol(), "R");
    assert_eq!(controls.sidebar.width, 0);
    reader.act(Action::Back);
    assert!(reader.view == View::List);
}

#[test]
fn large_feed_keeps_selection_and_read_marks_through_refresh() -> Result<()> {
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&[parse::Outline::Feed("Heavy".into(), "https://example.org/rss".into())])?;
    let feed = db.sources(true)?[0].id;
    let batch = |count| Refresh {
        local: false,
        parsed: Some(parse::Parsed {
            entries: (1..=count).rev().map(|i| parse::Item {
                key: format!("key-{i}"), title: format!("Article {i}"), published: Some(i),
                excerpt: "Display the first lines immediately. ".repeat(40),
                ..Default::default()
            }).collect(),
            ..Default::default()
        }),
        etag: None, modified: None, delay: 900,
    };
    db.save(feed, batch(1500))?;
    let mut state = Reader::new();
    state.update(db.load()?);
    assert_eq!(state.sections[0].unread, 1500);
    assert_eq!(state.sections[1].unread, 1500);
    assert!(state.articles.iter().all(|a| a.excerpt.is_empty() && a.snippet.len() <= 420));
    state.act(Action::Step(1000));
    state.act(Action::Open);
    let id = state.current().unwrap().id;
    assert!(db.excerpt(id)?.len() > 420);
    db.save(feed, batch(1501))?;
    state.update(db.load()?);
    assert_eq!(state.current().unwrap().id, id);
    db.mark(&state.mark(false))?;
    state.act(Action::Back);
    assert_eq!(state.current().unwrap().id, id);
    assert!(!state.current().unwrap().unread);
    assert_eq!(state.sections[0].unread, 1500);
    Ok(())
}

#[test]
fn resize_empty_tree_and_article_views() -> Result<()> {
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut pics = Pictures::new(PathBuf::new());
    let mut controls = Controls::default();
    let mut state = Reader::new();
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&parse::opml(OPML)?)?;
    let mut data = db.load()?;
    data.sections[1].error = Some("HTTP 503".into());
    data.articles.push(model::Article {
        feed: 1, id: 1, unread: true, title: "宽字符 · words ".repeat(24),
        excerpt: "First paragraph\nSecond paragraph".into(), ..Default::default()
    });
    for screen in 0..4 {
        match screen {
            1 => { state.update(std::mem::take(&mut data)); state.act(Action::Section(1)); }
            2 => state.act(Action::Panel),
            3 => state.act(Action::Open),
            _ => {}
        }
        for (w, h) in [(0,0), (20,7), (34,12), (71,13), (72,12), (120,36), (180,62)] {
            let mut buf = Buffer::empty(Rect::new(0,0,w,h));
            ui::render(&mut buf, &mut state, &mut pics, &mut controls);
            assert!(controls.hits.iter().all(|(r,_)| r.right()<=w && r.bottom()<=h));
        }
    }
    assert!(state.view == View::Reading);
    Ok(())
}

#[test]
fn confirming_mark_read_focuses_the_same_section_then_steps_in_the_tree() -> Result<()> {
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&parse::opml(OPML)?)?;
    let (tx, rx) = unbounded();
    for section in [0, 1, 3] {
        let mut data = db.load()?;
        data.articles.push(model::Article { id: 42, feed: 1, unread: true, ..Default::default() });
        let mut reader = Reader::new();
        reader.update(data);
        reader.act(Action::Section(1));
        reader.act(Action::Section(2));
        reader.act(Action::Step(1));
        if section == 0 { reader.act(Action::Section(0)); }
        if section == 1 { reader.act(Action::Step(-2)); }
        reader.act(Action::ToggleUnread);
        assert!(reader.view == View::List);
        assert_eq!(reader.section, section);
        reader.prompt = Some(('m', String::new()));
        prompt(&mut reader, Event::Key(KeyCode::Char('y').into()), &tx)?;
        assert!(matches!(rx.try_recv(), Ok(Command::Mark(ids)) if ids == [42]));
        assert!(reader.rows.is_empty());
        assert!(reader.view == View::Tree);
        assert_eq!(reader.section, section);
        reader.act(Action::Step(1));
        assert_eq!(reader.section, section + 1);
    }
    Ok(())
}

#[test]
fn in_app_import_reports_path_and_cause_even_on_a_broken_feed() -> Result<()> {
    use ratatui::{buffer::Buffer, layout::Rect};
    let dir = tempdir()?;
    let path = dir.path().join("missing  feeds.opml");
    let db = Store::open(std::path::Path::new(":memory:"))?;
    let (tx, commands) = unbounded();
    let (ui, rx) = unbounded();
    let mut reader = Reader::new();
    reader.prompt = Some(('i', path.display().to_string()));
    prompt(&mut reader, Event::Key(KeyCode::Enter.into()), &tx)?;
    tx.send(Command::Quit)?;
    worker::run(db, commands, ui, false)?;
    let error = rx.iter().find_map(|msg| match msg {
        Message::Error(s) => Some(s),
        _ => None,
    }).context("missing import diagnostic")?;
    assert!(error.contains(&path.display().to_string()), "{error}");
    assert!(error.contains(&fs::metadata(&path).unwrap_err().to_string()), "{error}");
    reader.input_error = Some(error);
    reader.sections[0].error = Some("HTTP 503".into());
    let mut buf = Buffer::empty(Rect::new(0, 0, 52, 24));
    let mut pics = Pictures::new(PathBuf::new());
    ui::render(&mut buf, &mut reader, &mut pics, &mut Controls::default());
    let screen = buf.content.iter().map(|cell| cell.symbol()).collect::<String>();
    assert!(screen.contains("feeds.opml"));
    assert!(screen.contains("os error"));
    Ok(())
}
