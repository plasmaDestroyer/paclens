//! Key presses to actions, one pure map per screen.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeKey {
    Previous,
    Next,
    Save,
    Cancel,
}

pub fn map_theme_key(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return if key.code == KeyCode::Char('c') {
            Action::Quit
        } else {
            Action::Ignore
        };
    }
    Action::Theme(match key.code {
        KeyCode::Up | KeyCode::Char('k') => ThemeKey::Previous,
        KeyCode::Down | KeyCode::Char('j') => ThemeKey::Next,
        KeyCode::Enter => ThemeKey::Save,
        KeyCode::Esc | KeyCode::Char('q') => ThemeKey::Cancel,
        _ => return Action::Ignore,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    OpenThemes,
    Theme(ThemeKey),
    Quit,
    Next,
    Prev,
    Refresh,
    Back,
    Toggle,
    /// Show the plan, start it, or return to a hidden run.
    Execute,
    OpenLog,
    OpenPrompt,
    CopyPrompt,
    ScrollPrompt(i16),
    ClosePrompt,
    FocusLeft,
    FocusRight,
    CloseLog,
    /// Passed through to the running command.
    ExecKey(KeyEvent),
    PasswordKey(KeyEvent),
    AnswerKey(KeyEvent),
    ToggleTerminal,
    ScrollPlan(i16),
    ExecDismiss,
    OpenPackages,
    OpenOverlaps,
    OpenCleanup,
    NextFinding,
    OpenStorage,
    OpenHistory,
    NextPage,
    PrevPage,
    StartFilter,
    /// On the search screen itself, a new search.
    OpenSearch,
    Mark,
    Install,
    CycleSort,
    ToggleWhy,
    ToggleHold,
    Rebuild,
    Remove,
    CleanPacman,
    CleanAur,
    ScrollWhy(i16),
    OpenRestart,
    Pick(Pick),
    /// Mouse wheel at a column and row: scroll what is under it, down for 1.
    Wheel(i16, u16, u16),
    /// Negative is back.
    ScrollExec(i16),
    /// Signed for the pane: `]` moves the divider right, so the pane shrinks.
    ResizePane(i16),
    FlipDirection,
    RunMigration,
    RemoveSource,
    FilterChar(char),
    FilterBackspace,
    FilterAccept,
    FilterCancel,
    ToggleHelp,
    OpenAuto,
    Auto(AutoKey),
    /// True turns it on.
    AutoWarning(bool),
    /// The run carries on behind the dashboard.
    HideExec,
    Ignore,
}

/// Not for the filter input, where both are typed, nor the console.
pub fn map_global_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ToggleHelp),
        KeyCode::Char('L') => Some(Action::OpenLog),
        _ => None,
    }
}

fn is_quit(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('q'))
        || (key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')))
}

/// Only `u` runs anything here; Enter looks closer, as on every screen.
pub fn map_dashboard_key(key: KeyEvent) -> Action {
    if is_quit(&key) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::Left | KeyCode::Char('h') => Action::FocusLeft,
        KeyCode::Right | KeyCode::Char('l') => Action::FocusRight,
        KeyCode::Char(' ') => Action::Toggle,
        KeyCode::Char('r') => Action::Refresh,
        KeyCode::Esc => Action::Back,
        KeyCode::Char('a') => Action::OpenAuto,
        KeyCode::Char('p') => Action::OpenPrompt,
        KeyCode::Char('/') => Action::OpenSearch,
        KeyCode::Char('u') | KeyCode::Char('U') => Action::Execute,
        KeyCode::Enter | KeyCode::Char('i') | KeyCode::Char('I') => Action::OpenPackages,
        KeyCode::Char('o') | KeyCode::Char('O') => Action::OpenOverlaps,
        KeyCode::Char('s') => Action::OpenStorage,
        KeyCode::Char('S') => Action::OpenRestart,
        KeyCode::Char('c') | KeyCode::Char('C') => Action::OpenCleanup,
        // Shift, because plain `h` is the pane focus.
        KeyCode::Char('H') => Action::OpenHistory,
        KeyCode::Char('L') => Action::OpenLog,
        _ => Action::Ignore,
    }
}

