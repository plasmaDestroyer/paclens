use super::*;

/// An unreadable log gives no history rather than an error.
#[cfg(not(test))]
pub(super) fn load_history() -> Vec<crate::analyzer::history::Transaction> {
    crate::cli::history::read_tail(
        crate::cli::history::pacman_log_path(),
        crate::cli::history::TAIL_BYTES,
    )
    .map(|text| analyzer::history::parse(&text))
    .unwrap_or_default()
}

/// Tests never read `/var/log`; one that wants history calls `set_history`.
#[cfg(test)]
pub(super) fn load_history() -> Vec<crate::analyzer::history::Transaction> {
    Vec::new()
}

impl App {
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

    pub fn history_runs(&self) -> Vec<crate::analyzer::history::Run<'_>> {
        crate::analyzer::history::runs(self.history_transactions())
    }

    pub fn selected_run(&self) -> Option<crate::analyzer::history::Run<'_>> {
        self.history_runs().get(self.history_cursor).copied()
    }

    /// A heading per group plus its events, as the renderer groups them.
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

    /// `None` when the log's tail says nothing about it, which is not "never installed".
    pub fn package_history(&self, name: &str) -> Option<String> {
        let transactions = self.history.get_or_init(load_history);
        analyzer::history::package_summary(transactions, name)
    }

    #[cfg(test)]
    pub fn set_history(&mut self, log: &str) {
        let _ = self.history.set(analyzer::history::parse(log));
    }
}
