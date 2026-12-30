//! `paclens search` and `paclens install`: every source at once (design §13,
//! 2026-12-27). The tool that owns the package installs it, in this terminal,
//! with the command shown first.

use std::io::Write;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::filter::SourceFilter;
use super::migrate::{accepts, read_answer};
use super::output::{self, Kind, OutputFormat};
use crate::cli::style::Styles;
use crate::config::{Config, schema::Update};
use crate::executor::{self, UpdateLog};
use crate::model::{ActionKind, ActionPlan, ActionStep, ScanResult, SourceId};
use crate::planner::{self, InstallContext};
use crate::providers::search::{self, Choice, Found, Hit, Target};
use crate::providers::{CommandRunner, SystemCommandRunner};
use crate::scanner;
use crate::update_view::live::ViewRunner;

pub fn search(
    config: &Config,
    words: &[String],
    limit: usize,
    filter: &SourceFilter,
    format: OutputFormat,
    s: &Styles,
) -> anyhow::Result<()> {
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let scan = sources(&runner, config);
    let words = words.join(" ");
    let mut found = look(&runner, &scan, filter, &words)?;
    let total = found.hits.len();
    found.hits.truncate(limit);
    if format == OutputFormat::Json {
        print!("{}", render_json(&found, total, &words)?);
        anyhow::ensure!(total > 0, Kind::NotFound.said());
        return Ok(());
    }
    warn_failed(&found, s);
    anyhow::ensure!(
        total > 0,
        Kind::NotFound.stop(format!("nothing found for {words:?}"))
    );
    for line in rows(&found.hits, false, width(), s) {
        println!("{line}");
    }
    if total > limit {
        println!(
            "{}",
            s.dim(&format!("{} more: --limit {total}", total - limit))
        );
    }
    Ok(())
}

pub struct Options {
    /// Show, run nothing.
    pub dry_run: bool,
    pub upgrade: bool,
    pub format: OutputFormat,
    pub stdin_is_tty: bool,
}

pub fn run(
    config: &Config,
    packages: &[String],
    options: &Options,
    s: &Styles,
) -> anyhow::Result<()> {
    let dry_run = options.dry_run;
    anyhow::ensure!(
        dry_run || options.stdin_is_tty,
        Kind::NeedsPerson
            .stop("install needs a terminal for the tools' own prompts — use --dry-run to preview")
    );
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let mut scan = sources(&runner, config);
    let (mut picks, mut installed) = (Vec::new(), Vec::new());
    for package in packages {
        match choose(&runner, &mut scan, package, !dry_run, s)? {
            Pick::Take(hit) if !picks.contains(&hit) => picks.push(hit),
            Pick::Have(hit) => installed.push(hit),
            Pick::Take(_) | Pick::Skip => {}
        }
    }

    let tool = executor::sudo::detect(config);
    let Prepared {
        plan,
        pending,
        upgrade,
    } = prepare(
        &runner,
        &scan,
        &picks,
        options.upgrade,
        &config.update,
        tool,
    )?;
    let lock = scanner::probe_db_lock();
    let blocked = lock.blocks(&plan).then(|| lock.explain(tool)).flatten();
    if options.format == OutputFormat::Json {
        let json = plan_json(&picks, &installed, &plan, tool, pending, blocked.as_deref())?;
        print!("{json}");
        return Ok(());
    }

    for hit in &installed {
        println!("{} is already installed ({})", hit.name, hit.source);
    }
    if plan.is_empty() {
        return Ok(());
    }
    if pending > 0 {
        println!(
            "{} {pending} update{} pending: the system is updated first, or it would be a partial upgrade",
            s.warn("!"),
            if pending == 1 { " is" } else { "s are" },
        );
    }
    for facts in picks
        .iter()
        .filter_map(|p| behind(p, chrono::Utc::now().timestamp()))
    {
        println!("{}", s.dim(&facts));
    }
    if let Some(command) = authenticate(&plan, tool) {
        println!("$ {}", crate::format::display_command(&command));
    }
    for step in &plan.steps {
        let skipped = executor::skip_reason(step, tool);
        let command = crate::format::display_command(&executor::effective_command(step, tool));
        println!("$ {}", skipped.unwrap_or(&command));
    }
    match blocked {
        Some(why) if dry_run => println!("{} cannot run now: {why}", s.warn("!")),
        Some(why) => anyhow::bail!("nothing ran: {why}"),
        None => {}
    }
    if dry_run {
        return Ok(());
    }
    // pacman, the helper and flatpak ask for themselves. The rest would
    // start at once, and run code from the internet to do it. Your own hooks
    // would run before pacman gets to ask.
    if plan.steps.iter().any(|s| !s.interactive || hook(s)) {
        print!("Run it? [y/N] ");
        std::io::stdout().flush()?;
        if !accepts(&read_answer()?) {
            println!("nothing installed");
            return Ok(());
        }
    }
    let primed = super::update::prime_privilege(&plan, tool);
    anyhow::ensure!(
        primed || !executor::sudo::worth_priming(&plan, tool),
        Kind::NeedsPerson.stop("not authenticated — nothing ran")
    );
    let runner = ViewRunner {
        opts: super::pacman::view_options(config, s, primed),
    };
    let before = scanner::Before::now();
    let report = executor::execute(&plan, &runner, &mut UpdateLog::open_default()?, tool);
    let after = match upgrade {
        true => super::restart::after_update(config, &before, true, s),
        false => Ok(()),
    };
    super::update::outcome(&report, &config.update.for_removal()).and(after)
}

