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
 <div class="ad-slot"><img src="/banner.jpg"></div><img style="display: none" src="/hidden.gif">
 <img data-src="/actual.jpg">Hello]]></description></item>
 </channel></rss>"#;

#[test]
fn rss_media_enclosure_and_inline_image() {
    let parsed = parse::feed(
        RSS.as_bytes(),
        &parse::url("https://example.org/feed").unwrap(),
    )
    .unwrap();
    let items = &parsed.entries;
    assert_eq!(
        items[0].thumb.as_deref(),
        Some("https://example.org/mini.jpg")
    );
    assert_eq!(
        items[0].lead.as_deref(),
        Some("https://example.org/hero.jpg")
    );
    assert_eq!(items[0].excerpt, "Body & more");
    assert_eq!(
        items[1].thumb.as_deref(),
        Some("https://example.org/photo.png")
    );
    assert_eq!(
        items[2].thumb.as_deref(),
        Some("https://example.org/actual.jpg")
    );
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
    assert_eq!(
        parse::clean("a\x1b]52;c;GVzdA==\x07b\x1bPqstuff\x1b\\c\u{202e}"),
        "abc"
    );
    assert!(!parse::clean("\0\u{9b}31m").chars().any(char::is_control));
    for url in [
        "file:///tmp/private",
        "data:text/plain,x",
        "javascript:alert(1)",
        "https://user:pass@foo.test",
        "https://example.org/\x1b",
    ] {
        assert!(parse::url(url).is_err());
    }
}

const OPML: &str = r#"<opml version="2.0"><body>
 <outline text="Work"><outline text="Tech &amp; Design">
 <outline text="Daily" xmlUrl="https://example.org/feed"/></outline></outline>
 <outline text="Other"><outline text="Same" xmlUrl="https://example.org/feed"/></outline>
 <outline text="Loose" xmlUrl="https://example.com/news"/></body></opml>"#;

#[test]
fn restoring_local_access_preserves_folder_memberships_and_order() -> Result<()> {
    let dir = tempdir()?;
    let db = Store::open(&dir.path().join("library"))?;
    db.import(&parse::opml(OPML)?.outlines)?;
    let url = "https://example.org/feed";
    let source = || -> Result<store::Source> {
        Ok(db
            .sources(true)?
            .into_iter()
            .find(|s| s.url == url)
            .unwrap())
    };
    assert!(!source()?.local);
    let before = db.load()?.sections;
    db.move_outline(before[2].id, true)?;
    let order = || -> Result<Vec<_>> {
        Ok(db
            .load()?
            .sections
            .into_iter()
            .map(|s| (s.id, s.parent, s.name))
            .collect())
    };
    let original = order()?;
    for _ in 0..2 {
        let grant = worker::subscriptions(Command::AddLocal(url.into()))?;
        assert_eq!(db.import(&grant.outlines)?, 0);
        assert!(source()?.local);
        assert_eq!(order()?, original);
    }
    // Adding the feed explicitly to another location is still supported.
    db.import(&[parse::Outline::Feed("Top".into(), url.into())])?;
    assert_eq!(order()?.len(), original.len() + 1);
    let new = worker::subscriptions(Command::AddLocal("https://other.example.org/rss".into()))?;
    assert_eq!(db.import(&new.outlines)?, 1);
    assert_eq!(order()?.len(), original.len() + 2);
    Ok(())
}

#[test]
fn nested_opml_preserves_multiple_memberships_and_read_state() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("test.db");
    let db = Store::open(&path)?;
    let outlines = parse::opml(OPML)?.outlines;
    assert_eq!(db.import(&outlines)?, 2);
    assert_eq!(db.import(&outlines)?, 0);
    let source = db.sources(true)?.remove(0);
    let response = || Refresh {
        parsed: Some(parse::feed(RSS.as_bytes(), &parse::url(&source.url).unwrap()).unwrap()),
        etag: Some("e1".into()),
        modified: Some("date".into()),
        delay: 900,
    };
    db.save(source.id, response())?;
    let mut reader = Reader::new();
    reader.update(db.load()?);
    assert_eq!(reader.sections[3].name, "Tech & Design");
    assert_eq!(reader.sections[4].depth, 2);
    assert_eq!(reader.visible(), [0, 1, 2, 5, 7]);
    assert_eq!(reader.sections[0].unread, 3);
    reader.act(Action::Section(2));
    reader.act(Action::Section(3));
    assert_eq!(reader.visible(), [0, 1, 2, 3, 4, 5, 7]);
    reader.act(Action::Section(4));
    reader.act(Action::ToggleUnread);
    reader.act(Action::Open);
    assert!(reader.view == View::Reading);
    db.mark(&reader.mark(false))?;
    reader.act(Action::Back);
    assert_eq!(reader.rows.len(), 2);
    assert_eq!(reader.sections[5].unread, 2);
    db.save(source.id, response())?;
    db.failure(source.id, "HTTP 404", 0)?;
    drop(db);
    let db = Store::open(&path)?;
    let data = db.load()?;
    assert_eq!(data.articles.len(), 3);
    assert!(!data.articles[0].unread);
    assert_eq!(data.sections[4].error.as_deref(), Some("HTTP 404"));
    reader.update(data);
    db.mark(&reader.mark(true))?;
    assert_eq!(reader.sections[0].unread, 0);
    db.save(
        source.id,
        Refresh {
            parsed: None,
            etag: None,
            modified: None,
            delay: 900,
        },
    )?;
    assert_eq!(
        db.sources(true)?
            .iter()
            .find(|s| s.id == source.id)
            .unwrap()
            .etag
            .as_deref(),
        Some("e1")
    );
    assert!(db.load()?.sections[4].error.is_none());
    assert!(parse::opml("<opml><body><outline xmlUrl='file:///etc'/></body></opml>").is_err());
    Ok(())
}

#[test]
fn sends_validators_and_accepts_not_modified() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let source = store::Source {
        local: true,
        id: 1,
        url: format!("http://{}/feed", server.local_addr()?),
        etag: Some("\"v1\"".into()),
        modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".into()),
    };
    let thread = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let headers: Vec<_> = BufReader::new(&stream)
            .lines()
            .map(|l| l.unwrap().to_lowercase())
            .take_while(|l| !l.is_empty())
            .collect();
        stream
            .write_all(b"HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=3600\r\n\r\n")
            .unwrap();
        headers
    });
    let result = net::fetch(&source, &mut 0)?;
    let headers = thread.join().unwrap();
    assert!(
        headers
            .iter()
            .any(|s| s.starts_with("user-agent: diurnal/"))
    );
    assert!(headers.contains(&"if-none-match: \"v1\"".to_string()));
    assert!(
        headers
            .iter()
            .any(|s| s.starts_with("if-modified-since: wed,"))
    );
    assert!(result.parsed.is_none());
    assert_eq!(result.delay, 3600);
    Ok(())
}

