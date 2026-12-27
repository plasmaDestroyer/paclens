//! Finding packages that are not installed yet: one question to every source
//! (design §13, 2026-12-27). Each source's own search answers; what has none
//! is asked over HTTP with `curl`, like the news feed.
//!
//! Everything here comes from the network, so nothing of it is trusted: text
//! loses its control characters, and a name that could not be a package's is
//! dropped, because it becomes an argument of the tool that installs it.

use std::collections::{HashMap, HashSet};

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
    /// Where in its source it is, when a name there can mean several things:
    /// `extra`, `system/flathub`.
    pub fn place(&self) -> Option<String> {
        match (self.source.as_str(), self.scope) {
            ("pacman", _) => Some(self.repo.clone()),
            ("flatpak", Some(scope)) => Some(format!("{}/{}", scope.label(), self.repo)),
            _ => None,
        }
    }

    /// Names it and nothing else; `install` takes it back.
    pub fn id(&self) -> String {
        match self.place() {
            Some(place) => format!("{}:{place}/{}", self.source, self.name),
            None => format!("{}:{}", self.source, self.name),
        }
    }
}

/// What to install: `name`, `source:name`, or an id from [`Hit::id`].
#[derive(Debug, PartialEq)]
pub struct Target<'a> {
    pub source: Option<&'a str>,
    place: Option<&'a str>,
    pub name: &'a str,
}

