use super::*;

/// Package-list sort modes; `s` cycles them in this order (user decision
/// 2026-07-11). Fuzzy filtering overrides the sort while a query is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkgSort {
    /// Packages with a pending update first, then the rest (default).
    UpdatesFirst,
    /// Grouped by install reason: explicit / dependencies / apps / runtimes.
    Reason,
    /// Plain A–Z.
    Name,
    /// Largest install size first.
    Size,
}

impl PkgSort {
    pub fn label(self) -> &'static str {
        match self {
            PkgSort::UpdatesFirst => "updates",
            PkgSort::Reason => "reason",
            PkgSort::Name => "name",
            PkgSort::Size => "size",
        }
    }
    pub(super) fn next(self) -> Self {
        match self {
            PkgSort::UpdatesFirst => PkgSort::Reason,
            PkgSort::Reason => PkgSort::Name,
            PkgSort::Name => PkgSort::Size,
            PkgSort::Size => PkgSort::UpdatesFirst,
        }
    }
}

/// One renderable package-list row: a dim section header (group label +
/// count, never selectable) or a package.
pub enum PkgRow<'a> {
    Header(&'static str, usize),
    Pkg(&'a Package),
}

/// Which field a filter query hit. Ordered best-first: the derived `Ord` is
/// the ranking, so a name match sorts above a description match whatever the
/// two scored (#58).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchField {
    Name,
    Version,
    Source,
    Description,
}

impl MatchField {
    pub fn label(self) -> &'static str {
        match self {
            MatchField::Name => "name",
            MatchField::Version => "version",
            MatchField::Source => "source",
            MatchField::Description => "description",
        }
    }
}

/// Match a filter query against a package, best field first.
///
/// Only the name is fuzzy. A subsequence match over a sentence hits nearly
/// everything — "abc" would match any description carrying an a, a b and a c
/// in that order — so the other fields want the query to actually appear in
/// them.
pub fn pkg_match(query: &str, p: &Package) -> Option<(MatchField, fuzzy::Score)> {
    if let Some(score) = fuzzy::matches(query, &p.name) {
        return Some((MatchField::Name, score));
    }
    let needle = query.to_lowercase();
    let len = needle.chars().count();
    let contains = |hay: &str, min: usize| len >= min && hay.to_lowercase().contains(&needle);
    // Minimum lengths, because these fields are shared: every pacman package
    // has "pacman" in its source and a "1" somewhere in its version, so a
    // one-letter query would match the whole list rather than narrow it.
    if contains(&p.version, 2) {
        return Some((MatchField::Version, 0));
    }
    if contains(p.source_id.as_str(), 3) {
        return Some((MatchField::Source, 0));
    }
    match &p.description {
        // Longer descriptions carry more noise, so the shorter one wins a tie
        // — the same instinct fuzzy scoring already follows for names.
        Some(d) if contains(d, 3) => Some((MatchField::Description, -(d.len() as fuzzy::Score))),
        _ => None,
    }
}

/// Rows the cursor keeps between itself and the viewport edges (vim
/// `scrolloff`): scrolling down parks it MARGIN rows above the bottom, and
/// reversing walks it up through the view before the list scrolls again.
pub(super) const SCROLL_MARGIN: usize = 4;

/// Next scroll offset for a cursor list with a scroll margin. Pure: previous
/// offset in, new offset out; clamps to the list bounds so short lists and
/// tiny viewports degrade to no scrolling.
pub(super) fn scrolloff(offset: usize, cursor: usize, len: usize, viewport: usize) -> usize {
    if viewport == 0 || len <= viewport {
        return 0;
    }
    // A viewport shorter than 2×margin+1 can't honor the full margin; shrink
    // it so the clamp bounds never cross.
    let margin = SCROLL_MARGIN.min(viewport.saturating_sub(1) / 2);
    let min = (cursor + margin + 1).saturating_sub(viewport); // cursor ≥ margin from the bottom
    let max = cursor.saturating_sub(margin); // cursor ≥ margin from the top
    offset.clamp(min, max).min(len - viewport)
}

impl App {
    // --- package list ---
    /// Dashboard Enter: open the selected source's package list.
    pub fn open_packages(&mut self) {
        let Some(source) = self.dash_source() else {
            return;
        };
        self.pkg_source = Some(source.id.clone());
        self.pkg_cursor = 0;
        self.pkg_offset = 0;
        self.pkg_filter.clear();
        self.filter_active = false;
        self.preview_scroll = None;
        self.screen = Screen::Packages;
    }