#[test]
fn readability_preserves_paragraph_and_picture_order() -> Result<()> {
    let words =
        "This is a fairly ordinary sentence, with enough content to make a paragraph. ".repeat(5);
    let html = format!(
        r#"<html><title>Test</title><article><h1>Test</h1>
        <p>Opening <strong>line</strong>. {words}</p>
        <img src="/first.jpg" width="640" height="400">
        <p>Middle. {words}</p><script>bad()</script>
        <figure><img src="two.png" width="640" height="400"></figure>
        <p>Closing. {words}</p></article></html>"#
    );
    let base = parse::url("https://example.org/path/story")?;
    let origin = Arc::new(parse::FeedOrigin::new(&base, false));
    let parts = page::extract(&html, &base, &origin, None)?;
    let order: Vec<_> = parts
        .iter()
        .filter_map(|part| match part {
            model::Part::Image { src } => Some(src.url.as_str()),
            model::Part::Text { text } => {
                assert!(!text.contains("bad()"));
                ["Opening line.", "Middle.", "Closing."]
                    .into_iter()
                    .find(|s| text.contains(s))
            }
        })
        .collect();
    assert_eq!(
        order,
        [
            "Opening line.",
            "https://example.org/first.jpg",
            "Middle.",
            "https://example.org/path/two.png",
            "Closing."
        ]
    );
    assert!(page::extract("<html><body></body></html>", &base, &origin, None).is_err());

    let local = Arc::new(parse::FeedOrigin::new(&base, true));
    let html = html.replace("/first.jpg", "https://other.example/first.jpg");
    let parts = page::extract(&html, &base, &local, None)?;
    let pictures: Vec<_> = parts
        .iter()
        .filter_map(|part| match part {
            model::Part::Image { src } => Some(src.url.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(pictures, ["https://example.org/path/two.png"]);
    Ok(())
}

#[test]
fn read_more_is_clickable_and_not_a_popup() {
    let mut reader = Reader::new();
    let url = parse::url("https://example.org/").unwrap();
    let origin = Arc::new(parse::FeedOrigin::new(&url, false));
    reader.articles.push(model::Article {
        details: Some(Box::new(model::Details {
            title: "Safe story".into(),
            excerpt: "Local text".into(),
            link: origin.resource(url.into()),
            ..Default::default()
        })),
        ..Default::default()
    });
    reader.rows.push(0);
    reader.act(Action::Open);
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let mut controls = Controls::default();
    let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 80, 24));
    ui::render(&mut buf, &mut reader, &mut pics, &mut controls);
    let (rect, _) = controls
        .hits
        .iter()
        .find(|(_, a)| matches!(a, Action::More))
        .unwrap();
    assert_eq!(buf[(rect.x + 1, rect.y)].symbol(), "R");
    assert_eq!(controls.sidebar.width, 0);
    reader.act(Action::Back);
    assert!(reader.view == View::List);
}

#[test]
fn revisiting_a_story_starts_with_the_preview_even_if_full_text_is_cached() -> Result<()> {
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut data = headlines(4);
    let url = parse::url("https://example.org/story")?;
    let origin = Arc::new(parse::FeedOrigin::new(&url, false));
    let article = data.articles[0].details.as_mut().unwrap();
    article.link = origin.resource(url.into());
    article.excerpt = "Spacecraft preview".into();
    article.full = vec![model::Part::Text {
        text: "Full text".into(),
    }];
    data.articles[0].unread = false;

    let mut reader = Reader::new();
    reader.update(data);
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let mut ui = Controls::default();
    let mut render = |reader: &mut Reader| {
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));
        ui::render(&mut buf, reader, &mut pics, &mut ui);
        let screen: String = buf.content.iter().map(|c| c.symbol()).collect();
        let more = ui.hits.iter().any(|(_, a)| matches!(a, Action::More));
        (screen, more)
    };
    reader.act(Action::Open);
    for navigation in [
        [Action::Back, Action::Open],
        [Action::Back, Action::Row(0)],
        [Action::Story(1), Action::Story(-1)],
    ] {
        reader.show_full();
        let (text, more) = render(&mut reader);
        assert!(text.contains("Full text") && !more);
        reader.act(Action::Step(5));
        for action in navigation {
            reader.act(action);
        }
        assert_eq!(reader.full_top, 0);
        assert_eq!(reader.article_mode, ArticleMode::Preview);
        let (text, more) = render(&mut reader);
        assert!(text.contains("Spacecraft preview") && !text.contains("Full text") && more);
        let article = reader.current().unwrap();
        assert!(!article.unread && !article.details.as_ref().unwrap().full.is_empty());
    }
    Ok(())
}

#[test]
fn large_feed_keeps_selection_and_read_marks_through_refresh() -> Result<()> {
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&[parse::Outline::Feed(
        "Heavy".into(),
        "https://example.org/rss".into(),
    )])?;
    let feed = db.sources(true)?[0].id;
    let batch = |count| Refresh {
        parsed: Some(parse::Parsed {
            entries: (1..=count)
                .rev()
                .map(|i| parse::Item {
                    key: format!("key-{i}"),
                    title: format!("Article {i}"),
                    published: Some(i),
                    excerpt: "Display the first lines immediately. ".repeat(40),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }),
        etag: None,
        modified: None,
        delay: 900,
    };
    db.save(feed, batch(1500))?;
    let mut state = Reader::new();
    state.update(db.load()?);
    assert_eq!(state.sections[0].unread, 1500);
    assert_eq!(state.sections[2].unread, 1500);
    assert!(state.articles.iter().all(|a| a.details.is_none()));
    state.prepare_page(&db, 32)?;
    let first = state.articles[0].details.as_ref().unwrap();
    assert!(first.excerpt.is_empty() && first.snippet.len() <= 420);
    state.act(Action::Step(1000));
    state.prepare_page(&db, 32)?;
    assert!(state.articles[0].details.is_none());
    assert!(state.current().unwrap().details.is_some());
    assert!(
        state
            .articles
            .iter()
            .filter(|a| a.details.is_some())
            .count()
            < 50
    );
    state.act(Action::Open);
    let id = state.current().unwrap().id;
    assert!(db.excerpt(id)?.unwrap().len() > 420);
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
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let mut controls = Controls::default();
    let mut state = Reader::new();
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&parse::opml(OPML)?.outlines)?;
    let mut data = db.load()?;
    data.sections[2].error = Some("HTTP 503".into());
    data.articles.push(model::Article {
        feed: 1,
        id: 1,
        unread: true,
        details: Some(Box::new(model::Details {
            title: "宽字符 · words ".repeat(24),
            excerpt: "First paragraph\nSecond paragraph".into(),
            ..Default::default()
        })),
        ..Default::default()
    });
    for screen in 0..4 {
        match screen {
            1 => {
                state.update(std::mem::take(&mut data));
                state.act(Action::Section(2));
            }
            2 => state.act(Action::Panel),
            3 => state.act(Action::Open),
            _ => {}
        }
        for (w, h) in [
            (0, 0),
            (20, 7),
            (34, 12),
            (71, 13),
            (72, 12),
            (120, 36),
            (180, 62),
        ] {
            let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
            ui::render(&mut buf, &mut state, &mut pics, &mut controls);
            assert!(
                controls
                    .hits
                    .iter()
                    .all(|(r, _)| r.right() <= w && r.bottom() <= h)
            );
        }
    }
    assert!(state.view == View::Reading);
    Ok(())
}

#[test]
fn confirming_mark_read_focuses_the_same_section_then_steps_in_the_tree() -> Result<()> {
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&parse::opml(OPML)?.outlines)?;
    let (tx, rx) = unbounded();
    for section in [0, 2, 4] {
        let mut data = db.load()?;
        data.articles.push(model::Article {
            id: 42,
            feed: 1,
            unread: true,
            ..Default::default()
        });
        let mut reader = Reader::new();
        reader.update(data);
        reader.act(Action::Section(2));
        reader.act(Action::Section(3));
        reader.act(Action::Step(1));
        if section == 0 {
            reader.act(Action::Section(0));
        }
        if section == 2 {
            reader.act(Action::Step(-2));
        }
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
    let error = rx
        .iter()
        .find_map(|msg| match msg {
            Message::Error(s) => Some(s),
            _ => None,
        })
        .context("missing import diagnostic")?;
    assert!(error.contains(&path.display().to_string()), "{error}");
    assert!(
        error.contains(&fs::metadata(&path).unwrap_err().to_string()),
        "{error}"
    );
    reader.input_error = Some(error);
    reader.sections[0].error = Some("HTTP 503".into());
    let mut buf = Buffer::empty(Rect::new(0, 0, 52, 24));
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    ui::render(&mut buf, &mut reader, &mut pics, &mut Controls::default());
    let screen = buf
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(screen.contains("feeds.opml"));
    assert!(screen.contains("os error"));
    Ok(())
}

fn headlines(first: i64) -> model::Snapshot {
    model::Snapshot {
        sections: model::Section::pinned(),
        articles: (first..=5)
            .map(|id| model::Article {
                id,
                feed: 1,
                details: Some(Box::new(model::Details {
                    feed_title: "Daily".into(),
                    title: format!("Story {id}"),
                    ..Default::default()
                })),
                published: store::now() - 240,
                unread: true,
                ..Default::default()
            })
            .collect(),
    }
}

#[test]
fn unread_back_follows_next_story_after_reading_several() {
    for refresh in [false, true] {
        let mut reader = Reader::new();
        reader.update(headlines(1));
        reader.act(Action::ToggleUnread);
        reader.act(Action::Open);
        reader.mark(false);
        reader.act(Action::Story(1));
        reader.mark(false);
        if refresh {
            reader.update(headlines(0));
        }
        reader.act(Action::Back);
        assert_eq!(reader.current().unwrap().id, 3);
    }
}

#[test]
fn arrivals_during_mark_confirmation_remain_unread() -> Result<()> {
    for key in [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Esc] {
        let (tx, rx) = unbounded();
        let mut reader = Reader::new();
        reader.update(headlines(2));
        reader.prompt = Some(('m', String::new()));
        reader.update(headlines(1));
        assert_eq!(reader.sections[0].unread, 4);
        prompt(&mut reader, Event::Key(key.into()), &tx)?;
        assert!(reader.prompt.is_none());
        assert!(reader.articles[0].unread);
        if key == KeyCode::Char('y') {
            assert!(matches!(rx.try_recv(), Ok(Command::Mark(ids)) if ids == [2, 3, 4, 5]));
            assert_eq!(reader.sections[0].unread, 1);
        } else {
            assert!(rx.try_recv().is_err());
            assert_eq!(reader.sections[0].unread, 5);
        }
    }
    Ok(())
}