impl<'a> Target<'a> {
    pub fn parse(text: &'a str, is_source: impl Fn(&str) -> bool) -> Self {
        let Some((source, rest)) = text.split_once(':').filter(|(s, _)| is_source(s)) else {
            return Target {
                source: None,
                place: None,
                name: text,
            };
        };
        // An npm name has a slash of its own.
        let split = match source {
            "pacman" | "flatpak" => rest.rsplit_once('/'),
            _ => None,
        };
        Target {
            source: Some(source),
            place: split.map(|(place, _)| place),
            name: split.map_or(rest, |(_, name)| name),
        }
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

/// Pick what `target` means. Only the identical name is ever taken without
/// asking: `foo-bar` must not become somebody's `foobar`. `person`: somebody
/// is there to look at a list, so near spellings are worth a row in it.
pub fn choose(found: &Found, target: &Target, person: bool) -> Choice {
    let name = target.name;
    let same = |h: &&Hit| h.name == name;
    let mut seen = HashSet::new();
    let offers: Vec<&Hit> = found
        .hits
        .iter()
        .filter(|h| match target.place {
            Some(place) => h.place().as_deref() == Some(place),
            // The first repository in pacman.conf is the one pacman takes,
            // now and at every update.
            None => h.source != SourceId::pacman() || seen.insert(&h.name),
        })
        .collect();
    let hits = || offers.iter().copied();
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
    let asked: Vec<_> = scan
        .sources
        .iter()
        .filter(|s| s.available && searchable(&s.kind) && allows(&s.id))
        .collect();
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
    // Both install from PyPI: uv is enough, unless pipx has it already.
    if found.hits.iter().any(|h| h.source == SourceId::uv()) {
        let spare = |h: &Hit| h.source == SourceId::pipx() && !h.installed;
        found.hits.retain(|h| !spare(h));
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
    // 1 is "nothing found", unless it says what went wrong.
    let quiet = |bin: &str, args: &[&str]| {
        let out = checked(runner, bin, args, 1).map_err(|err| err.to_string())?;
        match out.exit_code == 1 && !out.stderr.trim().is_empty() {
            true => Err(out.stderr),
            false => Ok(out.stdout),
        }
    };
    let one_word = !words.contains(' ');
    match kind {
        SourceKind::Pacman => {
            // It takes regular expressions and wants every word to match.
            let escaped = escape_regex(words);
            let mut args = vec!["-Ss", "--"];
            args.extend(escaped.split(' '));
            Ok(parse_pacman(id, &quiet("pacman", &args)?))
        }
        SourceKind::Aur => {
            let api = "https://aur.archlinux.org/rpc/v5";
            let get = |url: String| fetch(runner, &url)?.ok_or("HTTP 404".to_string());
            let found = get(format!("{api}/search/{}?by=name-desc", encode(words)))?;
            let mut hits = match parse_aur(id, &found) {
                // Too short, or too many results: still find it by name.
                Err(_) if one_word => {
                    parse_aur(id, &get(format!("{api}/info?arg%5B%5D={}", encode(words)))?)?
                }
                other => other?,
            };
            // In no repository: built here, or left from one that is gone.
            let foreign = quiet("pacman", &["-Qmq"])?;
            let foreign: HashSet<&str> = foreign.lines().collect();
            let names = hits.iter().map(|h| h.name.as_str());
            let mut args = vec!["-Qi", "--"];
            args.extend(names.filter(|n| foreign.contains(n)));
            if args.len() > 2 {
                let mut mine = super::pacman::parse_qi(&run("pacman", &args, 0)?);
                mine.retain(crate::analyzer::provenance::built_here);
                mark(&mut hits, mine.iter().map(|p| p.name.as_str()));
            }
            Ok(hits)
        }
        // Each installation has its own remotes and its own apps.
        SourceKind::Flatpak => {
            let mut all = Vec::new();
            for scope in [FlatpakScope::User, FlatpakScope::System] {
                let flag = scope.flag();
                let remotes = run("flatpak", &["remotes", flag, "--columns=name"], 0)?;
                if remotes.trim().is_empty() {
                    continue;
                }
                let columns = "--columns=application,name,description,version,remotes";
                let found = run("flatpak", &["search", flag, columns, words], 0)?;
                let mut hits = parse_flatpak(id, &found, &remotes, scope);
                // The same app from another remote is another package.
                let columns = "--columns=application,origin";
                let mine = run("flatpak", &["list", flag, columns], 0)?;
                let mine: HashSet<_> = mine.lines().filter_map(|l| l.split_once('\t')).collect();
                for hit in &mut hits {
                    hit.installed = mine.contains(&(hit.name.as_str(), hit.repo.as_str()));
                }
                all.extend(hits);
            }
            Ok(all)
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
            if super::pypi_index::is_own(kind) {
                return Err("set up with its own package index, only PyPI is searched".into());
            }
            let url = format!("https://pypi.org/pypi/{}/json", encode(words));
            let mut hits = match fetch(runner, &url)? {
                Some(page) => parse_pypi(id, &page)?,
                None => Vec::new(),
            };
            let mine = match kind {
                SourceKind::Uv => run("uv", &["tool", "list"], 0)?,
                _ => run("pipx", &["list", "--short"], 0)?,
            };
            mark(&mut hits, mine.lines().filter_map(|l| l.split(' ').next()));
            Ok(hits)
        }
        SourceKind::Npm => {
            // Global: `install -g` does not read a project's .npmrc either.
            const GLOBAL: &str = "--location=global";
            let args = ["search", GLOBAL, "--json", "--searchlimit=20", "--", words];
            let mut hits = parse_npm(id, &run("npm", &args, 0)?)?;
            if hits.iter().any(|h| h.name.starts_with('@')) {
                let config = run("npm", &["config", "ls", GLOBAL, "--json"], 0)?;
                drop_other_registries(&mut hits, &config)?;
            }
            let args = ["ls", "-g", "--depth=0", "--parseable", "--long"];
            let mine = super::npm::parse_ls(&run("npm", &args, 0)?);
            mark(&mut hits, mine.iter().map(|(_, name, _)| name.as_str()));
            Ok(hits)
        }
        _ => Ok(Vec::new()),
    }
}

/// `None`: no such page. Any other trouble is an error, never "not found".
fn fetch(runner: &dyn CommandRunner, url: &str) -> Result<Option<String>, String> {
    let out = checked(runner, "curl", &["-sSL", "-w", "\\n%{http_code}", url], 0)
        .map_err(|err| err.to_string())?;
    match out.stdout.rsplit_once('\n') {
        Some((page, "200")) => Ok(Some(page.into())),
        Some((_, "404")) => Ok(None),
        other => Err(format!("HTTP {}", other.map_or("?", |(_, code)| code))),
    }
}

/// Would these still come from where they were found? The settings of uv,
/// pipx and npm can change between a search and the install. The first
/// source that cannot say yes is the error.
pub fn same_origin(runner: &dyn CommandRunner, picks: &[Hit]) -> Result<(), SourceId> {
    for (id, kind) in [
        (SourceId::uv(), SourceKind::Uv),
        (SourceId::pipx(), SourceKind::Pipx),
    ] {
        if picks.iter().any(|h| h.source == id) && super::pypi_index::is_own(&kind) {
            return Err(id);
        }
    }
    let mut scoped = picks.to_vec();
    scoped.retain(|h| h.source == SourceId::npm() && h.name.starts_with('@'));
    let before = scoped.len();
    if before > 0 {
        let args = ["config", "ls", "--location=global", "--json"];
        let config = checked(runner, "npm", &args, 0).map_err(|_| SourceId::npm())?;
        drop_other_registries(&mut scoped, &config.stdout).map_err(|_| SourceId::npm())?;
    }
    (scoped.len() == before)
        .then_some(())
        .ok_or(SourceId::npm())
}

/// npm can take a scope (`@name/…`) from another registry than the one it
/// searches: what was found is then not what it would install.
fn drop_other_registries(hits: &mut Vec<Hit>, config: &str) -> Result<(), String> {
    let config: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(config).map_err(|e| format!("npm config: {e}"))?;
    hits.retain(|h| {
        let scope = h.name.split_once('/').map(|(scope, _)| scope);
        let own = scope.and_then(|scope| config.get(&format!("{scope}:registry")));
        own.is_none_or(|own| Some(own) == config.get("registry"))
    });
    Ok(())
}

/// Is `b` the program `a` is, from another place? By name only where the names
/// are given by packagers: a crate called `helix` is somebody else's.
pub fn same_program(a: &Hit, b: &Hit) -> bool {
    let base = |h: &Hit| match h.source.as_str() {
        "pacman" => Some(h.name.clone()),
        "aur" => {
            let mut name = h.name.as_str();
            while let Some(short) = ["-git", "-bin", "-appimage"]
                .iter()
                .find_map(|end| name.strip_suffix(end))
            {
                name = short;
            }
            Some(name.to_string())
        }
        "flatpak" => h.name.rsplit('.').next().map(str::to_lowercase),
        _ => None,
    };
    a.id() != b.id()
        && match (base(a), base(b)) {
            (Some(a), Some(b)) => a == b,
            _ => a.name == b.name && !a.description.is_empty() && a.description == b.description,
        }
}

/// What pacman's database knows of the repository packages among `hits`, by
/// [`Hit::id`]. Local and one call; nothing when pacman cannot say.
pub fn facts(runner: &dyn CommandRunner, hits: &[Hit]) -> HashMap<String, Vec<(String, String)>> {
    let pacman: Vec<&Hit> = hits
        .iter()
        .filter(|h| h.source == SourceId::pacman())
        .collect();
    let names: Vec<String> = pacman
        .iter()
        .map(|h| format!("{}/{}", h.repo, h.name))
        .collect();
    if names.is_empty() {
        return HashMap::new();
    }
    let mut args = vec!["-Si", "--"];
    args.extend(names.iter().map(String::as_str));
    let Ok(out) = checked(runner, "pacman", &args, 0) else {
        return HashMap::new();
    };
    // Answered in the order asked.
    let blocks = out.stdout.split("\n\n").filter(|b| !b.trim().is_empty());
    pacman
        .iter()
        .zip(blocks)
        .map(|(h, block)| (h.id(), parse_si(block)))
        .collect()
}

fn parse_si(block: &str) -> Vec<(String, String)> {
    let field = |key: &str| {
        let mut lines = block.lines();
        lines.find_map(|l| Some(l.strip_prefix(key)?.trim_start().strip_prefix(':')?.trim()))
    };
    // `Wed Nov 25 22:01:04 2026`: the day is enough.
    let day = |date: &str| match date.split_whitespace().collect::<Vec<_>>()[..] {
        [_, month, day, _, year] => format!("{day} {month} {year}"),
        _ => date.to_string(),
    };
    [
        ("Download", field("Download Size").map(String::from)),
        ("Installed", field("Installed Size").map(String::from)),
        ("Built", field("Build Date").map(day)),
        ("Page", field("URL").map(String::from)),
    ]
    .into_iter()
    .filter_map(|(label, value)| Some((label.to_string(), plain(&value?))))
    .collect()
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

/// One installation's answer: a hit for every remote of it that has the app.
fn parse_flatpak(id: &SourceId, out: &str, remotes: &str, scope: FlatpakScope) -> Vec<Hit> {
    let remotes: HashSet<&str> = remotes.lines().map(str::trim).collect();
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for line in out.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let &[app, title, about, version, from] = cols.as_slice() else {
            continue;
        };
        for remote in from.split(',').filter(|r| remotes.contains(r)) {
            // A row for each branch; flatpak asks which.
            if seen.insert((app, remote)) {
                hits.push(Hit {
                    title: Some(title.into()),
                    scope: Some(scope),
                    ..hit(id, app, version, about, remote)
                });
            }
        }
    }
    hits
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

fn parse_pypi(id: &SourceId, json: &str) -> Result<Vec<Hit>, String> {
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
    let Page { info } = serde_json::from_str(json).map_err(|e| format!("PyPI answer: {e}"))?;
    let about = info.summary.unwrap_or_default();
    Ok(vec![hit(id, &info.name, &info.version, &about, "pypi")])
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

    #[test]
    fn the_same_program_elsewhere_is_not_any_package_of_that_name() {
        let hit = |source: SourceId, name: &str, about: &str| Hit {
            source,
            name: name.into(),
            title: None,
            version: "1".into(),
            description: about.into(),
            repo: String::new(),
            scope: None,
            installed: false,
            aur: None,
        };
        let helix = hit(SourceId::pacman(), "helix", "An editor");
        let same = |b: &Hit| same_program(&helix, b);
        assert!(same(&hit(
            SourceId::flatpak(),
            "com.helix_editor.Helix",
            "x"
        )));
        assert!(same(&hit(SourceId::aur(), "helix-git", "")));
        assert!(same(&hit(SourceId::aur(), "helix-git-bin", "")));
        assert!(!same(&hit(SourceId::aur(), "helix-gpt-bin", "")));
        assert!(!same(&hit(SourceId::cargo(), "helix", "Embed Rust")));
        assert!(same(&hit(SourceId::cargo(), "helix", "An editor")));
        assert!(!same(&helix), "not itself");
    }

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
    fn flatpak_offers_every_remote_of_an_installation() {
        let id = SourceId::flatpak();
        let hits = parse_flatpak(&id, FLATPAK, "flathub\n", FlatpakScope::System);
        let obsidian = named(&hits, "md.obsidian.Obsidian");
        assert_eq!(obsidian.title.as_deref(), Some("Obsidian"));
        assert_eq!(obsidian.id(), "flatpak:system/flathub/md.obsidian.Obsidian");
        let two = "a.b.C\tC\tx\t1\tfedora,testing,gone\na.b.C\tC\tx\t2\ttesting\n";
        let hits = parse_flatpak(&id, two, "fedora\ntesting\n", FlatpakScope::User);
        let ids: Vec<String> = hits.iter().map(Hit::id).collect();
        assert_eq!(
            ids,
            ["flatpak:user/fedora/a.b.C", "flatpak:user/testing/a.b.C"]
        );
        let none = "No matches found\n";
        assert!(parse_flatpak(&id, none, "flathub\n", FlatpakScope::System).is_empty());
    }

    #[test]
    fn each_flatpak_installation_answers_for_itself() {
        let columns = "--columns=application,name,description,version,remotes";
        let row = |remote: &str| format!("a.b.C\tC\tx\t1\t{remote}\n");
        let runner = MockRunner::new()
            .with("flatpak remotes --user --columns=name", "testing\n", 0)
            .with("flatpak remotes --system --columns=name", "flathub\n", 0)
            .with(
                &format!("flatpak search --user {columns} a.b.C"),
                &row("testing"),
                0,
            )
            .with(
                &format!("flatpak search --system {columns} a.b.C"),
                &row("flathub"),
                0,
            )
            .with(
                "flatpak list --user --columns=application,origin",
                "a.b.C\ttesting\n",
                0,
            )
            .with("flatpak list --system --columns=application,origin", "", 0);
        let scan = scan(&[(SourceId::flatpak(), SourceKind::Flatpak)]);
        let found = search(&runner, &scan, |_| true, "a.b.C");
        assert!(found.failed.is_empty(), "{:?}", found.failed);
        let take = |text: &str| choose(&found, &Target::parse(text, |s| s == "flatpak"), false);
        assert!(matches!(take("a.b.C"), Choice::Installed(h) if h.repo == "testing"));
        // The other installation does not have it.
        let system = take("flatpak:system/flathub/a.b.C");
        assert!(matches!(system, Choice::One(h) if h.scope == Some(FlatpakScope::System)));
        assert!(matches!(
            take("flatpak:user/flathub/a.b.C"),
            Choice::Nothing(_)
        ));
    }

    #[test]
    fn a_target_names_a_source_and_a_place() {
        let parse = |text| {
            let t = Target::parse(text, |s| ["pacman", "flatpak", "npm", "aur"].contains(&s));
            (t.source, t.place, t.name)
        };
        assert_eq!(parse("fd"), (None, None, "fd"));
        assert_eq!(parse("what:fd"), (None, None, "what:fd"));
        assert_eq!(parse("aur:fd"), (Some("aur"), None, "fd"));
        assert_eq!(
            parse("pacman:extra/fd"),
            (Some("pacman"), Some("extra"), "fd")
        );
        assert_eq!(parse("npm:@a/b"), (Some("npm"), None, "@a/b"));
        assert_eq!(
            parse("flatpak:user/x/a.b.C"),
            (Some("flatpak"), Some("user/x"), "a.b.C")
        );
    }

    /// pacman takes the first repository in its config, so that one is meant.
    #[test]
    fn a_name_in_two_repositories_is_the_first_ones() {
        let id = SourceId::pacman();
        let found = Found {
            hits: ["core", "extra"].map(|r| hit(&id, "fd", "1", "", r)).into(),
            failed: Vec::new(),
        };
        let take = |text| choose(&found, &Target::parse(text, |s| s == "pacman"), false);
        assert!(matches!(take("fd"), Choice::One(h) if h.repo == "core"));
        assert!(matches!(take("pacman:fd"), Choice::One(h) if h.repo == "core"));
        assert!(matches!(take("pacman:extra/fd"), Choice::One(h) if h.repo == "extra"));
        assert!(matches!(take("pacman:testing/fd"), Choice::Nothing(_)));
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
        let hits = parse_pypi(&SourceId::uv(), PYPI).unwrap();
        assert_eq!((hits[0].name.as_str(), hits.len()), ("ruff", 1));
        assert!(parse_pypi(&SourceId::uv(), "").is_err(), "no answer");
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
        let pick =
            |f: &Found, name: &str, person| choose(f, &Target::parse(name, |_| false), person);
        let one = some(&[("foobar", false)]);
        let foobar = one.hits[0].clone();
        assert_eq!(pick(&one, "foobar", false), Choice::One(foobar.clone()));
        // A look-alike: a person sees it, nobody else gets it.
        assert_eq!(
            pick(&one, "foo-bar", true),
            Choice::Several(vec![foobar.clone()])
        );
        assert_eq!(pick(&one, "foo-bar", false), Choice::Nothing(vec![foobar]));
        let both = some(&[("a", false), ("a", false), ("A", false)]);
        assert!(matches!(pick(&both, "a", true), Choice::Several(v) if v.len() == 3));
        assert!(matches!(pick(&both, "a", false), Choice::Several(v) if v.len() == 2));
        let have = some(&[("a", false), ("a", true)]);
        assert!(matches!(pick(&have, "a", true), Choice::Installed(h) if h.installed));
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
            .with("pacman -Ss -- fd", "extra/fd 1-1\n    x\n", 0)
            .with("pacman -Ss -- none", "", 1)
            .fails("pacman -Ss -- broken", "error: database is not there", 1);
        let scan = scan(&[
            (SourceId::pacman(), SourceKind::Pacman),
            (SourceId::npm(), SourceKind::Npm),
        ]);
        let found = search(&runner, &scan, |_| true, "fd");
        assert_eq!(found.hits[0].id(), "pacman:extra/fd");
        assert_eq!(found.failed.len(), 1);
        assert_eq!(found.failed[0].0, SourceId::npm());
        let pacman = |words| search(&runner, &scan, |id| *id == SourceId::pacman(), words);
        let none = pacman("none");
        assert!(none.hits.is_empty() && none.failed.is_empty());
        assert!(pacman("broken").failed[0].1.contains("not there"));
    }

    /// Only a 404 means there is no such page.
    #[test]
    fn a_page_that_is_missing_is_not_one_that_fails() {
        let get = |answer: &str| {
            let runner = MockRunner::new().with("curl -sSL -w \\n%{http_code} u", answer, 0);
            fetch(&runner, "u")
        };
        assert_eq!(get("{}\n\n200"), Ok(Some("{}\n".into())));
        assert_eq!(get("<html>\n404"), Ok(None));
        assert_eq!(get("busy\n503"), Err("HTTP 503".into()));
        assert_eq!(get("\n403"), Err("HTTP 403".into()));
    }

    #[test]
    fn npm_scopes_from_another_registry_are_left_out() {
        let id = SourceId::npm();
        let mut hits: Vec<Hit> = ["fd", "@a/fd", "@b/fd"]
            .map(|name| hit(&id, name, "1", "", "npm"))
            .into();
        let config =
            r#"{"registry":"https://r/","@a:registry":"https://own/","@b:registry":"https://r/"}"#;
        drop_other_registries(&mut hits, config).unwrap();
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["fd", "@b/fd"]);
        assert!(drop_other_registries(&mut hits, "?").is_err());

        let moved = [hit(&SourceId::npm(), "@a/x", "1", "", "npm")];
        let asked = "npm config ls --location=global --json";
        let npm = |config: &str| MockRunner::new().with(asked, config, 0);
        assert_eq!(same_origin(&npm(config), &moved), Err(SourceId::npm()));
        assert_eq!(same_origin(&npm("{}"), &moved), Ok(()));
        assert!(same_origin(&MockRunner::new(), &moved).is_err(), "unknown");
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
        let api = "curl -sSL -w \\n%{http_code} https://aur.archlinux.org/rpc/v5";
        let ok = |json: &str| format!("{json}\n200");
        let runner = MockRunner::new()
            .with(&format!("{api}/search/go?by=name-desc"), &ok(TOO_MANY), 0)
            .with(&format!("{api}/info?arg%5B%5D=go"), &ok(AUR), 0)
            .with("pacman -Qmq", "other\nripgrep-all-git\nripgrep-git\n", 0)
            // One built here, one from a repository that is gone.
            .with(
                "pacman -Qi -- ripgrep-all-git ripgrep-git",
                "Name : ripgrep-all-git\nVersion : 1-1\nPackager : A <a@b>\nValidated By : SHA-256 Sum  Signature\n\n\
                 Name : ripgrep-git\nVersion : 1-1\nPackager : Unknown Packager\nValidated By : None\n",
                0,
            );
        let scan = scan(&[(SourceId::aur(), SourceKind::Aur)]);
        let found = search(&runner, &scan, |_| true, "go");
        assert!(found.failed.is_empty(), "{:?}", found.failed);
        assert!(named(&found.hits, "ripgrep-git").installed);
        assert!(!named(&found.hits, "ripgrep-all-git").installed);
    }
}