    pub fn pkg_source(&self) -> Option<&SourceId> {
        self.pkg_source.as_ref()
    }

    /// The render side selects by `pkg_row_index()`; tests assert the raw
    /// package-space cursor through this.
    #[cfg_attr(not(test), expect(dead_code))]
    pub fn pkg_cursor(&self) -> usize {
        self.pkg_cursor
    }

    /// Is the open package list a Flatpak source? Only there does `kind`
    /// (app vs runtime) carry information — see `render_package_table`.
    pub fn pkg_source_is_flatpak(&self) -> bool {
        self.pkg_source
            .as_ref()
            .is_some_and(|s| s == &SourceId::flatpak())
    }

    /// What the current filter matched on, best field first, with a count
    /// each. A row that hit on its description says nothing on its own — the
    /// filter line is where that gets explained (#58).
    pub fn filter_fields(&self) -> Vec<(MatchField, usize)> {
        if self.pkg_filter.is_empty() {
            return Vec::new();
        }
        let Some(source) = &self.pkg_source else {
            return Vec::new();
        };
        let mut counts: Vec<(MatchField, usize)> = Vec::new();
        for p in self.scan.packages.iter().filter(|p| &p.source_id == source) {
            let Some((field, _)) = pkg_match(&self.pkg_filter, p) else {
                continue;
            };
            match counts.iter_mut().find(|(f, _)| *f == field) {
                Some((_, n)) => *n += 1,
                None => counts.push((field, 1)),
            }
        }
        counts.sort_by_key(|&(f, _)| f);
        counts
    }

    pub fn pkg_filter(&self) -> &str {
        &self.pkg_filter
    }

    pub fn open_search(&mut self, sources: impl FnOnce() -> ScanResult) {
        let view = self
            .search
            .get_or_insert_with(|| crate::tui::search::SearchView::new(sources()));
        view.start_typing();
        self.screen = Screen::Search;
    }

    pub fn search_move(&mut self, delta: i32) {
        if let Some(view) = &mut self.search {
            view.move_by(delta);
        }
    }

    pub(super) fn search_source(&mut self, delta: i32) {
        if let Some(view) = &mut self.search {
            view.next_source(delta);
        }
    }

    pub fn close_search(&mut self) {
        self.screen = Screen::Dashboard;
    }

    pub fn is_filter_active(&self) -> bool {
        self.filter_active
    }

    /// The reader's own split, in columns given to the pane — so `[` (divider
    /// left, wider pane) is positive and `]` is negative. Bounded so neither
    /// side can be squeezed to nothing; the render clamps again against the
    /// real width.
    pub fn resize_pane(&mut self, delta: i16) {
        self.pane_bias = (self.pane_bias + delta).clamp(-30, 60);
    }

    pub fn pane_bias(&self) -> i16 {
        self.pane_bias
    }

    /// The version this package (of the open source) can be updated to.
    pub fn pkg_update(&self, name: &str) -> Option<&str> {
        let source = self.pkg_source.as_ref()?;
        let mut updates = self.scan.updates.iter();
        updates
            .find(|u| &u.source_id == source && u.package_name == name)
            .map(|u| u.available_version.as_str())
    }