#[test]
fn only_complete_headlines_are_clickable() {
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut reader = Reader::new();
    reader.update(headlines(1));
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let mut controls = Controls::default();
    for (w, h) in [(34, 12), (80, 24), (100, 23), (120, 32), (120, 36)] {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        ui::render(&mut buf, &mut reader, &mut pics, &mut controls);
        let rows: Vec<_> = controls
            .hits
            .iter()
            .filter(|(_, a)| matches!(a, Action::Row(_)))
            .collect();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|(r, _)| r.height >= 6 && r.bottom() < h));
        if (w, h) == (80, 24) {
            assert_eq!(rows.len(), 3);
        }
    }
}

#[test]
fn sidebar_reorders_siblings_and_preserves_nested_folders_across_imports() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("library");
    let db = Store::open(&path)?;
    let outlines = parse::opml(OPML)?.outlines;
    db.import(&outlines)?;
    let mut reader = Reader::new();
    reader.update(db.load()?);
    reader.act(Action::Section(2));
    let work = reader.sections[2].id;
    let tech = reader.sections[3].id;
    assert!(db.move_outline(work, false)?.is_none());
    assert!(db.move_outline(tech, true)?.is_none());
    reader.replace_tree(db.move_outline(work, true)?.unwrap());
    assert_eq!(reader.sections[reader.section].name, "Work");
    assert_eq!(reader.sections[reader.section].expanded, Some(true));
    assert_eq!(
        reader.sections[reader.section + 1].parent,
        Some(reader.section)
    );
    let extra = parse::Outline::Feed("Extra".into(), "https://example.org/extra".into());
    db.import_into(&[extra], work)?;
    db.move_outline(tech, true)?;
    drop(db);
    let db = Store::open(&path)?;
    assert_eq!(db.import(&outlines)?, 0);
    let sections = db.load()?.sections;
    let names: Vec<_> = sections.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Newsfeed",
            "Saved",
            "Other",
            "Same",
            "Work",
            "Extra",
            "Tech & Design",
            "Daily",
            "Loose"
        ]
    );
    assert_eq!(sections[7].parent, Some(6));
    Ok(())
}

#[test]
fn removing_last_membership_stops_refresh_and_preserves_archived_read_marks() -> Result<()> {
    let db = Store::open(std::path::Path::new(":memory:"))?;
    let outlines = parse::opml(OPML)?.outlines;
    db.import(&outlines)?;
    let feed = db.sources(true)?.remove(0);
    let parsed = parse::feed(RSS.as_bytes(), &parse::url(&feed.url)?)?;
    db.save(
        feed.id,
        Refresh {
            parsed: Some(parsed),
            etag: None,
            modified: None,
            delay: 900,
        },
    )?;
    let data = db.load()?;
    db.mark(&[data.articles[0].id])?;
    db.unsubscribe(data.sections[4].id)?;
    assert_eq!(db.load()?.articles.len(), 3);
    db.unsubscribe(data.sections[6].id)?;
    assert!(db.load()?.articles.is_empty());
    assert!(!db.sources(true)?.iter().any(|s| s.id == feed.id));
    assert_eq!(db.import(&outlines)?, 1);
    assert!(!db.load()?.articles[0].unread);
    Ok(())
}

#[test]
fn subscribe_retains_invalid_url_and_adds_to_selected_folder() -> Result<()> {
    use ratatui::{buffer::Buffer, layout::Rect};
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&parse::opml(OPML)?.outlines)?;
    let mut reader = Reader::new();
    reader.update(db.load()?);
    reader.act(Action::Section(2));
    let (tx, rx) = unbounded();
    reader.prompt = Some(('a', "invalid".into()));
    let enter = || Event::Key(KeyCode::Enter.into());
    prompt(&mut reader, enter(), &tx)?;
    assert_eq!(reader.prompt.as_ref().unwrap().1, "invalid");
    assert!(reader.input_error.is_some() && rx.try_recv().is_err());
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    for (w, h) in [(34, 12), (80, 24)] {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        let mut ui = Controls::default();
        ui::render(&mut buf, &mut reader, &mut pics, &mut ui);
        assert_eq!(ui.hits.len(), 2);
        assert!(
            ui.hits
                .iter()
                .all(|(r, _)| r.right() <= w && r.bottom() <= h)
        );
        let screen = buf.content.iter().map(|c| c.symbol()).collect::<String>();
        assert!(screen.contains("Add to  ·  Work"));
    }
    reader.prompt.as_mut().unwrap().1.clear();
    prompt(
        &mut reader,
        Event::Paste(" https://news.example/rss ".into()),
        &tx,
    )?;
    prompt(&mut reader, enter(), &tx)?;
    assert!(matches!(rx.try_recv(), Ok(Command::Add(url, parent))
        if url == "https://news.example/rss" && parent == reader.sections[2].id));
    assert!(reader.prompt.is_none() && reader.input_error.is_none());
    Ok(())
}

#[test]
fn preview_gives_text_room_and_keeps_read_more_after_the_whole_excerpt() -> Result<()> {
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut reader = Reader::new();
    let mut data = headlines(5);
    let article = data.articles[0].details.as_mut().unwrap();
    let url = parse::url("https://example.org/")?;
    let origin = Arc::new(parse::FeedOrigin::new(&url, false));
    article.lead_image = Some(parse::Resource {
        feed: origin.clone(),
        url: "invalid".into(),
    });
    article.link = origin.resource(url.into());
    article.excerpt = format!("{}Last line.", "winter ".repeat(300));
    reader.update(data);
    reader.act(Action::Open);
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let mut ui = Controls::default();
    let mut render = |reader: &mut Reader, lines| {
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));
        ui.config.preview_lines = lines;
        ui::render(&mut buf, reader, &mut pics, &mut ui);
        let text: Vec<_> = buf
            .content
            .chunks(80)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect();
        (text, ui.hits.iter().any(|(_, a)| matches!(a, Action::More)))
    };
    let (first, more) = render(&mut reader, 10);
    assert!(!more && reader.article_mode == ArticleMode::Preview);
    assert_eq!(
        first.iter().filter(|line| line.contains("winter")).count(),
        10
    );
    let (short, _) = render(&mut reader, 5);
    assert_eq!(
        short.iter().filter(|line| line.contains("winter")).count(),
        5
    );
    reader.act(Action::Step(isize::MAX));
    let (end, more) = render(&mut reader, 10);
    assert!(more && end.iter().any(|line| line.contains("Last line.")));
    Ok(())
}

#[test]
fn unchanged_refresh_only_reloads_when_visible_state_changes() -> Result<()> {
    let db = Store::open(std::path::Path::new(":memory:"))?;
    db.import(&parse::opml(OPML)?.outlines)?;
    let id = db.sources(true)?[0].id;
    let unchanged = || Refresh {
        parsed: None,
        etag: None,
        modified: None,
        delay: 900,
    };
    assert!(!db.save(id, unchanged())?);
    db.failure(id, "Offline", 0)?;
    assert!(db.save(id, unchanged())?);
    assert!(!db.save(id, unchanged())?);
    Ok(())
}

#[test]
fn fresh_interactive_library_gets_starters_once() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("library");
    let db = open_library(&path, &[], true)?;
    let sections = db.load()?.sections;
    let names: Vec<_> = sections.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Newsfeed",
            "Saved",
            "BBC World",
            "Technology",
            "Ars Technica",
            "Hackaday",
            "Science & Space",
            "NASA",
            "NASA Images"
        ]
    );
    assert_eq!(sections[3].feeds.len(), 2);
    assert_eq!(sections[6].feeds.len(), 2);
    assert_eq!(sections[5].parent, Some(3));
    assert_eq!(sections[8].parent, Some(6));
    let feeds = db.sources(false)?;
    assert_eq!(feeds.len(), 5);
    assert!(feeds.iter().all(|s| s.url.starts_with("https://")));
    for s in sections.iter().skip(2).filter(|s| s.expanded.is_none()) {
        db.unsubscribe(s.id)?;
    }
    drop(db);
    let reopened = open_library(&path, &[], true)?;
    assert!(reopened.sources(true)?.is_empty());
    Ok(())
}

#[test]
fn starters_skip_user_supplied_subscriptions_and_headless_runs() -> Result<()> {
    let dir = tempdir()?;
    let headless = open_library(&dir.path().join("headless"), &[], false)?;
    assert!(headless.sources(true)?.is_empty());
    let custom = worker::subscriptions(Command::Add("https://example.org/feed".into(), 0))?;
    let db = open_library(&dir.path().join("custom"), &[custom], true)?;
    let feeds = db.sources(true)?;
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0].url, "https://example.org/feed");
    let imported = open_library(&dir.path().join("imported"), &[parse::opml(OPML)?], true)?;
    assert_eq!(imported.sources(true)?.len(), 2);
    Ok(())
}