/// Your own commands: they start without asking.
fn hook(step: &ActionStep) -> bool {
    matches!(step.kind, ActionKind::PreHook | ActionKind::PostHook)
}

/// The commands that install what was picked.
pub struct Prepared {
    pub plan: ActionPlan,
    /// Updates pacman already knows of.
    pub pending: usize,
    /// The system is updated along with it.
    pub upgrade: bool,
}

pub fn prepare(
    runner: &dyn CommandRunner,
    scan: &ScanResult,
    picks: &[Hit],
    upgrade: bool,
    update: &Update,
    tool: Option<&str>,
) -> anyhow::Result<Prepared> {
    let alpm = |p: &Hit| [SourceId::pacman(), SourceId::aur()].contains(&p.source);
    let alpm = picks.iter().any(alpm);
    let pending = match alpm {
        true => crate::providers::pacman::pending(runner)?,
        false => 0,
    };
    let context = InstallContext {
        helper: scan.aur_helper.helper(),
        npm_prefix: scan.npm_prefix.clone().and_then(Result::ok),
        upgrade: alpm && (upgrade || pending > 0),
    };
    let mut plan = planner::plan_install(picks, &context).map_err(anyhow::Error::msg)?;
    if context.upgrade {
        // Your own commands around an update belong around this one too.
        plan = planner::with_hooks(plan, update, tool);
    }
    Ok(Prepared {
        plan,
        pending,
        upgrade: context.upgrade,
    })
}

/// What asks for the password, once, before the first step.
fn authenticate(plan: &ActionPlan, tool: Option<&str>) -> Option<Vec<String>> {
    executor::sudo::worth_priming(plan, tool).then(executor::sudo::prime_command)
}

/// The sources here, by whether they can install.
pub fn sources(runner: &SystemCommandRunner, config: &Config) -> ScanResult {
    let mut scan = scanner::detect_sources(runner, config);
    for source in &mut scan.sources {
        // "Available" is about updating, and cargo needs an add-on for that.
        if source.id == SourceId::cargo() {
            source.available = crate::providers::binary_on_path("cargo");
        }
    }
    scan
}

pub fn look(
    runner: &dyn CommandRunner,
    scan: &ScanResult,
    filter: &SourceFilter,
    words: &str,
) -> anyhow::Result<Found> {
    anyhow::ensure!(
        !words.trim().is_empty() && !words.starts_with('-'),
        Kind::Usage.stop(format!("expected a name to look for, not {words:?}"))
    );
    let known: Vec<&str> = scan
        .sources
        .iter()
        .filter(|s| search::searchable(&s.kind))
        .map(|s| s.id.as_str())
        .collect();
    filter.check(&known)?;
    Ok(search::search(runner, scan, |id| filter.allows(id), words))
}