pub fn map_overlaps_key(key: KeyEvent) -> Action {
    if is_quit(&key) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Left | KeyCode::Char('h') => Action::FocusLeft,
        KeyCode::Right | KeyCode::Char('l') => Action::FocusRight,
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::Enter | KeyCode::Char('w') | KeyCode::Char('W') => Action::ToggleWhy,
        KeyCode::Char('d') | KeyCode::Char('D') => Action::FlipDirection,
        KeyCode::Char('x') | KeyCode::Char('X') => Action::RunMigration,
        KeyCode::Char('R') => Action::RemoveSource,
        KeyCode::Char('L') => Action::OpenLog,
        KeyCode::Esc => Action::Back,
        _ => Action::Ignore,
    }
}

/// `R` works only with the why panel open.
pub fn map_cleanup_key(key: KeyEvent) -> Action {
    if is_quit(&key) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Left | KeyCode::Char('h') => Action::FocusLeft,
        KeyCode::Right | KeyCode::Char('l') => Action::FocusRight,
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::Char('n') => Action::NextFinding,
        KeyCode::Char('R') => Action::Remove,
        KeyCode::Char('p') => Action::CleanPacman,
        KeyCode::Char('a') => Action::CleanAur,
        KeyCode::Enter | KeyCode::Char('w') | KeyCode::Char('W') => Action::ToggleWhy,
        KeyCode::Esc => Action::Back,
        _ => Action::Ignore,
    }
}

pub fn map_history_key(key: KeyEvent) -> Action {
    if is_quit(&key) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::Left | KeyCode::Char('h') => Action::FocusLeft,
        KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => Action::FocusRight,
        KeyCode::Esc => Action::Back,
        KeyCode::Char('L') => Action::OpenLog,
        _ => Action::Ignore,
    }
}

pub fn map_search_key(key: KeyEvent) -> Action {
    if is_quit(&key) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::PageDown => Action::NextPage,
        KeyCode::PageUp => Action::PrevPage,
        KeyCode::Left | KeyCode::Char('h') => Action::FocusLeft,
        KeyCode::Right | KeyCode::Char('l') => Action::FocusRight,
        KeyCode::Char(' ') => Action::Mark,
        KeyCode::Char('i') => Action::Install,
        KeyCode::Char('/') => Action::OpenSearch,
        KeyCode::Esc => Action::Back,
        _ => Action::Ignore,
    }
}

pub fn map_packages_key(key: KeyEvent) -> Action {
    if is_quit(&key) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Left | KeyCode::Char('h') => Action::FocusLeft,
        KeyCode::Right | KeyCode::Char('l') => Action::FocusRight,
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::PageDown => Action::NextPage,
        KeyCode::PageUp => Action::PrevPage,
        KeyCode::Enter => Action::ToggleWhy,
        KeyCode::Char(' ') => Action::ToggleHold,
        KeyCode::Char('b') => Action::Rebuild,
        KeyCode::Char('/') => Action::StartFilter,
        KeyCode::Char('s') | KeyCode::Char('S') => Action::CycleSort,
        KeyCode::Char(']') | KeyCode::Char('>') => Action::ResizePane(-2),
        KeyCode::Char('[') | KeyCode::Char('<') => Action::ResizePane(2),
        KeyCode::Esc => Action::Back,
        _ => Action::Ignore,
    }
}