#[test]
fn shifted_arrows_reorder_after_clicking_a_feed_without_stepping_through_stories() {
    let mut reader = Reader::new();
    let mut data = headlines(1);
    data.sections.push(model::Section {
        id: 1,
        feeds: [1].into(),
        ..Default::default()
    });
    reader.update(data);
    reader.act(Action::Section(2));
    assert!(reader.view == View::List);
    for view in [reader.view, View::Tree] {
        for (code, down) in [(KeyCode::Down, true), (KeyCode::Up, false)] {
            let key = event::KeyEvent::new(code, KeyModifiers::SHIFT);
            assert!(matches!(vertical_action(view, key), Action::Move(d) if d == down));
            let step = if down { 1 } else { -1 };
            assert!(matches!(vertical_action(View::Reading, key), Action::Step(n) if n == step));
            assert!(matches!(vertical_action(view, code.into()), Action::Step(n) if n == step));
        }
    }
}

#[test]
fn mixed_opml_exports_only_active_feeds_in_sidebar_order() -> Result<()> {
    let dir = tempdir()?;
    let db = Store::open(&dir.path().join("library"))?;
    let input = OPML
        .replace(
            "https://example.org/feed",
            "https://example.org/feed?a=1&amp;b=2",
        )
        .replace("Daily", "A &quot;daily&quot; &amp; &lt;news&gt;")
        .replace(
            "</body>",
            r#"<outline text="bad" xmlUrl="file:///tmp"/><outline type="rss"/></body>"#,
        );
    let batch = parse::opml(&input)?;
    assert_eq!(batch.skipped, 2);
    assert_eq!(db.import(&batch.outlines)?, 2);
    let tree = db.load()?.sections;
    db.move_outline(tree[2].id, true)?;
    db.unsubscribe(tree[7].id)?;
    let file = dir.path().join("backup.opml");
    db.export(&file)?;
    let text = fs::read_to_string(&file)?;
    assert!(db.export(&file).is_err());
    assert_eq!(fs::read_to_string(&file)?, text);
    assert!(!text.contains("Loose"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o077, 0);
    }
    let copy = Store::open(&dir.path().join("copy"))?;
    let restored = parse::opml(&text)?;
    assert_eq!(restored.skipped, 0);
    assert_eq!(copy.import(&restored.outlines)?, 1);
    assert_eq!(
        copy.sources(true)?[0].url,
        "https://example.org/feed?a=1&b=2"
    );
    let sections = copy.load()?.sections;
    assert_eq!(sections[2].name, "Other");
    assert_eq!(sections[4].name, "Work");
    assert_eq!(sections[5].name, "Tech & Design");
    assert_eq!(sections[6].name, "A \"daily\" & <news>");
    assert_eq!(sections[6].depth, 2);
    assert_eq!(sections[6].feeds, sections[3].feeds);
    Ok(())
}

#[test]
fn undo_read_survives_deferred_refresh_and_reopen_in_all_folders() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("library");
    let db = Store::open(&path)?;
    db.import(&parse::opml(OPML)?.outlines)?;
    let feed = db.sources(true)?.remove(0);
    let response = || -> Result<Refresh> {
        Ok(Refresh {
            parsed: Some(parse::feed(RSS.as_bytes(), &parse::url(&feed.url)?)?),
            etag: None,
            modified: None,
            delay: 900,
        })
    };
    db.save(feed.id, response()?)?;
    let mut reader = Reader::new();
    assert!(reader.mark_unread().is_none());
    reader.update(db.load()?);
    reader.act(Action::ToggleUnread);
    reader.act(Action::Open);
    let ids = reader.mark(false);
    db.mark(&ids)?;
    reader.update(db.load()?);
    assert_eq!(reader.sections[5].unread, 2);
    let id = reader.mark_unread().unwrap();
    assert_eq!(ids, [id]);
    assert!(reader.mark_unread().is_none());
    db.mark_unread(id)?;
    reader.act(Action::Back);
    assert_eq!(reader.current().unwrap().id, id);
    assert_eq!(reader.rows.len(), 3);
    for i in [0, 2, 3, 4, 5, 6] {
        assert_eq!(reader.sections[i].unread, 3);
    }
    db.save(feed.id, response()?)?;
    drop(db);
    assert!(
        Store::open(&path)?
            .load()?
            .articles
            .iter()
            .all(|a| a.unread)
    );
    Ok(())
}

#[test]
fn update_notice_waits_for_a_visible_status_line() {
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut reader = Reader::new();
    reader.update(headlines(1));
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let mut ui = Controls {
        timing: Some(1.0),
        update_notice: Some("Updated · restart Diurnal"),
        ..Controls::default()
    };
    let mut buf = Buffer::empty(Rect::new(0, 0, 34, 12));
    reader.prompt = Some(('?', String::new()));
    ui::render(&mut buf, &mut reader, &mut pics, &mut ui);
    assert!(ui.notice.is_none());
    reader.prompt = None;
    ui::render(&mut buf, &mut reader, &mut pics, &mut ui);
    let text: String = buf.content.iter().map(|c| c.symbol()).collect();
    assert!(text.contains("Updated · restart Diurnal"));
    assert!(ui.update_notice.is_none());
}

#[test]
fn shortcuts_close_without_acting_on_the_underlying_view() -> Result<()> {
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut reader = Reader::new();
    reader.update(headlines(1));
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let mut controls = Controls::default();
    let (tx, rx) = unbounded();
    for view in [View::Tree, View::List, View::Reading] {
        reader.view = view;
        reader.prompt = Some(('?', String::new()));
        for (w, h) in [(34, 12), (80, 24)] {
            let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
            ui::render(&mut buf, &mut reader, &mut pics, &mut controls);
            let text: String = buf.content.iter().map(|c| c.symbol()).collect();
            assert!(text.contains("Shortcuts") && text.contains("Esc Close"));
            assert!(text.contains("Quit") && text.contains("F2"));
            if w == 34 && view != View::Reading {
                assert!(text.contains("↑↓ Scroll"));
            }
            assert!(controls.hits.iter().all(|(_, a)| matches!(a, Action::Back)));
        }
        prompt(&mut reader, Event::Key(KeyCode::Char('m').into()), &tx)?;
        assert!(reader.prompt.is_some());
        prompt(&mut reader, Event::Key(KeyCode::Esc.into()), &tx)?;
        assert!(reader.prompt.is_none() && reader.view == view);
        assert!(rx.try_recv().is_err());
    }
    Ok(())
}

