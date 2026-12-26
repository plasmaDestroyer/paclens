//! Finding packages that are not installed yet: one question to every source
//! (design §13, 2026-12-27). Each source's own search answers; what has none
//! is asked over HTTP with `curl`, like the news feed.
//!
//! Everything here comes from the network, so nothing of it is trusted: text
//! loses its control characters, and a name that could not be a package's is
//! dropped, because it becomes an argument of the tool that installs it.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{CommandRunner, checked};
use crate::model::{FlatpakScope, ScanResult, SourceId, SourceKind};

/// One package a source offers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    pub source: SourceId,
    /// What the source calls it: the word that installs it.
    pub name: String,
    /// The name people know, where that is another one (Flatpak).
    pub title: Option<String>,
    pub version: String,
    pub description: String,
    /// The repository or Flatpak remote it comes from.
    pub repo: String,
    /// The Flatpak installation that has the remote.
    pub scope: Option<FlatpakScope>,
    pub installed: bool,
    pub aur: Option<AurFacts>,
}

/// What the AUR knows about who is behind a package. Facts, not a verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
pub struct AurFacts {
    #[serde(rename(deserialize = "NumVotes"))]
    pub votes: u32,
    #[serde(default)]
    pub popularity: f64,
    /// `None`: nobody looks after it.
    pub maintainer: Option<String>,
    /// Unix time it was flagged out of date.
    pub out_of_date: Option<i64>,
    pub first_submitted: i64,
    pub last_modified: i64,
}

impl Hit {
    /// Names it and nothing else; `install` takes it back.
    pub fn id(&self) -> String {
        format!("{}:{}", self.source, self.name)
    }
}

#[derive(Debug, Default)]
pub struct Found {
    /// Best match first.
    pub hits: Vec<Hit>,
    /// Sources that could not answer, and why: the list is short of theirs.
    pub failed: Vec<(SourceId, String)>,
}

/// What a name asked for turned out to be.
#[derive(Debug, PartialEq)]
pub enum Choice {
    /// Exactly this, and nothing else goes by the name.
    One(Hit),
    Installed(Hit),
    /// A person has to say which.
    Several(Vec<Hit>),
    /// Nothing; these are the nearest.
    Nothing(Vec<Hit>),
}

/// Pick what `name` means. Only the identical name is ever taken without
/// asking: `foo-bar` must not become somebody's `foobar`. `person`: somebody
/// is there to look at a list, so near spellings are worth a row in it.
pub fn choose(found: &Found, name: &str, person: bool) -> Choice {
    let same = |h: &&Hit| h.name == name;
    let hits = || found.hits.iter();
    if let Some(have) = hits().filter(same).find(|h| h.installed) {
        return Choice::Installed(have.clone());
    }
    let fits: Vec<Hit> = match person {
        true => hits().filter(|h| is_named(h, name)).cloned().collect(),
        false => hits().filter(same).cloned().collect(),
    };
    match fits.as_slice() {
        [] => Choice::Nothing(hits().take(5).cloned().collect()),
        [one] if same(&one) => Choice::One(one.clone()),
        _ => Choice::Several(fits),
    }
}

/// Sources paclens can search and install from, in the order a tie is broken.
const ORDER: [SourceKind; 7] = [
    SourceKind::Pacman,
    SourceKind::Flatpak,
    SourceKind::Aur,
    SourceKind::Cargo,
    SourceKind::Uv,
    SourceKind::Pipx,
    SourceKind::Npm,
];

pub fn searchable(kind: &SourceKind) -> bool {
    ORDER.contains(kind)
}

