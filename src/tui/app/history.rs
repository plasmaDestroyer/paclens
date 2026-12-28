use super::*;

/// The tail of the pacman log, parsed. A log that cannot be read yields no
/// history rather than an error: `why` is advisory, and the pane simply omits
/// the line.
#[cfg(not(test))]
pub(super) fn load_history() -> Vec<crate::analyzer::history::Transaction> {
    crate::cli::history::read_tail(
        std::path::Path::new(crate::cli::history::PACMAN_LOG),
        crate::cli::history::TAIL_BYTES,
    )
    .map(|text| analyzer::history::parse(&text))
    .unwrap_or_default()
}

/// Tests never read `/var/log`: an unseeded cache stays empty, and a test that
/// wants history calls `set_history`.
#[cfg(test)]
pub(super) fn load_history() -> Vec<crate::analyzer::history::Transaction> {
    Vec::new()
}

impl App {
    /// The parsed pacman log, shared with the why pane's one-liner — one
    /// parse per session serves both.
    pub fn history_transactions(&self) -> &[crate::analyzer::history::Transaction] {
        self.history.get_or_init(load_history)
    }

    pub fn open_history(&mut self) {
        self.history_cursor = self
            .history_cursor
            .min(self.history_runs().len().saturating_sub(1));
        self.history_focus = HistoryPane::Transactions;
        self.history_scroll = 0;
        self.screen = Screen::History;
    }

    /// Esc unwinds one layer: the package pane's focus first, then the screen.
    pub fn back_history(&mut self) {
        if self.history_focus == HistoryPane::Packages {
            self.history_focus = HistoryPane::Transactions;
        } else {
            self.screen = Screen::Dashboard;
        }
    }

    pub fn history_cursor(&self) -> usize {
        self.history_cursor
    }

    pub fn history_focus(&self) -> HistoryPane {
        self.history_focus
    }

    pub fn history_scroll(&self) -> usize {
        self.history_scroll
    }

    /// The transactions grouped into the runs that produced them (#8). An
    /// AUR helper writes one transaction per package it builds, so the raw
    /// list answers "what did alpm do" where the reader asked "what did I
    /// just upgrade".
    pub fn history_runs(&self) -> Vec<crate::analyzer::history::Run<'_>> {
        crate::analyzer::history::runs(self.history_transactions())
    }

    pub fn selected_run(&self) -> Option<crate::analyzer::history::Run<'_>> {
        self.history_runs().get(self.history_cursor).copied()
    }

    /// Rows the package pane would draw for the selection — a heading per
    /// group plus its events. The scroll clamp needs the count, and the
    /// renderer needs the same grouping, so both ask this.
    pub(super) fn history_detail_rows(&self) -> usize {
        match self.selected_run() {
            Some(run) => {
                let events = crate::analyzer::history::run_events(run);
                crate::analyzer::history::grouped(&events)
                    .iter()
                    .map(|(_, events)| events.len() + 1)
                    .sum()
            }
            None => 0,
        }
    }

    /// One line of install history for `name`: when it arrived, how often it
    /// has moved since (#8). `None` when the log tail says nothing about it —
    /// which is not the same as "never installed", so the pane omits the row
    /// rather than claiming anything.
    pub fn package_history(&self, name: &str) -> Option<String> {
        let transactions = self.history.get_or_init(load_history);
        analyzer::history::package_summary(transactions, name)
    }

    /// Seed the history cache, so a test never reads `/var/log`.
    #[cfg(test)]
    pub fn set_history(&mut self, log: &str) {
        let _ = self.history.set(analyzer::history::parse(log));
    }
}