#[test]
fn history_keeps_unread_and_five_hundred_reads_per_feed_without_resurfacing_old_items() -> Result<()>
{
    let db = Store::open(Path::new(":memory:"))?;
    db.import(&parse::opml(OPML)?.outlines)?;
    let sources = db.sources(true)?;
    let batch = || Refresh {
        etag: None,
        modified: None,
        delay: 900,
        parsed: Some(parse::Parsed {
            entries: (0..510)
                .map(|n| parse::Item {
                    key: format!("item{n}"),
                    published: Some(n),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }),
    };
    for feed in &sources {
        db.save(feed.id, batch())?;
    }
    let ids = db
        .load()?
        .articles
        .into_iter()
        .filter(|a| a.published != 0)
        .map(|a| a.id)
        .collect::<Vec<_>>();
    db.mark(&ids)?;
    db.trim_history()?;
    db.trim_history()?;
    for feed in &sources {
        db.save(feed.id, batch())?;
    }
    let data = db.load()?;
    for feed in sources {
        let articles: Vec<_> = data.articles.iter().filter(|a| a.feed == feed.id).collect();
        assert_eq!(articles.len(), 501);
        assert!(articles[500].unread && articles[500].published == 0);
        assert!(
            articles[..500]
                .iter()
                .all(|a| !a.unread && a.published >= 10)
        );
    }
    Ok(())
}

#[test]
fn saved_survives_cleanup_refresh_and_unsubscribe_until_explicitly_removed() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("library");
    let db = Store::open(&path)?;
    db.import(&[parse::Outline::Feed(
        "Work".into(),
        "https://example.org/feed".into(),
    )])?;
    let feed = db.sources(true)?[0].id;
    let batch = || Refresh {
        parsed: Some(parse::Parsed {
            entries: (0..502)
                .map(|n| parse::Item {
                    key: n.to_string(),
                    published: Some(n),
                    excerpt: format!("Story {n}"),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }),
        etag: None,
        modified: None,
        delay: 900,
    };
    db.save(feed, batch())?;
    let data = db.load()?;
    let ids: Vec<_> = data.articles.iter().map(|a| a.id).collect();
    let oldest = ids[501];
    let stamp = db.set_saved(oldest, Some(123))?.unwrap();
    assert_eq!(db.set_saved(oldest, Some(124))?, Some(stamp));
    db.mark(&ids)?;
    db.trim_history()?;
    assert!(db.set_saved(ids[500], Some(125)).is_err());
    db.save(feed, batch())?;
    assert_eq!(db.load()?.articles.len(), 501);
    db.unsubscribe(data.sections[2].id)?;
    drop(db);
    let db = Store::open(&path)?;
    assert!(db.sources(true)?.is_empty());
    assert_eq!(db.active_count()?, 1);
    assert_eq!(db.excerpt(oldest)?.as_deref(), Some("Story 0"));
    let mut reader = Reader::new();
    reader.update(db.load()?);
    assert!(reader.rows.is_empty());
    reader.act(Action::Section(1));
    assert_eq!(reader.current().unwrap().saved_at, Some(stamp));
    assert!(!reader.current().unwrap().unread);
    assert_eq!(reader.mark_unread(), Some(oldest));
    assert_eq!(reader.sections[0].unread, 0);
    assert_eq!(reader.sections[1].unread, 1);
    db.mark_unread(oldest)?;
    reader.acknowledge(&[oldest]);
    db.import(&[parse::Outline::Folder(
        "Reading".into(),
        vec![parse::Outline::Feed(
            "Work".into(),
            "https://example.org/feed".into(),
        )],
    )])?;
    reader.update(db.load()?);
    reader.act(Action::Section(2));
    assert_eq!(reader.sections[0].unread, 1);
    assert_eq!(reader.sections[2].unread, 1);
    assert_eq!(
        reader.articles[*reader.rows.last().unwrap()].saved_at,
        Some(stamp)
    );
    db.mark(&[oldest])?;
    db.unsubscribe(reader.sections[3].id)?;
    assert!(db.set_saved(oldest, None)?.is_none());
    assert_eq!(db.active_count()?, 0);
    db.trim_history()?;
    assert!(db.excerpt(oldest)?.is_none());
    Ok(())
}

#[test]
fn marking_saved_read_leaves_other_stories_alone() {
    let mut reader = Reader::new();
    let mut data = headlines(1);
    data.articles[0].saved_at = Some(101);
    data.articles[2].saved_at = Some(103);
    reader.update(data);
    reader.act(Action::Section(1));
    assert_eq!(reader.mark(true), vec![3, 1]);
    assert_eq!(reader.saved_count, 2);
    assert_eq!(reader.sections[1].unread, 0);
    assert_eq!(reader.sections[0].unread, 3);
    reader.act(Action::Section(0));
    reader.act(Action::ToggleUnread);
    assert_eq!(reader.rows, [1, 3, 4]);
}

#[test]
fn save_toggles_follow_queued_intent_and_recover_after_errors() {
    let mut reader = Reader::new();
    reader.update(headlines(1));
    reader.act(Action::Section(1));
    reader.act(Action::ToggleOldest);
    assert!(!reader.oldest_first);
    reader.act(Action::Section(0));
    assert!(matches!(reader.toggle_saved(), Some((1, Some(_)))));
    reader.update(headlines(1));
    assert_eq!(reader.saved_count, 1);
    assert_eq!(reader.toggle_saved(), Some((1, None)));
    reader.finish_save(1, Ok(Some(101)));
    assert!(matches!(reader.toggle_saved(), Some((1, Some(_)))));
    reader.finish_save(1, Ok(None));
    assert!(reader.finish_save(1, Err(anyhow::anyhow!("write failed"))));
    assert_eq!(reader.saved_count, 0);
    assert!(reader.input_error.is_some());
    assert!(matches!(reader.toggle_saved(), Some((1, Some(_)))));
    reader.finish_save(1, Ok(Some(102)));
    assert_eq!(reader.saved_count, 1);
    reader.act(Action::Step(1));
    assert!(matches!(reader.toggle_saved(), Some((2, Some(_)))));
    reader.finish_save(2, Ok(Some(103)));
    reader.act(Action::Section(1));
    assert!(reader.show_reminder(2));
    for _ in 0..8 {
        assert_eq!(reader.toggle_saved(), Some((2, None)));
        reader.finish_save(2, Ok(None));
        assert!(reader.holding_unsaved());
        assert_eq!(reader.toggle_saved(), Some((2, Some(103))));
        reader.finish_save(2, Ok(Some(103)));
    }
    assert_eq!(reader.toggle_saved(), Some((2, None)));
    reader.finish_save(2, Ok(None));
    assert_eq!(reader.saved_count, 1);
    assert_eq!(reader.current().unwrap().id, 2);
    reader.act(Action::Step(1));
    assert_eq!(reader.rows.len(), 1);
    assert_eq!(reader.toggle_saved(), Some((1, None)));
    assert!(reader.finish_save(1, Err(anyhow::anyhow!("write failed"))));
    assert_eq!(reader.current().unwrap().saved_at, Some(102));
}

#[test]
fn saves_and_unsaves_survive_deferred_refresh_and_keep_the_open_story() {
    let mut reader = Reader::new();
    reader.update(headlines(1));
    reader.act(Action::Open);
    reader.update(headlines(1));
    assert!(matches!(reader.toggle_saved(), Some((1, Some(_)))));
    reader.finish_save(1, Ok(Some(101)));
    reader.act(Action::Back);
    assert!(reader.current().unwrap().unread);
    reader.act(Action::Section(1));
    assert_eq!(reader.saved_count, 1);
    reader.act(Action::Open);
    let mut old = headlines(1);
    old.articles[0].saved_at = Some(101);
    reader.update(old);
    assert_eq!(reader.toggle_saved(), Some((1, None)));
    reader.finish_save(1, Ok(None));
    assert_eq!(reader.current().unwrap().id, 1);
    reader.act(Action::Back);
    assert!(reader.rows.is_empty());
    assert_eq!(reader.saved_count, 0);
    assert_eq!(reader.sections[0].unread, 5);
}

#[test]
fn saved_reminder_is_optional_and_can_review_oldest_or_dismiss() {
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut reader = Reader::new();
    let mut ui = Controls::default();
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    let now = store::now() * 1000;
    let mut data = headlines(1);
    data.articles = (1..=201)
        .map(|id| model::Article {
            id,
            published: id,
            unread: id % 2 == 0,
            saved_at: (id < 200).then_some(now - id * 1000),
            ..Default::default()
        })
        .collect();
    reader.update(data);
    reader.unread_only = true;
    assert_eq!(ui.config.saved_reminder, 200);
    reader.act(Action::Section(1));
    assert_eq!(reader.rows.len(), 199);
    assert!(!reader.show_reminder(200));
    reader.act(Action::ToggleUnread);
    reader.act(Action::ToggleOldest);
    assert!(reader.only_unread());
    assert_eq!(reader.rows.len(), 99);
    reader.act(Action::ToggleOldest);
    reader.act(Action::ToggleUnread);
    reader.act(Action::Section(0));
    reader.act(Action::Step(isize::MAX));
    assert!(matches!(reader.toggle_saved(), Some((200, Some(_)))));
    reader.finish_save(200, Ok(Some(now - 366 * 86400 * 1000)));
    reader.act(Action::Section(1));
    assert!(reader.show_reminder(200));
    assert!(!reader.show_reminder(201));
    assert!(!reader.show_reminder(0));
    assert_eq!(reader.current().unwrap().id, 1);
    for (w, h) in [(34, 12), (72, 12), (100, 32)] {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        ui::render(&mut buf, &mut reader, &mut pics, &mut ui);
        let text: String = buf.content.iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Saved"));
        assert!(text.contains("200 saved · 1 over a year old"));
        assert!(text.contains("Review oldest") && text.contains("Esc Dismiss"));
        assert!(ui.reminder_visible());
        assert!(
            ui.hits
                .iter()
                .any(|(r, a)| r.right() <= w && matches!(a, Action::DismissReminder))
        );
    }
    reader.act(Action::DismissReminder);
    reader.act(Action::Section(0));
    assert!(reader.only_unread());
    assert!(!reader.show_reminder(1));
    reader.act(Action::Section(1));
    assert!(!reader.show_reminder(200));
    reader.act(Action::Section(0));
    reader.act(Action::ToggleUnread);
    reader.act(Action::Step(isize::MAX));
    assert!(matches!(reader.toggle_saved(), Some((201, Some(_)))));
    reader.finish_save(201, Ok(Some(now)));
    reader.act(Action::Section(1));
    assert_eq!(reader.rows.len(), 201);
    reader.act(Action::ToggleOldest);
    assert_eq!(reader.current().unwrap().id, 200);
    reader.act(Action::ToggleOldest);
    assert_eq!(reader.current().unwrap().id, 201);
}

#[test]
fn review_toggle_during_snapshot() {
    let mut ui = Reader::new();
    ui.update(headlines(1));
    ui.act(Action::Open);
    ui.mark(false);
    // An older snapshot is deferred while reading.
    ui.update(headlines(1));
    assert_eq!(ui.mark_unread(), Some(1));
    ui.act(Action::Back);
    // This snapshot reflects only the mark-read command.
    let mut middle = headlines(1);
    middle.articles[0].unread = false;
    ui.update(middle);
    assert!(ui.articles[0].unread, "pending mark-unread was lost");
}

#[test]
fn snapshot_only_retires_marks_after_the_corresponding_ack() {
    let mut reader = Reader::new();
    reader.update(headlines(1));
    reader.act(Action::Open);
    let ids = reader.mark(false);
    reader.update(headlines(1));
    reader.mark_unread();
    reader.acknowledge(&ids);
    let mut middle = headlines(1);
    middle.articles[0].unread = false;
    reader.update(middle);
    reader.acknowledge(&ids);
    reader.act(Action::Back);
    assert!(reader.articles[0].unread);
    let mut later = headlines(1);
    later.articles[0].unread = false;
    reader.update(later);
    assert!(!reader.articles[0].unread);
}

#[test]
fn older_bodies_are_evicted_without_moving_the_current_story() {
    let mut reader = Reader::new();
    let mut data = headlines(1);
    data.articles = (0..80)
        .map(|id| model::Article {
            id,
            ..Default::default()
        })
        .collect();
    reader.update(data);
    for i in 0..80 {
        reader.act(Action::Row(i));
        let details = reader.articles[i].details.get_or_insert_default();
        details.full.push(model::Part::Text {
            text: "x".repeat(86000),
        });
        details.excerpt = "y".repeat(2000);
        reader.full_top = 30;
        reader.trim_bodies();
    }
    let first = reader.articles[0].details.as_ref().unwrap();
    assert!(first.full.is_empty() && first.excerpt.is_empty());
    assert!(
        reader
            .articles
            .iter()
            .filter(|a| !a.details.as_ref().unwrap().full.is_empty())
            .count()
            <= 23
    );
    assert_eq!(reader.current().unwrap().id, 79);
    assert!(
        !reader
            .current()
            .unwrap()
            .details
            .as_ref()
            .unwrap()
            .full
            .is_empty()
    );
    assert_eq!(reader.full_top, 30);
}

#[test]
fn opml_skips_oversize_normalized_and_private_urls() -> Result<()> {
    let raw = format!("https://example.org/{}", "界".repeat(950));
    assert!(raw.len() < 8192 && parse::url(&raw).is_err());
    let batch = parse::opml(&format!(
        "<opml><body>
        <outline xmlUrl='https://news.example/'/><outline xmlUrl='{raw}'/>
        <outline xmlUrl='http://localhost:1234/'/></body></opml>"
    ))?;
    assert_eq!(batch.skipped, 2);
    let db = Store::open(Path::new(":memory:"))?;
    assert_eq!(db.import(&batch.outlines)?, 1);
    Ok(())
}

#[test]
fn opml_paste_error_and_wide_path_are_visible_together() -> Result<()> {
    let mut reader = Reader::new();
    let (tx, _rx) = unbounded();
    let mut pics = Pictures::new(PathBuf::new(), Default::default());
    for kind in ['i', 'e'] {
        reader.prompt = Some((kind, format!("{}文.opml", "界".repeat(30))));
        prompt(&mut reader, Event::Paste("first\nsecond".into()), &tx)?;
        let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 34, 12));
        ui::render(&mut buf, &mut reader, &mut pics, &mut Controls::default());
        let text: String = buf.content.iter().map(|c| c.symbol()).collect();
        assert!(
            text.contains("Paste one line") && text.contains(".opml▏"),
            "{text}"
        );
    }
    Ok(())
}

#[test]
fn old_library_upgrade_preserves_membership_order_history_and_permissions() -> Result<()> {
    use rusqlite::Connection;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir()?;
    let path = dir.path().join("db");
    let fresh = Store::open(&path)?;
    fresh.import(&parse::opml(OPML)?.outlines)?;
    for file in ["db", "db-shm", "db-wal"] {
        assert_eq!(
            fs::metadata(dir.path().join(file))?.permissions().mode() & 0o077,
            0
        );
    }
    drop(fresh);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    let conn = Connection::open(&path)?;
    conn.execute_batch("PRAGMA foreign_keys=OFF;
        CREATE TABLE old_outlines (id INTEGER PRIMARY KEY,parent INTEGER NOT NULL,feed INTEGER REFERENCES feeds(id),title TEXT NOT NULL);
        INSERT INTO old_outlines SELECT * FROM outlines;
        DROP TABLE outlines;
        ALTER TABLE old_outlines RENAME TO outlines;
        INSERT INTO outline_order VALUES(1, 9);
        DROP TABLE articles;
        CREATE TABLE articles (id INTEGER PRIMARY KEY, feed INTEGER NOT NULL REFERENCES feeds(id),
        uid TEXT NOT NULL, title TEXT NOT NULL, author TEXT NOT NULL, link TEXT, thumb TEXT, lead TEXT,
        published INTEGER NOT NULL, unread INTEGER NOT NULL DEFAULT 1, snippet TEXT NOT NULL, excerpt TEXT NOT NULL,
        UNIQUE(feed,uid));
        INSERT INTO articles VALUES(81,1,'uid','kept','writer',NULL,NULL,NULL,1,0,'s','body');
        INSERT INTO read_history VALUES(1,'earlier');
        UPDATE feeds SET retry_after=9999999999, next_fetch=9999999999;")?;
    for _ in 0..2 {
        let db = Store::open(&path)?;
        for file in ["db", "db-shm", "db-wal"] {
            assert_eq!(
                fs::metadata(dir.path().join(file))?.permissions().mode() & 0o077,
                0
            );
        }
        assert_eq!(db.excerpt(81)?.as_deref(), Some("body"));
        let data = db.load()?;
        assert!(!data.articles[0].unread);
        assert!(data.articles[0].saved_at.is_none());
        assert!(db.sources(true)?.is_empty());
        assert!(db.retry_notice()?.contains("publisher hold"));
        for sql in [
            "SELECT position=9 FROM outline_order WHERE outline=1",
            "SELECT count(*)=1 FROM read_history WHERE uid='earlier'",
            "SELECT count(*)=0 FROM pragma_foreign_key_check",
            "SELECT count(*)=2 FROM sqlite_schema WHERE name IN ('articles','outlines') AND sql LIKE '%AUTOINCREMENT%'",
            "SELECT max(retry_after)<=unixepoch()+86400 AND max(next_fetch)<=unixepoch()+86400 FROM feeds",
        ] {
            assert!(
                conn.query_row(sql, [], |row| row.get::<_, bool>(0))?,
                "{sql}"
            );
        }
    }
    let last_outline: i64 = conn.query_row("SELECT max(id) FROM outlines", [], |r| r.get(0))?;
    conn.execute("DELETE FROM outlines WHERE id=?1", [last_outline])?;
    conn.execute(
        "INSERT INTO outlines(parent,title) VALUES(0,'replacement')",
        [],
    )?;
    assert!(conn.last_insert_rowid() > last_outline);
    conn.execute("DELETE FROM articles WHERE id=81", [])?;
    conn.execute("INSERT INTO articles(feed,uid,title,author,published,snippet,excerpt) VALUES(1,'next','new','author',1,'s','b')", [])?;
    assert!(conn.last_insert_rowid() > 81);
    let export = dir.path().join("test.opml");
    Store::read_only(&path)?.export(&export)?;
    assert_eq!(fs::metadata(export)?.permissions().mode() & 0o077, 0);
    Ok(())
}

#[test]
fn feed_limits_reject_overflow_without_losing_unread_articles() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let url = parse::url("https://news.example/feed")?;
    db.import(&[parse::Outline::Feed(String::new(), url.to_string())])?;
    let conn = rusqlite::Connection::open(&path)?;
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<10000)
        INSERT INTO articles(feed,uid,title,author,published,snippet,excerpt)
        SELECT 1,i,'saved','',i,'','body' FROM n;",
    )?;
    let refresh = || Refresh {
        etag: Some("changed".into()),
        modified: None,
        delay: 900,
        parsed: Some(parse::Parsed {
            title: "Overflow".into(),
            icon: None,
            ttl: 0,
            entries: vec![parse::Item {
                key: "new".into(),
                ..Default::default()
            }],
        }),
    };
    assert!(db.save(1, refresh()).is_err());
    assert_eq!(db.active_count()?, 10000);
    assert!(db.sources(true)?[0].etag.is_none());
    assert!(db.load()?.articles.iter().all(|a| a.unread));
    db.mark(&[1])?;
    db.save(1, refresh())?;
    assert_eq!(db.active_count()?, 10001);
    let xml = format!(
        "<rss version='2.0'><channel><title>Feed</title>{}</channel></rss>",
        "<item><title>Headline</title></item>".repeat(5001)
    );
    assert!(
        parse::feed(xml.as_bytes(), &url)
            .err()
            .unwrap()
            .to_string()
            .contains("5,000")
    );
    Ok(())
}