    /// The install-reason group a package belongs to (`Reason` sort). Flatpak
    /// apps scan with an Unknown reason — they group as "apps", not
    /// "unknown" (that label is a pacman data gap).
    pub(super) fn reason_group(p: &Package) -> &'static str {
        // Flatpak records no install reason, so the group that would say
        // "unknown" says something true instead: which installation it is in
        // (design §13, 2026-09-07 — flatpak is one source, two installations).
        if let Some(scope) = p.scope {
            return match (scope, p.runtime) {
                (crate::model::FlatpakScope::User, false) => "user apps",
                (crate::model::FlatpakScope::User, true) => "user runtimes",
                (crate::model::FlatpakScope::System, false) => "system apps",
                (crate::model::FlatpakScope::System, true) => "system runtimes",
            };
        }
        if p.runtime {
            "runtimes"
        } else {
            match p.install_reason {
                crate::model::InstallReason::Explicit => "explicit",
                crate::model::InstallReason::Dependency => "dependencies",
                crate::model::InstallReason::Unknown => {
                    if p.source_id == SourceId::pacman() {
                        "unknown"
                    } else {
                        "apps"
                    }
                }
            }
        }
    }

    /// The open source's packages in display order, grouped for the active
    /// sort. An empty label means "no header row". Fuzzy filtering overrides
    /// the sort with score order.
    pub(super) fn grouped(&self) -> Vec<(&'static str, Vec<&Package>)> {
        let Some(source) = &self.pkg_source else {
            return Vec::new();
        };
        let mut pkgs: Vec<&Package> = self
            .scan
            .packages
            .iter()
            .filter(|p| &p.source_id == source)
            .collect();
        if !self.pkg_filter.is_empty() {
            let mut scored: Vec<(MatchField, fuzzy::Score, &Package)> = pkgs
                .into_iter()
                .filter_map(|p| pkg_match(&self.pkg_filter, p).map(|(f, s)| (f, s, p)))
                .collect();
            // Field first, then the match's own score: a name hit outranks a
            // description hit however well the description scored.
            scored.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.2.name.cmp(&b.2.name))
            });
            return vec![("", scored.into_iter().map(|(_, _, p)| p).collect())];
        }
        pkgs.sort_by(|a, b| a.name.cmp(&b.name));
        // A cached index found no update for these; that is not the same as
        // knowing they are current (#17).
        let rest_label = if self
            .scan
            .sources
            .iter()
            .any(|s| &s.id == source && s.counts_floor())
        {
            "no update found"
        } else {
            "up to date"
        };
        match self.pkg_sort {
            PkgSort::Name => vec![("", pkgs)],
            PkgSort::Size => {
                let by_size = |a: &&Package, b: &&Package| {
                    b.size_bytes
                        .unwrap_or(0)
                        .cmp(&a.size_bytes.unwrap_or(0))
                        .then_with(|| a.name.cmp(&b.name))
                };
                // Size answers "what is worth looking at", but a pending
                // update is worth looking at whatever it weighs.
                let (mut pending, mut rest): (Vec<_>, Vec<_>) = pkgs
                    .into_iter()
                    .partition(|p| self.pkg_update(&p.name).is_some());
                pending.sort_by(by_size);
                rest.sort_by(by_size);
                if pending.is_empty() {
                    vec![("", rest)]
                } else {
                    vec![("pending updates", pending), (rest_label, rest)]
                }
            }
            PkgSort::UpdatesFirst => {
                let (pending, rest): (Vec<_>, Vec<_>) = pkgs
                    .into_iter()
                    .partition(|p| self.pkg_update(&p.name).is_some());
                if pending.is_empty() {
                    // Nothing pending: headers would be noise.
                    vec![("", rest)]
                } else {
                    vec![("pending updates", pending), (rest_label, rest)]
                }
            }
            PkgSort::Reason => {
                let mut out = Vec::new();
                for group in [
                    "explicit",
                    "dependencies",
                    "user apps",
                    "user runtimes",
                    "system apps",
                    "system runtimes",
                    "apps",
                    "runtimes",
                    "unknown",
                ] {
                    let members: Vec<&Package> = pkgs
                        .iter()
                        .copied()
                        .filter(|p| Self::reason_group(p) == group)
                        .collect();
                    if !members.is_empty() {
                        out.push((group, members));
                    }
                }
                out
            }
        }
    }

    /// Packages of the open source in display order (the cursor's domain —
    /// headers are a render concern, see `pkg_rows`).
    pub fn visible_packages(&self) -> Vec<&Package> {
        self.grouped().into_iter().flat_map(|(_, v)| v).collect()
    }

    /// Renderable rows: packages in display order with dim section headers
    /// interleaved (only labeled, non-empty groups get one).
    pub fn pkg_rows(&self) -> Vec<PkgRow<'_>> {
        let mut out = Vec::new();
        for (label, members) in self.grouped() {
            if !label.is_empty() {
                out.push(PkgRow::Header(label, members.len()));
            }
            out.extend(members.into_iter().map(PkgRow::Pkg));
        }
        out
    }

    /// The table-row index of the cursor's package (accounts for the header
    /// rows above it) — feeds the table selection and the scrolloff math.
    pub fn pkg_row_index(&self, rows: &[PkgRow<'_>]) -> usize {
        let mut pkgs_seen = 0;
        for (i, row) in rows.iter().enumerate() {
            if let PkgRow::Pkg(_) = row {
                if pkgs_seen == self.pkg_cursor {
                    return i;
                }
                pkgs_seen += 1;
            }
        }
        0
    }

    pub fn pkg_sort(&self) -> PkgSort {
        self.pkg_sort
    }

    /// `s`: next sort mode; the cursor snaps home (the list reorders).
    pub fn cycle_sort(&mut self) {
        self.pkg_sort = self.pkg_sort.next();
        self.pkg_cursor = 0;
        self.pkg_offset = 0;
    }

    /// Total packages of the open source, unfiltered (for the "n of N" line).
    pub fn pkg_total(&self) -> usize {
        match &self.pkg_source {
            Some(source) => self
                .scan
                .packages
                .iter()
                .filter(|p| &p.source_id == source)
                .count(),
            None => 0,
        }
    }

    /// Header summary for the open source: (explicit, dependencies, runtimes,
    /// total size in bytes).
    pub fn pkg_summary(&self) -> (usize, usize, usize, u64) {
        let Some(source) = &self.pkg_source else {
            return (0, 0, 0, 0);
        };
        let mut explicit = 0;
        let mut deps = 0;
        let mut runtimes = 0;
        let mut bytes = 0u64;
        for p in self.scan.packages.iter().filter(|p| &p.source_id == source) {
            match p.install_reason {
                crate::model::InstallReason::Explicit => explicit += 1,
                crate::model::InstallReason::Dependency => deps += 1,
                crate::model::InstallReason::Unknown => {}
            }
            if p.runtime {
                runtimes += 1;
            }
            bytes += p.size_bytes.unwrap_or(0);
        }
        (explicit, deps, runtimes, bytes)
    }

    pub(super) fn can_hold(scan: &ScanResult, name: &str) -> bool {
        // IgnorePkg accepts patterns and paru splits commas. Accept literal names only.
        scan.aur_helper.helper() == Some(crate::providers::aur::AurHelper::Paru)
            && scan.aur_only.contains(name)
            && !name.is_empty()
            && !name.starts_with(['-', '.'])
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"@_+.-".contains(&c))
            && scan
                .packages
                .iter()
                .any(|p| p.source_id == SourceId::aur() && p.foreign && p.name == name)
    }

    pub fn hold_candidate(&self) -> Option<&str> {
        let p = self.selected_package()?;
        (self.scan_settled()
            && p.source_id == SourceId::aur()
            && Self::can_hold(&self.scan, &p.name))
        .then_some(p.name.as_str())
    }

    pub fn toggle_hold(&mut self) {
        let Some(name) = self.hold_candidate().map(str::to_owned) else {
            let aur = self.pkg_source == Some(SourceId::aur());
            return self.set_flash(match self.scan.aur_helper.helper() {
                _ if !aur => "only AUR packages can be held",
                Some(crate::providers::aur::AurHelper::Paru) => {
                    "no hold: a repo has this name, or that is not checked yet"
                }
                _ => "holds need paru",
            });
        };
        if !self.aur_holds.remove(&name) {
            self.set_flash(format!(
                "{name} held until you quit: it can break when its libraries change"
            ));
            self.aur_holds.insert(name);
        }
    }

    /// The plan `b` runs: the selected AUR package, built again (#35).
    pub fn rebuild_plan(&self) -> Option<ActionPlan> {
        let p = self.selected_package()?;
        let helper = self.scan.aur_helper.helper()?;
        (p.source_id == SourceId::aur())
            .then(|| crate::planner::plan_rebuild(helper, std::slice::from_ref(&p.name)))
    }

    /// The plan `R` runs: remove the package whose why report is on screen
    /// (#48). An error is the reason there is none.
    pub fn remove_plan(&self) -> Result<ActionPlan, String> {
        let (pkg, report) = match self.screen {
            Screen::Packages if self.why_scroll.is_some() => {
                (self.selected_package(), self.why_report())
            }
            Screen::Cleanup if self.cleanup_why => {
                let name = self.selected_orphan().unwrap_or_default();
                let alpm = [SourceId::pacman(), SourceId::aur()];
                let mut packages = self.scan.packages.iter();
                (
                    packages.find(|p| p.name == name && alpm.contains(&p.source_id)),
                    self.cleanup_why_report(),
                )
            }
            Screen::Cleanup => return Err("read why it is there first (enter), then R".into()),
            _ => return Err("nothing here to remove".into()),
        };
        let (Some(pkg), Some(WhyReport::Found(why))) = (pkg, report) else {
            return Err("no package selected".into());
        };
        self.removal_ready(&pkg.source_id)?;
        crate::planner::plan_remove(&why, pkg)
    }

    /// An unfinished or failed scan can miss the package that needs it.
    pub(super) fn removal_ready(&self, id: &SourceId) -> Result<(), String> {
        let failed = |s: &Source| s.id == *id && s.scan_error.is_some();
        if !self.scan_settled() || !self.source_counted(id) || self.scan.sources.iter().any(failed)
        {
            return Err("removal needs a finished scan (r on the dashboard)".into());
        }
        Ok(())
    }

    pub fn selected_package(&self) -> Option<&Package> {
        self.visible_packages().get(self.pkg_cursor).copied()
    }

    /// The why report for the row under the cursor (feeds the side pane).
    pub fn why_report(&self) -> Option<WhyReport> {
        Some(self.why_for(self.selected_package()?))
    }

    pub(in crate::tui) fn why_for(&self, pkg: &Package) -> WhyReport {
        let mut report = analyzer::why_package(&self.scan, &self.graph, pkg, self.opts.why_depth);
        if self.scan.capabilities(&pkg.source_id).dependency_graph {
            analyzer::cached::annotate(
                &mut report,
                &self.scan,
                self.history.get_or_init(load_history),
                self.privilege_tool(),
            );
        }
        report
    }

    /// Move the package cursor by `delta` rows (±1 nav, ±20 page), clamped.
    pub fn pkg_move(&mut self, delta: i32) {
        let len = self.visible_packages().len();
        if len == 0 {
            self.pkg_cursor = 0;
            self.pkg_offset = 0;
            return;
        }
        let next = self.pkg_cursor as i64 + delta as i64;
        self.pkg_cursor = next.clamp(0, len as i64 - 1) as usize;
        self.sync_pkg_offset();
    }

    /// Told by the event loop how many table body rows fit — the offset math
    /// needs the viewport, and render fns never mutate.
    pub fn set_pkg_viewport(&mut self, rows: usize) {
        if self.pkg_viewport != rows {
            self.pkg_viewport = rows;
            self.sync_pkg_offset();
        }
    }

    pub fn pkg_offset(&self) -> usize {
        self.pkg_offset
    }

    pub(super) fn sync_pkg_offset(&mut self) {
        // Row space, not package space — header rows scroll like any other.
        let rows = self.pkg_rows();
        self.pkg_offset = scrolloff(
            self.pkg_offset,
            self.pkg_row_index(&rows),
            rows.len(),
            self.pkg_viewport,
        );
    }

    pub fn start_filter(&mut self) {
        self.filter_active = true;
    }

    pub fn filter_push(&mut self, c: char) {
        self.pkg_filter.push(c);
        self.pkg_cursor = 0; // results reorder; snap to the best hit
        self.pkg_offset = 0;
    }

    pub fn filter_pop(&mut self) {
        self.pkg_filter.pop();
        self.clamp_pkg_cursor();
    }

    /// Enter: keep the query, return focus to the list.
    pub fn filter_accept(&mut self) {
        self.filter_active = false;
    }

    /// Esc while typing: drop the query entirely.
    pub fn filter_cancel(&mut self) {
        self.filter_active = false;
        self.pkg_filter.clear();
        self.clamp_pkg_cursor();
    }

    /// On the package list, expand the permanent pane to read long reports.
    pub fn toggle_why(&mut self) {
        match self.screen {
            Screen::Packages if self.selected_package().is_some() => self.why_scroll = Some(0),
            Screen::Storage if !self.storage.is_empty() => {
                self.storage_detail = !self.storage_detail
            }
            Screen::Cleanup => self.cleanup_why = !self.cleanup_why,
            // The overlap screen's detail toggle is the migration report.
            Screen::Overlaps if self.selected_overlap().is_some() => {
                self.migration_scroll = 0;
                self.overlap_migrate = !self.overlap_migrate;
                self.migrate_direction = None;
            }
            _ => {}
        }
    }

    /// Esc on the list unwinds one layer at a time: why pane → filter → back.
    pub fn back_packages(&mut self) {
        if self.why_scroll.take().is_some() || self.preview_scroll.take().is_some() {
            return;
        }
        if !self.pkg_filter.is_empty() {
            self.pkg_filter.clear();
            self.clamp_pkg_cursor();
        } else {
            self.screen = Screen::Dashboard;
        }
    }

    pub(super) fn clamp_pkg_cursor(&mut self) {
        let len = self.visible_packages().len();
        self.pkg_cursor = self.pkg_cursor.min(len.saturating_sub(1));
        self.sync_pkg_offset();
    }
}