/// A source that did not answer may have what was asked for.
fn warn_failed(found: &Found, s: &Styles) {
    for (id, why) in &found.failed {
        eprintln!("{} {id} not searched: {}", s.warn("!"), why.trim());
    }
}

enum Pick {
    Take(Hit),
    Have(Hit),
    Skip,
}

/// The package `target` names. `person`: somebody is there to choose.
fn choose(
    runner: &dyn CommandRunner,
    scan: &mut ScanResult,
    target: &str,
    person: bool,
    s: &Styles,
) -> anyhow::Result<Pick> {
    let target = Target::parse(target, |id| {
        scan.sources.iter().any(|s| s.id.as_str() == id)
    });
    let (named, name) = (target.source.is_some(), target.name);
    let filter = SourceFilter {
        only: target.source.map(String::from).into_iter().collect(),
        ..Default::default()
    };
    let mut found = look(runner, scan, &filter, name)?;
    warn_failed(&found, s);
    // An unrelated install need not start npm or inspect its global tree.
    if scan.npm_prefix.is_none() && found.hits.iter().any(|h| h.source == SourceId::npm()) {
        scanner::check_npm(scan, runner);
    }
    if !named && !matches!(scan.npm_prefix, Some(Ok(_))) {
        // No answer where it cannot install, unless it was asked for.
        found.hits.retain(|h| h.source != SourceId::npm());
    }
    match search::choose(&found, &target, person && !named) {
        Choice::Installed(hit) => Ok(Pick::Have(hit)),
        // Another source may have it too, and nobody is there to notice.
        Choice::One(hit) if !person && !named && !found.failed.is_empty() => {
            let why = format!(
                "not every source answered: say which one, as in {}",
                hit.id()
            );
            Err(Kind::NotFound.ids(why, vec![hit.id()]))
        }
        Choice::One(hit) => Ok(Pick::Take(hit)),
        Choice::Nothing(near) => {
            // stderr: a JSON reader waits on the other one.
            for line in rows(&near, false, width(), s) {
                eprintln!("{line}");
            }
            let close = if near.is_empty() {
                ""
            } else {
                "; these are close"
            };
            let near = near.iter().map(Hit::id).collect();
            Err(Kind::NotFound.ids(format!("no package is called {name:?}{close}"), near))
        }
        Choice::Several(hits) if !person => {
            let ids: Vec<String> = hits.iter().map(Hit::id).collect();
            let why = format!(
                "{name:?} is in several places, say which: {}",
                ids.join(", ")
            );
            Err(Kind::NotFound.ids(why, ids))
        }
        Choice::Several(hits) => {
            for line in rows(&hits, true, width(), s) {
                println!("{line}");
            }
            // Enter takes the first only if it is the name that was typed.
            let sure = hits.first().is_some_and(|h| h.name == name);
            let ask = match sure {
                true => "install which? [1, n = none]",
                false => "install which? [n = none]",
            };
            loop {
                print!("{} ", s.summary_updates(ask));
                std::io::stdout().flush()?;
                match pick(&read_answer()?, hits.len(), sure) {
                    Some(Some(i)) => return Ok(Pick::Take(hits[i].clone())),
                    Some(None) => return Ok(Pick::Skip),
                    None => println!("a number from 1 to {}, or n", hits.len()),
                }
            }
        }
    }
}

/// Which row an answer means: enter is the first, if `sure`. `Some(None)` is
/// no row, `None` is not an answer.
fn pick(answer: &str, count: usize, sure: bool) -> Option<Option<usize>> {
    match answer.trim() {
        "" if answer.ends_with('\n') => sure.then_some(Some(0)),
        // End of input: nobody is there to say yes.
        "" | "n" | "N" | "q" => Some(None),
        n => n
            .parse()
            .ok()
            .filter(|n| (1..=count).contains(n))
            .map(|n: usize| Some(n - 1)),
    }
}