#[test]
fn legacy_dns_results_do_not_grant_local_permission() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let url = "https://news.example/feed";
    db.import(&[parse::Outline::Feed(String::new(), url.into())])?;
    drop(db);
    rusqlite::Connection::open(&path)?.execute_batch(
        "CREATE TABLE local_feeds(feed INTEGER PRIMARY KEY); INSERT INTO local_feeds VALUES(1);",
    )?;
    let db = Store::open(&path)?;
    assert!(!db.sources(true)?[0].local);
    let local = worker::subscriptions(Command::AddLocal(url.into()))?;
    db.import(&local.outlines)?;
    assert!(Store::open(&path)?.sources(true)?[0].local);
    Ok(())
}

#[test]
fn folder_edits_keep_order_and_reject_stale_destinations() -> Result<()> {
    use FolderEdit::*;
    let dir = tempdir()?;
    let path = dir.path().join("library");
    let db = Store::open(&path)?;
    let other = Store::open(&path)?;
    let feed =
        |name: &str| parse::Outline::Feed(name.into(), format!("https://example.org/{name}"));
    db.import(&[feed("One")])?;
    let id = db.edit_folder(Create(0, "Books".into()))?.unwrap();
    let sub = db.edit_folder(Create(id, "Quotes".into()))?.unwrap();
    db.import_into(&[feed("One"), feed("Two")], id)?;
    db.import_into(&[feed("Three")], sub)?;
    let conflict = db.edit_folder(Create(0, "Quotes".into()))?.unwrap();
    assert!(db.edit_folder(Rename(id, "Quotes".into())).is_err());
    assert!(db.edit_folder(Delete(id)).is_err());
    assert_eq!(db.load()?.sections.len(), 9);
    db.edit_folder(Rename(sub, "  Other   books ".into()))?;
    db.move_outline(sub, true)?;
    db.move_outline(sub, true)?;
    db.edit_folder(Delete(id))?;
    assert!(other.edit_folder(Rename(id, "Oops".into())).is_err());
    assert!(other.edit_folder(Create(id, "Oops".into())).is_err());
    assert!(other.import_into(&[feed("Oops")], id).is_err());
    let sections = other.load()?.sections;
    assert_eq!(
        sections.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        [
            "Newsfeed",
            "Saved",
            "One",
            "Two",
            "Other books",
            "Three",
            "Quotes"
        ]
    );
    assert_eq!(sections[5].parent, Some(4));
    assert!(other.edit_folder(Delete(sections[2].id)).is_err());
    db.edit_folder(Delete(conflict))?;
    assert_eq!(db.sources(true)?.len(), 3);
    Ok(())
}

