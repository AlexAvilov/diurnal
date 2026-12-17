use crate::parse::Resource;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct Article {
    pub id: i64,
    pub feed: i64,
    pub published: i64,
    pub unread: bool,
    pub details: Option<Box<Details>>,
}

#[derive(Default)]
pub struct Details {
    pub feed_title: String,
    pub title: String,
    pub author: String,
    pub snippet: String,
    pub thumb: Option<Resource>,
    pub lead_image: Option<Resource>,
    pub link: Option<Resource>,
    pub excerpt: String,
    pub full: Vec<Part>,
}

#[derive(Debug, PartialEq)]
pub enum Part {
    Text { text: String },
    Image { src: Resource },
}

#[derive(Default)]
pub struct Section {
    pub id: i64,
    pub name: String,
    pub unread: usize,
    pub error: Option<String>,
    pub icon: Option<Resource>,
    pub parent: Option<usize>,
    pub depth: u16,
    pub expanded: Option<bool>,
    pub feeds: HashSet<i64>,
}

#[derive(Default)]
pub struct Snapshot {
    pub sections: Vec<Section>,
    pub articles: Vec<Article>,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum View {
    Tree,
    #[default]
    List,
    Reading,
}

// The extracted text is cached on the article. This choice lasts one visit.
#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub enum ArticleMode {
    #[default]
    Preview,
    Loading,
    Full,
}

#[derive(Clone, Copy)]
pub enum Action {
    Subscribe,
    Move(bool),
    Section(usize),
    Row(usize),
    Step(isize),
    Story(isize),
    Open,
    More,
    Browser,
    Back,
    Panel,
    ToggleUnread,
}

#[derive(Default)]
pub struct Reader {
    pub sections: Vec<Section>,
    pub articles: Vec<Article>,
    pub section: usize,
    pub rows: Vec<usize>,
    pub row: usize,
    pub unread_only: bool,
    pub view: View,
    pub tree_top: usize,
    pub list_top: usize,
    pub full_top: usize,
    pub status: String,
    pub input_error: Option<String>,
    pub prompt: Option<(char, String)>,
    pub loading: bool,
    pub article_status: String,
    pub article_mode: ArticleMode,
    // Keep the open article stable even when refresh inserts newer headlines.
    deferred: Option<Snapshot>,
    // Latest intent and number of outstanding FIFO writes for each story.
    pending_marks: HashMap<i64, (bool, usize)>,
    recent: std::collections::VecDeque<usize>,
    pub help_top: usize,
    loaded: HashSet<usize>,
}

impl Reader {
    pub fn new() -> Self {
        let all = Section {
            name: "Newsfeed".into(),
            ..Section::default()
        };
        Self {
            sections: vec![all],
            loading: true,
            ..Self::default()
        }
    }

    pub fn update(&mut self, mut data: Snapshot) {
        // Keep the article and the set being confirmed stable during refresh.
        if self.view == View::Reading || matches!(self.prompt, Some(('m' | 'd', _))) {
            self.deferred = Some(data);
            return;
        }
        self.loading = false;
        // Follow incoming headlines at the top, otherwise anchor the selected article.
        let current = self.current().filter(|_| self.row > 0).map(|a| a.id);
        self.overlay_marks(&mut data);
        self.recent.clear();
        self.loaded.clear();
        self.articles = data.articles;
        self.replace_tree(data.sections);
        self.filter();
        self.restore_row(current);
    }

    fn overlay_marks(&self, data: &mut Snapshot) {
        for article in &mut data.articles {
            if let Some(&(unread, _)) = self.pending_marks.get(&article.id) {
                article.unread = unread;
            }
        }
    }

    pub fn acknowledge(&mut self, ids: &[i64]) {
        // The worker sends acknowledgements in order, after committing. A
        // deferred snapshot can predate even the last acknowledged write.
        if let Some(mut data) = self.deferred.take() {
            self.overlay_marks(&mut data);
            self.deferred = Some(data);
        }
        for id in ids {
            if let Some((_, count)) = self.pending_marks.get_mut(id) {
                *count -= 1;
                if *count == 0 {
                    self.pending_marks.remove(id);
                }
            }
        }
    }