pub fn map_why_key(key: KeyEvent) -> Action {
    if matches!(key.code, KeyCode::Left | KeyCode::Char('h')) {
        return Action::Back;
    }
    if key.code == KeyCode::Char('R') {
        return Action::Remove;
    }
    match map_log_key(key) {
        Action::Next => Action::ScrollWhy(1),
        Action::Prev => Action::ScrollWhy(-1),
        Action::NextPage => Action::ScrollWhy(10),
        Action::PrevPage => Action::ScrollWhy(-10),
        Action::CloseLog => Action::Back,
        Action::Quit => Action::Quit,
        _ => Action::Ignore,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Move(i16),
    Toggle,
    All,
    Run,
    Close,
}

pub fn map_restart_key(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Action::Quit,
            _ => Action::Ignore,
        };
    }
    Action::Pick(match key.code {
        KeyCode::Down | KeyCode::Char('j') => Pick::Move(1),
        KeyCode::Up | KeyCode::Char('k') => Pick::Move(-1),
        KeyCode::Char(' ') => Pick::Toggle,
        KeyCode::Char('a') => Pick::All,
        KeyCode::Enter => Pick::Run,
        KeyCode::Esc | KeyCode::Char('q') => Pick::Close,
        _ => return Action::Ignore,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoKey {
    FullAuto,
    Parallel,
    Restarts,
    Sudo,
    Notify,
    Cleanup,
    Save,
    Close,
}

pub fn map_auto_settings_key(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Action::Quit,
            _ => Action::Ignore,
        };
    }
    Action::Auto(match key.code {
        KeyCode::Char('a') => AutoKey::FullAuto,
        KeyCode::Char('p') => AutoKey::Parallel,
        KeyCode::Char('r') => AutoKey::Restarts,
        KeyCode::Char('s') => AutoKey::Sudo,
        KeyCode::Char('n') => AutoKey::Notify,
        KeyCode::Char('c') => AutoKey::Cleanup,
        KeyCode::Char('w') => AutoKey::Save,
        KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => AutoKey::Close,
        _ => return Action::Ignore,
    })
}

/// The full auto warning: only `y` accepts, any other key leaves it off.
pub fn map_auto_key(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Action::Quit,
            _ => Action::Ignore,
        };
    }
    Action::AutoWarning(key.code == KeyCode::Char('y'))
}

/// `q` is typed here: only Ctrl-C quits.
pub fn map_filter_key(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Esc => Action::FilterCancel,
        KeyCode::Enter => Action::FilterAccept,
        KeyCode::Backspace => Action::FilterBackspace,
        KeyCode::Char(c) => Action::FilterChar(c),
        _ => Action::Ignore,
    }
}

/// `q` closes the viewer, not the app.
pub fn map_log_key(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
        return Action::Quit;
    }
    match key.code {
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::PageDown => Action::NextPage,
        KeyCode::PageUp => Action::PrevPage,
        KeyCode::Esc | KeyCode::Char('q') => Action::CloseLog,
        _ => Action::Ignore,
    }
}

pub fn map_prompt_key(key: KeyEvent) -> Action {
    match map_log_key(key) {
        Action::Next => Action::ScrollPrompt(1),
        Action::Prev => Action::ScrollPrompt(-1),
        Action::NextPage => Action::ScrollPrompt(20),
        Action::PrevPage => Action::ScrollPrompt(-20),
        Action::CloseLog => Action::ClosePrompt,
        Action::Ignore if key.code == KeyCode::Char('y') => Action::CopyPrompt,
        other => other,
    }
}

/// F4 works even when every printable key belongs to sudo.
pub fn map_live(key: KeyEvent, focus: super::dashboard::Focus, done: bool, hold: bool) -> Action {
    use super::dashboard::Focus;
    if key.code == KeyCode::F(4) || (key.code == KeyCode::Esc && focus == Focus::Terminal) {
        return Action::ToggleTerminal;
    }
    if focus == Focus::Terminal {
        return map_exec_key(key, done, hold);
    }
    if done {
        if is_quit(&key) && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::Quit;
        }
        return match key.code {
            KeyCode::Char('p') => Action::OpenPrompt,
            KeyCode::Char('S') => Action::OpenRestart,
            KeyCode::F(2) => Action::ExecDismiss,
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') if !hold => Action::ExecDismiss,
            _ => Action::Ignore,
        };
    }
    if key.code == KeyCode::Esc {
        return Action::HideExec;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return Action::ExecKey(key);
    }
    if focus == Focus::Password {
        return match key.code {
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Enter | KeyCode::Tab => {
                Action::PasswordKey(key)
            }
            _ => Action::Ignore,
        };
    }
    if focus == Focus::Ask {
        return map_exec_key(key, done, hold);
    }
    match key.code {
        // Enter alone takes the tool's default.
        KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Enter if focus == Focus::Proceed => {
            Action::AnswerKey(key)
        }
        KeyCode::Down | KeyCode::Char('j') => Action::ScrollPlan(1),
        KeyCode::Up | KeyCode::Char('k') => Action::ScrollPlan(-1),
        KeyCode::PageDown => Action::ScrollPlan(8),
        KeyCode::PageUp => Action::ScrollPlan(-8),
        _ => Action::Ignore,
    }
}

