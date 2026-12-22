use crate::parse::Resource;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct Article {
    pub id: i64,
    pub feed: i64,
    pub published: i64,
    pub unread: bool,
    pub saved_at: Option<i64>,
    // A saved story can outlive the feed's last sidebar membership.
    pub detached: bool,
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

impl Section {
    // Database outline IDs are positive. These two views never enter OPML.
    pub fn pinned() -> Vec<Self> {
        vec![
            Self {
                name: "Newsfeed".into(),
                ..Self::default()
            },
            Self {
                id: -1,
                name: "Saved".into(),
                ..Self::default()
            },
        ]
    }

    pub fn is_saved(&self) -> bool {
        self.id == -1
    }

    fn includes(&self, article: &Article) -> bool {
        if self.is_saved() {
            article.saved_at.is_some()
        } else {
            !article.detached && (self.id == 0 || self.feeds.contains(&article.feed))
        }
    }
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
    ToggleOldest,
    ReviewOldest,
    DismissReminder,
}

struct PendingSave {
    committed: Option<i64>,
    target: Option<i64>,
    outstanding: usize,
}

#[derive(Default)]
pub struct Reader {
    pub sections: Vec<Section>,
    pub articles: Vec<Article>,
    pub section: usize,
    pub rows: Vec<usize>,
    pub row: usize,
    pub unread_only: bool,
    saved_unread_only: bool,
    pub saved_count: usize,
    pub saved_over_year: usize,
    pub oldest_first: bool,
    reminder_dismissed: bool,
    pub view: View,
    pub tree_top: usize,
    pub list_top: usize,
    pub full_top: usize,
    pub status: String,
    pub input_error: Option<String>,
    pub prompt: Option<(char, String)>,
    pub saving_folder: bool,
    pub loading: bool,
    pub article_status: String,
    pub article_mode: ArticleMode,
    // Keep the open article stable even when refresh inserts newer headlines.
    deferred: Option<Snapshot>,
    // Latest intent and number of outstanding FIFO writes for each story.
    pending_marks: HashMap<i64, (bool, usize)>,
    pending_saves: HashMap<i64, PendingSave>,
    last_unsaved: Option<(i64, i64)>,
    recent: std::collections::VecDeque<usize>,
    pub help_top: usize,
    loaded: HashSet<usize>,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            sections: Section::pinned(),
            loading: true,
            ..Self::default()
        }
    }

    pub fn update(&mut self, mut data: Snapshot) {
        // Keep the article and the set being confirmed stable during refresh.
        if self.view == View::Reading || self.holding_unsaved() || self.editing_section() {
            self.deferred = Some(data);
            return;
        }
        self.deferred = None;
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
            if let Some(pending) = self.pending_saves.get(&article.id) {
                article.saved_at = pending.target;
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

    pub fn in_saved(&self) -> bool {
        self.sections[self.section].is_saved()
    }

    pub fn only_unread(&self) -> bool {
        if self.in_saved() {
            self.saved_unread_only
        } else {
            self.unread_only
        }
    }

    pub fn show_reminder(&self, threshold: usize) -> bool {
        self.in_saved()
            && !self.holding_unsaved()
            && !self.reminder_dismissed
            && !self.oldest_first
            && threshold > 0
            && self.saved_count >= threshold
    }

    // A held key can look like many separate presses. Leave the unstarred
    // story under the cursor until the user moves away or presses Esc.
    pub fn holding_unsaved(&self) -> bool {
        self.view == View::List
            && self.in_saved()
            && self.current().is_some_and(|a| a.saved_at.is_none())
    }

    pub fn toggle_saved(&mut self) -> Option<(i64, Option<i64>)> {
        let story = self.current()?;
        let (id, committed) = (story.id, story.saved_at);
        let pending = self.pending_saves.entry(id).or_insert(PendingSave {
            committed,
            target: committed,
            outstanding: 0,
        });
        let target = if let Some(stamp) = pending.target {
            self.last_unsaved = Some((id, stamp));
            None
        } else {
            let previous = self.last_unsaved.take().filter(|&(key, _)| key == id);
            Some(previous.map_or_else(crate::store::now_millis, |(_, stamp)| stamp))
        };
        pending.target = target;
        pending.outstanding += 1;
        self.apply_save(id, target);
        Some((id, target))
    }

    // Return true when the UI needs a fresh snapshot from the worker.
    pub fn finish_save(&mut self, id: i64, result: anyhow::Result<Option<i64>>) -> bool {
        let Some(pending) = self.pending_saves.get_mut(&id) else {
            return false;
        };
        let failed = result.is_err();
        match result {
            Ok(stamp) => pending.committed = stamp,
            Err(err) => self.input_error = Some(crate::parse::diagnostic(&err)),
        }
        pending.outstanding -= 1;
        if pending.outstanding > 0 {
            return failed;
        }
        let saved_at = pending.committed;
        self.pending_saves.remove(&id);
        self.apply_save(id, saved_at) || failed
    }

    fn apply_save(&mut self, id: i64, saved_at: Option<i64>) -> bool {
        let held = self.holding_unsaved();
        // A refresh may have finished before this write while a story was open.
        // Another window can unsubscribe while we read. The refresh then
        // omits the story, but saving it makes it part of the library again.
        let mut reload = false;
        if let Some(snapshot) = &mut self.deferred {
            if let Some(a) = snapshot.articles.iter_mut().find(|a| a.id == id) {
                a.saved_at = saved_at;
            } else {
                reload = saved_at.is_some();
            }
        }
        if let Some(a) = self.articles.iter_mut().find(|a| a.id == id) {
            if a.saved_at == saved_at {
                return reload;
            }
            a.saved_at = saved_at;
            self.counts();
            if self.in_saved() && self.view != View::Reading && !self.holding_unsaved() {
                let current = self.current().map(|a| a.id);
                self.filter();
                if held && !reload {
                    self.resume_updates();
                }
                self.restore_row(current);
            }
        } else {
            reload = saved_at.is_some();
        }
        reload
    }

    pub fn editing_section(&self) -> bool {
        matches!(self.prompt, Some(('m' | 'd' | 'c' | 'R' | 'a', _)))
    }

    pub fn finish_folder(
        &mut self,
        data: Snapshot,
        result: anyhow::Result<Option<i64>>,
    ) -> Option<&'static str> {
        self.saving_folder = false;
        let (kind, text) = self.prompt.take()?;
        let target = self.folder().id;
        self.update(data);
        let focus = match result {
            Ok(focus) => focus,
            Err(error) => {
                // Never reopen an editor against a different folder if
                // another window removed the original selection.
                if kind != 'd' && self.folder().id == target {
                    self.prompt = Some((kind, text));
                }
                self.input_error = Some(crate::parse::diagnostic(&error));
                return None;
            }
        };
        if let Some(id) = focus {
            self.reveal_section(id);
        }
        Some(match kind {
            'c' => "Folder created",
            'R' => "Folder renamed",
            _ => "Folder deleted · feeds kept",
        })
    }

    fn reveal_section(&mut self, id: i64) {
        if let Some(i) = self.sections.iter().position(|s| s.id == id) {
            let mut parent = self.sections[i].parent;
            while let Some(p) = parent {
                self.sections[p].expanded = Some(true);
                parent = self.sections[p].parent;
            }
            self.select(i);
        }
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
        let mut saved_unread = 0;
        let cutoff = (crate::store::now() - 365 * 86400) * 1000;
        self.saved_count = 0;
        self.saved_over_year = 0;
        for a in &self.articles {
            if let Some(time) = a.saved_at {
                self.saved_count += 1;
                self.saved_over_year += usize::from(time < cutoff);
                saved_unread += usize::from(a.unread);
            }
            if a.unread && !a.detached {
                *totals.entry(a.feed).or_default() += 1;
            }
        }
        self.sections[0].unread = totals.values().sum();
        for s in &mut self.sections[1..] {
            s.unread = if s.is_saved() {
                saved_unread
            } else {
                s.feeds.iter().filter_map(|f| totals.get(f)).sum()
            };
        }
    }

    pub fn mark(&mut self, section: bool) -> Vec<i64> {
        if section && self.holding_unsaved() {
            self.filter();
        }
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
            let article = &self.articles[self.rows[self.row]];
            for s in &mut self.sections {
                if s.includes(article) {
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
        for s in &mut self.sections {
            if s.includes(a) {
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
        let section = &self.sections[self.section];
        let unread_only = self.only_unread();
        self.rows = self
            .articles
            .iter()
            .enumerate()
            .filter_map(|(i, a)| (section.includes(a) && (!unread_only || a.unread)).then_some(i))
            .collect();
        if section.is_saved() {
            self.rows.sort_unstable_by_key(|&i| {
                let a = &self.articles[i];
                (a.saved_at, a.id)
            });
            if !self.oldest_first {
                self.rows.reverse();
            }
        }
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
        // Saved is ordered by save time, independent of the publication index.
        let keep: HashSet<_> = keys.iter().copied().collect();
        self.loaded.retain(|&i| {
            if keep.contains(&i) {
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
        let held = self.holding_unsaved();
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
                if self.in_saved() {
                    self.saved_unread_only = !self.saved_unread_only;
                } else {
                    self.unread_only = !self.unread_only;
                }
                self.select(self.section);
                self.view = List;
            }
            DismissReminder => self.reminder_dismissed = true,
            ToggleOldest | ReviewOldest if self.in_saved() && self.saved_count > 0 => {
                if matches!(action, ReviewOldest) {
                    self.reminder_dismissed = true;
                    self.saved_unread_only = false;
                    self.oldest_first = true;
                } else {
                    self.oldest_first = !self.oldest_first;
                }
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
                let next = if self.view == Reading && (self.only_unread() || self.in_saved()) {
                    self.rows
                        .iter()
                        .skip(self.row)
                        .map(|&i| &self.articles[i])
                        .find(|a| {
                            self.sections[self.section].includes(a)
                                && (!self.only_unread() || a.unread)
                        })
                        .map(|a| a.id)
                } else {
                    None
                };
                self.view = List;
                self.filter();
                self.resume_updates();
                self.restore_row(next);
            }
            _ => {}
        }
        if held && self.view != Reading && !self.holding_unsaved() {
            let next = self.current().map(|a| a.id);
            self.filter();
            self.resume_updates();
            self.restore_row(next);
        }
    }
}