    pub fn replace_tree(&mut self, mut sections: Vec<Section>) {
        if let Some(data) = &mut self.deferred {
            data.sections = sections;
            return;
        }
        let section_id = self.sections[self.section].id;
        let opened: HashSet<_> = self
            .sections
            .iter()
            .filter(|s| s.expanded == Some(true))
            .map(|s| s.id)
            .collect();
        for s in &mut sections {
            if opened.contains(&s.id) {
                s.expanded = Some(true);
            }
        }
        self.sections = sections;
        self.section = self
            .sections
            .iter()
            .position(|s| s.id == section_id)
            .unwrap_or(0);
        self.counts();
    }

    fn restore_row(&mut self, id: Option<i64>) {
        if let Some(id) = id
            && let Some(index) = self.rows.iter().position(|&i| self.articles[i].id == id)
        {
            self.row = index;
        }
    }

    pub fn resume_updates(&mut self) {
        if let Some(data) = self.deferred.take() {
            self.update(data);
        }
    }

    pub fn current(&self) -> Option<&Article> {
        self.rows.get(self.row).map(|&i| &self.articles[i])
    }

    pub fn folder(&self) -> &Section {
        let section = &self.sections[self.section];
        if section.expanded.is_some() {
            section
        } else {
            &self.sections[section.parent.unwrap_or(0)]
        }
    }

    fn counts(&mut self) {
        let mut totals = HashMap::<i64, usize>::new();
        for a in self.articles.iter().filter(|a| a.unread) {
            *totals.entry(a.feed).or_default() += 1;
        }
        self.sections[0].unread = totals.values().sum();
        for s in &mut self.sections[1..] {
            s.unread = s.feeds.iter().filter_map(|f| totals.get(f)).sum();
        }
    }

    pub fn mark(&mut self, section: bool) -> Vec<i64> {
        let mut ids = vec![];
        let rows = if section {
            self.rows.as_slice()
        } else {
            &self.rows[self.row..=self.row]
        };
        for &key in rows {
            let a = &mut self.articles[key];
            if a.unread {
                a.unread = false;
                let pending = self.pending_marks.entry(a.id).or_default();
                *pending = (false, pending.1 + 1);
                ids.push(a.id);
            }
        }
        if section {
            self.counts();
            self.filter();
        } else if !ids.is_empty() {
            let feed = self.articles[self.rows[self.row]].feed;
            for (i, s) in self.sections.iter_mut().enumerate() {
                if i == 0 || s.feeds.contains(&feed) {
                    s.unread = s.unread.saturating_sub(1);
                }
            }
        }
        ids
    }

    pub fn mark_unread(&mut self) -> Option<i64> {
        let a = &mut self.articles[*self.rows.get(self.row)?];
        if a.unread {
            return None;
        }
        a.unread = true;
        let pending = self.pending_marks.entry(a.id).or_default();
        *pending = (true, pending.1 + 1);
        for (i, s) in self.sections.iter_mut().enumerate() {
            if i == 0 || s.feeds.contains(&a.feed) {
                s.unread += 1;
            }
        }
        Some(a.id)
    }

    pub fn visible(&self) -> Vec<usize> {
        let mut visible = Vec::new();
        let mut shown = vec![false; self.sections.len()];
        for (i, s) in self.sections.iter().enumerate() {
            if s.parent
                .is_none_or(|p| shown[p] && self.sections[p].expanded == Some(true))
            {
                shown[i] = true;
                visible.push(i);
            }
        }
        visible
    }