/// The key that shows a plan first and runs it when pressed again.
pub fn reviews(action: &Action) -> Option<&'static str> {
    Some(match action {
        Action::Execute => "u",
        Action::Install => "i",
        Action::RunMigration => "x",
        Action::Remove | Action::RemoveSource => "R",
        Action::Rebuild => "b",
        Action::CleanPacman => "p",
        Action::CleanAur => "a",
        _ => return None,
    })
}

/// Does this key go to the running tool, other than to stop it?
pub fn answers(action: &Action) -> bool {
    match action {
        Action::PasswordKey(key) | Action::AnswerKey(key) | Action::ExecKey(key) => {
            !(key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c'))
        }
        _ => false,
    }
}

/// While the command runs Ctrl-C goes to it, not to paclens.
pub fn map_exec_key(key: KeyEvent, done: bool, hold: bool) -> Action {
    // While it runs the plain keys are the tool's: a pager needs them.
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::PageUp if done || shift => return Action::ScrollExec(-10),
        KeyCode::PageDown if done || shift => return Action::ScrollExec(10),
        KeyCode::Up if done => return Action::ScrollExec(-1),
        KeyCode::Down if done => return Action::ScrollExec(1),
        _ => {}
    }
    if done {
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
            return Action::Quit;
        }
        if key.code == KeyCode::Char('S') {
            return Action::OpenRestart;
        }
        if hold && key.code != KeyCode::F(2) {
            return Action::Ignore;
        }
        return Action::ExecDismiss;
    }
    // The tools never see Esc.
    if key.code == KeyCode::Esc {
        return Action::HideExec;
    }
    Action::ExecKey(key)
}