#[test]
fn article_recovers_editorial_pictures_in_order_without_ads_or_duplicate_leads() -> Result<()> {
    use model::Part;
    let base = parse::url("https://example.org/story")?;
    let feed = Arc::new(parse::FeedOrigin::new(&base, false));
    let text =
        "This is enough ordinary text to keep the paragraph visible in the article. ".repeat(6);
    let html = format!(
        r#"<html><head><meta property="og:image" content="/cover.jpg"></head><body>
        <nav><img src="/menu.jpg"></nav>
        <article><p>Intro. {text}</p>
        <figure><picture><source type="image/avif" srcset="/skip.avif">
        <source srcset="small.jpg 320w, /scene.jpg?resize=1024,600 1024w, big.jpg 3600w">
        <img src="data:image/gif;base64,R0lGODlh"></picture>
        <figcaption>Caption.</figcaption></figure>
        <div class="story-ad-container"><img src="/bad1.jpg"></div>
        <div data-ad-slot="123"><img src="/bad2.jpg"></div>
        <aside><img src="/bad3.jpg"></aside>
        <img src="/bad4.jpg" width="1"><img src="https://foo.doubleclick.net/bad5.png">
        <img class="avatar" src="/bad6.jpg"><img src="/tracking/pixel.gif">
        <img src="/scene.jpg?w=1024"><img src="http://127.0.0.1/internal.png">
        <p>Middle. {text}</p>
        <img data-lazy-src="/animated.gif" src="/placeholder.jpg">
        <p>Last. {text}</p>
        <figure><picture><source data-srcset="/final.webp 1200w"></picture></figure>
        </article><div class="related-posts"><img src="/more.jpg"></div></body></html>"#
    );
    let lead = feed.resource("https://example.org/cover.jpg?w=600".to_owned());
    let parts = page::extract(&html, &base, &feed, lead.as_ref())?;
    let order: Vec<_> = parts
        .iter()
        .map(|part| match part {
            Part::Image { src } => src
                .url
                .strip_prefix("https://example.org/")
                .unwrap_or(&src.url),
            Part::Text { text } => text.split_whitespace().next().unwrap(),
        })
        .collect();
    assert_eq!(
        order,
        [
            "cover.jpg",
            "Intro.",
            "scene.jpg?resize=1024,600",
            "Caption.",
            "Middle.",
            "animated.gif",
            "Last.",
            "final.webp"
        ]
    );
    Ok(())
}

#[test]
fn article_uses_feed_lead_only_when_missing() -> Result<()> {
    use model::Part;
    let base = parse::url("https://example.org/feed")?;
    let feed = Arc::new(parse::FeedOrigin::new(&base, false));
    let mut parts = vec![Part::Text {
        text: "Paragraph".into(),
    }];
    page::add_lead(
        &mut parts,
        feed.resource("https://example.org/ads/banner.jpg".into())
            .as_ref(),
        &Default::default(),
    );
    assert_eq!(parts.len(), 1);
    let lead = feed
        .resource("https://example.org/photo?id=3".into())
        .unwrap();
    page::add_lead(&mut parts, Some(&lead), &Default::default());
    assert_eq!(parts[0], Part::Image { src: lead });
    Ok(())
}

#[test]
fn article_keeps_the_visible_cover_and_distinct_gallery_images() -> Result<()> {
    use model::Part;
    let base = parse::url("https://example.org/news/story")?;
    let feed = Arc::new(parse::FeedOrigin::new(&base, false));
    let words = "Enough text to keep this paragraph in the extracted article. ".repeat(8);
    let html = format!(
        r##"<html><head>
        <meta property="og:image" content="/wp-content/uploads/cover-1200x630.png">
        </head><body><a class="sr-only" href="#main">Skip to content</a>
        <article id="main"><header><p>Introduction. {words}</p>
        <div class="overflow-hidden"><a href="/wp-content/uploads/cover.png">
          <img class="object-cover hidden" src="/wp-content/uploads/cover-640x400.png">
          <img class="intro-image" src="/wp-content/uploads/cover-1152x648.png">
        </a></div></header>
        <p>{words}</p>
        <figure><img src="/wp-content/uploads/shot-1024x560.png?id=1"></figure>
        <figure><img src="/wp-content/uploads/shot-1024x560.png?id=2"></figure>
        <p>{words}</p>
        <div class="author-mini-bio"><img src="/portrait.jpg"></div>
        <div class="component-most-read"><img src="/teaser.jpg"></div>
        </article></body></html>"##
    );
    let lead = feed.resource("https://example.org/wp-content/uploads/cover.png?w=900".into());
    let parts = page::extract(&html, &base, &feed, lead.as_ref())?;
    let images: Vec<_> = parts
        .iter()
        .filter_map(|part| match part {
            Part::Text { text } => {
                assert!(!text.contains("Skip to content"));
                None
            }
            Part::Image { src } => Some(src.url.as_str()),
        })
        .collect();
    assert_eq!(
        images,
        [
            "https://example.org/wp-content/uploads/cover-1152x648.png",
            "https://example.org/wp-content/uploads/shot-1024x560.png?id=1",
            "https://example.org/wp-content/uploads/shot-1024x560.png?id=2",
        ]
    );
    Ok(())
}