/// Ask every available source `allows` lets through, at the same time.
pub fn search(
    runner: &dyn CommandRunner,
    scan: &ScanResult,
    allows: impl Fn(&SourceId) -> bool,
    words: &str,
) -> Found {
    let mut asked: Vec<_> = scan
        .sources
        .iter()
        .filter(|s| s.available && searchable(&s.kind) && allows(&s.id))
        .collect();
    // Both install from PyPI: one of them is enough.
    if asked.iter().any(|s| s.kind == SourceKind::Uv) {
        asked.retain(|s| s.kind != SourceKind::Pipx);
    }
    let mut found = Found::default();
    let answers: Vec<_> = std::thread::scope(|scope| {
        let lanes: Vec<_> = asked
            .iter()
            .map(|s| (&s.id, scope.spawn(|| ask(runner, &s.kind, &s.id, words))))
            .collect();
        lanes
            .into_iter()
            .map(|(id, lane)| (id, lane.join().unwrap_or(Err("panicked".into()))))
            .collect()
    });
    for (id, answer) in answers {
        match answer {
            Ok(hits) => found.hits.extend(hits.into_iter().filter_map(clean)),
            Err(why) => found.failed.push((id.clone(), plain(&why))),
        }
    }
    let ranks: Vec<SourceId> = ORDER
        .iter()
        .filter_map(|kind| scan.sources.iter().find(|s| &s.kind == kind))
        .map(|s| s.id.clone())
        .collect();
    let popularity = |h: &Hit| h.aur.as_ref().map_or(0.0, |a| a.popularity);
    found.hits.sort_by(|a, b| {
        let rank = |h: &Hit| {
            (
                // Before a look-alike, whatever its source.
                h.name != words,
                closeness(h, words),
                ranks.iter().position(|r| r == &h.source),
            )
        };
        let by_popularity = || popularity(b).total_cmp(&popularity(a));
        rank(a).cmp(&rank(b)).then_with(by_popularity)
    });
    found
}

/// 0 when it is the thing asked for, then what starts with it, has it in the
/// name, or only mentions it.
fn closeness(hit: &Hit, words: &str) -> u8 {
    if is_named(hit, words) {
        return 0;
    }
    let want = fold(words);
    let names = [Some(&hit.name), hit.title.as_ref()];
    let names: Vec<String> = names.into_iter().flatten().map(|n| fold(n)).collect();
    match () {
        () if names.iter().any(|n| n.starts_with(&want)) => 1,
        () if names.iter().any(|n| n.contains(&want)) => 2,
        () => 3,
    }
}

/// Is `name` this package's name, title, or the last part of its Flatpak id,
/// give or take case and dashes?
fn is_named(hit: &Hit, name: &str) -> bool {
    let want = fold(name);
    let last = hit.title.as_ref().and(hit.name.rsplit('.').next());
    [Some(hit.name.as_str()), hit.title.as_deref(), last]
        .into_iter()
        .flatten()
        .any(|n| fold(n) == want)
}