/// Who is behind an AUR package: anyone can upload one.
pub(crate) fn behind(hit: &Hit, now: i64) -> Option<String> {
    let facts = hit.aur.as_ref()?;
    let age = |then: i64| match (now - then) / 86_400 {
        ..=0 => "today".to_string(),
        d @ 1..=59 => format!("{d}d ago"),
        d @ 60..=729 => format!("{} months ago", d / 30),
        d => format!("{} years ago", d / 365),
    };
    let who = match &facts.maintainer {
        Some(name) => format!("maintained by {name}"),
        None => "no maintainer".into(),
    };
    let mut out = format!(
        "aur/{}: {who}, {} vote{}, first uploaded {}, changed {}",
        hit.name,
        facts.votes,
        if facts.votes == 1 { "" } else { "s" },
        age(facts.first_submitted),
        age(facts.last_modified)
    );
    if facts.out_of_date.is_some() {
        out.push_str(", flagged out of date");
    }
    Some(out)
}

/// A hit, the id `install` takes, and whether it is the very name asked for.
#[derive(serde::Serialize)]
struct Row<'a> {
    id: String,
    exact: bool,
    #[serde(flatten)]
    hit: &'a Hit,
}

fn json_rows<'a>(hits: &'a [Hit], words: &str) -> Vec<Row<'a>> {
    hits.iter()
        .map(|hit| Row {
            id: hit.id(),
            exact: hit.name == words,
            hit,
        })
        .collect()
}

/// What an install would do: the same plan the text shows.
fn plan_json(
    picks: &[Hit],
    installed: &[Hit],
    plan: &ActionPlan,
    tool: Option<&str>,
    pending: usize,
    blocked: Option<&str>,
) -> anyhow::Result<String> {
    #[derive(serde::Serialize)]
    struct Step<'a> {
        label: &'a str,
        command: Vec<String>,
        root: bool,
        /// The tool asks before it changes anything; paclens does otherwise.
        tool_asks: bool,
        cannot_run: Option<&'a str>,
    }
    #[derive(serde::Serialize)]
    struct Payload<'a> {
        install: Vec<String>,
        already_installed: Vec<String>,
        pending_updates: usize,
        /// Runs before the steps, when one of them needs the password.
        authenticate: Option<Vec<String>>,
        steps: Vec<Step<'a>>,
        blocked: Option<&'a str>,
    }
    let ids = |hits: &[Hit]| hits.iter().map(Hit::id).collect();
    let steps = plan.steps.iter().map(|step| Step {
        label: &step.label,
        command: executor::effective_command(step, tool),
        root: step.privileged,
        tool_asks: step.interactive && !hook(step),
        cannot_run: executor::skip_reason(step, tool),
    });
    output::json(
        "install",
        &Payload {
            install: ids(picks),
            already_installed: ids(installed),
            pending_updates: pending,
            authenticate: authenticate(plan, tool),
            steps: steps.collect(),
            blocked,
        },
    )
}

fn render_json(found: &Found, total: usize, words: &str) -> anyhow::Result<String> {
    #[derive(serde::Serialize)]
    struct Failed<'a> {
        source: &'a SourceId,
        reason: &'a str,
    }
    #[derive(serde::Serialize)]
    struct Payload<'a> {
        total: usize,
        results: Vec<Row<'a>>,
        not_searched: Vec<Failed<'a>>,
    }
    let failed = found.failed.iter();
    let not_searched = failed.map(|(source, reason)| Failed { source, reason });
    output::json(
        "search",
        &Payload {
            total,
            results: json_rows(&found.hits, words),
            not_searched: not_searched.collect(),
        },
    )
}

fn width() -> usize {
    use std::io::IsTerminal;
    match std::io::stdout().is_terminal() {
        true => crossterm::terminal::size().map_or(80, |(w, _)| usize::from(w)),
        // A pipe takes whole lines.
        false => usize::MAX,
    }
}