fn story_images(body: &str, cover: &str, lead: &str) -> Result<Vec<String>> {
    let base = parse::url("https://example.org/story")?;
    let feed = Arc::new(parse::FeedOrigin::new(&base, false));
    let words = "A paragraph of ordinary text that a reader should keep. ".repeat(10);
    let html = format!(
        r#"<html><head><meta property="og:image" content="{cover}"></head>
        <body class="ads-enabled site promo-bar-active"><div class="has-sidebar"><div id="post-share-wrapper">
        <div id="page" class="ads-enabled"><article class="post type-post category-advertising tag-social promo">
        <p>Introduction.</p>{body}<p>{words}</p><p>{words}</p>
        <div class="more-stories"><a href="/more"><img src="/recommendation.png"></a></div>
        <div><a href="/other"><figure><img src="/another.jpg"></figure>Other story</a></div>
        </article></div></div></div></body></html>"#
    );
    let lead = parse::link(&base, lead).and_then(|s| feed.resource(s));
    Ok(page::extract(&html, &base, &feed, lead.as_ref())?
        .into_iter()
        .filter_map(|part| {
            if let model::Part::Image { src } = part {
                Some(src.url)
            } else {
                None
            }
        })
        .collect())
}

#[test]
fn article_filters_images_before_recovery_and_noscript_replacement() -> Result<()> {
    let images = story_images(
        r#"
        <div class="no-sidebar"><figure><img src="/story.jpg"></figure></div>
        <img src="data:image/gif;base64,AA"><noscript><img src="/another-photo.jpg"></noscript>
        <img src="/good.png"><noscript><img class="ad-unit" src="/offer.jpg"></noscript>
        <img src="/blank.gif"><noscript><img class="ad-unit" src="/bad.jpg"></noscript>
        <div class="ad-unit"><div class="entry-content"><img src="/ad.png"></div></div>
        <div class="entry-content ad-unit"><img src="/ad2.png"></div>
        <div class="more-stories"><article><figure><img src="/teaser.jpg"></figure><p>More.</p></article></div>
        <img src="/blank.gif"><noscript><picture><source hidden srcset="/hidden.webp"><img src="/fallback.jpg"></picture></noscript>
        <div class="hidden"><figure><img src="/hidden.jpg"></figure></div>
        <div style="display:none !important"><img src="/css.png"></div>
        <img style="opacity:0; width: 1px" src="/invisible.jpg">
        <section class="popular-stories"><figure><img src="/popular.jpg"><figcaption><a href="/other">Read this</a></figcaption></figure></section>
        <img style="width: 1PX!important" src="/css-pixel.jpg">
        <img height="1PX" src="/attr-pixel.png">
        <div class="author-bio"><img src="/portrait.png"></div>
        <figure><img src="/track/race.jpg"></figure>
        "#,
        "",
        "",
    )?;
    assert_eq!(
        images,
        [
            "https://example.org/story.jpg",
            "https://example.org/another-photo.jpg",
            "https://example.org/good.png",
            "https://example.org/fallback.jpg",
            "https://example.org/track/race.jpg"
        ]
    );
    Ok(())
}

#[test]
fn responsive_layouts_and_lazy_styles_keep_real_photos() -> Result<()> {
    let body = r#"
        <div class="no-ads ad-free has-ads hide-ads without-ads">
        <figure><div style="height:0;padding-bottom:56.25%"><img style="width:100%;height:100%" src="/ratio.png"></div></figure>
        <figure class="promo-image"><img style="width:0;height:0;min-width:100%;min-height:100%" src="/next.jpg"></figure>
        <figure class="hidden md:grid"><img style="opacity:0" src="/fade.jpg"></figure>
        <figure class="hidden md:inline-block"><img src="/large.jpg"></figure>
        <figure class="ad-unit"><img src="/bad.jpg"></figure>
        <figure class="article-teaser-image"><span class="lazy"><img src="data:image/gif;base64,AAA"></span>
        <noscript><img src="/wrapped.jpg"></noscript></figure>
        <figure><span class="lazy"><img src="/blank.gif"></span><noscript><img class="ad-unit" src="/no.jpg"></noscript></figure>
        </div>"#;
    assert_eq!(
        story_images(body, "", "")?,
        [
            "https://example.org/ratio.png",
            "https://example.org/next.jpg",
            "https://example.org/fade.jpg",
            "https://example.org/large.jpg",
            "https://example.org/wrapped.jpg"
        ]
    );
    Ok(())
}

#[test]
fn feed_artwork_falls_back_from_unsupported_mime_and_extensions() -> Result<()> {
    let base = parse::url("https://example.org/feed")?;
    let rss = r#"<rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel><title>Photos</title>
      <item><title>Entry</title><media:thumbnail url="https://example.org/skip.svg"/>
      <media:content url="https://example.org/skip" type="image/avif"/>
      <media:content url="https://example.org/skip.avif" type="image/jpeg"/>
      <media:content url="https://example.org/right.gif" type="image/gif"/></item>
      <item><title>Next</title><enclosure url="https://example.org/skip" type="image/heic" length="300"/>
      <description><![CDATA[<img src="/inline.jpg">]]></description></item></channel></rss>"#;
    let entries = parse::feed(rss.as_bytes(), &base)?.entries;
    assert_eq!(
        entries[0].thumb.as_deref(),
        Some("https://example.org/right.gif")
    );
    assert_eq!(entries[0].lead, entries[0].thumb);
    assert_eq!(
        entries[1].lead.as_deref(),
        Some("https://example.org/inline.jpg")
    );
    Ok(())
}

#[test]
fn responsive_covers_match_feed_and_page_metadata() -> Result<()> {
    for (body, expected) in [
        (
            r#"<picture><source type="IMAGE/AVIF; version=1" srcset="/unsupported">
        <source type="image/webp" data-lazy-srcset="/cover.webp 1200w">
        <img src="/cover.jpg"></picture>"#,
            "https://example.org/cover.webp",
        ),
        (
            r#"<img src="/cover.jpg" srcset="/cover-large.jpg 1200w">"#,
            "https://example.org/cover-large.jpg",
        ),
        (
            r#"<img src="/cover.jpg" data-lazy=" True " data-srcset="/cover.jpg?w=1000&amp;q=80 1000w">"#,
            "https://example.org/cover.jpg?w=1000&q=80",
        ),
    ] {
        assert_eq!(
            story_images(body, "/cover.jpg?quality=70", "/cover.jpg")?,
            [expected]
        );
        assert_eq!(story_images(body, "", "/cover.jpg")?, [expected]);
    }
    let bbc = "https://ichef.bbci.co.uk/ace/standard/";
    assert_eq!(
        story_images(
            &format!(r#"<img src="{bbc}976/cpsprodpb/a.jpg">"#),
            "",
            &format!("{bbc}240/cpsprodpb/a.jpg")
        )?,
        [format!("{bbc}976/cpsprodpb/a.jpg")]
    );
    let wp = "/wp-content/uploads/";
    assert_eq!(
        story_images(
            &format!(
                r#"<img src="{wp}file-scaled-800x600.JPG?id=1"><img src="{wp}file.JPG?id=2">"#
            ),
            &format!("{wp}file.jpg.webp?id=1&amp;q=80&amp;ssl=1&amp;strip=all"),
            ""
        )?
        .len(),
        2
    );
    Ok(())
}

#[test]
fn earlier_page_images_do_not_exhaust_the_story_budget() -> Result<()> {
    let base = parse::url("https://example.org/story")?;
    let feed = Arc::new(parse::FeedOrigin::new(&base, false));
    let html = format!(
        "<html><body><div>{}</div><article><p>{}</p><figure><img src='/editorial.jpg'></figure></article></body></html>",
        "<img src='/menu.jpg'>".repeat(520),
        "Substantial story content. ".repeat(100)
    );
    let parts = page::extract(&html, &base, &feed, None)?;
    assert!(
        parts
            .iter()
            .any(|p| matches!(p, model::Part::Image {src} if src.url.ends_with("/editorial.jpg")))
    );
    Ok(())
}

#[test]
fn feed_enclosures_accept_editorial_paths_but_reject_blocked_hosts() -> Result<()> {
    let base = parse::url("https://example.org/feed")?;
    for path in [
        "/track/sports.jpg",
        "/avatars/reader.png",
        "/logo.jpg",
        "https://ad.doubleclick.net/file.png",
    ] {
        let rss = format!(
            r#"<rss version="2.0"><channel><title>Photos</title><item><title>Art</title>
        <enclosure url="{path}" length="300" type="image/png"/></item></channel></rss>"#
        );
        let items = parse::feed(rss.as_bytes(), &base)?;
        assert_eq!(
            items.entries[0].lead.is_some(),
            path.starts_with('/'),
            "{path}"
        );
    }
    Ok(())
}