/// Case and word separators do not tell packages apart; `+` does.
fn fold(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// One line without control characters or invisible ones.
fn plain(s: &str) -> String {
    let s = s.replace(|c| !crate::analyzer::prompt::visible(c), " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Make a hit safe to print and to hand to a tool, or drop it.
fn clean(mut hit: Hit) -> Option<Hit> {
    let word = |s: &str| {
        !s.starts_with('-')
            && !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "@._+-/:".contains(c))
    };
    if !word(&hit.name) || !word(&hit.repo) {
        return None;
    }
    hit.version = plain(&hit.version);
    hit.description = plain(&hit.description);
    hit.title = hit.title.map(|t| plain(&t)).filter(|t| !t.is_empty());
    if let Some(aur) = &mut hit.aur {
        aur.maintainer = aur.maintainer.as_deref().map(plain);
    }
    Some(hit)
}

fn hit(source: &SourceId, name: &str, version: &str, description: &str, repo: &str) -> Hit {
    Hit {
        source: source.clone(),
        name: name.into(),
        title: None,
        version: version.into(),
        description: description.into(),
        repo: repo.into(),
        scope: None,
        installed: false,
        aur: None,
    }
}

fn ask(
    runner: &dyn CommandRunner,
    kind: &SourceKind,
    id: &SourceId,
    words: &str,
) -> Result<Vec<Hit>, String> {
    let run = |bin: &str, args: &[&str], extra| {
        checked(runner, bin, args, extra)
            .map(|out| out.stdout)
            .map_err(|err| err.to_string())
    };
    let one_word = !words.contains(' ');
    match kind {
        SourceKind::Pacman => {
            // It takes regular expressions and wants every word to match.
            let escaped = escape_regex(words);
            let mut args = vec!["-Ss", "--"];
            args.extend(escaped.split(' '));
            // 1: nothing found.
            Ok(parse_pacman(id, &run("pacman", &args, 1)?))
        }
        SourceKind::Aur => {
            let api = "https://aur.archlinux.org/rpc/v5";
            let get = |url: String| run("curl", &["-fsSL", &url], 0);
            let found = get(format!("{api}/search/{}?by=name-desc", encode(words)))?;
            let mut hits = match parse_aur(id, &found) {
                // Too short, or too many results: still find it by name.
                Err(_) if one_word => {
                    parse_aur(id, &get(format!("{api}/info?arg%5B%5D={}", encode(words)))?)?
                }
                other => other?,
            };
            let mine = run("pacman", &["-Qmq"], 1)?;
            mark(&mut hits, mine.lines());
            Ok(hits)
        }
        SourceKind::Flatpak => {
            let columns = "--columns=application,name,description,version,remotes";
            let found = run("flatpak", &["search", columns, words], 0)?;
            let remotes = run("flatpak", &["remotes", "--columns=name,options"], 0)?;
            let mut hits = parse_flatpak(id, &found, &remotes);
            let mine = run("flatpak", &["list", "--columns=application"], 0)?;
            mark(&mut hits, mine.lines());
            Ok(hits)
        }
        SourceKind::Cargo => {
            let found = run("cargo", &["search", "--limit", "20", "--", words], 0)?;
            let mut hits = parse_cargo(id, &found);
            let mine = run("cargo", &["install", "--list"], 0)?;
            let names = mine.lines().filter(|l| !l.starts_with(' '));
            mark(&mut hits, names.filter_map(|l| l.split(' ').next()));
            Ok(hits)
        }
        // PyPI has no search, only a page per name.
        SourceKind::Uv | SourceKind::Pipx if one_word => {
            let url = format!("https://pypi.org/pypi/{}/json", encode(words));
            // 22: no such page.
            let mut hits = parse_pypi(id, &run("curl", &["-fsSL", &url], 22)?);
            let mine = match kind {
                SourceKind::Uv => run("uv", &["tool", "list"], 0)?,
                _ => run("pipx", &["list", "--short"], 0)?,
            };
            mark(&mut hits, mine.lines().filter_map(|l| l.split(' ').next()));
            Ok(hits)
        }
        SourceKind::Npm => {
            let args = ["search", "--json", "--searchlimit=20", "--", words];
            let mut hits = parse_npm(id, &run("npm", &args, 0)?)?;
            let args = ["ls", "-g", "--depth=0", "--parseable", "--long"];
            let mine = super::npm::parse_ls(&run("npm", &args, 0)?);
            mark(&mut hits, mine.iter().map(|(_, name, _)| name.as_str()));
            Ok(hits)
        }
        _ => Ok(Vec::new()),
    }
}

fn mark<'a>(hits: &mut [Hit], installed: impl Iterator<Item = &'a str>) {
    let installed: HashSet<&str> = installed.map(str::trim).collect();
    for hit in hits {
        hit.installed = installed.contains(hit.name.as_str());
    }
}

fn escape_regex(words: &str) -> String {
    let mut out = String::new();
    for c in words.chars() {
        if r"\.[]{}()*+?^$|".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Percent-encoded, for one part of a URL.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// `repo/name version (group) [installed]`, then the description, indented.
fn parse_pacman(id: &SourceId, out: &str) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    for line in out.lines() {
        if line.starts_with(' ') {
            if let Some(hit) = hits.last_mut() {
                hit.description = line.trim().into();
            }
            continue;
        }
        let mut parts = line.splitn(3, ' ');
        let (Some((repo, name)), Some(version)) = (
            parts.next().and_then(|full| full.split_once('/')),
            parts.next(),
        ) else {
            continue;
        };
        let mut hit = hit(id, name, version, "", repo);
        // The word in the brackets is translated.
        hit.installed = parts.next().is_some_and(|rest| rest.contains('['));
        hits.push(hit);
    }
    hits
}

fn parse_aur(id: &SourceId, json: &str) -> Result<Vec<Hit>, String> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        results: Vec<Row>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Row {
        name: String,
        version: String,
        description: Option<String>,
        #[serde(flatten)]
        facts: AurFacts,
    }
    let answer: Answer = serde_json::from_str(json).map_err(|e| format!("AUR answer: {e}"))?;
    if let Some(error) = answer.error {
        return Err(error);
    }
    let rows = answer.results.into_iter();
    Ok(rows
        .map(|r| Hit {
            aur: Some(r.facts),
            ..hit(
                id,
                &r.name,
                &r.version,
                &r.description.unwrap_or_default(),
                "aur",
            )
        })
        .collect())
}

/// `remotes` says which installation knows a remote; yours wins over the
/// system's, which needs root.
fn parse_flatpak(id: &SourceId, out: &str, remotes: &str) -> Vec<Hit> {
    let yours: HashSet<&str> = remotes
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, options)| options.split(',').any(|o| o == "user"))
        .map(|(name, _)| name)
        .collect();
    out.lines()
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let (app, title, about) = (cols.next()?, cols.next()?, cols.next()?);
            let (version, from) = (cols.next()?, cols.next()?);
            let own = from.split(',').find(|r| yours.contains(r));
            let scope = match own {
                Some(_) => FlatpakScope::User,
                None => FlatpakScope::System,
            };
            let remote = own.or_else(|| from.split(',').next())?;
            Some(Hit {
                title: Some(title.into()),
                scope: Some(scope),
                ..hit(id, app, version, about, remote)
            })
        })
        .collect()
}

