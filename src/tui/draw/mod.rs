//! Immediate-mode rendering. Every function here takes `&App` and never mutates
//! it: each frame rebuilds the whole UI from current state.
//!
//! `draw` dispatches on the active screen after the overlays (exec console,
//! log viewer). The dashboard pairs the sources with the selected plan or
//! live activity. Below a minimum size the panel is replaced by a terse
//! notice so the frame never renders broken.

mod chrome;
mod cleanup;
mod dashboard;
mod history;
mod overlaps;
mod packages;
mod popups;
mod run;
mod why;

use ratatui::Frame;

use ratatui::layout::{Alignment, Constraint, Layout, Rect};

use ratatui::style::{Modifier, Style};

use ratatui::text::{Line, Span};

use ratatui::widgets::{Block, Borders, Cell, Padding, Paragraph, Row, Table, TableState};

use crate::format::{human_bytes, relative_time};

use crate::tui::app::{App, DashPane, MatchField as PkgMatchField, PkgRow, RestartView, Screen};

use crate::tui::theme::Theme;

pub(super) use chrome::*;
use cleanup::*;
pub(super) use dashboard::*;
use history::*;
use overlaps::*;
pub(super) use packages::*;
pub(super) use popups::*;
pub(super) use run::*;
pub(super) use why::*;

const MIN_WIDTH: u16 = 40;

const MIN_HEIGHT: u16 = 10;

/// Below this the package screen stacks the detail pane under the table
/// instead of beside it (design: the pane is always open).
const SIDE_PANE_MIN_WIDTH: u16 = 90;

/// The pane never grows past this: its text is one description and one why
/// report, and the width beyond that reads better as table.
const PANE_MAX_WIDTH: u16 = 64;

/// Below this nothing but a notice is drawn.
pub fn too_small(area: Rect) -> bool {
    area.width < MIN_WIDTH || area.height < MIN_HEIGHT
}

/// Returns the plan whose commands are all on screen: what `u` may run.
pub fn draw(frame: &mut Frame, app: &App) -> Option<crate::model::ActionPlan> {
    let area = frame.area();
    frame.buffer_mut().set_style(area, app.theme.primary);
    if too_small(area) {
        render_too_small(frame, area, app);
        return None;
    }
    let displayed = draw_screen(frame, area, app);
    // The terminal view has no title line of its own to carry the count.
    if let Some(view) = app.exec()
        && view.done.is_none()
        && view.waiting.is_none()
        && let Some((exited, total)) = view.progress
        && !app.exec_hidden()
        && view
            .dashboard
            .as_ref()
            .is_none_or(|d| d.focus == crate::tui::dashboard::Focus::Terminal)
    {
        let text = format!(" {exited}/{total} steps ");
        let width = text.len() as u16;
        let right = area.right() - 2 - if app.auto() { 14 } else { 0 };
        if right >= area.x + 26 + width {
            frame.render_widget(
                Span::styled(text, app.theme.focus),
                Rect::new(right - width, area.y, width, 1),
            );
        }
    }
    if app.auto() {
        // On every screen while it is on, not only when it was turned on.
        let mark = " full auto on ";
        let w = mark.len() as u16;
        let rect = Rect::new(area.right() - w - 2, area.y, w, 1);
        frame.render_widget(Span::styled(mark, app.theme.accent), rect);
    }
    if let Some(picker) = &app.picker {
        draw_picker(frame, area, &app.theme, picker);
        return None;
    }
    displayed
}

fn draw_screen(frame: &mut Frame, area: Rect, app: &App) -> Option<crate::model::ActionPlan> {
    // No cold-start splash: the scan reports its detected sources before it
    // counts anything, so the first frame is a dashboard with rows in it
    // (design §13, 2026-09-09).
    // Overlays cover whatever screen is active (the dashboard owns the
    // update flow — the console and log viewer draw on top of it).
    if let Some(view) = &app.prompt {
        draw_prompt(frame, area, app, view);
        return None;
    }
    if let Some(view) = app.exec().filter(|_| !app.exec_hidden()) {
        if let Some(d) = &view.dashboard
            && d.focus != crate::tui::dashboard::Focus::Terminal
        {
            draw_update(frame, area, app, view, d);
        } else {
            draw_exec(frame, area, app, view);
        }
        return None;
    }
    if let Some(view) = app.log_view() {
        draw_log(frame, area, app, view);
        return None;
    }
    if let Some(view) = &app.restart {
        draw_restart(frame, area, app, view);
        return None;
    }
    if !matches!(app.screen(), Screen::Dashboard | Screen::Search)
        && !app.is_help_open()
        && !app.auto_open()
        && let Some(plan) = app.armed.as_ref()
    {
        return draw_review(frame, area, app, plan);
    }
    let mut displayed = None;
    match app.screen() {
        Screen::Dashboard => displayed = draw_dashboard(frame, area, app),
        Screen::Packages => draw_packages(frame, area, app),
        Screen::Overlaps => draw_overlaps(frame, area, app),
        Screen::Storage => draw_storage(frame, area, app),
        Screen::Cleanup => draw_cleanup(frame, area, app),
        Screen::History => draw_history(frame, area, app),
        Screen::Search => {
            if let Some(view) = &app.search {
                displayed = crate::tui::search::draw(frame, area, app, view);
            }
        }
    }
    if app.is_help_open() {
        draw_help(frame, area, app);
        return None;
    }
    if app.auto_ask() {
        draw_auto_warning(frame, area, app);
        return None;
    }
    if app.auto_open() {
        draw_auto_settings(frame, area, app);
        return None;
    }
    displayed
}

#[cfg(test)]
mod tests;
