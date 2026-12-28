use super::*;

impl App {
    // --- key reference ---
    pub fn is_help_open(&self) -> bool {
        self.help
    }

    pub fn toggle_help(&mut self) {
        self.help = !self.help;
    }

    // --- full auto (#27) ---
    pub fn auto(&self) -> bool {
        self.auto
    }

    pub fn auto_ask(&self) -> bool {
        self.auto_ask
    }

    /// The auto settings or the warning cover the screen.
    pub fn auto_open(&self) -> bool {
        self.auto_open || self.auto_ask
    }

    pub fn open_auto(&mut self) {
        self.auto_open = true;
    }

    /// One key in the auto settings. `Save` is the event loop's: it writes.
    pub fn auto_key(&mut self, key: AutoKey) {
        let update = &mut self.opts.update;
        match key {
            AutoKey::FullAuto => self.toggle_auto(),
            AutoKey::Parallel => update.parallel = !update.parallel,
            AutoKey::Restarts => {
                update.restart_services = update.restart_services().next().name().into()
            }
            AutoKey::Sudo => update.sudo_loop = !update.sudo_loop,
            AutoKey::Notify => update.notify_reboot = !update.notify_reboot,
            AutoKey::Cleanup => self.opts.after_update = !self.opts.after_update,
            AutoKey::Close => self.auto_open = false,
            AutoKey::Save => {}
        }
    }

    /// The auto settings as they are now, for the config file.
    pub fn auto_settings(&self) -> [crate::config::Setting; 6] {
        let update = &self.opts.update;
        [
            ("update", "auto_answer", self.auto.into()),
            ("update", "parallel", update.parallel.into()),
            (
                "update",
                "restart_services",
                update.restart_services().name().into(),
            ),
            ("update", "sudo_loop", update.sudo_loop.into()),
            ("update", "notify_reboot", update.notify_reboot.into()),
            ("cleanup", "after_update", self.opts.after_update.into()),
        ]
    }

    /// Off at once. On only through the warning, and not under a run that
    /// started without it.
    pub fn toggle_auto(&mut self) {
        if self.auto {
            self.auto = false;
        } else if self.exec.is_some() {
            self.set_flash("full auto can be turned on after this run");
        } else {
            self.auto_ask = true;
        }
    }

    pub fn answer_auto_warning(&mut self, yes: bool) {
        self.auto = yes;
        self.auto_ask = false;
    }

    // --- inline log viewer ---
    pub fn log_view(&self) -> Option<&LogView> {
        self.log_view.as_ref()
    }

    pub fn open_log(&mut self, text: String) {
        self.log_view = Some(LogView {
            lines: text.lines().map(|l| l.to_string()).collect(),
            scroll: 0,
        });
    }

    pub fn close_log(&mut self) {
        self.log_view = None;
    }

    pub fn log_scroll(&mut self, delta: i64) {
        if let Some(view) = &mut self.log_view {
            let max = view.lines.len().saturating_sub(1) as i64;
            view.scroll = (view.scroll as i64 - delta).clamp(0, max) as usize;
        }
    }
}