pub fn encode_key(key: KeyEvent) -> Option<Vec<u8>> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        // crossterm reads 0x1c..0x1f back as Ctrl-4..Ctrl-7, so both spellings count.
        if let KeyCode::Char(c) = key.code {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() {
                return Some(vec![c as u8 - b'a' + 1]);
            }
            let high = match c {
                '4' | '\\' => 0x1c,
                '5' | ']' => 0x1d,
                '6' | '^' => 0x1e,
                '7' | '_' => 0x1f,
                _ => return None,
            };
            return Some(vec![high]);
        }
        return None;
    }
    match key.code {
        KeyCode::Char(c) => {
            let mut buf = [0u8; 4];
            Some(c.encode_utf8(&mut buf).as_bytes().to_vec())
        }
        KeyCode::Enter => Some(b"\r".to_vec()),
        KeyCode::Backspace => Some(vec![0x7f]),
        KeyCode::Tab => Some(b"\t".to_vec()),
        KeyCode::Esc => Some(vec![0x1b]),
        KeyCode::Up => Some(b"\x1b[A".to_vec()),
        KeyCode::Down => Some(b"\x1b[B".to_vec()),
        KeyCode::Right => Some(b"\x1b[C".to_vec()),
        KeyCode::Left => Some(b"\x1b[D".to_vec()),
        KeyCode::Home => Some(b"\x1b[H".to_vec()),
        KeyCode::End => Some(b"\x1b[F".to_vec()),
        KeyCode::Delete => Some(b"\x1b[3~".to_vec()),
        KeyCode::PageUp => Some(b"\x1b[5~".to_vec()),
        KeyCode::PageDown => Some(b"\x1b[6~".to_vec()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn page_keys_scroll_the_console_and_a_running_tool_keeps_its_own() {
        let page = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
        assert_eq!(map_exec_key(page, false, false), Action::ExecKey(page));
        assert_eq!(map_exec_key(page, true, false), Action::ScrollExec(-10));
        assert_eq!(map_exec_key(page, true, true), Action::ScrollExec(-10));
        let shift = KeyEvent::new(KeyCode::PageUp, KeyModifiers::SHIFT);
        assert_eq!(map_exec_key(shift, false, false), Action::ScrollExec(-10));
    }

    #[test]
    fn esc_hides_a_running_console() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(map_exec_key(key, false, false), Action::HideExec);
        assert_eq!(map_exec_key(key, true, false), Action::ExecDismiss);
    }
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn held_console_ignores_late_escape_and_requires_f2() {
        assert_eq!(
            map_exec_key(plain(KeyCode::Enter), true, true),
            Action::Ignore
        );
        assert_eq!(
            map_exec_key(plain(KeyCode::Esc), true, true),
            Action::Ignore
        );
        assert_eq!(
            map_exec_key(plain(KeyCode::F(2)), true, true),
            Action::ExecDismiss
        );
        assert_eq!(
            map_exec_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), true, true),
            Action::Quit
        );
    }

    fn plain(code: KeyCode) -> KeyEvent {
        key(code, KeyModifiers::NONE)
    }

    #[test]
    fn only_ctrl_c_passes_while_the_question_is_hidden() {
        let enter = KeyEvent::from(KeyCode::Enter);
        for action in [
            Action::PasswordKey(enter),
            Action::AnswerKey(enter),
            Action::ExecKey(enter),
        ] {
            assert!(answers(&action));
        }
        let stop = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!answers(&Action::ExecKey(stop)));
        assert!(!answers(&Action::HideExec));
    }

    #[test]
    fn dashboard_quits_on_q_and_ctrl_c() {
        assert_eq!(map_dashboard_key(plain(KeyCode::Char('q'))), Action::Quit);
        assert_eq!(
            map_dashboard_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
    }

    #[test]
    fn theme_picker_reserves_control_c_for_quit() {
        for (c, action) in [
            ('c', Action::Quit),
            ('j', Action::Ignore),
            ('q', Action::Ignore),
        ] {
            assert_eq!(
                map_theme_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)),
                action
            );
        }
    }

    #[test]
    fn dashboard_navigates_with_arrows_and_jk() {
        assert_eq!(map_dashboard_key(plain(KeyCode::Down)), Action::Next);
        assert_eq!(map_dashboard_key(plain(KeyCode::Char('j'))), Action::Next);
        assert_eq!(map_dashboard_key(plain(KeyCode::Up)), Action::Prev);
        assert_eq!(map_dashboard_key(plain(KeyCode::Char('k'))), Action::Prev);
    }

    #[test]
    fn dashboard_specific_keys() {
        assert_eq!(map_dashboard_key(plain(KeyCode::Esc)), Action::Back);
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('a'))),
            Action::OpenAuto
        );
        for (code, want) in [
            (KeyCode::Char('a'), Action::Auto(AutoKey::FullAuto)),
            (KeyCode::Char('w'), Action::Auto(AutoKey::Save)),
            (KeyCode::Esc, Action::Auto(AutoKey::Close)),
            (KeyCode::Char('u'), Action::Ignore),
        ] {
            assert_eq!(map_auto_settings_key(plain(code)), want);
        }
        for (code, yes) in [
            (KeyCode::Char('y'), true),
            (KeyCode::Char('a'), false),
            (KeyCode::Enter, false),
        ] {
            assert_eq!(map_auto_key(plain(code)), Action::AutoWarning(yes));
        }
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('r'))),
            Action::Refresh
        );
        assert_eq!(map_dashboard_key(plain(KeyCode::Char(' '))), Action::Toggle);
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('u'))),
            Action::Execute
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('U'))),
            Action::Execute
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Enter)),
            Action::OpenPackages
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('i'))),
            Action::OpenPackages
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('I'))),
            Action::OpenPackages
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('L'))),
            Action::OpenLog
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('o'))),
            Action::OpenOverlaps
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('c'))),
            Action::OpenCleanup
        );
        assert_eq!(map_dashboard_key(plain(KeyCode::Char('t'))), Action::Ignore);
    }

    #[test]
    fn dashboard_pane_focus_keys() {
        for left in [KeyCode::Left, KeyCode::Char('h')] {
            assert_eq!(map_dashboard_key(plain(left)), Action::FocusLeft);
        }
        for right in [KeyCode::Right, KeyCode::Char('l')] {
            assert_eq!(map_dashboard_key(plain(right)), Action::FocusRight);
        }
    }

    #[test]
    fn package_list_keys() {
        assert_eq!(
            map_packages_key(plain(KeyCode::Char(' '))),
            Action::ToggleHold
        );
        assert_eq!(map_packages_key(plain(KeyCode::Char('j'))), Action::Next);
        assert_eq!(map_packages_key(plain(KeyCode::PageDown)), Action::NextPage);
        assert_eq!(map_packages_key(plain(KeyCode::PageUp)), Action::PrevPage);
        assert_eq!(
            map_packages_key(plain(KeyCode::Char('/'))),
            Action::StartFilter
        );
        assert_eq!(
            map_packages_key(plain(KeyCode::Char('s'))),
            Action::CycleSort
        );
        assert_eq!(map_packages_key(plain(KeyCode::Char('w'))), Action::Ignore);
        assert_eq!(
            map_packages_key(plain(KeyCode::Char(']'))),
            Action::ResizePane(-2)
        );
        assert_eq!(
            map_packages_key(plain(KeyCode::Char('['))),
            Action::ResizePane(2)
        );
        assert_eq!(map_packages_key(plain(KeyCode::Esc)), Action::Back);
        assert_eq!(map_packages_key(plain(KeyCode::Char('q'))), Action::Quit);
        assert_eq!(map_packages_key(plain(KeyCode::Enter)), Action::ToggleWhy);
    }

    #[test]
    fn downgrade_advice_has_no_execution_key() {
        for code in (' '..='~')
            .map(KeyCode::Char)
            .chain([KeyCode::Enter, KeyCode::Esc])
        {
            assert!(
                matches!(
                    map_why_key(plain(code)),
                    Action::Remove if code == KeyCode::Char('R')
                ) || matches!(
                    map_why_key(plain(code)),
                    Action::ScrollWhy(_) | Action::Back | Action::Ignore
                )
            );
            assert!(!matches!(
                map_packages_key(plain(code)),
                Action::Execute | Action::RunMigration
            ));
        }
        assert_eq!(map_why_key(plain(KeyCode::Esc)), Action::Back);
        assert_eq!(map_why_key(plain(KeyCode::Down)), Action::ScrollWhy(1));
    }

    #[test]
    fn filter_input_types_instead_of_quitting() {
        assert_eq!(
            map_filter_key(plain(KeyCode::Char('q'))),
            Action::FilterChar('q')
        );
        assert_eq!(
            map_filter_key(plain(KeyCode::Char('/'))),
            Action::FilterChar('/')
        );
        assert_eq!(
            map_filter_key(plain(KeyCode::Backspace)),
            Action::FilterBackspace
        );
        assert_eq!(map_filter_key(plain(KeyCode::Enter)), Action::FilterAccept);
        assert_eq!(map_filter_key(plain(KeyCode::Esc)), Action::FilterCancel);
        assert_eq!(
            map_filter_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
    }

    #[test]
    fn overlap_screen_keys() {
        assert_eq!(map_overlaps_key(plain(KeyCode::Char('j'))), Action::Next);
        assert_eq!(map_overlaps_key(plain(KeyCode::Up)), Action::Prev);
        assert_eq!(map_overlaps_key(plain(KeyCode::Esc)), Action::Back);
        assert_eq!(map_overlaps_key(plain(KeyCode::Char('q'))), Action::Quit);
        assert_eq!(map_overlaps_key(plain(KeyCode::Enter)), Action::ToggleWhy);
        assert_eq!(
            map_overlaps_key(plain(KeyCode::Char('w'))),
            Action::ToggleWhy
        );
        assert_eq!(
            map_overlaps_key(plain(KeyCode::Char('d'))),
            Action::FlipDirection
        );
        assert_eq!(
            map_overlaps_key(plain(KeyCode::Char('x'))),
            Action::RunMigration
        );
        assert_eq!(
            map_overlaps_key(plain(KeyCode::Char('R'))),
            Action::RemoveSource
        );
        assert_eq!(map_overlaps_key(plain(KeyCode::Char('L'))), Action::OpenLog);
        // Removal needs shift.
        assert_eq!(map_overlaps_key(plain(KeyCode::Char('r'))), Action::Ignore);
    }

    #[test]
    fn shift_h_opens_history_and_plain_h_still_focuses_left() {
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('H'))),
            Action::OpenHistory
        );
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('h'))),
            Action::FocusLeft
        );
    }

    #[test]
    fn history_keys_map_to_nav_pane_focus_and_back() {
        assert_eq!(map_history_key(plain(KeyCode::Char('j'))), Action::Next);
        assert_eq!(map_history_key(plain(KeyCode::Char('k'))), Action::Prev);
        assert_eq!(
            map_history_key(plain(KeyCode::Char('h'))),
            Action::FocusLeft
        );
        for right in [KeyCode::Char('l'), KeyCode::Enter, KeyCode::Right] {
            assert_eq!(map_history_key(plain(right)), Action::FocusRight);
        }
        assert_eq!(map_history_key(plain(KeyCode::Esc)), Action::Back);
        assert_eq!(map_history_key(plain(KeyCode::Char('L'))), Action::OpenLog);
        assert_eq!(map_history_key(plain(KeyCode::Char('q'))), Action::Quit);
    }

    #[test]
    fn cleanup_screen_keys() {
        assert_eq!(
            map_cleanup_key(plain(KeyCode::Char('n'))),
            Action::NextFinding
        );
        assert_eq!(map_cleanup_key(plain(KeyCode::Char('R'))), Action::Remove);
        assert_eq!(map_cleanup_key(plain(KeyCode::Char('r'))), Action::Ignore);
        assert_eq!(map_why_key(plain(KeyCode::Char('R'))), Action::Remove);
        assert_eq!(map_packages_key(plain(KeyCode::Char('R'))), Action::Ignore);
        assert_eq!(map_cleanup_key(plain(KeyCode::Char('j'))), Action::Next);
        assert_eq!(map_cleanup_key(plain(KeyCode::Enter)), Action::ToggleWhy);
        assert_eq!(
            map_cleanup_key(plain(KeyCode::Char('w'))),
            Action::ToggleWhy
        );
        assert_eq!(map_cleanup_key(plain(KeyCode::Esc)), Action::Back);
        assert_eq!(map_cleanup_key(plain(KeyCode::Char('q'))), Action::Quit);
    }

    #[test]
    fn unmapped_keys_are_ignored() {
        assert_eq!(map_dashboard_key(plain(KeyCode::Char('x'))), Action::Ignore);
    }

    #[test]
    fn ctrl_c_quits_from_the_log_viewer_and_the_finished_console() {
        assert_eq!(
            map_log_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
        assert_eq!(
            map_exec_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), true, false),
            Action::Quit
        );
    }

    #[test]
    fn the_prompt_scrolls_copies_and_closes() {
        for (code, action) in [
            (KeyCode::Char('j'), Action::ScrollPrompt(1)),
            (KeyCode::PageUp, Action::ScrollPrompt(-20)),
            (KeyCode::Char('y'), Action::CopyPrompt),
            (KeyCode::Esc, Action::ClosePrompt),
            (KeyCode::Char('u'), Action::Ignore),
        ] {
            assert_eq!(map_prompt_key(plain(code)), action);
        }
        assert_eq!(
            map_dashboard_key(plain(KeyCode::Char('p'))),
            Action::OpenPrompt
        );
    }

    #[test]
    fn log_viewer_scrolls_and_closes_like_a_pager() {
        assert_eq!(map_log_key(plain(KeyCode::Char('j'))), Action::Next);
        assert_eq!(map_log_key(plain(KeyCode::PageUp)), Action::PrevPage);
        assert_eq!(map_log_key(plain(KeyCode::Char('q'))), Action::CloseLog);
        assert_eq!(map_log_key(plain(KeyCode::Esc)), Action::CloseLog);
    }

    #[test]
    fn dashboard_keys_are_not_terminal_input() {
        use crate::tui::dashboard::Focus::*;
        let send = |code, focus| map_live(key(code, KeyModifiers::NONE), focus, false, false);
        for code in [
            KeyCode::Enter,
            KeyCode::Char('u'),
            KeyCode::Char('y'),
            KeyCode::Char('q'),
        ] {
            assert_eq!(send(code, Watch), Action::Ignore);
            assert!(matches!(send(code, Password), Action::PasswordKey(_)));
            assert!(matches!(send(code, Terminal), Action::ExecKey(_)));
        }
        for code in [KeyCode::Char('n'), KeyCode::Backspace, KeyCode::Enter] {
            assert!(matches!(send(code, Proceed), Action::AnswerKey(_)));
            assert!(matches!(send(code, Ask), Action::ExecKey(_)));
        }
        assert_eq!(send(KeyCode::Down, Proceed), Action::ScrollPlan(1));
        for focus in [Proceed, Ask] {
            assert_eq!(send(KeyCode::Esc, focus), Action::HideExec);
            assert_eq!(send(KeyCode::F(4), focus), Action::ToggleTerminal);
        }
        assert_eq!(send(KeyCode::Esc, Password), Action::HideExec);
        assert_eq!(send(KeyCode::F(4), Password), Action::ToggleTerminal);
        assert_eq!(send(KeyCode::Esc, Terminal), Action::ToggleTerminal);
    }

    #[test]
    fn exec_console_passes_every_key_through_while_running() {
        for code in [
            KeyCode::Char('y'),
            KeyCode::Char('q'), // may be part of a password
            KeyCode::Enter,
        ] {
            assert_eq!(
                map_exec_key(plain(code), false, false),
                Action::ExecKey(plain(code))
            );
        }
        let ctrl_c = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(map_exec_key(ctrl_c, false, false), Action::ExecKey(ctrl_c));
        for hold in [true, false] {
            let s = map_exec_key(plain(KeyCode::Char('S')), true, hold);
            assert_eq!(s, Action::OpenRestart);
        }
        assert_eq!(
            map_exec_key(plain(KeyCode::Char('x')), true, false),
            Action::ExecDismiss
        );
        assert_eq!(
            map_exec_key(plain(KeyCode::Enter), true, false),
            Action::ExecDismiss
        );
    }

    #[test]
    fn encode_key_speaks_terminal() {
        assert_eq!(encode_key(plain(KeyCode::Char('a'))), Some(b"a".to_vec()));
        assert_eq!(
            encode_key(plain(KeyCode::Char('ß'))),
            Some("ß".as_bytes().to_vec())
        );
        assert_eq!(encode_key(plain(KeyCode::Enter)), Some(b"\r".to_vec()));
        assert_eq!(encode_key(plain(KeyCode::Backspace)), Some(vec![0x7f]));
        assert_eq!(encode_key(plain(KeyCode::Esc)), Some(vec![0x1b]));
        assert_eq!(encode_key(plain(KeyCode::Up)), Some(b"\x1b[A".to_vec()));
        assert_eq!(
            encode_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(vec![0x03])
        );
        assert_eq!(
            encode_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Some(vec![0x04])
        );
        assert_eq!(encode_key(plain(KeyCode::F(5))), None);
    }

    #[test]
    fn ctrl_backslash_reaches_the_child_in_either_spelling() {
        for c in ['4', '\\'] {
            assert_eq!(
                encode_key(key(KeyCode::Char(c), KeyModifiers::CONTROL)),
                Some(vec![0x1c]),
                "{c}"
            );
        }
        assert_eq!(
            encode_key(key(KeyCode::Char('1'), KeyModifiers::CONTROL)),
            None
        );
    }

    #[test]
    fn a_review_belongs_to_the_key_that_opened_it() {
        for (key, action) in [
            ("u", map_dashboard_key(plain(KeyCode::Char('u')))),
            ("x", map_overlaps_key(plain(KeyCode::Char('x')))),
            ("R", map_overlaps_key(plain(KeyCode::Char('R')))),
            ("R", map_why_key(plain(KeyCode::Char('R')))),
            ("p", map_cleanup_key(plain(KeyCode::Char('p')))),
            ("a", map_cleanup_key(plain(KeyCode::Char('a')))),
            ("b", map_packages_key(plain(KeyCode::Char('b')))),
        ] {
            assert_eq!(reviews(&action), Some(key), "{action:?}");
        }
        for other in [Action::Back, Action::Quit, Action::Next, Action::Ignore] {
            assert_eq!(reviews(&other), None);
        }
    }
}