    fn filter(&mut self) {
        let feeds = &self.sections[self.section].feeds;
        self.rows = self
            .articles
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                ((self.section == 0 || feeds.contains(&a.feed)) && (!self.unread_only || a.unread))
                    .then_some(i)
            })
            .collect();
        self.row = self.row.min(self.rows.len().saturating_sub(1));
    }

    fn select(&mut self, i: usize) {
        self.section = i;
        self.row = 0;
        self.list_top = 0;
        self.filter();
    }

    fn open_story(&mut self, row: usize) {
        self.row = row;
        self.view = View::Reading;
        self.article_mode = ArticleMode::Preview;
        self.article_status.clear();
        self.full_top = 0;
    }

    // Keep a compact index for counts, filtering and selection. Only fetch
    // headline text, links and media near the viewport, in small batches.
    pub fn prepare_page(&mut self, db: &crate::Store, height: u16) -> anyhow::Result<()> {
        let radius = usize::from(height / 6) + 1;
        let visible = self.row.saturating_sub(radius)..(self.row + radius + 1).min(self.rows.len());
        if self.rows[visible].iter().all(|i| self.loaded.contains(i)) {
            return Ok(());
        }
        let margin = radius + 16;
        let page = self.row.saturating_sub(margin)..(self.row + margin + 1).min(self.rows.len());
        let keys = &self.rows[page];
        // Filtered indices are sorted in the same order as the article index.
        self.loaded.retain(|&i| {
            if keys.binary_search(&i).is_ok() {
                return true;
            }
            self.articles[i].details = None;
            false
        });
        self.recent.retain(|i| self.loaded.contains(i));
        for &i in keys {
            if !self.loaded.contains(&i) {
                let article = &mut self.articles[i];
                article.details = Some(Box::new(db.details(article.id)?));
                self.loaded.insert(i);
            }
        }
        Ok(())
    }

    // Retain a small working set of recently opened bodies. The current
    // article stays readable even when it alone exceeds the cache budget.
    pub fn trim_bodies(&mut self) {
        let Some(&current) = self.rows.get(self.row) else {
            return;
        };
        self.recent.retain(|&index| index != current);
        self.recent.push_front(current);
        let mut used = 0;
        self.recent.retain(|&index| {
            let Some(a) = self.articles[index].details.as_mut() else {
                return false;
            };
            let bytes = a.excerpt.capacity()
                + a.full.capacity() * std::mem::size_of::<Part>()
                + a.full
                    .iter()
                    .map(|part| match part {
                        Part::Text { text } => text.capacity(),
                        Part::Image { src } => src.url.capacity(),
                    })
                    .sum::<usize>();
            if index != current && used + bytes > 2 * 1024 * 1024 {
                a.excerpt = String::new();
                a.full = Vec::new();
                false
            } else {
                used += bytes;
                true
            }
        });
    }

    pub fn show_full(&mut self) {
        self.article_mode = ArticleMode::Full;
        self.article_status.clear();
        self.full_top = 0;
    }

    pub fn act(&mut self, action: Action) {
        use Action::*;
        use View::*;
        match action {
            Panel if matches!(self.view, List | Tree) => {
                self.view = if self.view == Tree { List } else { Tree };
            }
            Section(i) => {
                self.select(i);
                self.view = Tree;
                if let Some(open) = &mut self.sections[i].expanded {
                    *open = !*open;
                } else {
                    self.view = List;
                }
            }
            ToggleUnread => {
                self.unread_only = !self.unread_only;
                self.select(self.section);
                self.view = List;
            }
            Step(d) if self.view == Tree => {
                let visible = self.visible();
                let i = visible.iter().position(|&v| v == self.section).unwrap_or(0);
                self.select(visible[i.saturating_add_signed(d).min(visible.len() - 1)]);
            }
            Step(d) if self.view == Reading => {
                self.full_top = self.full_top.saturating_add_signed(d)
            }
            Step(d) | Story(d) => {
                let next = self
                    .row
                    .saturating_add_signed(d)
                    .min(self.rows.len().saturating_sub(1));
                if self.view == Reading && next != self.row {
                    self.open_story(next);
                } else {
                    self.row = next;
                }
            }
            Open if self.view == Tree => self.act(Section(self.section)),
            Open if self.view == List && !self.rows.is_empty() => self.act(Row(self.row)),
            Row(i) => self.open_story(i),
            Back => {
                // Read stories disappear together on exit. Follow the next unread
                // story by id rather than reusing a position in the old list.
                let next = if self.view == Reading && self.unread_only {
                    self.rows
                        .iter()
                        .skip(self.row)
                        .map(|&i| &self.articles[i])
                        .find(|a| a.unread)
                        .map(|a| a.id)
                } else {
                    None
                };
                self.view = List;
                if self.deferred.is_some() {
                    self.resume_updates();
                } else {
                    self.filter();
                }
                self.restore_row(next);
            }
            _ => {}
        }
    }
}