/// `name = "1.0"    # description`.
fn parse_cargo(id: &SourceId, out: &str) -> Vec<Hit> {
    out.lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once(" = \"")?;
            let (version, rest) = rest.split_once('"')?;
            let about = rest.split_once('#').map_or("", |(_, about)| about);
            Some(hit(id, name, version, about, "crates.io"))
        })
        .collect()
}

fn parse_npm(id: &SourceId, json: &str) -> Result<Vec<Hit>, String> {
    #[derive(Deserialize)]
    struct Row {
        name: String,
        version: String,
        #[serde(default)]
        description: Option<String>,
    }
    let rows: Vec<Row> = serde_json::from_str(json).map_err(|e| format!("npm answer: {e}"))?;
    Ok(rows
        .iter()
        .map(|r| {
            let about = r.description.as_deref().unwrap_or_default();
            hit(id, &r.name, &r.version, about, "npm")
        })
        .collect())
}

fn parse_pypi(id: &SourceId, json: &str) -> Vec<Hit> {
    #[derive(Deserialize)]
    struct Page {
        info: Info,
    }
    #[derive(Deserialize)]
    struct Info {
        name: String,
        version: String,
        summary: Option<String>,
    }
    let page: Option<Page> = serde_json::from_str(json).ok();
    page.map(|Page { info }| {
        let about = info.summary.unwrap_or_default();
        hit(id, &info.name, &info.version, &about, "pypi")
    })
    .into_iter()
    .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::model::Source;
    use crate::providers::test_support::MockRunner;

    const PACMAN: &str = include_str!("../../tests/fixtures/search/pacman-ss.txt");
    const AUR: &str = include_str!("../../tests/fixtures/search/aur-search.json");
    const TOO_MANY: &str = include_str!("../../tests/fixtures/search/aur-too-many.json");
    const FLATPAK: &str = include_str!("../../tests/fixtures/search/flatpak-obsidian.txt");
    const CARGO: &str = include_str!("../../tests/fixtures/search/cargo.txt");
    const NPM: &str = include_str!("../../tests/fixtures/search/npm.json");
    const PYPI: &str = include_str!("../../tests/fixtures/search/pypi-ruff.json");
    const REMOTES: &str = "flathub\tsystem\nladybird\tuser\n";
    const FLATPAK_SEARCH: &str =
        "flatpak search --columns=application,name,description,version,remotes";

    fn named<'a>(hits: &'a [Hit], name: &str) -> &'a Hit {
        hits.iter().find(|h| h.name == name).unwrap()
    }

    #[test]
    fn pacman_rows_carry_repo_version_and_installed() {
        let hits = parse_pacman(&SourceId::pacman(), PACMAN);
        assert_eq!(hits.len(), 6);
        let rg = named(&hits, "ripgrep");
        assert_eq!(
            (rg.repo.as_str(), rg.version.as_str()),
            ("extra", "16.0.0-1")
        );
        assert!(rg.installed && rg.description.starts_with("A search tool"));
        assert!(!named(&hits, "repgrep").installed);
        assert_eq!(named(&hits, "zlib").version, "1:1.4-1");
        // Translated, and after a group.
        let german = parse_pacman(
            &SourceId::pacman(),
            "core/a 1-1 (base) [Installiert]\n    x\n",
        );
        assert!(german[0].installed);
        let grouped = parse_pacman(&SourceId::pacman(), "core/a 1-1 (base)\n    x\n");
        assert!(!grouped[0].installed);
    }

    #[test]
    fn aur_rows_say_who_is_behind_them() {
        let hits = parse_aur(&SourceId::aur(), AUR).unwrap();
        let facts = named(&hits, "ripgrep-git").aur.clone().unwrap();
        assert_eq!(facts.votes, 13);
        assert_eq!(facts.maintainer.as_deref(), Some("someone"));
        assert!(facts.first_submitted > 0 && facts.last_modified >= facts.first_submitted);
        let orphan = named(&hits, "neovim-cmp-rg").aur.clone().unwrap();
        assert_eq!(orphan.maintainer, None);
        assert_eq!(
            parse_aur(&SourceId::aur(), TOO_MANY).unwrap_err(),
            "Too many package results."
        );
    }

    #[test]
    fn flatpak_prefers_the_remote_that_needs_no_root() {
        let id = SourceId::flatpak();
        let app = |hits: Vec<Hit>| named(&hits, "md.obsidian.Obsidian").clone();
        let obsidian = app(parse_flatpak(&id, FLATPAK, REMOTES));
        assert_eq!(obsidian.title.as_deref(), Some("Obsidian"));
        assert_eq!(obsidian.scope, Some(FlatpakScope::System));
        let yours = app(parse_flatpak(
            &id,
            FLATPAK,
            "flathub\tsystem\nflathub\tuser\n",
        ));
        assert_eq!(yours.scope, Some(FlatpakScope::User));
        let two = "a.b.C\tC\tx\t1\tfedora,ladybird\n";
        let hit = &parse_flatpak(&id, two, REMOTES)[0];
        assert_eq!(
            (hit.repo.as_str(), hit.scope),
            ("ladybird", Some(FlatpakScope::User))
        );
        assert!(parse_flatpak(&id, "No matches found\n", REMOTES).is_empty());
    }

    #[test]
    fn cargo_npm_and_pypi_rows_parse() {
        let hits = parse_cargo(&SourceId::cargo(), CARGO);
        assert_eq!(hits[0].name, "ripgrep");
        assert_eq!(hits[0].version, "16.0.0");
        assert!(hits.iter().all(|h| !h.name.contains(' ')), "notes left out");
        let hits = parse_npm(&SourceId::npm(), NPM).unwrap();
        assert_eq!(hits[1].name, "@vscode/ripgrep-linux-x64");
        assert!(parse_npm(&SourceId::npm(), "[]").unwrap().is_empty());
        let hits = parse_pypi(&SourceId::uv(), PYPI);
        assert_eq!((hits[0].name.as_str(), hits.len()), ("ruff", 1));
        assert!(parse_pypi(&SourceId::uv(), "").is_empty(), "no such page");
    }

    #[test]
    fn the_name_asked_for_comes_first() {
        let id = SourceId::pacman();
        let close = |name: &str, words: &str| closeness(&hit(&id, name, "", "", "x"), words);
        assert_eq!(close("visual-studio-code", "Visual Studio Code"), 0);
        assert_eq!(close("ripgrep-all", "ripgrep"), 1);
        assert_eq!(close("vim-ripgrep", "ripgrep"), 2);
        assert_eq!(close("fzf", "ripgrep"), 3);
        assert_ne!(close("c", "c++"), 0);
        // A dot is part of a plain name, and splits only a Flatpak id.
        assert_ne!(close("node.js", "js"), 0);
        let mut app = hit(&id, "org.mozilla.firefox", "", "", "x");
        app.title = Some("Firefox Web Browser".into());
        assert_eq!(closeness(&app, "firefox"), 0);
    }

    #[test]
    fn only_the_identical_name_is_taken_without_asking() {
        let some = |names: &[(&str, bool)]| Found {
            hits: names
                .iter()
                .map(|(name, installed)| Hit {
                    installed: *installed,
                    ..hit(&SourceId::aur(), name, "1", "", "aur")
                })
                .collect(),
            failed: Vec::new(),
        };
        let one = some(&[("foobar", false)]);
        let foobar = one.hits[0].clone();
        assert_eq!(choose(&one, "foobar", false), Choice::One(foobar.clone()));
        // A look-alike: a person sees it, nobody else gets it.
        assert_eq!(
            choose(&one, "foo-bar", true),
            Choice::Several(vec![foobar.clone()])
        );
        assert_eq!(
            choose(&one, "foo-bar", false),
            Choice::Nothing(vec![foobar])
        );
        let both = some(&[("a", false), ("a", false), ("A", false)]);
        assert!(matches!(choose(&both, "a", true), Choice::Several(v) if v.len() == 3));
        assert!(matches!(choose(&both, "a", false), Choice::Several(v) if v.len() == 2));
        let have = some(&[("a", false), ("a", true)]);
        assert!(matches!(choose(&have, "a", true), Choice::Installed(h) if h.installed));
    }

    /// From the network into a terminal and an argv.
    #[test]
    fn a_hit_cannot_carry_escapes_or_options() {
        let id = SourceId::npm();
        let evil = hit(&id, "ok", "1\x1b[2J", "a\x1b]0;x\x07b\n c", "npm");
        let safe = clean(evil).unwrap();
        assert_eq!(
            (safe.version.as_str(), safe.description.as_str()),
            ("1 [2J", "a ]0;x b c")
        );
        for name in ["--root=/x", "", "a b", "a;b", "a\x1b"] {
            assert_eq!(clean(hit(&id, name, "", "", "npm")), None, "{name:?}");
        }
        assert_eq!(clean(hit(&id, "ok", "", "", "-x")), None);
        let mut aur = parse_aur(&SourceId::aur(), AUR).unwrap().remove(0);
        aur.aur.as_mut().unwrap().maintainer = Some("me\x1b[2J\u{202e}\u{200b}x".into());
        let who = clean(aur).unwrap().aur.unwrap().maintainer;
        assert_eq!(who.as_deref(), Some("me [2J x"));
        assert_eq!(plain("error:\n \x1b[31mno\r"), "error: [31mno");
        assert!(clean(hit(&id, "@scope/name", "", "", "npm")).is_some());
    }

    #[test]
    fn words_are_escaped_for_the_tool_that_reads_them() {
        assert_eq!(escape_regex("notepad++ c.d"), r"notepad\+\+ c\.d");
        assert_eq!(encode("a b/c+ü"), "a%20b%2Fc%2B%C3%BC");
    }

    fn scan(kinds: &[(SourceId, SourceKind)]) -> ScanResult {
        let mut scan = ScanResult::empty();
        scan.sources = kinds
            .iter()
            .map(|(id, kind)| Source {
                id: id.clone(),
                kind: kind.clone(),
                available: true,
                last_scanned: None,
                accurate_updates: true,
                scan_error: None,
            })
            .collect();
        scan
    }

    #[test]
    fn one_source_failing_keeps_the_others_and_is_named() {
        let runner = MockRunner::new()
            .with("pacman -Ss -- obsidian", "", 1)
            .with(&format!("{FLATPAK_SEARCH} obsidian"), FLATPAK, 0)
            .with("flatpak remotes --columns=name,options", REMOTES, 0)
            .with(
                "flatpak list --columns=application",
                "md.obsidian.Obsidian\n",
                0,
            );
        let scan = scan(&[
            (SourceId::pacman(), SourceKind::Pacman),
            (SourceId::npm(), SourceKind::Npm),
            (SourceId::flatpak(), SourceKind::Flatpak),
        ]);
        let found = search(&runner, &scan, |_| true, "obsidian");
        assert_eq!(found.hits[0].name, "md.obsidian.Obsidian");
        assert!(found.hits[0].installed);
        assert_eq!(found.failed.len(), 1);
        assert_eq!(found.failed[0].0, SourceId::npm());
        let none = search(&runner, &scan, |id| *id == SourceId::pacman(), "obsidian");
        assert!(none.hits.is_empty() && none.failed.is_empty());
    }

    #[test]
    fn a_look_alike_never_comes_before_the_name_itself() {
        let runner = MockRunner::new()
            .with("pacman -Ss -- foo-bar", "extra/foobar 1-1\n    x\n", 0)
            .with(
                "cargo search --limit 20 -- foo-bar",
                "foo-bar = \"1.0.0\"    # y\n",
                0,
            )
            .with("cargo install --list", "", 0);
        let scan = scan(&[
            (SourceId::pacman(), SourceKind::Pacman),
            (SourceId::cargo(), SourceKind::Cargo),
        ]);
        let found = search(&runner, &scan, |_| true, "foo-bar");
        let names: Vec<&str> = found.hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["foo-bar", "foobar"], "{:?}", found.failed);
    }

    #[test]
    fn an_aur_name_with_too_many_results_is_still_found() {
        let api = "curl -fsSL https://aur.archlinux.org/rpc/v5";
        let runner = MockRunner::new()
            .with(&format!("{api}/search/go?by=name-desc"), TOO_MANY, 0)
            .with(&format!("{api}/info?arg%5B%5D=go"), AUR, 0)
            .with("pacman -Qmq", "ripgrep-git\n", 0);
        let scan = scan(&[(SourceId::aur(), SourceKind::Aur)]);
        let found = search(&runner, &scan, |_| true, "go");
        assert!(found.failed.is_empty(), "{:?}", found.failed);
        assert!(named(&found.hits, "ripgrep-git").installed);
    }
}