pub(crate) fn cut(text: &str, room: usize, dots: &str) -> String {
    if text.width() <= room {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 1;
    for c in text.chars() {
        used += c.width().unwrap_or(0);
        if used > room {
            break;
        }
        out.push(c);
    }
    out + dots
}

fn pad(text: &str, to: usize) -> String {
    format!("{text}{}", " ".repeat(to.saturating_sub(text.width())))
}

/// The repository or remote, where `hits` has the name twice.
fn place(hit: &Hit, hits: &[Hit]) -> Option<String> {
    let same = |o: &&Hit| o.source == hit.source && o.name == hit.name;
    hit.place().filter(|_| hits.iter().filter(same).count() > 1)
}

/// The source, and which of its repositories where that matters.
pub(crate) fn from(hit: &Hit, hits: &[Hit]) -> String {
    match place(hit, hits) {
        Some(place) => format!("{} {place}", hit.source),
        None => hit.source.to_string(),
    }
}

/// One line for each package: name, version, source, what stands out, and
/// as much of the description as fits.
fn rows(hits: &[Hit], numbered: bool, width: usize, s: &Styles) -> Vec<String> {
    let widest = |text: fn(&Hit) -> &str, most: usize| {
        let widths = hits.iter().map(|h| text(h).width());
        widths.max().unwrap_or(0).min(most)
    };
    // A remote can have any name. A long one gets its own line: cut, two of
    // them could read the same.
    let long = |h: &Hit| {
        place(h, hits).filter(|p| h.source.to_string().width() + 1 + p.width() > width / 3)
    };
    let from = |h: &Hit| match long(h) {
        Some(_) => h.source.to_string(),
        None => from(h, hits),
    };
    let source_w = hits.iter().map(|h| from(h).width()).max().unwrap_or(0);
    let number_w = if numbered { 4 } else { 0 };
    // On a narrow terminal the version gives way first, then the name.
    let room = width.saturating_sub(number_w + source_w + 4);
    let version_w = widest(|h| &h.version, 16).min(room / 3);
    let name_w = widest(|h| &h.name, 36).min(room - version_w);
    hits.iter()
        .enumerate()
        .map(|(i, h)| {
            let number = match numbered {
                true => s.summary_updates(&format!("{:>2}  ", i + 1)),
                false => String::new(),
            };
            let mut line = format!(
                "{number}{}  {}  {}",
                s.title(&pad(&cut(&h.name, name_w, "…"), name_w)),
                pad(&cut(&h.version, version_w, "…"), version_w),
                s.dim(&pad(&from(h), source_w)),
            );
            let mut used = number_w + name_w + version_w + source_w + 4;
            let mut note = |text: &str, styled: String| {
                if used + 2 + text.width() > width {
                    return;
                }
                line.push_str("  ");
                line.push_str(&styled);
                used += 2 + text.width();
            };
            if h.installed {
                note("installed", s.summary_ok("installed"));
            }
            if let Some(facts) = &h.aur {
                if facts.maintainer.is_none() {
                    note("no maintainer", s.warn("no maintainer"));
                }
                if facts.out_of_date.is_some() {
                    note("out of date", s.warn("out of date"));
                }
            }
            let room = width.saturating_sub(used + 2);
            if room > 10 && !h.description.is_empty() {
                line.push_str("  ");
                line.push_str(&s.dim(&cut(&h.description, room, "…")));
            }
            let below = long(h).map(|p| format!("\n{:number_w$}  from {p}", ""));
            line.trim_end().to_string() + &below.unwrap_or_default()
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::cli::style::Styles;
    use crate::config::ColorTheme;
    use crate::providers::search::AurFacts;

    fn hit(source: SourceId, name: &str) -> Hit {
        Hit {
            source,
            name: name.into(),
            title: None,
            version: "1.0-1".into(),
            description: "does things to other things, and more of that".into(),
            repo: "extra".into(),
            scope: None,
            installed: false,
            aur: None,
        }
    }

    const DAY: i64 = 86_400;

    fn abandoned() -> Hit {
        Hit {
            aur: Some(AurFacts {
                votes: 3,
                popularity: 0.0,
                maintainer: None,
                out_of_date: Some(1),
                first_submitted: 0,
                last_modified: 997 * DAY,
            }),
            ..hit(SourceId::aur(), "old")
        }
    }

    #[test]
    fn enter_takes_the_first_and_silence_takes_none() {
        assert_eq!(pick("\n", 3, true), Some(Some(0)));
        assert_eq!(pick("\n", 3, false), None, "a look-alike needs its number");
        assert_eq!(pick("2\n", 3, true), Some(Some(1)));
        assert_eq!(pick("n\n", 3, true), Some(None));
        assert_eq!(pick("", 3, true), Some(None), "end of input");
        for wrong in ["0\n", "4\n", "x\n", "-1\n"] {
            assert_eq!(pick(wrong, 3, true), None, "{wrong}");
        }
    }

    #[test]
    fn an_aur_package_says_who_is_behind_it() {
        let line = behind(&abandoned(), 1000 * DAY).unwrap();
        assert_eq!(
            line,
            "aur/old: no maintainer, 3 votes, first uploaded 2 years ago, changed 3d ago, \
             flagged out of date"
        );
        assert_eq!(behind(&hit(SourceId::pacman(), "a"), 0), None);
    }

    #[test]
    fn rows_fit_the_terminal_and_warn_first() {
        let s = Styles::resolve(true, ColorTheme::None, false);
        let mut have = hit(SourceId::pacman(), "\u{732b}cat");
        have.installed = true;
        let hits = [have, abandoned()];
        for width in [60, 80, 200] {
            for line in rows(&hits, true, width, &s) {
                assert!(line.width() <= width, "{width}: {line}");
            }
        }
        let lines = rows(&hits, true, 80, &s);
        assert!(lines[0].starts_with(" 1  "), "{lines:?}");
        assert!(lines[0].contains("installed"), "{lines:?}");
        assert!(lines[1].contains("no maintainer  out of date"), "{lines:?}");
        // Wide names and versions still leave every choice on one line.
        let mut wide = hit(SourceId::pacman(), &"n".repeat(50));
        wide.version = "1".repeat(30);
        wide.repo = "core".into();
        let mut twin = wide.clone();
        twin.repo = "extra".into();
        for width in [40, 60, 80] {
            for (line, repo) in rows(&[wide.clone(), twin.clone()], true, width, &s)
                .iter()
                .zip(["pacman core", "pacman extra"])
            {
                assert!(line.width() <= width, "{width}: {line}");
                assert!(line.contains(repo), "{line}");
            }
        }
        // Remotes that only differ at the end can still be told apart.
        let remotes = ["east", "west"].map(|end| Hit {
            scope: Some(crate::model::FlatpakScope::User),
            repo: format!("shared-prefix-remote-{end}"),
            ..hit(SourceId::flatpak(), "a.b.C")
        });
        let lines = rows(&remotes, true, 80, &s);
        assert!(lines[0].ends_with("\n      from user/shared-prefix-remote-east"));
        assert!(lines[1].ends_with("remote-west"), "{lines:?}");
        // A pipe gets the whole description.
        let piped = rows(&hits, false, usize::MAX, &s);
        assert!(piped[0].ends_with("more of that"), "{piped:?}");
    }

    #[test]
    fn json_names_the_sources_that_did_not_answer() {
        let found = Found {
            hits: vec![hit(SourceId::pacman(), "a")],
            failed: vec![(SourceId::aur(), "offline".into())],
        };
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&found, 9, "a").unwrap()).unwrap();
        assert_eq!(json["command"], "search");
        assert_eq!(json["total"], 9);
        let row = &json["results"][0];
        assert_eq!(
            (&row["name"], &row["id"]),
            (&"a".into(), &"pacman:extra/a".into())
        );
        assert_eq!(row["exact"], true);
        assert_eq!(json["not_searched"][0]["source"], "aur");
        assert_eq!(json["not_searched"][0]["reason"], "offline");
    }
}
