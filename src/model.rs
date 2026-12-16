use std::collections::{HashMap, HashSet};
use crate::parse::Resource;

#[derive(Default)]
pub struct Article {
    pub id: i64,
    pub feed: i64,
    pub feed_title: String,
    pub title: String,
    pub author: String,
    pub age: String,
    pub unread: bool,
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

#[derive(Clone, Copy)]
pub enum Action {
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
    pub fetching: bool,
    // Keep the open article stable even when refresh inserts newer headlines.
    deferred: Option<Snapshot>,
    marked: HashSet<i64>,
}

impl Reader {
    pub fn new() -> Self {
        let all = Section { name: "Newsfeed".into(), ..Section::default() };
        Self { sections: vec![all], loading: true, ..Self::default() }
    }

    pub fn update(&mut self, mut data: Snapshot) {
        if matches!(self.view, View::Reading) {
            self.deferred = Some(data);
            return;
        }
        self.loading = false;
        // Follow incoming headlines at the top, otherwise anchor the selected article.
        let current = self.current().filter(|_| self.row > 0).map(|a| a.id);
        let section_id = self.sections[self.section].id;
        let opened: HashSet<_> = self.sections.iter()
            .filter(|s| s.expanded == Some(true)).map(|s| s.id).collect();
        for s in &mut data.sections {
            if opened.contains(&s.id) { s.expanded = Some(true); }
        }
        for a in &mut data.articles {
            if !a.unread { self.marked.remove(&a.id); }
            else if self.marked.contains(&a.id) { a.unread = false; }
        }
        self.sections = data.sections;
        self.articles = data.articles;
        self.section = self.sections.iter().position(|s| s.id == section_id).unwrap_or(0);
        self.counts();
        self.filter();
        if let Some(id) = current
            && let Some(index) = self.rows.iter().position(|&i| self.articles[i].id == id) {
            self.row = index;
        }
    }

    pub fn current(&self) -> Option<&Article> {
        self.rows.get(self.row).map(|&i| &self.articles[i])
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
        let rows = if section { self.rows.as_slice() } else { &self.rows[self.row..=self.row] };
        for &key in rows {
            let a = &mut self.articles[key];
            if a.unread {
                a.unread = false;
                self.marked.insert(a.id);
                ids.push(a.id);
            }
        }
        if section {
            self.counts();
            self.filter();
        } else if !ids.is_empty() {
            let feed = self.articles[self.rows[self.row]].feed;
            for (i, s) in self.sections.iter_mut().enumerate() {
                if i == 0 || s.feeds.contains(&feed) { s.unread = s.unread.saturating_sub(1); }
            }
        }
        ids
    }

    pub fn visible(&self) -> Vec<usize> {
        let mut visible = Vec::new();
        let mut shown = vec![false; self.sections.len()];
        for (i, s) in self.sections.iter().enumerate() {
            if s.parent.is_none_or(|p| shown[p] && self.sections[p].expanded == Some(true)) {
                shown[i] = true;
                visible.push(i);
            }
        }
        visible
    }

    fn filter(&mut self) {
        let feeds = &self.sections[self.section].feeds;
        self.rows = self.articles.iter().enumerate().filter_map(|(i, a)| {
            ((self.section == 0 || feeds.contains(&a.feed)) && (!self.unread_only || a.unread))
                .then_some(i)
        }).collect();
        self.row = self.row.min(self.rows.len().saturating_sub(1));
    }

    fn select(&mut self, i: usize) {
        self.section = i;
        self.row = 0;
        self.list_top = 0;
        self.filter();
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
            Step(d) if self.view == Reading => self.full_top = self.full_top.saturating_add_signed(d),
            Step(d) | Story(d) => {
                let next = self.row.saturating_add_signed(d).min(self.rows.len().saturating_sub(1));
                if next != self.row {
                    self.row = next;
                    self.full_top = 0;
                }
            }
            Open if self.view == Tree => self.act(Section(self.section)),
            Open if self.view == List && !self.rows.is_empty() => self.act(Row(self.row)),
            Row(i) => {
                self.row = i;
                self.full_top = 0;
                self.view = Reading;
            }
            Back => {
                self.view = List;
                if let Some(data) = self.deferred.take() { self.update(data); }
                else { self.filter(); }
            }
            _ => {}
        }
    }
}
