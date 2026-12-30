# paclens — design

What this tool will and will not do to your system, and why.

This is the project's only design document. `README.md` is for people deciding
whether to install paclens; `CLAUDE.md` is working instructions for agents. Both
defer to this file, and so does every comment in the code — where any of them
disagrees with what follows, this wins and the other one is wrong.

It absorbed `spec.md` and `dev-notes.md` on 2026-08-25. Sections 1–5 are what the
tool promises. Sections 6–12 are how it is built, and the things that were
painful to learn. Section 13 is the dated record of every decision, which is why
the rest says what it says. Sections 14–15 are how the project itself is run.

**Contents**

| | |
|---|---|
| 1–5 | [The test](#1-the-test) · [Principles](#2-principles) · [Rules](#3-rules) · [Defaults](#4-defaults-not-rules) · [Not in scope](#5-not-in-scope) |
| 6–9 | [Architecture](#6-architecture-and-module-contracts) · [Data and cache](#7-data-cache-and-schema) · [Graph and confidence](#8-dependency-graph-and-the-confidence-model) · [Overlaps](#9-overlap-detection) |
| 10–12 | [Providers and parsing](#10-providers--commands-parsing-and-gotchas) · [Privilege, logging, errors](#11-privilege-logging-and-errors) · [Testing](#12-testing) |
| 13–15 | [Decisions log](#13-decisions-log) · [Releases](#14-releases) · [Amending this](#15-amending-this) |

---

## 1. The test

Every rule here had to pass one question: **can you state the harm?**

If a thing has a nameable way of hurting someone — a broken upgrade, a deleted
file, a number that lies — it becomes a rule, and it holds even when it is
inconvenient and even when someone asks for it to be relaxed.

If the only objection is that it feels wrong, it is not a rule. It is a
**default**. Defaults are where taste belongs: the people who need the thing can
turn it on, having read what it costs, and everyone else never meets it. A
prohibition costs you every user who genuinely needed it; a default costs
nothing.

This distinction is the point of the document. Without it, "principles" quietly
become a list of the author's preferences, and the real constraints get lost
among them.

---

## 2. Principles

**1. Explain before acting.** Nothing runs until you have seen exactly what will
run. Not a summary of it — the commands. One exception: `paclens update`, where typing the
command is the decision and the tools ask for themselves (§13, 2026-10-06).

**2. Safety over aggression.** When in doubt, do nothing. When paclens cannot
tell whether something is safe, it says so and stops. It never removes more than
it was asked to.

**3. Honest confidence.** Every inference carries a label: `Confirmed`,
`Inferred`, or `Unknown`. A guess is never presented as a fact, and a label is
never promoted — one `Unknown` edge anywhere in a chain caps the whole verdict
at `Unknown`.

**4. The pipeline.** scan → analyze → plan → confirm → execute. Every
destructive action passes through all five. There is no shortcut and there is no
"fix all" button.

**5. One source of truth.** Every view reads the same scan. Two screens can be
stale together, but they can never disagree with each other.

**6. Source-specific logic, asked as questions.** pacman, the AUR and Flatpak
differ in every respect that matters, and paclens does not paper over that with
a generic abstraction. What is shared is the *question* a screen asks — does
this source have a dependency graph, an install reason, a notion of an orphan —
never a generic answer. A source is **the tool responsible for keeping its
packages up to date**, and nothing about how it behaves is ever read out of its
name. Settled 2026-09-07 (§13); it replaces the earlier note that this
principle was under review.

---

## 3. Rules

Each of these is a principle applied to a specific decision that came up.

### Updates

**No `--noconfirm` for pacman. Ever.**
It does not just skip "are you sure" — it silently answers conflict resolution
and package-replacement prompts, so a transaction can remove something you
wanted and you never see the question. Hands-free updating is solved instead by
answering prompts in the terminal, selectively, where every question and answer
stays visible and anything unrecognised hands control back.

**Never produce a partial upgrade.**
No `-Sy` without `-Su`, and no skipping the sync to save a few seconds — not
even when paclens just checked for updates and "knows" the answer. A half-synced
system breaks later, somewhere unrelated, in a way that looks like a different
bug entirely.

The same goes for installing: while updates are pending, a new package comes
with the full upgrade, never ahead of it.

**An AUR helper is never run under sudo.**
Whichever one is in use — paru, yay, pikaur — it builds as you and elevates only
for the install step. Running a build as root is the failure that PKGBUILD
review exists to protect you from, and it is not paru-specific.

**`pacman -Sc` is never suggested.**
Since pacman 7 it trips over partial downloads owned by the sandbox user.
`paccache` and the AUR helper's own clean (`paru -Sc --aur` or its equivalent)
are suggested instead.

### Removing things

**No removal without an explanation shown first.**
Every removal path passes through a report of what depends on the thing and
what breaks without it. There is no bare delete key anywhere, and there will
not be one.

**Nothing is removed automatically. There is no "clean everything".**
Cleanup is per item, and every item is a separate judgement. Suggestions are
text you can read before you run them.

**Migration never deletes.**
A migration plan contains no `rm` anywhere — existing files are copied aside
into a timestamped backup first, then the copy happens. Execution creates the
reviewed backup directory exclusively and stops on any failed step. A target
that was absent at scan time must still be absent when its directory is created.
A partial copy may need manual recovery. Removing the source is
a separate plan that only arms after a clean copy that *you* verified.

**Leftover download partials are reported, never removed.**
paclens tells you they exist and what would clear them. Deleting files it does
not fully understand is not its job.

Removal is **unavailable** when the verdict is `Unknown` or only inferred — not
discouraged, not behind an extra prompt. If the tool cannot say what breaks, it
has no business offering to break it.

### Numbers

**A number that would mislead is not shown.**
An 11 GiB package cache that `paccache` would free nothing from says exactly
that. Reclaimable sits next to the total, never in place of it.

**No total silently double-counts.**
A package's installed size counts only its own files, and pacman lets no two
packages own the same file, so summing them is honest. What overlaps is "this
app plus what it pulled in": such a total, or a "removing this frees" figure,
is an estimate and says so (§13, 2026-10-06).

**Progress is measured or labelled.**
A count shown is a real count. A bar is either a real ratio or an estimate
explicitly marked as one. No indicator sits at its maximum while work continues.

**Never show a zero you are about to contradict.**
While a scan is incomplete, derived figures read `computing…`. Showing `0`
and correcting it two seconds later is worse than showing nothing.

### Inference

**A false negative beats a false positive.**
Overlap matching would rather miss a duplicate than invent one. Every match
carries the confidence of the weakest step that produced it.

**Unknown is a real answer.**
"I cannot tell" is a legitimate, common, and useful thing for this tool to say.
It is never rounded up to a guess to make a screen look more complete.

---

## 4. Defaults, not rules

These exist, they are off, and turning them on is your call. Each one asks
first and says what it costs.

- **Auto-approving routine prompts.** Off. Enabling it requires acknowledging a
  warning, and while it is on, that stays visible — not just at the moment you
  enabled it.
- **Keeping sudo alive through a long run.** Off. Convenient, and a small
  widening of what can use your credentials while the run lasts.
- **Checking VCS packages against upstream.** Off. Accurate and slow.
- **Background checks and notifications.** Off. Enable them if you want them.

If you find yourself wanting to *forbid* one of these, re-read the test above.

---

## 5. Not in scope

**paclens is a front end, not a package manager of its own.** It searches,
installs, updates and removes through the tool that owns the package: pacman,
your AUR helper, Flatpak, cargo and the rest, run in a real terminal, visibly.
It never resolves a dependency, unpacks a file or writes to a package database
itself.

**Arch only.** Not a portability decision that might change — a scope decision.
Everything above depends on knowing exactly how one package manager behaves.

**No daemon.** A user timer running a short-lived check is fine. A resident
process is not.

**No plugin system, for now.** Not until the provider contract has survived
several real sources and someone has a concrete thing they cannot do without it.

---

## 6. Architecture and module contracts

```
┌─────────────────────────────────────────────────────┐
│                      CLI / TUI                       │
│  clap entry  │  ratatui app  │  event loop           │
└────────────────────────┬────────────────────────────┘
                         │
┌────────────────────────▼────────────────────────────┐
│                   Application core                   │
│  state manager  │  action planner  │  event bus      │
└──────┬──────────────────┬──────────────────┬────────┘
       │                  │                  │
┌──────▼──────┐  ┌────────▼───────┐  ┌──────▼────────┐
│   Scanner   │  │    Analyzer    │  │   Executor    │
│             │  │                │  │               │
│ - pacman    │  │ - dep graph    │  │ - cmd runner  │
│ - flatpak   │  │ - overlap det. │  │ - sudo mgr    │
│             │  │ - orphan det.  │  │ - log writer  │
└──────┬──────┘  └────────┬───────┘  └──────┬────────┘
       │                  │                  │
┌──────▼──────────────────▼──────────────────▼────────┐
│                    Cache layer                        │
│  scan cache  │  dep graph cache  │  overlap cache    │
└──────────────────────────────────────────────────────┘
```

#### Module map

```
src/
├── main.rs              entry point
├── cli/                 clap definitions (mod.rs), one file per subcommand,
│                        style.rs = CLI colours
├── tui/
│   ├── mod.rs           terminal setup and the scan thread
│   ├── session.rs       the event loop: what lands, what each key does
│   ├── app/             screen state, one file per screen
│   ├── draw/            rendering (takes &App), one file per screen;
│   │                    chrome.rs = the frame, panes and popups they share
│   ├── input.rs         key → Action, one pure map per screen
│   ├── search.rs        search and install
│   ├── exec.rs          the pty session a plan runs in
│   ├── live.rs          the same run with nothing drawn, for the desktop app
│   ├── dashboard.rs     live step status of a run
│   └── theme.rs         styles, borders, glyph set
├── update_view/         the live view over pacman's own output
├── model/               the data types every module shares
├── providers/           one file per tool, plus news, mirror, search and the
│                        CommandRunner
├── scanner/             lanes.rs = scoped threads, compose.rs = lanes →
│                        ScanResult, cache.rs = scan cache, host.rs = kernel,
│                        services and logs, sizes.rs = du, lock.rs = db lock
├── analyzer/            pure: scan in, answer out
├── planner.rs           ScanResult + selection → ActionPlan
├── executor/            runs plans; sudo.rs = privilege tool, log.rs = log
├── config/              schema + loading
└── format.rs, fuzzy.rs, glyphs.rs, logging.rs, skin.rs
```

---

### Module contracts

#### Provider

Every provider must:
- accept a `CommandRunner` for dependency injection (testing seam)
- return `Ok(vec![])` if nothing is installed (not an error)
- return `Err` only if the source binary exists but the command failed
- respect the configured timeout (`config.scan.provider_timeout_secs`)
- never call anything that requires sudo (scanning is always unprivileged)
- never know about other providers (the scanner orchestrates them)

#### Scanner

The scanner:
- detects available providers (checks PATH)
- runs providers, news and mirror checks concurrently on scoped threads (`std::thread::scope`)
- builds intermediate snapshots only for callers following scan progress
- assembles the combined `ScanResult`
- writes the result to cache
- never analyzes data — that is the analyzer's job

#### Analyzer

The analyzer:
- is pure: given the same `ScanResult`, always produces the same output
- never calls providers or subprocess commands
- never writes to disk
- constructs the dep graph, overlap candidates, and orphan list from `ScanResult`

#### Executor

The executor:
- only executes pre-built `ActionPlan` values
- never decides what to do — all decisions come from the user via TUI
- logs every command before and after execution
- reports exit codes without interpretation (the TUI interprets)

---

### Initialization

```
1. parse CLI args (clap)
2. load config (create default if absent)
3. init tracing (file + optional stderr)
4. detect available providers (check PATH for pacman, flatpak)
5. load scan cache
   5a. cache valid → proceed with cached ScanResult
   5b. cache invalid/absent/stale → scan (the TUI on a thread behind the
       dashboard, everything else before it prints)
6. build dep graph from ScanResult
7. detect overlaps from ScanResult
8. compute orphan list from dep graph
9. dispatch:
   - no subcommand or `ui` → open TUI with data
   - `status` / `why` / `overlaps` / `cleanup` → print and exit
   - `update` → either print dry-run or execute
```

The TUI does not wait for a scan. It reads the last one, draws it with its age,
and checks behind it. Old numbers never start anything: `u`
pressed early waits for the check. With no usable cache the dashboard fills in
as sources report.

---

## 7. Data, cache, and schema

The authoritative data model is `src/model/` — it has moved past what was
originally specified (the `aur` source, flatpak runtimes as packages,
profile-size maps) and a prose copy would only drift. What follows is the
part that is *not* obvious from the types.

#### Location

```
~/.cache/paclens/scan.toml
~/.cache/paclens/scan-<hash>.toml   with --config, one per file
```

Resolved via `directories::ProjectDirs`. Create directory with `0700` permissions if absent.

#### Format

TOML. Contains the serialized `ScanResult` struct.

#### Invalidation rules (checked in order)

1. `--refresh` flag → always invalidate, re-scan
2. `schema_version` mismatch → delete cache, re-scan, log warning
3. pacman db modified since last scan: compare `scanned_at` against mtime of `/var/lib/pacman/local/` → invalidate if db is newer; the same for `/etc/pacman.conf` and `/etc/pacman.d/mirrorlist`, since the mirror check names a server (#6)
4. `scanned_at` older than `config.general.cache_ttl` → invalidate
5. `config.toml` modified more recently than `scan.toml` → invalidate (source enable/disable may have changed)
6. Otherwise → load from cache

#### Write behavior

Atomic writes: write to a temporary file of its own (`scan.toml.<pid>.<n>.tmp`), then `rename()` to `scan.toml`, which is atomic on one filesystem.

#### Schema versioning

`schema_version` is a constant in `src/scanner/cache.rs`. Increment on any breaking change to `ScanResult`. No migration logic — mismatch triggers full re-scan.

#### What is not cached

The dependency graph and overlap results are computed from `ScanResult` on every load. The graph is built from `Package.depends_on` / `required_by` fields in-memory. Overlaps are detected from the package list. Both operations are fast enough (<200ms total) to not require separate caching.

---

## 8. Dependency graph and the confidence model

#### Construction

Built by the analyzer from the `packages` field of `ScanResult`. Not built during the scan itself.

Uses `petgraph::DiGraph<String, DependencyEdge>`. Nodes are package names. Edges carry `DependencyEdge` (kind + confidence).

**Construction algorithm:**

```
for each Package in ScanResult.packages:
    add node(package.name) if not present
    for each dep_name in package.depends_on:
        add node(dep_name) if not present
        add edge(package.name → dep_name, Real, Confirmed)
    for each provided_name in package.provides:
        record alias: provided_name → package.name
```

Virtual packages (from `Provides`) are resolved via the alias map. When a package depends on a virtual name, the edge points to the real provider.

A `HashMap<String, NodeIndex>` maps package names to graph indices. This is rebuilt every time the graph is constructed (not serialized).

#### Queries

**Forward deps (what does X require):**
```
graph.neighbors_directed(node, Outgoing)
```

**Reverse deps (what requires X):**
```
graph.neighbors_directed(node, Incoming)
```

**Transitive reverse deps (full removal impact):**
DFS from node following Incoming edges. Collect all reachable nodes. Stop at `config.why.max_depth`.

**Orphan detection (from graph):**
A pacman package is an orphan candidate when:
- `install_reason == Dependency`
- incoming edge count == 0 (nothing requires it)

This replaces calling `pacman -Qtd` — the information is already in the graph.

#### Safe-to-remove heuristic

A package is labeled `likely safe` only when:
- `InstallReason::Dependency`
- reverse dep count == 0
- no `Confirmed` incoming edges

A package is `is a dependency` when:
- reverse dep count > 0

Otherwise: `unclear — check manually`.

#### Confidence propagation

- edges from pacman `Depends On` / `Required By` → `EdgeKind::Real`, `Confidence::Confirmed`
- edges from Flatpak app ID grouping → `EdgeKind::Inferred`, `Confidence::Inferred`
- any cross-source edge → `EdgeKind::Inferred`, `Confidence::Unknown`

The `why` verdict uses the lowest-confidence edge in the relevant path. If any edge is `Unknown`, the aggregate verdict cannot be better than `Unknown`.

---

Formal definition. Every piece of advisory output carries one of these labels.

| Label | Definition | Examples |
|---|---|---|
| `Confirmed` | Derived from authoritative source data with no inference | pacman dep edges, install reason from `pacman -Qi` |
| `Inferred` | Heuristic derivation, likely correct, basis is stated | reverse DNS overlap match, app ID prefix grouping |
| `Unknown` | Tool cannot determine from available data | cross-source relationships, display name matches |

#### Rules

1. Never promote a label: if an `Unknown` edge is in the path, the verdict is at best `Unknown`
2. Always show the label inline with the fact, not separately
3. `Confirmed` does not mean "safe to remove" — it means "this relationship is certain"
4. Verdicts combine confidence levels from multiple sources — label each component separately in the UI

---

## 9. Overlap detection

#### Input

- all `Package` entries where `source_id` is pacman
- all `Package` entries where `source_id` is flatpak (either installation)

#### Matching pipeline

For each Flatpak app, attempt matches in order. Use the first match found.

**Step 1: Known name map**

Load `overlap_map.toml` (bundled via `include_str!()`).

If the Flatpak app ID appears in this map and the corresponding pacman package is installed → match with `Confidence::Confirmed`, `MatchMethod::KnownMap`.

**Step 2: Reverse DNS suffix**

Extract the last component of the Flatpak app ID, lowercased:
- `org.mozilla.firefox` → `firefox`
- `com.visualstudio.code` → `code`
- `io.github.celluloid_player.Celluloid` → `celluloid`

If a pacman package with exactly that name exists → match with `Confidence::Inferred`, `MatchMethod::ReverseDnsSuffix`.

**Step 3: Display name match**

Fetch Flatpak appstream metadata. Extract display name. Lowercase, strip whitespace. Compare against pacman package names.

If match → `Confidence::Unknown`, `MatchMethod::DisplayNameMatch`.

#### False positive suppression

Do not match if:
- the Flatpak entry is a runtime (filtered out in Step 9.1)
- the package name appears in `config.overlap.ignore`
- the pacman name is in the generic blocklist: `base`, `linux`, `linux-headers`, `glibc`, `gcc`, `files`, `core`, `extra`, `man`, `lib`, `utils`

#### Primary install heuristic

1. If native has `InstallReason::Explicit` and Flatpak has `InstallReason::Unknown` → native is likely primary
2. If Flatpak profile path exists and is > 10MB → Flatpak is likely primary (user has data there)
3. Otherwise → `PrimaryHeuristic::Unknown`

Advisory only. Never act on heuristic without user confirmation.

#### Tradeoff model

For each overlap, show:

| Factor | Native | Flatpak |
|---|---|---|
| sandboxing | no | yes (portals) |
| system integration | full (dbus, theming, etc.) | partial (portal-gated) |
| update source | pacman (rolling) | Flatpak remote |
| profile location | `~/.config/`, `~/.local/share/` | `~/.var/app/<id>/` |
| file access | unrestricted | portal-gated |
| theming | system theme | may not follow system theme |

---

## 10. Providers — commands, parsing, and gotchas

#### Provider trait

```rust
/// Trait for command execution, injectable for testing.
pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput>;
}

pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

```

Each provider is a set of functions over a `CommandRunner` — scan installed,
scan updates, build the update argv. The update step's privilege is declared by
the planner on each step, never by the provider (§13, 2026-09-07).

`CommandRunner` is injected into providers. In production: calls the real binary. In tests: returns fixture data. This is the primary testing seam.

#### Pacman provider

**Binary:** `pacman`

**Installed packages (full metadata):**
```
pacman -Qi
```
Parse: multi-record output. Records separated by blank lines. Each record is `Key  : Value` pairs (note: two spaces before colon).

Fields extracted per record:

| Field | Maps to |
|---|---|
| `Name` | `Package.name` |
| `Version` | `Package.version` |
| `Description` | `Package.description` |
| `Installed Size` | `Package.size_bytes` (parse human-readable: "12.34 MiB") |
| `Install Reason` | `Package.install_reason` |
| `Depends On` | `Package.depends_on` (space-separated, strip version constraints) |
| `Required By` | `Package.required_by` (space-separated) |
| `Optional Deps` | `Package.optional_deps` |
| `Provides` | `Package.provides` (space-separated, strip version constraints) |
| `Groups` | informational, not stored in v0.x |

**Parsing edge cases:**
- `Depends On : None` → empty vec, not a package named "None"
- `Required By : None` → empty vec
- multiline `Description` — value continues on next line if next line starts with whitespace
- multiline `Optional Deps` — each optdep on its own line, indented
- version constraints in `Depends On` and `Provides` (e.g., `glibc>=2.38`) — strip the constraint, keep only the package name
- `Provides` can include virtual names (e.g., `sh` provided by `bash`)

**Update list:**
```
pacman -Qu
```
Parse: one line per update, format `<name> <current> -> <available>`.

**Cache size:**
```
du -sb /var/cache/pacman/pkg/
```
Parse: first whitespace-separated field is bytes.

**Update execution:** `pacman -Syu`, never with `--noconfirm` (§3).

**Error handling:**
- `pacman` not on PATH → `Source.available = false`, skip
- non-zero exit from scan commands → capture stderr, surface as provider error
- db lock (`/var/lib/pacman/db.lck` exists) → name what holds it before the update runs (see "pacman db lock detection" below)

#### Flatpak provider

**Binary:** `flatpak`

**Installed apps:**
```
flatpak list --app --columns=application,name,version,origin,installation,runtime,size,ref
```
Parse: tab-separated. `installation` is `user` or `system`.

**Installed runtimes (for unused runtime detection):**
```
flatpak list --runtime --columns=application,name,version,origin,installation,runtime,size,ref
```

**Update list:**
```
flatpak remote-ls --updates --columns=application,version,download-size,installed-size
```
Timeout: 10 seconds. If timeout: warn, use last cached update list if available.

**Unused runtimes:**
```
flatpak uninstall --unused --dry-run
```
Parse: list of runtimes that would be removed.

**Update execution:**
```
flatpak update --noninteractive
```
Flatpak's `--noninteractive` suppresses its own prompts. paclens handles confirmation before calling this.

**Profile path:**
```
~/.var/app/<application-id>/
```
Check for existence. If present, compute size with `du -sb`.

**Appstream metadata (for display name matching in overlap detection):**
```
flatpak info --show-metadata <application-id>
```
Output is GLib keyfile format. Parse the `[Application]` section for `name=` field.

**Error handling:**
- `flatpak` not on PATH → skip
- remote unreachable → show warning, continue with other data
- no apps installed → return empty vec, not an error

---

### Hard-won parsing notes

#### Parsing `pacman -Qi` output

This is the single most important parser. Get it right early.

The format is multi-record, one record per package, separated by blank lines. Each line is `Key  : Value` (two-space-colon pattern). Edge cases:

- **Multiline values:** `Description`, `Optional Deps`, and sometimes `Licenses` can span multiple lines. Continuation lines start with whitespace. Your parser must handle this: if a line starts with whitespace and the previous line had a key, append it to the previous value.

- **"None" sentinel:** `Depends On : None`, `Required By : None`, `Optional Deps : None` — these mean "empty," not a package named "None". Check for this explicitly.

- **Version constraints:** `Depends On` and `Provides` may include version constraints like `glibc>=2.38` or `sh=5.2`. Strip the operator and version, keep only the package name.

- **Optional deps format:** each optional dep is on its own line, indented, format: `package-name: description [installed]`. Parse the package name only. The `[installed]` suffix is informational.

- **Virtual packages:** a package's `Provides` field lists virtual names it satisfies. When building the dep graph, if package A depends on virtual name V, and package B provides V, the edge should be A → B. Build an alias map: `HashMap<String, String>` mapping virtual names to real package names.

- **Package groups:** the `Groups` field lists groups the package belongs to (e.g., `base-devel`). Informational only in v0.x — do not confuse with dependencies.

- **Installed Size parsing:** format is human-readable: "12.34 MiB", "956.00 KiB", "1.23 GiB". Parse into bytes. Handle all three units.

Write a fixture file for each edge case and test the parser against it.

#### Flatpak column parsing

Always request explicit columns with `--columns=`. Never parse positional output — Flatpak's default column order changes between versions.

The output is tab-separated when `--columns` is used. Handle:
- missing fields (tab-tab with nothing between)
- apps with no version set (version field is empty)
- apps installed in both user and system scope (appear as separate rows)

`flatpak info --show-metadata <app-id>` returns GLib keyfile format (INI-like). It is NOT TOML or JSON. The `[Application]` section has `name=` for the display name. Parse with a simple line-by-line approach: find `[Application]` header, then scan for `name=` key. Do not use a TOML parser on this — it will fail.

`flatpak remote-ls --updates` can be slow if remotes are unreachable. Always time it out, log a warning, and fall back to the cached update list. Never block the UI waiting for a remote.

> **Superseded (2026-07-12).** The timeout is not `tokio::time::timeout` — `SystemCommandRunner` is sync. It spawns with piped stdio, drains on threads, and polls `try_wait`, killing past `scan.provider_timeout_secs`. It applies to *every* provider command, not just `remote-ls`. See §7.

#### Dep graph from `pacman -Qi` (not pactree)

Do NOT call `pactree -r <pkg>` for every installed package. On a typical Arch system (~1500-2500 packages), that would mean ~2000 subprocess calls — unusable.

Instead, build the entire graph from one `pacman -Qi` call:

```
pacman -Qi    →    parse all packages
                   for each package:
                     Depends On  →  forward edges (this requires that)
                     Required By →  reverse edges (that requires this)
```

This gives you the complete dep graph from a single command. All graph queries (forward, reverse, transitive) then run in-memory on the `petgraph` structure. No further subprocess calls needed.

`pactree` is not a dependency of paclens.

#### petgraph practical notes

petgraph uses `NodeIndex` (integer) internally. You need a lookup map:

```rust
struct DepGraph {
    graph: DiGraph<String, DependencyEdge>,
    index: HashMap<String, NodeIndex>,
}

impl DepGraph {
    fn get_or_insert(&mut self, name: &str) -> NodeIndex {
        if let Some(&idx) = self.index.get(name) {
            idx
        } else {
            let idx = self.graph.add_node(name.to_string());
            self.index.insert(name.to_string(), idx);
            idx
        }
    }
}
```

The graph is not serialized to cache. It is rebuilt from `Package.depends_on` / `required_by` data on every load. This is fast (<100ms for 2000+ packages) and avoids versioning headaches with petgraph's internal representation.

#### Atomic cache writes

```rust
let tmp = cache_path.with_extension("toml.tmp");
std::fs::write(&tmp, &serialized)?;
std::fs::rename(&tmp, &cache_path)?;
```

`rename` is atomic on Linux when source and target are on the same filesystem (guaranteed since both are in `~/.cache/paclens/`). If the process dies during `write`, only the `.tmp` file is corrupted — the real cache is untouched.

At startup, clean up any stale `.tmp` files:
```rust
if tmp.exists() {
    let _ = std::fs::remove_file(&tmp);
}
```

#### Overlap false positives

The reverse DNS heuristic will produce false positives. Known patterns:

**Generic names that match unrelated pacman packages:**
- `io.elementary.files` → `files` — could match anything named `files`
- `org.gnome.Shell.Extensions.GSConnect` → `gsconnect` — only if a pacman package with that exact name exists

**Mitigation:** maintain a blocklist of generic pacman names that should never appear as overlap targets: `base`, `linux`, `files`, `core`, `extra`, `lib`, `utils`, `man`, `docs`. Ship this in the binary, not in config.

**General rule:** a missed overlap (false negative) is better than a wrong match (false positive). Start conservative. Expand the known map over time based on user reports.

#### Flatpak profile paths

Flatpak apps use `~/.var/app/<application-id>/` but the internal structure varies:

```
~/.var/app/org.mozilla.firefox/
├── .mozilla/        # Firefox profile
├── cache/           # XDG cache
├── config/          # XDG config
└── data/            # XDG data
```

Some apps put everything in `data/`, some split across all three, some use custom paths inside the app dir.

For the overlap report, just compute total size:
```
du -sb ~/.var/app/<id>/
```

Do not try to parse the internal layout in v0.x. That complexity belongs in the migration engine (v0.5+).

#### pacman db lock detection

Before a plan with a step that takes the lock runs — `paclens update`, before
its `sudo -v`, and the TUI's `u` — paclens checks `/var/lib/pacman/db.lck` live
(`scanner::probe_db_lock`) and the analyzer (`analyzer::dblock`) says what
holds it. A step declares that it takes the lock (`ActionStep::pacman_db`:
pacman, and the AUR helper for its `pacman -U`); a plan without one runs.
`status` shows the same sentence; the dashboard keeps it on its bottom border
and reads `plan  blocked by pacman db`. Each tick costs one stat (two while a
holder is named): a lock that appears is probed, the row clears when the lock
goes, and re-probes when the named holder exits. Another user's `fd` directory
is unreadable by design, so a root pacman is named by its process name, not its
descriptor. Only ENOENT means gone; any other failed stat stays a look
that did not happen. It is never part of a scan: a lock lasts
seconds, a cached scan up to an hour.

| evidence | answer |
|---|---|
| a readable fd on the lock (only for the caller's own processes, so in practice when paclens runs as root) | held by *name* (pid) — `Confirmed` |
| a running pacman / pacman-static | likely held by *name* (pid) — `Inferred` |
| only pamac-daemon / packagekitd (they idle) | *name* may hold it, or it is stale — `Inferred` |
| nothing found, every process seen | likely stale; the `rm` as text, behind "none running?" |
| `/proc` hidden (`hidepid`), paclens in a container (not the host's pid namespace), a read of it failed, or the lock cannot be stat'ed | lock unclear, holder not identified — no `rm` suggested |

paclens never removes the lock. `paclens pacman <args>` is not gated — pacman's
read-only operations take no lock — so pacman reports a lock there itself. A
custom `DBPath` goes unseen the same way (§13, 2026-11-05).

---

### AUR packages

Do not write the PKGBUILD until v0.2.0 is stable.

When you do:
- `cargo build --release --locked` (requires `Cargo.lock` committed)
- the binary is `target/release/paclens` — install to `/usr/bin/paclens`
- `overlap_map.toml` is compiled into the binary via `include_str!()` — no runtime file needed
- `optdepends=('pacman-contrib: optional, not currently used')`
- license: pick before publishing (MIT or Apache-2.0 are standard for Rust tools)
- source: `git+https://github.com/plasmaDestroyer/paclens.git`

Register the name on crates.io before publishing to AUR — even with a `0.0.1` stub.

---

### Known fragile points

**pacman -Qi format.** Stable for years but no API contract. Test against fixtures. Run CI. When pacman updates, re-capture fixtures from a real system and verify.

**flatpak --columns output.** Supported but column names can change. Pin to the exact column names used in the spec. If Flatpak adds/removes a column name, the parser must handle it gracefully (skip unknown columns, warn on missing expected columns).

**sudo credential timeout.** Varies by system. `timestamp_timeout = 0` means every sudo call prompts. `NOPASSWD` means no prompt at all. Document both in README.

**TOML cache size.** For a system with ~2000 packages, the TOML cache is about 1 MB and reads in 8 ms (§13, 2026-12-24).

**Flatpak remote availability.** Campus networks, VPNs, and firewalls can block Flatpak remotes. Always timeout remote calls. Always fall back to cached data. Never block the UI on network.

---

## 11. Privilege, logging, and errors

#### Principle

paclens runs as the user. It only escalates privileges when executing a pacman update. It never stores credentials. It never runs a background privileged process.

#### Escalation mechanism

Every step runs in a real terminal — the CLI's own, or the TUI's pty
console — so sudo, doas, pkexec, pacman and the AUR helper prompt exactly as
in a shell. One `sudo -v` before the first step covers the run (§13,
2026-09-21), including the live pacman step (§13, 2026-11-05).
The TUI forwards individual keys to the pty without assembling a password.
Only the initial sudo validation with echo off can open the dashboard
password field (§13, 2026-12-25).

#### Flatpak

User-scope Flatpak updates: no sudo needed. System-scope: needs sudo (same escalation model). Scope detected from `installation` column.

#### Detecting privilege tool

Check in order: `sudo`, `doas`, `pkexec`. Use the first one found. If none available: show error, do not proceed with privileged operations.

#### What paclens never does

- caches sudo credentials between sessions
- stores passwords
- runs as a daemon with elevated privileges
- uses setuid or capabilities

---

#### Location

```
~/.local/share/paclens/logs/paclens-YYYY-MM-DD-HHMMSS.log
```

Timestamp in filename prevents collisions if run multiple times per day.

#### Log levels

| Level | When used |
|---|---|
| ERROR | unrecoverable errors, provider failures |
| WARN | recoverable issues, unexpected output, heuristic fallbacks |
| INFO | scan start/end, update execution, key events |
| DEBUG | raw command output, parse steps, cache operations |

Controlled by `config.general.log_level` or `--debug` flag (`--debug` sets DEBUG).

#### Rotation

Keep `config.general.log_keep_count` most recent files (default: 10). Delete older on startup.

#### Update log format

```
[2026-05-20T14:32:11Z INFO] update session started
[2026-05-20T14:32:11Z INFO] sources: [pacman, flatpak · user]
[2026-05-20T14:32:11Z INFO] pacman: running update (19 packages)
[2026-05-20T14:33:02Z INFO] pacman: completed, exit 0
[2026-05-20T14:33:02Z INFO] flatpak · user: running update (3 apps)
[2026-05-20T14:33:15Z INFO] flatpak · user: completed, exit 0
[2026-05-20T14:33:15Z INFO] update session complete: all sources succeeded
```

---

#### Rules

- no `unwrap()` or `expect()` in production paths — `#![deny(clippy::unwrap_used)]`
- `anyhow::Result` for fallible functions, `thiserror` for provider-specific error types
- every user-visible error has a human-readable message and a "what happens next" line
- every error logged at appropriate level
- provider errors are isolated: one failure does not abort others

#### User-visible error format

```
error: pacman scan failed
  pacman exited with code 1
  stderr: error: could not open database
  → paclens will continue without pacman data
```

#### Recovery table

| Error | Recovery |
|---|---|
| provider binary not found | hide empty rows unless explicitly requested, retain inventories and errors |
| provider exits non-zero | show error inline, continue with others |
| pacman db locked | name the holder, or say likely stale; start no plan that takes the lock |
| cache write fails | log error, use in-memory data for session |
| cache schema mismatch | delete cache, re-scan, log warning |
| config parse error | abort with error pointing to file |
| sudo/doas not available | show error, skip privileged operations |
| Flatpak remote unreachable | show warning, use cached data if available |
| provider timeout (>10s) | kill child process, show timeout error, continue |

---

## 12. Testing

#### Unit tests

Every parser must have unit tests against real command output fixtures stored in `tests/fixtures/`.

Required coverage:
- `providers::pacman` — `pacman -Qi` parse (normal, multiline description, optional deps, virtual packages, "None" fields)
- `providers::pacman` — `pacman -Qu` parse
- `providers::flatpak` — `flatpak list` parse (app and runtime)
- `providers::flatpak` — `flatpak remote-ls --updates` parse
- `scanner::cache` — write, read, version mismatch, age invalidation, pacman-db-mtime invalidation
- `analyzer::dep_graph` — construction, forward deps, reverse deps, transitive lookup, empty graph, virtual package resolution
- `analyzer::overlap` — known map match, reverse DNS, display name, false positive rejection, blocklist
- `analyzer::why` — safe verdict, dependency verdict, unclear verdict, virtual package handling

#### Integration tests

Fixture runners exercise the scan, cache and analyzer. CLI tests run the
binary with isolated XDG directories. PTY tests use stand-in tools to check
input routing, confirmation and recovery. Rendering tests use test buffers.

#### Not tested in CI

- visual checks in real terminal emulators
- actual pacman/Flatpak execution (requires real system)
- real sudo authentication

#### CI pipeline

GitHub Actions. Stable Rust only.

```
cargo fmt --check
cargo clippy -- -D warnings -D clippy::unwrap_used
cargo test
cargo build --release
```

---

#### Fixture structure

```
tests/
  fixtures/
    pacman/
      qi_firefox.txt          single package, explicit install
      qi_dep_package.txt      single package, installed as dependency
      qi_virtual_provider.txt package with Provides field
      qi_multiline_desc.txt   package with multiline Description
      qi_optional_deps.txt    package with Optional Deps (multi-line)
      qi_none_fields.txt      package with "None" in Depends On / Required By
      qi_small_system.txt     full pacman -Qi output for 20-package test system
      qu_sample.txt           pacman -Qu output with 5 updates
      qu_empty.txt            pacman -Qu with no updates (empty output)
    flatpak/
      list_apps.txt           flatpak list --app output, 10 apps
      list_runtimes.txt       flatpak list --runtime output
      remote_ls_updates.txt   flatpak remote-ls --updates output
      info_metadata.txt       flatpak info --show-metadata output (keyfile format)
    overlap/
      overlap_map.toml        the bundled map (same as production)
```

Capture these from a real Arch system. They are the ground truth.

#### Injectable CommandRunner

Providers accept a `CommandRunner` trait. In tests, inject a mock that returns fixture content:

```rust
struct MockRunner {
    responses: HashMap<String, CommandOutput>,
}

impl CommandRunner for MockRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        let key = format!("{} {}", program, args.join(" "));
        self.responses.get(&key)
            .cloned()
            .ok_or_else(|| anyhow!("no mock for: {}", key))
    }
}
```

This is the primary testing seam. Every provider test uses this pattern.

---

## 13. Decisions log

Append-only, dated, newest last. Nothing here is edited after the fact — a
decision that was later reversed gets a new entry saying so, not a rewrite.

```
YYYY-MM-DD | decision
           | reasoning

YYYY-MM-DD | dep graph built from pacman -Qi, not pactree
           | pactree per-package is O(n) subprocess calls, unusable on large systems.
           | pacman -Qi gives Depends On and Required By in one call.

YYYY-MM-DD | TOML for cache format
           | human-readable, debuggable, good enough performance for <5MB.
           | bincode/msgpack if profiling shows >500ms read/write.

YYYY-MM-DD | overlap_map.toml bundled, not fetched remotely
           | no network dependency at startup, simpler, user-extensible via config.

YYYY-MM-DD | TUI suspend for sudo, not output piping
           | sudo writes to /dev/tty directly, cannot be captured.
           | LeaveAlternateScreen/EnterAlternateScreen is reliable.

YYYY-MM-DD | no --noconfirm for pacman
           | suppresses conflict resolution prompts, too dangerous.
           | let user interact with pacman directly in raw terminal.

2026-06-13 | why verdict: zero reverse deps ⇒ likely safe, any install reason
           | spec §7.3 (dependency-only) conflicts with §11.4's canonical
           | example (explicit leaf = likely safe). §11.4 wins; unknown
           | install reason stays `unclear [unknown]`, never guessed.

2026-06-13 | dashboard enrichment deferred (user request 2026-06-12)
           | homescreen should eventually carry much more: storage breakdown,
           | orphan/overlap counts (spec §10.3). Design pass before v0.1.0.
           | → delivered 2026-07-05 as the v0.1.1 quadrant dashboard.

2026-07-05 | pacman updates via checkupdates, -Qu only as fallback
           | pacman -Qu compares against the local sync DB, which is stale
           | unless the user recently ran pacman -Sy — it silently reports
           | zero pending updates. checkupdates (pacman-contrib) syncs a
           | temp DB copy and is accurate. Source.accurate_updates records
           | which path ran (spec §4.2 deviation); the UI hints when stale.

2026-07-05 | flatpak runtimes are first-class packages
           | flatpak update updates runtimes (platforms, GL drivers, themes),
           | so they count as installed and as update targets. Package.runtime
           | flags them (spec §4.3 deviation); overlap matching excludes them
           | (spec §9.3). SCHEMA_VERSION bumped to 2 for both new fields.

2026-07-05 | scan lanes on scoped threads (spec Q5 resolved)
           | pacman, flatpak, and du run concurrently; wall time is the
           | slowest lane. std::thread::scope, no tokio needed in the scanner.

2026-07-06 | inline execution console replaces TUI suspend (user request)
           | update output streams into the update window via piped stdio;
           | typed keys forward to the child's stdin (sudo -S password,
           | pacman prompts). Deviates from spec §13.2 suspend flow for the
           | sudo/no-tool cases; doas/pkexec keep the suspend path (they
           | cannot read a piped stdin). Password is forwarded, never echoed,
           | never stored (§13.5 holds). L opens the update log inline too.
           | Ceiling: no cancel mid-run, no backspace in blind input; a pty
           | (portable-pty) is the upgrade path if prompts misbehave.

2026-07-06 | why pane follows the cursor instead of arrow-scrolling
           | roadmap v0.1.2 says "panel navigable with arrow keys"; we keep
           | arrows on the package list (the pane live-follows the cursor)
           | and cap the chain tree to fit with "… n more" — better UX than
           | a focus switch. W stays on the package list; the update screen
           | has no per-package cursor to hang it on.

2026-07-07 | dep graph stays rebuilt-on-load, NOT serialized (v0.1.3)
           | roadmap v0.1.3 says "graph cache (serialized petgraph)"; the
           | standing v0.0.3 decision wins: serializing petgraph couples the
           | cache to petgraph's internals, and a rebuild from the cached
           | ScanResult is <100ms on a full system. Deviation, not drift.

2026-07-07 | flatpak enters the graph as app → runtime Inferred edges
           | flatpak list's runtime column is authoritative for "app uses
           | runtime", but the grouping relation (spec §7.4) is our
           | derivation — every such edge is EdgeKind::Inferred with
           | Confidence::Inferred, and the why verdict wears the worst edge
           | label. Runtimes stay out of orphans() (pacman-only concept).

2026-07-07 | WhyReport unified across sources (v0.1.3)
           | the Flatpak variant died; every found package gets the full
           | WhyDetail with source_id + runtime flag. Verdicts: flatpak app
           | leaf = likely safe [confirmed] (self-contained), used runtime =
           | is a dependency [inferred], unused runtime = likely safe
           | [inferred] (absence of inferred edges is itself inferred). The
           | Unknown-install-reason ⇒ Unclear rule is pacman-only — flatpaks
           | always scan with an Unknown reason and the graph decides.

2026-07-08 | exec console is a real pty (exact passthrough; user request)
           | portable-pty + vt100: the child sees a genuine terminal, so
           | sudo/doas/pkexec/pacman prompt, color and redraw natively; every
           | key (Ctrl-C included) passes through to the child. Replaces the
           | piped-stdio console AND the doas/pkexec suspend path. Logs keep
           | commands + exit codes only — the byte stream is terminal noise.
           | Ceiling: pty size fixed at spawn (no mid-run resize).

2026-07-08 | in-TUI confirm modal removed (user decision)
           | the update screen already shows the plan and exact commands, and
           | pacman/sudo ask their own questions in the pty — a second modal
           | was double-confirmation. Enter on the plan view runs. P1/P4
           | still hold: explain-then-confirm happens on the plan screen plus
           | the tool's own prompt. The CLI keeps its y/N prompt.

2026-07-08 | console dismissal returns to the dashboard (user decision)
           | the result view died with the modal: any key after "done" lands
           | on a refreshing dashboard with a one-line summary flash riding
           | the bottom border (L there opens the full log inline).

2026-07-08 | update screen lists only sources that have updates
           | a clean source has nothing to toggle or run — showing it was
           | noise (user decision; dashboard sources pane still shows all).

2026-07-11 | update screen deleted — the dashboard IS the plan view
           | after the pty console the screen only owned toggles + run, and
           | the dashboard already showed everything else. Space toggles the
           | selected source ([✓]/[ ]/dim dash column), u runs the plan in
           | the console, the system pane shows "plan · N packages / M
           | sources" (P1 stays visible), and the console/log viewer became
           | screen-independent overlays. Enter still opens the package
           | list. Spec §10.2's separate update screen is superseded.

2026-07-11 | package-list sort modes ride a header-row model
           | s cycles updates-first → reason → name → size. pkg_rows()
           | interleaves dim non-selectable group headers; the cursor stays
           | in package space and pkg_row_index() maps it to table rows, so
           | the scrolloff margin math runs in row space. Updates-first
           | drops its headers when nothing is pending; flatpak
           | Unknown-reason packages group as "apps"; fuzzy filter overrides
           | any sort, headerless. Sort persists for the session.

2026-07-11 | flatpak profile sizes measured by the scanner (v0.1.4)
           | ScanResult.flatpak_profile_sizes (SCHEMA_VERSION 3): the
           | flatpak lane runs du -sb on ~/.var/app/<id> per app; missing
           | dirs are absent. The analyzer stays pure — it only reads the
           | map and string-builds the display path. Spec §9.4 heuristic 2
           | (>10 MiB profile ⇒ flatpak likely primary) went live with it;
           | rule 1 (explicit native) still outranks it per spec order.

2026-07-11 | overlap screen layout: list on top, tradeoff pane below
           | the §9.5 table is wide (factor/native/flatpak columns), so a
           | bottom pane fits it better than a why-style side pane. o (not
           | just spec's O) opens it from the dashboard. Advisory only —
           | no action keys in v0.1.4 by design.

2026-07-11 | cleanup data comes from the graph, not new subprocess calls
           | (v0.1.5) orphans = DepGraph::orphans (no pacman -Qtd); unused
           | runtimes = runtime packages with no reverse deps over the
           | v0.1.3 app→runtime edges — name-level, conservative. Flatpak
           | sizes ride the list's size column (decimal g_format_size
           | units; SCHEMA_VERSION 4). CacheSizes.flatpak_unused_* stays
           | None — the analyzer/App derives those live instead of the
           | scanner caching a graph-derived number (one source of truth).

2026-07-11 | cleanup screen: why-before-suggestion, commands as text
           | Enter swaps the cache pane for the selected orphan's why
           | report (roadmap rule). Suggestions are copiable text
           | (paccache -rk2, flatpak uninstall --unused, pacman -Rns with
           | real names) — no action keys until the v0.5 trust ladder.

2026-07-12 | provider timeout implemented in SystemCommandRunner (v0.2.0)
           | spec §2.2 wanted a tokio timeout on remote-ls; the runner is
           | sync, so it spawns with piped stdio, drains on threads, polls
           | try_wait and kills past config scan.provider_timeout_secs
           | (0 = off). Applies to every provider command, not just
           | remote-ls — any hung binary dies, not just flatpak's.

2026-07-12 | v0.2.0 audit outcomes
           | cache invalidation already watched /var/lib/pacman/local mtime
           | (shipped v0.0.3, roadmap item was pre-satisfied). Config knobs
           | min_confidence (TUI), orphan_ignore and provider_timeout_secs
           | were schema-only — now consumed. Cargo version finally bumped
           | 0.0.1 → 0.2.0. PKGBUILD lives in packaging/ — AUR publish and
           | crates.io name registration are human steps. The two-week
           | daily-driver promotion criterion is the user's clock, not ours.

2026-07-12 | AUR = the libalpm split, not a second pacman scan (v0.3)
           | foreign packages already carry full pacman -Qi metadata; the
           | scanner just relabels them (pacman -Qm names → source_id aur,
           | works without paru; SCHEMA_VERSION 5). paru only does what
           | pacman can't: update detection (-Qua, exit 1 = none, same line
           | format as -Qu → shared parse_updates_as) and the update step
           | (paru -Sua). The graph/why/overlap treat aur as alpm (is_alpm):
           | Real/Confirmed edges, real install reasons, native side of
           | overlaps, orphan candidates.
           |
           | > **Narrowed (2026-09-05).** Foreign is not the same as from
           | > the AUR — see the 2026-09-05 entry below.
           | > **Superseded (2026-12-11).** The helper now runs `-Syu`; see the 2026-12-11 entry below.

2026-07-12 | paru is never run under sudo
           | it builds as the user and self-elevates for the install step —
           | needs_privilege() excludes aur; the pty console handles paru's
           | own sudo prompt. The aur source shows "not found" without paru
           | even though its packages still list (update path unavailable).

2026-07-12 | -git detection = paru --devel, not our own ls-remote
           | roadmap wanted upstream-HEAD comparison for VCS packages; paru
           | already implements it. config scan.aur_devel (default false —
           | slow) forwards the flag; the why caveat points at the knob.

2026-07-14 | cleanup screen must show reclaimable, not just total (v0.5 req)
           | field finding: 11 GB pacman cache, but paccache -dk2 reclaims
           | 0 bytes — the bulk is the *current* version of every installed
           | package (the downgrade safety net), which paccache never touches.
           | Showing "11 GB · run paccache -rk2" implies the total is
           | cleanable. Fix when cleanup grows: parse paccache -d dry-run
           | output for the honest reclaimable number, show both.
           | → delivered 2026-07-17.

2026-07-14 | AUR build cache belongs on the cleanup screen (v0.5 req)
           | ~/.cache/paru was 9 GB on the reference system and paclens
           | doesn't surface it. Suggest `paru -Sc --aur` (clone dir only).
           | → delivered 2026-07-17.

2026-07-14 | cleanup execution: paccache + paru -Sc --aur, never pacman -Sc
           | pacman >=7's sandboxed downloader (DownloadUser=alpm) leaves
           | download-* partials owned by the alpm user; pacman -Sc (and so
           | paru -Sc) errors trying to remove them. paccache only globs
           | *.pkg.tar* — immune. paru -Sc --aur skips the pacman cache
           | entirely. Leftover download-* partials: detect and report with
           | a suggested sudo rm, never auto-remove.

2026-07-14 | migration probe: scanner asks the pure analyzer what to measure
           | (v0.4) the profile-dir list depends on overlap matching, so the
           | scanner runs detect_overlaps + migrate::probe_paths on the
           | just-assembled scan and du -sb's the results into
           | ScanResult.profile_dir_sizes (schema v6). The purity contract
           | holds: the analyzer never touches disk; the scanner never
           | decides which paths matter. Overlaps still recompute on load.

2026-07-14 | flatpak counterpart paths derive from the sandbox HOME convention
           | (v0.4) Flatpak sets the XDG vars inside ~/.var/app/<id>, so
           | ~/.config/X ↔ <sandbox>/config/X, ~/.local/share/X ↔ data/X,
           | ~/.cache/X ↔ cache/X, and any other dotdir (~/.mozilla) keeps
           | its name under the sandbox HOME. Apps that ignore XDG inside
           | the sandbox exist; the probe's existence data plus the
           | "advisory — verify" warning carry that risk honestly.

2026-07-14 | migration report defaults toward the likely-primary side
           | (v0.4, user choice) consolidate into where the data already
           | is; d/--to flips. Unknown primary defaults to native → flatpak
           | with an explicit "primary side unclear" warning — never a
           | silent guess. Rows appear only when at least one side exists;
           | cache rows always advise "skip — regenerates".

2026-07-17 | the migration copy plan never contains an rm (v0.5)
           | plan_migration only ever mkdirs and cp -aT: existing targets
           | are staged into a timestamped backup dir first, then each
           | actionable pair is copied. Source data is never deleted, so
           | rollback stays possible — rollback_lines renders the restore
           | commands from the same pair indices. Roadmap v0.5's "never
           | delete source data automatically" is therefore structural, not
           | a rule the executor has to remember. Cache pairs and empty
           | sources are skipped outright.

2026-07-17 | ActionKind::Migrate is never privileged; Remove follows the source
           | profile data under ~ is user-owned even when the app is a
           | system-scope flatpak, so the copy always runs unprivileged.
           | Only the removal plan escalates: sudo pacman -Rns for the
           | native side (pacman removes AUR packages too), flatpak
           | uninstall --user/--system for the flatpak side. cp -aT, not
           | cp -a — plain cp -a nests into an existing target directory.

2026-07-17 | removal is armed by a clean copy, never offered alongside it
           | (v0.5, user decision) x runs the copy plan in the console; only
           | a zero-exit run arms R, and the pane then reads "launch <app>
           | and verify, then R removes the source". esc or moving the
           | cursor disarms and names the backup dir. A failed copy never
           | arms removal. The CLI has the same shape: --run prints the
           | exact commands, asks y/N, copies, prints the rollback block,
           | then asks a second y/N for the removal after telling the user
           | to verify. This is roadmap v0.5's "install target first, verify
           | it launches, then offer to remove source" — the install step is
           | moot because an overlap means both sides are already installed.

2026-07-17 | cleanup shows reclaimable next to the total (v0.5; req 2026-07-14)
           | the scanner runs the matching paccache -dk2 dry run and parses
           | its figure into CacheSizes.pacman_cache_reclaimable_bytes
           | (SCHEMA_VERSION 7), so the pane reads "11 GiB (0 B
           | reclaimable)" instead of implying the total is cleanable. The
           | paccache suggestion hides itself when it would free nothing.
           | ~/.cache/paru gets its own row with paru -Sc --aur (clone dir
           | only); pacman -Sc is still never suggested (2026-07-14
           | sandboxed-download partials decision).

2026-08-23 | tokio dropped — it was never used (v0.5.0)
           | the dependency survived from the spec-era design (tokio::join!
           | lanes, tokio::select! event loop, tokio::process streaming) but
           | every one of those was superseded: scan lanes went to
           | std::thread::scope (2026-07-05), the provider timeout to a sync
           | runner (2026-07-12), and execution to a pty (2026-07-08). Zero
           | async fn, zero .await, zero tokio references in src/ or tests/;
           | nothing else pulled it in. Removing it drops tokio, tokio-macros
           | and bytes from the lock. Do not reintroduce without a concrete
           | need — the codebase is deliberately sync.

2026-08-24 | enter runs the update; the package list moves to i (user decision)
           | **Reversed 2026-09-08 — see below.** Kept for the reasoning.
           | updating is what you open paclens to do, so it belongs on the
           | most default key. enter was drilling into the selected source's
           | package list — an inspection detour — while the primary action
           | sat on u. Swapped: enter executes the plan (u kept as an alias
           | so muscle memory and the docs' older wording still work), and
           | the package list moved to i for "info". d was the other
           | candidate and was rejected: in a package tool d reads as
           | "delete", and paclens should never put a destructive-sounding
           | key on a purely inspective action. P1/P4 are untouched — the
           | dashboard still shows the whole plan before enter runs it, and
           | an empty plan still just flashes "you're up to date".

2026-08-24 | key hints wrap to the pane and drop by rank, never clip
           | the keys pane rendered three hardcoded rows, so anything wider
           | than the pane was truncated mid-word — "r refr", "q qui". The
           | rows are now computed: hints carry a display order and a drop
           | rank, wrap_hints packs them into the width the pane actually
           | has, and fit_hints drops the lowest-ranked hint and re-wraps
           | until they fit the available rows. Display order is independent
           | of rank, so a narrow pane reads like a wide one with fewer
           | entries rather than a reshuffled one. enter update is rank 0 and
           | never drops; q quit is rank 1 (a user who cannot find the exit
           | is stuck); L log drops first. Both dashboard layouts share the
           | list — the flat one just passes max_rows = 1. Also added
           | Glyphs::left/right: the pane-focus hint hardcoded ←/→ even in
           | the ASCII path, which is exactly the tofu the no-color glyph
           | set exists to prevent.

2026-08-24 | roadmap.md retired; GitHub issues are the only plan
           | every forward-looking item in it now has an issue (#1-#45),
           | including the ones that had quietly never shipped: the ? help
           | overlay from the v0.1.6 polish pass, interactive cleanup, the
           | app-grouping database, the plugin-system question, and the AUR
           | and crates.io publishing steps outstanding since v0.2.0. What
           | the file uniquely held was history — per-milestone deliverables
           | and done-when criteria — and that is summarized in CLAUDE.md's
           | shipped table and preserved in git. Two planning surfaces is
           | how this one went stale: it still described v0.3-v0.5 as
           | uncommitted months after they shipped. Source comments that
           | cite "roadmap vX.Y" stay as provenance — they resolve against
           | the shipped table. Do not recreate the file.

2026-08-25 | design.md is one document on purpose — do not split it by length
           | spec.md and dev-notes.md did not fail because there were two of
           | them. They failed because neither said which won when they
           | disagreed, and because the habit was to mark a stale section
           | "superseded" and leave it — which grows a document while
           | shrinking how much of it is true. Merging fixed both: one file,
           | stated precedence over CLAUDE.md, the README and every code
           | comment, and ~650 lines deleted outright rather than annotated.
           | The rule that replaces "keep docs small": split by whether the
           | content can drift, never by how long the file is. §1-12 describe
           | the current state and can go stale, so they live together under
           | one precedence rule. §13 is append-only and dated and therefore
           | cannot drift — which makes it safe to keep here, not a reason to
           | move it out. Splitting for volume is how the last arrangement
           | happened.

2026-08-25 | pacman-contrib is a hard dependency; the AUR helper is not
           | (user decision) these look like the same question and are not.
           | pacman-contrib has no alternative and nothing to choose between:
           | checkupdates is what makes an update count accurate instead of a
           | reading of a possibly-stale local sync db, and paccache is what
           | makes the reclaimable figure honest. Both are promises §3 makes
           | about paclens's numbers, so shipping a default install that
           | cannot keep them was the wrong trade — it is now in depends.
           | An AUR helper genuinely is a choice, and paclens is distributed
           | on the AUR, so every user already has one. Demanding a second
           | is rude and would exclude yay users outright. paru, yay and
           | pikaur are all supported, autodetected in that order, with a
           | config knob to pin one; none is required. The never-under-sudo
           | rule was reworded to cover all three — it was never really
           | paru-specific, every helper builds as the user and self-elevates
           | for the install step.

2026-08-24 | milestones renumbered; 0.3.0 is the first tagged release
           | the old scheme mixed granularities: 0.1.0-0.1.5 took a patch
           | bump per feature, then 0.2.0-0.5.0 took a whole minor each for
           | the same size of work, so the number said more about when a
           | milestone happened than how much it carried. The original
           | v0.0.1-v0.4.0 tags existed on the remote but were never
           | published to the AUR or crates.io, so nothing outside this
           | repo consumed them; they were deleted rather than left to
           | contradict the new numbering (user decision, since moving
           | published refs is otherwise off the table).
           | Regrouped into three capability blocks — 0.1.0 see,
           | 0.2.0 understand, 0.3.0 extend — which is chronological and
           | thematic at once. Going forward a minor is a capability you
           | can point at and a patch is fixes; unshipped work gets no
           | number at all, since pre-assigning them is what drifted last
           | time. Old labels in commits, decision entries above and source
           | comments are left alone as contemporaneous record; CLAUDE.md
           | carries the mapping forward.

2026-08-26 | releases are cut per capability, not per milestone (§14)
           | the renumbering above settled what a version means and left
           | open when one happens, and the obvious reading — a milestone
           | closes, a minor ships — is wrong for these milestones. They
           | were grouped by theme, so they are wildly uneven: Broader
           | sources is eighteen issues, Headless is five. Cutting on that
           | boundary means months between tags and a release nobody can
           | read the notes for. So a minor is cut per describable
           | capability instead, several to a milestone, and the milestone
           | keeps carrying membership and progress without ever carrying
           | a number. That preserves the thing the renumbering fixed: no
           | version is assigned before the work it names exists.
           | Publishing is ordered ahead of all of it, because until the
           | AUR package and the crates.io entry exist, every capability
           | added lands in front of the same zero users.

2026-09-04 | the package screen's pane is permanent; the description lives
           | in it, never in a column (#46, #55-#58)
           | DESCRIPTION shared the leftover width with NAME and lost:
           | ~29 columns against text that is usually 40-80, cut with no
           | sign anything was missing. No arrangement of columns fixes
           | that at a terminal's width — the text needs somewhere it can
           | wrap. The why pane already had one and sat closed by default,
           | so the two problems solved each other. The pane opens with
           | the screen and cannot be closed: a key that hides the only
           | place a package explains itself makes the screen worse, so W
           | is gone (superseding the 2026-07-06 entry above, which put it
           | there) and esc returns to the sources. It sits beside the
           | table where there is room and under it where there is not.
           | The DESCRIPTION column went with the closed state.
           | The width is decided once, by one function, for both the
           | split and the table: they used to work it out separately from
           | different numbers, which left a strip of columns drawn by
           | neither. Width the columns do not use goes to NAME, and the
           | reader moves the divider with [ and ].
           | Size is the default sort, with pending updates held above it
           | — the dashboard already answers "what is pending", so the
           | list opens on what is worth looking at instead. The accent
           | that marks a pending row follows the package now rather than
           | the sort that grouped it.
           | The filter searches description, version and source as well
           | as name, ranked field-before-score. Only the name stays
           | fuzzy: a subsequence match over a sentence hits nearly
           | anything, and the shared fields carry a minimum query length
           | because every pacman package has "pacman" in its source.

2026-09-05 | what needs attention after an upgrade, and what paclens may
           | not claim to know about it (#2, #3, #4, #24)
           | Three scanner lanes that read the system rather than a
           | package database, and each one is shaped by what it cannot
           | see honestly.
           | Reboot: /proc/sys/kernel/osrelease plus whether the running
           | release still has a modules dir; the analyzer decides. Which
           | kernel package to compare against comes from the release's
           | own flavour — the trailing segments that do not start with a
           | digit — so 7.2.2-1-cachyos asks about linux-cachyos and
           | 6.18.48-1-cachyos-lts about linux-cachyos-lts, which is the
           | case that matters when both are installed. A kernel it
           | cannot place says unknown; a scan that recorded none says
           | nothing at all, because that is a fact about the scan.
           | pacnew: Confirmed by construction, so nothing to label. Walk
           | the config dirs with std::fs, skip what is unreadable
           | (several dirs under /etc are root-only), list by the config
           | each sits next to. Advisory only: taking upstream's
           | pacman.conf would delete this machine's own repos, so there
           | is no safe automatic answer and the screen keeps no action
           | keys.
           | Services: measured against checkservices, which arch-update
           | shells out to. Its filter is the executable bit; ours was
           | the /usr prefix. Both are needed — 121 processes here hold
           | some deleted mapping, 3 hold an executable one, 2 hold an
           | executable one under /usr — and the report names the file,
           | which checkservices does not. Inferred, always. Only the
           | caller's own processes are visible without privilege and the
           | report says so; a session-critical unit is listed with what
           | it would cost but never suggested.
           | sudo: authenticate once before the first step and refresh
           | until the run ends (#24), off by default. The trade is that
           | anything running as this user can use sudo unprompted for
           | the duration, which is why it is opt-in and why the run owns
           | the loop. sudo only; doas and pkexec have no timestamp to
           | refresh and it no-ops rather than pretending.

2026-09-05 | foreign is not the same as from the AUR (#77)
           | The 2026-07-12 rule above reads "in no configured sync
           | database" as "from the AUR". That holds only while the repo
           | set never changes. Found on a CachyOS machine whose plain
           | [cachyos] repos had been removed from pacman.conf, leaving
           | the -v3 ones: 63 packages became foreign without ever having
           | touched the AUR, the aur row went from 23 installed to 91,
           | and packages that can never update again were presented as
           | healthy AUR ones. They are not in the AUR either, so paru
           | offered nothing wrong — the count lied and a dead end was
           | hidden.
           | The fix is to stop reading identity out of an absence.
           | makepkg signs nothing and claims nobody, so a locally built
           | package carries `Validated By: None` and `Packager: Unknown
           | Packager`, while anything a repository shipped is signed by
           | someone. Both are already in the -Qi output the scanner
           | parses. Only a package built here is relabelled aur; a
           | signed foreign package stays pacman's, which is what still
           | manages it.
           | The rest is a finding rather than a source: "N packages are
           | in no configured repository", grouped by who packaged them,
           | because "59 packaged by CachyOS" is an explanation where 59
           | names would be a list. Advisory only — the answer might be
           | to re-add a repo, or to remove the packages, and paclens
           | does not know which.
           | Ceiling: a user who both signs their own builds and sets
           | PACKAGER reads as "from a repo". The report names the
           | packager, so the misreading is visible rather than silent;
           | paru's clone directory is the upgrade path, though
           | `paru -Sc --aur` deletes those.

2026-09-07 | history in the TUI: a screen of its own, and a line in why
           | (#8)
           | why answered "what depends on this" and said nothing about
           | how long it had been there, which is half of deciding
           | whether a package is load-bearing or a leftover. The
           | one-line summary now sits under `reason:` on both surfaces.
           | It is omitted, never guessed: a log that cannot be read or
           | a tail that predates the package prints no line. The tail
           | can only mislead in one direction — the earliest event it
           | holds might be an upgrade rather than the install — and the
           | summary labels the event it actually saw, so a truncated
           | tail says "upgraded 2026-05-29" rather than inventing an
           | install date.
           | The TUI parses the log once per session and keeps it. The
           | why pane follows the cursor, and re-reading megabytes per
           | keystroke would be felt; the log only grows at the tail, so
           | a session-lifetime parse is as current as anything else on
           | screen. Both the pane and the history screen read that one
           | parse — the same "one source of truth" instinct as the scan
           | cache, applied to a file the cache deliberately does not
           | hold.
           | The screen itself is master-detail rather than the
           | drill-down the issue sketched: transactions left, the
           | selected one's packages right, ←/→ (or Enter) moving j/k
           | between them. It follows the cursor with no mode to be in,
           | which is what the package list and the cleanup screen
           | already do; a drill-down would have added a second list
           | state and another layer for Esc to unwind.
           | Detail rows group by kind, rarest first: removed,
           | downgraded, reinstalled, installed, upgraded. A big upgrade
           | is three hundred `upgraded` lines and the removal being
           | hunted is not one of them — log order or A–Z would bury the
           | answer at row 301. The interrupted-run marker leads its row
           | for the same reason: the counts column truncates in a
           | narrow pane, and "did not complete" is the half worth
           | keeping.
           | Ceiling: 4 MiB of tail, re-read only on restart. A machine
           | that upgrades all day would eventually want a re-parse on
           | scan; nothing here has needed one.

2026-09-07 | history rows are runs, not alpm transactions (#8)
           | Reported the day the screen shipped: five AUR packages
           | upgraded in one action showed up as separate rows, and one
           | of them was missing entirely. The log agrees with both
           | halves. paru installs each package it builds with its own
           | `pacman --upgrade -- <file>`, so alpm opens a transaction
           | per package; that machine's 19:57 paru run wrote five of
           | them across six minutes. Nothing was misparsed — the screen
           | was answering "what did alpm do" where the reader asked
           | "what did I just upgrade".
           | Rows are now runs: consecutive transactions less than
           | fifteen minutes apart, measured end-to-start, presented as
           | one. The grouping is inferred — pacman logs no run boundary
           | — so it is never presented as fact: a grouped row says how
           | many transactions it holds, and a run is a *slice* of the
           | parsed list, so nothing is merged away. Fifteen minutes
           | covers an ordinary build; a longer one splits the run, and
           | the split is visible in the same count.
           | The missing package cannot be fixed here and the screen
           | should not pretend otherwise. A build that fails never
           | reaches alpm, so `/var/log/pacman.log` has no line for it —
           | not a failure line, not an attempt. Knowing what was tried
           | needs the helper's output, which paclens does not keep
           | (corrected 2026-11-20: this line said it already captured it;
           | it never did — see #79 below); cross-referencing is its own
           | feature, not a patch to this one.

2026-09-07 | what a source is, and what a screen may ask it (#10)
           | The prerequisite for every non-alpm source. The question
           | was posed as "how do we generalize the provider contract",
           | but reading the code first found something smaller and
           | worse: paclens had two vocabularies for one fact.
           | `SourceKind` is an enum, matched exhaustively in exactly one
           | place (the planner). `SourceId` is a string, and seven
           | production sites across five modules asked it questions by
           | prefix — `starts_with("flatpak")` in the analyzer, the CLI,
           | the TUI and the executor. Adding a source meant remembering
           | all seven. Nothing asked.
           | The one that mattered was `executor::needs_privilege`:
           | "privileged unless the id is flatpak-user or aur". Read the
           | default. Every source added without editing that line runs
           | under sudo — cargo, npm, pipx and rustup are all
           | unprivileged, and all four would have been root by default.
           | That is #77's bug class again: identity read out of a
           | string property, correct until the property moved.
           |
           | **A source is the tool responsible for keeping its packages
           | up to date.** flatpak installs it, flatpak updates it, so
           | flatpak is one source; pacman and paru are two tools and
           | stay two sources; cargo, npm, pipx, rustup and fwupd are one
           | each. That is also the user's own model of the machine,
           | which is the point — it is the answer to "who do I go to
           | when this needs updating".
           | It follows that `flatpak-user` and `flatpak-system` are not
           | two sources. Scope is a property of the *package* and
           | therefore of the *step*, not an identity. Source ids go
           | flat, and every prefix predicate becomes an equality.
           |
           | **Privilege is declared by the step, never inferred from a
           | name, and the default is unprivileged.** The planner already
           | computes it while building each step and used to throw it
           | away into one plan-level bool; it is kept on the step now. A
           | source that needs root has to say so, so the failure mode
           | of forgetting is a prompt that does not appear rather than a
           | command that runs as root.
           |
           | **What a screen may ask a source** is a fixed, small set,
           | one table keyed by the kind: does it have a dependency
           | graph, does it record an install reason, can it have
           | orphans, how is a package removed. Four, because four is
           | what the screens branch on today — `is_alpm` was standing in
           | for the first two and would have had to lie about cargo,
           | which has real versions and sizes but no reasons and no
           | dependents. A capability is added when a screen already asks
           | it, never in advance.
           |
           | **`why` degrades, it does not refuse.** An absent capability
           | removes a section; it never prints an empty one and never
           | fabricates the answer. This is what a Flatpak app already
           | gets — "self-contained", a removal hint, no chain — so a
           | cargo binary inherits a shape that exists and is tested.
           | Refusing was considered and rejected: the package is
           | installed, and the half paclens does know is still worth
           | printing.
           |
           | **`Package` stays one flat struct.** Source-specific fields
           | stay rare and optional, and the rule that keeps it honest is
           | that a field must be consumed by a screen that exists.
           | cargo, npm and pipx need no new field at all. A per-source
           | data enum was considered — it buys typed absence for four
           | fields and costs every consumer and fixture; a schemaless
           | extras map was rejected outright, since it trades the type
           | system for the ability to read a key nobody writes.
           | Schema bumps are the cheap part: the cache is discarded and
           | re-scanned.
           |
           | What this deliberately does not settle: parsing, update
           | detection, version comparability across sources, and
           | cross-source overlap (#18). Those stay per-source work, and
           | principle 6 still governs them.
           | Cost of being wrong: a capability that lies is worse than a
           | predicate that is narrow — `install_reason: true` on cargo
           | would print "installed as a dependency" about a thing with
           | no such concept, which is the confident wrong answer §3
           | forbids. Each capability carries a test asserting what the
           | report looks like when it is false.

2026-09-08 | enter never runs anything; `u` owns the update (user decision)
           | Reverses 2026-08-24. That entry argued the primary action
           | belongs on the most default key, which is true of a primary
           | action and wrong about this one: the most default key is the
           | one pressed by reflex, and on every other screen paclens
           | trained that reflex to mean "look closer". Overlaps opens the
           | migration report with Enter, cleanup the why pane, history the
           | package pane, the package list its why. The dashboard was the
           | single screen where the same reflex started a system upgrade.
           | Enter now opens the selected source's package list — the
           | meaning it carries everywhere else, and `i` stays as its
           | alias. `u` runs the plan and is the only key that does; it
           | takes the hint rank Enter held, so it is the last hint to drop
           | at any width.
           | P1/P4 are untouched: the dashboard still shows the whole plan
           | before anything runs. What changed is that the key which
           | changes the machine is now a key you have to mean.


2026-09-09 | the dashboard opens before the scan finishes (user decision)
           | The splash blocked every key for the length of the first scan —
           | 1.8s on this machine, the whole provider timeout when the
           | network is down — and paclens is a tool you open to look at
           | something.
           | The scan reports as it goes: its detected sources first, then
           | each lane as that lane's own commands return. A source carries
           | `last_scanned` only once *its* data has settled, which is what
           | the dashboard reads to decide whether a count is real. The
           | field already meant exactly that, so no new state was needed.
           | The ordering constraint worth recording: pacman's package list
           | is not final until `pacman -Qm` has landed as well as `-Qi`,
           | because relabelling moves locally built foreign packages to the
           | aur source (2026-09-05). Publishing pacman's count earlier would
           | include them and then correct downward. So the aur lane sends
           | two messages — the foreign list, which is local and immediate,
           | then the helper's `-Qua`, which is a network round trip — and
           | pacman's row lands on the first while the aur's waits for the
           | second.
           | `compose` builds every partial and the finished scan by the same
           | path, so the two can never disagree about how a package list is
           | assembled.
           | A count that has not arrived is not zero. Until a source
           | reports, its cell shows a number climbing toward the previous
           | scan's — the only figure available to aim at, since `pacman -Qi`
           | returns everything at once when the process exits and there is
           | nothing to sample while it runs. It never reaches the target, so
           | the real count always visibly replaces it, and it never stops:
           | the ramp is hyperbolic, ~90% at the time a lane usually takes
           | and still rising at eight times that, because a number that
           | parks looks like an answer and a hung provider should not. A
           | first run has nothing to climb toward and shows nothing.
           | The status column breathes while a row is out — a per-frame
           | interpolation from #ffb900 to #ffff00, red held at full so the
           | hue moves and the brightness does not. The rows colour
           | themselves rather than using ratatui's `row_highlight_style`,
           | which patches the whole row's area and would freeze the breath
           | under the cursor: the same style-patching trap as the group
           | headers (2026-08-24).
           | Keys follow what the data supports. History and the log viewer
           | work from the first frame — neither reads the scan. A source's
           | package list opens, and its row toggles, as soon as that source
           | reports. Updating, overlaps and cleanup wait for the whole scan
           | and say why. A scan that dies leaves the rows that never
           | reported reading `unchecked` rather than turning green over the
           | previous run's numbers.
           | Not done, deliberately: a warm cache still does not rescan on
           | open. It shows the cached numbers instantly and `r` is how you
           | refresh — opening paclens should not cost a network round trip.
           | Ceiling: the estimate aims at the last scan, so a machine that
           | lost packages since then climbs past the truth and corrects
           | downward when the lane lands.

2026-09-12 | cargo as a source, and what it broke on the way in (#11)
           | The first non-alpm source, and the first real test of the
           | contract settled on 2026-09-07. Most of it fitted: one flat id,
           | a capability row, an unprivileged update step, `why` degrading
           | rather than refusing. No model changes were needed, which is
           | what #10 was for.
           | The inventory is `~/.cargo/.crates.toml`, not `~/.cargo/bin`.
           | Fourteen of the seventeen binaries in that directory are
           | rustup's, and claiming them would have paclens offering to
           | `cargo install` things cargo never installed. `.crates.toml`
           | over the newer `.crates2.json` for one reason: it carries the
           | same facts and it is TOML, already a dependency — a JSON parser
           | would be a new dependency bought for one file. Cargo writes
           | both; the fixture test is what will say so if that stops.
           | Update detection needs `cargo-update`, and its absence reads the
           | way a missing AUR helper does: the crates still list, the row
           | says `no cargo-update`, and `available` means the update path
           | exists rather than the tool. A row showing "0 updates" for a
           | source nothing had checked would be the confident wrong answer
           | §3 forbids.
           | Path and git installs have no published version to compare
           | against, so they are flagged the way an AUR `-git` package is —
           | `why` says so. On the author's machine that is *every* crate,
           | which is worth knowing: the registry path is the one the
           | reference system cannot exercise.
           |
           | Two defects it surfaced, both the same shape — a renderer that
           | knows source names instead of asking.
           | The CLI status table enumerated its rows: pacman, aur, flatpak.
           | Cargo was scanned, cached, and invisible. It iterates the scan's
           | sources now, and the "why can this source not update" sentence
           | moved onto `ScanResult` so the dashboard and the status table
           | read it from one place.
           | And `why` treated "no install reason" as "must be flatpak",
           | describing a cargo crate as a self-contained flatpak app. Cargo
           | does know why a crate is there — everything was asked for by
           | name — so the capability is true for it, and the flatpak wording
           | is reached only by a source that records nothing at all. That
           | branch is still flatpak's alone; the next such source needs its
           | own sentence.
           | Ceiling: `cargo install-update --list` is a third-party tool's
           | output with no compatibility promise, parsed by column. It is
           | fixture-tested like every other parser (§12), and a row it
           | cannot read is skipped rather than guessed at.
           | Shipped as a patch, not the minor it looked like. §14's test is
           | whether the sentence needs an "except", and it names this exact
           | case: "the source is detected but not updatable". On a stock
           | machine cargo lists crates and cannot update them, so "paclens
           | sees your cargo-installed binaries" does not stand on its own
           | yet. The minor waits for update detection that works without a
           | second tool installed (user decision 2026-09-12).

2026-09-14 | packages no configured repo can reach (#78, first half)
           | An installed package newer than anything the configured repos
           | offer never moves again: `-Syu` prints "local is newer than" and
           | skips it, silently, every time. Nothing looks wrong — the source
           | reads ok and the update count is correct — which is exactly why
           | it needs saying before an update runs rather than in a report
           | nobody opens.
           | Comparing versions is the whole of it, and it cannot be done with
           | strings: `1:7.1-1` outranks `7.2-1` because an epoch wins, `1.0a`
           | is older than `1.0` because a trailing letter is a pre-release,
           | and `1..0` outranks `1.0` because rpmvercmp compares how many
           | separator characters each side skipped. All three are in
           | `analyzer::version`, which is libalpm's algorithm rather than a
           | dependency: the code is eighty lines and a table captured from
           | pacman's own `vercmp` is what pins it — 124 real pairs from this
           | machine plus 1500 fuzzed ones. The fuzz earned its keep: it found
           | that an empty epoch still consumes its colon (`:1.0` is version
           | `1.0`, not `:1.0`), which hand-picked cases had missed.
           | The scanner stores what the repos offer only where it *differs*
           | from what is installed — seven entries rather than eighteen
           | hundred — and leaves the comparison to the analyzer.
           |
           | The bug worth recording: **the first repo that carries a package
           | wins, not the one with the highest version.** pacman walks the
           | sync databases in `pacman.conf` order and takes the first match,
           | and `pacman -Sl` prints them in that order. Taking the maximum
           | invents updates — on this machine `[cachyos-v3]` precedes
           | `[core]` and offers `binutils 2.47-2`, precisely what is
           | installed, while core has 2.47-4. The first implementation
           | claimed seven pending updates that pacman would never perform,
           | and it disagreed with `checkupdates` on the same screen, which is
           | how it was caught. The same mistake made the first measurement of
           | this machine report twelve stranded packages when the true answer
           | was none.
           | Ceiling: the architecture half of #78 is not built. A repo
           | serving an architecture the config does not accept makes pacman
           | refuse the whole transaction, and detecting it needs the arch the
           | repo's packages carry, which `pacman -Sl` does not give.

2026-09-17 | `update` runs the command, it does not check first
           | `paclens update` used to scan for pending updates and then plan
           | from that list. Every one of those seconds bought nothing: the
           | user already asked to update, and `pacman -Syu`, `paru -Sua`,
           | `flatpak update` and `cargo-install-update -a` each do their own
           | check anyway — better than paclens can, because they check at the
           | moment they act rather than a scan earlier.
           | So the plan is now built from *which sources exist*
           | (`scanner::detect_sources`) rather than from what a scan found
           | pending: `planner::plan_full_upgrade` is `plan_for` with
           | `Coverage::Everything`, which drops the "this source has pending
           | work" filter. The visible consequence is that flatpak emits both
           | scopes — unchecked, neither can be ruled out, and the user sees
           | both commands before confirming.
           | The plan prints the source label and the exact command, and no
           | package list, because there is no list: nothing was looked up.
           | That is the honest rendering (P1).
           | `status` is still where "what is pending" lives. This is only
           | about the verb that already committed to acting.
           | Caught the same day: the confirm gate counted *packages*
           | (`executable_targets`), and an unchecked plan carries none, so
           | `update` printed "nothing to execute" and ran nothing. It counts
           | commands now, and the success line says "done" where it used to
           | say "0 packages updated". Lesson: when a value stops being
           | gathered, every consumer that counted it is a suspect — the
           | dry-run path returned before the gate, so nothing I looked at
           | showed the break.

2026-09-21 | Enter means yes, and one password for the whole run
           | Two changes to the bare `update`, both from watching a real run.
           | **`[Y/n]`.** The plan is printed directly above the prompt, and
           | the person answering typed `update` a second earlier. Making them
           | type `y` to confirm what they asked for is a keystroke that
           | catches nothing. An unrecognised answer is still a refusal, so a
           | typo cancels rather than upgrades.
           | **One `sudo -v` before the first step.** `pacman -Syu` asked for
           | a password, then paru asked again seconds later, because an AUR
           | helper escalates on its own and is never run under sudo. Priming
           | satisfies both — they share the terminal's sudo timestamp — and
           | costs nothing, because it authenticates without running anything.
           | Worth noting: a plan can need a password while carrying no
           | privileged step at all. `worth_priming` therefore asks "will
           | anything here escalate", which includes the AUR step, rather than
           | reading `requires_sudo`.
           | sudo only. `doas` and `pkexec` have no "authenticate now, run
           | nothing" a later command then finds satisfied — the same reason
           | the keepalive is sudo-only (2026-07-12).
           | The ceiling: a build that outlives sudo's timeout still stops for
           | a second prompt. `sudo_loop` is the opt-in for that and stays
           | opt-in, because a warm timestamp is usable by anything running as
           | this user.
           |
           | Follow-up the same day: the cargo step ran `cargo-install-update
           | -a` as a bare binary, which fails with "unexpected argument '-a'
           | found" — it is a cargo subcommand and wants `install-update` as
           | its own first argument. It is `cargo install-update -a` now. The
           | PATH probe still looks for the binary, because that is what says
           | the subcommand exists. Nothing caught this because until the gate
           | fix two commits earlier, `update` executed nothing at all.

2026-09-21 | `update --parallel`: the quiet sources run at once, behind a flag
           | A run is as long as its slowest source plus every other source.
           | flatpak and cargo spend that time on network and CPU that pacman
           | is not using, and neither of them asks the user anything —
           | `flatpak update` carries `--noninteractive` and
           | `cargo install-update -a` has nothing to ask. Waiting for them in
           | sequence buys nothing.
           | Which steps may share the run is **declared per step**
           | (`ActionStep::interactive`), never read from the source id — the
           | same rule `privileged` already follows (2026-09-07, #10), and for
           | the same reason: the next source added is quiet by accident, not
           | by anyone's decision, and a forgotten flag must fail toward the
           | old behaviour. Forgetting `interactive` leaves a step in the
           | foreground, which is exactly where every step was before this.
           | Three things stay in the foreground, one at a time, in plan order:
           | anything interactive (`pacman -Syu` and the AUR helper both ask
           | about conflicts and PKGBUILDs), anything **privileged** — design
           | §11 says paclens never runs a privileged process in the
           | background, and `sudo` reads its password from `/dev/tty` rather
           | than stdin, so a backgrounded `flatpak update --system` would
           | prompt into a terminal three other steps are writing to — and
           | pacman and the helper regardless, because they share
           | `/var/lib/pacman/db.lck` and would simply block each other.
           | So `--parallel` overlaps exactly the steps that are quiet *and*
           | unprivileged, which today means flatpak · user and cargo.
           | Background output is captured and replayed after the fact,
           | labelled, in plan order; the report and the session log are in
           | plan order too, whatever order things finished in. Their stdin is
           | `/dev/null`, so a step that lied about being quiet fails on EOF
           | instead of hanging a run nobody is watching.
           | Opt-in, and CLI-only for now. The TUI executes on a single pty
           | (2026-08-12) and has one console to show; giving it a second one
           | is a screen question, not an executor question, and this landed
           | without answering it.
           | No runtime and no pool: one scoped thread per background step,
           | exactly as the scanner runs its provider lanes. tokio stays out
           | (2026-08-23, "tokio dropped — it was never used").
           |
2026-10-02 | the TUI's `u` runs the same full upgrade as `update`
           | The dashboard planned from the cached pending list while the
           | CLI ran every present source unchecked (2026-09-17). A cache
           | up to an hour old let `u` skip a source that had gained
           | updates since. Both now build `plan_full_upgrade`; space still
           | toggles a source out, and every source with an update path
           | toggles, clean or not. One exception to "unchecked means both":
           | once a scan has listed flatpak, a scope with nothing installed
           | gets no step, since its only effect was a root prompt.

2026-10-06 | `paclens update` asks nothing of its own (user decision)
           | Amends principle 1 for the `update` verb. Typing `update` is the
           | decision, and the plan plus [Y/n] above it caught nothing: the
           | commands are fixed, and pacman and the AUR helper each print
           | what they will change and ask [Y/n] themselves. So a bare
           | `update` now prompts once for sudo and hands over the terminal.
           | Every other rule holds — no `--noconfirm`, no partial upgrade,
           | the helper never under sudo — and `--dry-run` still prints the
           | exact commands. The TUI keeps its plan view: there `u` is one
           | key among many, not a typed command.

2026-10-06 | Arch news: posts that name an installed package (#1, #63–65)
           | `curl` through the CommandRunner seam — pacman already depends on
           | curl, so no HTTP crate. A post counts when its title names an
           | installed package (Inferred: a word match) and it is newer than
           | the last upgrade in pacman.log — so nothing is stored to mark a
           | post read. Generic names (linux, arch, base…) never match. One
           | `status` line per post with its link, one attention row in the
           | TUI. Off with `scan.arch_news = false`; offline it shows nothing.

2026-10-08 | npm and fwupd are report-only sources (#13, #15, npm superseded 2026-12-22)
           | Both show what is installed and pending; neither gets a plan
           | step. npm's global prefix is `/usr`, shared with modules pacman
           | owns (those are left out of the list); `npm update -g` there
           | needs root and would overwrite pacman's files. Firmware can
           | brick hardware, often needs a reboot into a special mode, and
           | some flashes cannot be undone — not something "update
           | everything" may carry. `status` says so on one line per source;
           | the user runs `fwupdmgr update` themselves.

2026-10-16 | the pacman step gets a live view: paclens watches, pacman acts (#81)
           | pacman still runs on the pty, unchanged. paclens reads its
           | settled screen and tails pacman.log, and draws the run from
           | those two, never from libalpm: owning the transaction would
           | make paclens the package manager §5 says it is not. That was
           | weighed and rejected: about 10k lines of pacman's front end to
           | redo, a TUI running as root, and a bug that breaks a system
           | instead of a tree. CLI first (`update`, then the TUI console).
           | Done means out of the way. The live region is rewritten in
           | place at the cursor and, on exit 0, shrinks to a few lines;
           | only a non-zero exit keeps pacman's errors on screen. An
           | `error:` line alone is not failure: a mirror 404 that pacman
           | retried still exits 0 (seen in a real run).
           | Because the success path folds pacman's text away, the last
           | run's raw pty transcript is now kept on disk (0600, replaced
           | each run). This amends 2026-07-08 ("logs keep commands + exit
           | codes only"): folded is not hidden only if it can be read back.
           | The layout and how much Pac-Man are chosen by living with them,
           | through a replay example and an `[update] layout`/`motif`
           | setting, not decided here.

2026-10-16 | `paclens pacman <args>`: a passthrough with the rules attached (#81)
           | pacman's own arguments, for installs and upgrades only, so it
           | can be aliased. A new door into pacman inherits every rule the
           | old ones have: `--noconfirm` and `--ask` are refused (§3),
           | `-y` without `-u` is refused as a partial upgrade (§3), `-R` is
           | refused because removals go through the dependency report
           | (§3), `--overwrite` because it clobbers files other packages
           | own, and anything that is not an install or upgrade is pointed
           | back at pacman itself. So, for now, are options that aim pacman
           | at another root or log (`--root`, `--sysroot`, `--dbpath`,
           | `--logfile`, `--config`): the view would be watching the wrong
           | log.

2026-10-25 | the live view is a tree, and the plan does not outlive the answer (#81)
           | The first real run, recorded and watched, looked worse than
           | plain pacman: one bar over everything, pacman's colours gone,
           | download progress counted in files, and every hook line piled
           | into scrollback. Now: finished phases fold to one line each
           | and the running phase opens into the work in flight — every
           | downloading file with its own bar, the packages being
           | upgraded, the running hook with its own output under it (the
           | nom / zig build pattern). Percentages are pacman's own byte
           | counts; hook phases move by time against each hook's median
           | from past runs, because one initramfs rebuild can take most
           | of the phase. The plan shown at `[Y/n]` lives in the live
           | region only and is wiped when answered: it was there to
           | decide on. The transaction's chatter (hook and scriptlet
           | output) is a short live tail, not scrollback; warnings still
           | show and stay in the receipt, a failure still keeps its
           | errors, and the full text is in the transcript (2026-10-16:
           | folded is not hidden only if it can be read back). Visual
           | changes are now checked by recording a run, not by tests alone.

2026-10-29 | one set of columns, and a plan that sheds detail before packages (#81)
           | Judged round by round by three reviewers (Sol, a fresh Sol, an
           | Opus agent) against replays at 100, 154 and 220 columns. The
           | bar no longer sits under the tree: it is on the running phase's
           | row, and every bar of the run starts and ends in the same
           | columns, after pacman's own order of figures (size, rate, time
           | left, bar, percent). A detached bar read as progress going
           | backwards each time a phase began. Hook phases now count hooks,
           | measured; the running hook alone carries a time bar, marked as
           | the estimate it is (`~`), because a per-phase time estimate
           | ran backwards whenever a slow hook started. A download that
           | stops sending says `stalled 6s` and keeps its last bytes; it
           | never goes back to "queued", which it is not. The plan at
           | `[Y/n]` groups by repo with columns even to one entry, writes
           | families once (`linux-firmware-{amd,intel}`, every member
           | named) when they share versions, and when it does not fit
           | drops sizes, then old versions, then versions, then cuts the
           | longest names, before it drops a single package; versions are
           | cut from the front, where they agree, so the change stays in
           | view. The receipt leads with what to do (`!`), then records.

2026-10-30 | the view gets its own look, and notices get a hierarchy (#81)
           | Same judge loop, scoring novelty and beauty. With colour the
           | bar is a maze, not pacman's copy: a thin eaten track, Pac-Man
           | at the real position in half cells, open and shut as the bytes
           | arrive (never on a clock), pellets, a power pellet on the last
           | byte. A comet tail marks what was eaten in the last two
           | seconds as paclens saw it. A short wait is dim; three seconds
           | is a stall, amber, with a ghost. A bar that is an estimate (a
           | hook against its usual time) has a dashed track and hollow
           | pellets and never chews. `--no-color` keeps pacman's bar.
           | Messages: a package's message hangs off one name column with
           | a gutter, amber when its own words ask something, and `local
           | is newer than repo` reads quiet. Nothing is dropped or
           | reworded in scrollback; the receipt is an index of it, in
           | tiers: to do (the command, the source's first sentence, whose
           | words), good to know, quiet counts. The tier comes from the
           | text (a warning, a quoted command, a `$` line), never from a
           | guess about the system. A reboot is listed last, since it ends
           | the session. Time goes into a ribbon whose segments are each
           | phase's share of the run; repo headings in the plan carry a
           | rule weighted by their share of the download.

2026-11-03 | every real step lands: rewards from events, never from a clock (#81)
           | Goal: satisfying for OCD (things click into place) and dopamine
           | for ADHD (frequent small rewards), judged by the same three-judge
           | loop. Each reward is tied to a real event and lasts a beat
           | (0.8 s): a file pacman's own Total count says finished stays full
           | and green, then joins the `eaten` dock (a row leaving the list is
           | not proof; it waits for the count); a phase count that rises
           | lights; a phase that ends latches green; the newest installed
           | package lands green; a hook under its usual time shows `−Ns`,
           | over it `+Ns` dim, and the receipt carries only the net, from
           | exact times rounded down once. Checks start on pacman's live
           | check row and carry its own percent. The only clock-driven mark
           | is the running phase's spinner, which says alive, never how far.
           | On success the end plays a short fold (the finished tree, then
           | Pac-Man eating the time ribbon, rows dropping in, the result
           | lighting with the ribbon's `✓`), all in the live region: the
           | scrollback gets the receipt once, unchanged. Plain mode: none.
           | Later the same day the owner dropped the time ribbon: phase
           | times by colour read as noise (pre- and post-hooks alike). The
           | end keeps the tree beat and the rows dropping in. And a redraw
           | must never erase to the screen's end from the region's top row:
           | that is a whole-screen clear, and tmux (and others) push the
           | screen into scrollback, a copy per frame. Rows clear as written.
           | The receipt's quiet tier went too: its counts (`newer than
           | repo`, unrecognised lines) recounted what scrollback already
           | holds, so the receipt is to do and good to know. `local is newer
           | than repo` is the one line re-laid in scrollback, as an aligned
           | row with every figure kept; pacman's words are in the transcript.

2026-11-05 | `update`'s pacman step gets the view, and still one password (#82)
           | sudo keys its timestamp on the controlling terminal and the
           | session, not on stdin (read from sudo 1.9.17p2's source). So the
           | pacman step's `sudo` runs with the view's pty as its stdin,
           | stdout and stderr but stays in paclens's session, with the
           | user's terminal as its own: the `sudo -v` at the start covers
           | it, and pacman still draws on the pty. Nothing new runs as root
           | and, on this shared path, no password passes through paclens
           | (the fallback below types it through the view, as
           | `paclens pacman` does). The pty is nobody's
           | terminal, so the view sends ^C to sudo as a signal and sudo
           | passes it on (^Z is not sent: sudo would stop paclens with it).
           | Right before the step, `sudo -n -v` checks the timestamp is
           | still good; if it lapsed (or `timestamp_timeout=0`), the step
           | falls back to its own session and asks inside the view: a
           | second prompt, never worse than before. A shared sudo must
           | never ask, because it would ask on the user's terminal while
           | the raw view reads the keys, so it runs as `sudo -n`: if the
           | timestamp goes between the check and the step, the step fails
           | with sudo's own message rather than being retried. Known edges, all from
           | sudo's default `use_pty`: pacman's real terminal is a hidden
           | one sudo relays to the user's, so whatever under pacman opens
           | `/dev/tty` (pinentry, a scriptlet's `stty`) talks to the user's
           | terminal, not the view; sudo resizes that hidden terminal from
           | the user's before the view resizes its pty, so pacman's width
           | can lag a mid-run resize; sudoers I/O logging turns the logged
           | streams into pipes. Rejected: `timestamp_type=global` (a sudoers
           | change on the user's system) and handing sudo the password
           | (§11). Every other step keeps the terminal and its current
           | output.

2026-11-05 | a held db lock is named before the update, never removed (#5)
           | Probed live at `u`, before `update`'s `sudo -v`, by `status`, and
           | when the dashboard opens or a scan lands; never cached, since a
           | cached "locked" would block an update for an hour for nothing.
           | Evidence as an unprivileged process sees it: pacman runs as root,
           | so its fds are unreadable and the holder is named from
           | `/proc/<pid>/comm` — `Inferred`, because a `pacman -Q` takes no
           | lock and looks the same. An AUR helper is not blamed: it holds
           | nothing until its own pacman child runs, and that child is named.
           | Rejected: "lock older than boot = stale for certain" — `btime`
           | moves when the clock is set after boot, so a lock taken before
           | an NTP step would read as dead while live. With `hidepid`, or a
           | read of `/proc` that failed, "no pacman found" proves nothing, so
           | the answer is unknown and no `rm` is offered. pamac-daemon and
           | packagekitd idle for hours, so one running "may hold it, or it is
           | stale" rather than "wait": waiting on an idle daemon never ends. Whether a step takes the lock is declared on
           | the step (`pacman_db`, as for `privileged`), not read from its
           | source id; a flatpak-only plan runs through a lock. A plan with
           | such a step is blocked whole, not trimmed: `space` already turns
           | pacman and the helper off. Every sentence stays under 75
           | columns, because the TUI keeps it on one 80-column border line
           | while the lock lasts (the `rm` is seen before `u`, not after) and
           | a cut-off `rm` is worse than none; the attention row is ≤21, hedge
           | first, since a cut hedge reads as fact. Not gated, for now:
           | `paclens pacman <args>` (read-only ops take no lock; pacman
           | names the lock itself there), the TUI's removal step, and a
           | custom `DBPath` (`pacman-conf DBPath` would read it).

2026-11-05 | a core mirror behind Arch is named, not called a partial upgrade (#6)
           | Two markers, both on the master's clock, read with curl in the
           | scan beside the news: the first `core` server's `lastsync`
           | (`pacman-conf --repo=core Server`, root = the URL minus
           | `core/os/<arch>`; any other layout is not guessed) — the master
           | time its copy was taken — and the master's own `lastupdate` at
           | rsync.archlinux.org, the time of its newest change (the master
           | serves no `lastsync`; geo.mirror.pkgbuild.com is a tier 1 with
           | its own lag). Rejected: mirror `lastupdate` against master
           | `lastupdate` — after a quiet spell on the master it counts days
           | the mirror lacked nothing. This gap never overstates: a mirror
           | holding the master's newest change reads under a day. A day or
           | more (Arch asks tier 2 mirrors to sync at least daily) reads
           | `core mirror <host> is N days behind Arch`, whole days rounded
           | down; checked against archweb on 2026-11-05 (rackspace 11 vs
           | its 10-day mean delay). A marker more than a day past the local
           | clock is no marker — the clock only rejects, never measures.
           | The issue said "partial-upgrade risk"; that is dropped from
           | every surface. A full upgrade from a coherent older mirror
           | leaves a coherent older system, and claiming a breakage the
           | evidence cannot show is a number that lies (§3). Only the first
           | server: pacman falls back per file on failure, so the sentence
           | names the host it checked (without any `user:pass@`). The master
           | is read first and the mirror only when it answered, beside the
           | news: offline costs one provider timeout, is silent, and sends
           | nothing to the mirror; the master answering and the
           | mirror not is `core mirror <host>: staleness unknown` in `status`
           | only — a mirror without the file would otherwise hold a
           | dashboard row for ever. The row carries the host when the pane
           | fits all of it. The fix is text that writes nothing:
           | `reflector --latest 20 --sort rate` prints a list. A changed
           | pacman.conf or mirrorlist invalidates the cache. Not in `update`
           | or at `u`: the dashboard already shows it, and `update` does
           | not scan (2026-09-17). Third-party repos (CachyOS, chaotic,
           | ALHP) are not checked; each needs its own reference.

2026-11-18 | pacman view: each row says what it is (clarity pass, after #81)
           | One frame of each phase must say what runs, what is done and
           | what waits. Sync: one row per db, `✓` done, the running one
           | with its bar. No `/total`: pacman prints a db's name only when
           | its transfer starts (dload.c, at most ParallelDownloads at
           | once), so more dbs than that arrive later; the header counts
           | dbs done. No waiting-db rows for the same reason: a name on
           | screen has started. Checks: `step N` and the running step's
           | name and bar on the checks row (a long name pushes the bar
           | right and shortens it), no total — which steps run
           | depends on the build and config (keyring only with GPGME, disk
           | space only with CheckSpace, none of the last two with
           | --dbonly). Plan: `resolving`, with no bar (the table pacman
           | prints is its answer, not progress), then `? plan · waiting
           | [Y/n]` while the question sits unanswered. Download: the
           | done-names row is gone (the header has `7/79`); the queue reads
           | `52 queued  a · b · …` and counts every file that waits (plan
           | total − done − moving), so no package is on no row; time left
           | at zero speed is `--:--`, not pacman's `00:00`. Hooks: `· 6s under usual` / `over
           | usual`, from the whole seconds on screen and only for a real
           | second or more; the guess bar's label is `est 30%` (from the
           | seconds shown), not `~30%`; a
           | running hook's name is never cut (it can lose what it does).
           | The live package row carries pacman's `(i/n)` and keeps both
           | versions, the old one cut before it is dropped. The header
           | clock starts with pacman's first phase, not at the password
           | prompt. The receipt is one
           | column at every width, `to do` above `good to know`: a second
           | column sat far from the eye and could leave a wide screen.

2026-11-18 | pacman view: `lands`, rebuilt from a stat budget (new default)
           | The judge loops each asked what was missing, so the view grew
           | (ghosts, lane, receipt tiers, est bars, deltas). A design study
           | from the owner's inspirations (GraalVM, nh, nom, Nix, zig, uv,
           | moss, ILoveCandy) set a budget instead: one home per stat.
           | `lands` (src/update_view/lands.rs) draws only that: finished
           | phases one line each (count + time); the running phase opens;
           | download facts once on its row (files, bytes, rate, left), each
           | file its bytes, Pac-Man bar and percent, in first-start order,
           | never re-sorted; checks `step N · name`, its bar, the step
           | before; packages the one before and the one running with
           | `(i/n)`; a hook its file name, `elapsed · usual`, what it does
           | and its last 3 lines, no estimate bar. Receipt: `ᗧ done ·
           | 79 upgraded · 3m17s` (pacman's verbs, not `eaten`), then each
           | step the run asked for with its source, reboot last. No eat-in
           | beat. Old layouts stay selectable; `lands` is the default.

2026-11-20 | a count read against a cached index is a floor (#17)
           | brew scans with HOMEBREW_NO_AUTO_UPDATE=1 (a scan must not
           | refresh taps as a side effect) and fwupd's get-updates reads
           | the LVFS metadata last fetched, so both answer against an index
           | nobody refreshed. Their rows hard-coded accurate_updates, and a
           | `0` read as "up to date" - a check nobody made (§3 Numbers).
           | The SIMPLE row now names its `refresh` command (`brew update`,
           | `fwupdmgr refresh`); with one, accurate_updates is false. Such a
           | count is real but a floor - a stale index can only miss newer
           | versions - so it shows `N+` (the `+` in its own column), the
           | summary reads `N+ updates found · brew from a cached index` (or
           | `no updates found · …`), `status --check` prints `N+` and exits
           | 1 if it found any and 2 if not, the note names the refresh
           | command, and the package list says "no update found", not "up
           | to date". A cache written before this is corrected on read, as
           | `--check` never rescans. Index age (the API cache's mtime) was
           | not used to call a scan fresh: any cut-off would be a number
           | nobody can back up, and new versions land at any time. pacman's
           | -Qu fallback gets the same `N+` by the same predicate; its
           | pacman-contrib hint stays pacman's. rustup, uv, go and npm ask
           | upstream on every scan and keep accurate counts.
2026-11-20 | history shows a session's failed steps, never a failed package (#79)
           | #79 asked for "3 upgraded, 1 build failed" by parsing the AUR
           | helper's output. paclens never kept it: the CLI runs the
           | helper on the user's terminal and the TUI console holds the
           | screen in memory only; 2026-07-08 (commands and exit codes) was
           | never amended for it. Keeping it was weighed and rejected:
           | recording the CLI step means a new pty (a second sudo prompt,
           | PKGBUILD review through a recorder), build logs on disk, and a
           | parser for decorated, version-unstable text where a wrong name
           | is worse than none. 2026-07-08 stands.
           | Instead `paclens history` reads the update log it already
           | writes. A session whose step exited non-zero (any source, not
           | only the AUR) and whose `started`…`complete` window holds one
           | run and nothing else gets `aur exited 1 — cause/package Unknown
           | [inferred]` under that row: the code is fact, the link is a
           | time window. No unique run — an AUR-only failure, which alpm
           | never logged, or a split or grouped run — gives its own line,
           | `paclens session: aur exited 1 [confirmed]; no matching pacman
           | history row`. A session with no `complete` line, one that
           | starts while another start is still unmatched (the log has no
           | session id, so a crash leaves the rest of that day's file
           | Unknown), says `outcome Unknown`. A window that crosses one in
           | another day file (two processes across UTC midnight write two
           | files) keeps its own failures `[confirmed]`, since each session
           | writes only its own file, but says `history row not
           | determined`. A session with no end may still be running, so its
           | window has none — unless it started before this boot (btime in
           | /proc/stat; unreadable means no end), or its interleaved group
           | later balanced. Boot time is a fact the kernel records; a time
           | cap would be a guess about how long an update can take; a step with no outcome line
           | says `no exit recorded`. Nothing is ever read as success. When
           | the 4 MiB tail cut pacman.log, a session that started before its
           | oldest transaction is left out. Clean sessions add
           | nothing, so no line never means "nothing failed". paru exits 1
           | even when some packages installed (seen 2026-11-18), so the
           | row can hold upgrades and a failure at once. The TUI history
           | screen does not show these yet.
2026-11-21 | `update.ignore_failures`: a source's failure, shown but not fatal (#23)
           | A failure never stopped the steps after it — the one
           | exception, a step on pacman's db after a pacman step that did
           | not succeed, came later (#85, 2026-11-22) — so this changes
           | only the outcome: the exit code of `paclens update`, the report
           | headline and the dashboard's last-run line. The failed step
           | still shows as failed, with `· ignored` (CLI) or `(ignored)`
           | (dashboard), and the log gets one line naming it after the
           | session's raw summary, which stays the plain count. Default
           | empty. Never pacman, by the harm test: a failed `-Syu` can
           | leave the sync db newer than the installed packages, and a run
           | that exits 0 over that hides the state §3 exists to prevent.
           | Listing it warns and does nothing. Unknown ids and the
           | report-only sources (npm, fwupd) warn too — an entry that
           | changes nothing is a knob nobody consumed.
2026-11-21 | retry a failed source = the plan narrowed to it (#22)
           | After a TUI run whose step failed, the dashboard plan keeps
           | only the failed sources on, and the last-run line says `u
           | retries flatpak`. No retry key: `u` stays the only key that
           | runs anything (2026-09-08), and the narrowed plan is on the
           | dashboard before it is pressed (P1). Nothing retries by
           | itself. Toggles now outlive every rescan, partial or full:
           | space works once a source has reported, and each lane landing
           | reset them, undoing it. A run sets them: only the failed
           | sources on, or all on after a clean run — plus a source held
           | back behind a failed pacman (#85), retried with it; a
           | cancelled run, where
           | nothing ran, leaves them as they were. The `u retries` words
           | show only while the plan is exactly the failed sources and no
           | scan is running, so a toggle or a source gone from the plan
           | drops them. A source is
           | retried whole — its own full step, so pacman is `-Syu` again,
           | never a partial upgrade. A failure `ignore_failures` names is
           | not narrowed to (#23 says it is not worth stopping for). The
           | CLI needs nothing new: `paclens update --source <id>` already
           | reruns one source.

2026-11-21 | `--only` / `--disable`: the toggles, on the CLI (#30)
           | `update`, `status` and `status --check` take `--only a,b` or
           | `--disable c` (clap refuses both at once). They narrow what
           | the command looks at — the plan's steps, the status rows and
           | the counts — never what a step does: pacman stays `-Syu`, so
           | §3 holds. `--disable pacman` leaving `paru -Sua` in is the
           | same plan the dashboard's space and `--source aur` already
           | made; the helper syncs nothing. `--source` is now `--only`'s
           | old name rather than a second mechanism, so the #22 rerun
           | line above still works. Ids are checked against the sources
           | the scan has, as `--source` was: a config-disabled source is
           | unknown, and a typo errors instead of filtering nothing.
           | `--check` does not use the `[sources]` settings, so it checks
           | against the last cached scan's sources; with no cache it
           | prints `?` without checking ids — it has nothing to check
           | them against. With pacman left out, its repo-architecture,
           | mirror and outranked-repo warnings go too: they say nothing
           | about the sources asked for. Packages stay, so the reboot
           | check still sees the kernel. A source that cannot be checked
           | (cargo without cargo-update) but has packages installed makes
           | `--check` a floor, `0+` exit 2, never `0`; with nothing
           | installed from it, nothing is unknown. The TUI takes no flag: space is the toggle
           | there.

2026-11-22 | a pacman step that did not succeed holds back the AUR helper (#85)
           | A real run: `-Syu` synced the dbs, then failed on a dependency
           | conflict, and `paru -Sua` went on to plan 7 repo packages from
           | the new sync db onto the un-upgraded system — a partial upgrade
           | (§3), stopped only by Ctrl-C at its prompt. Now, in one run,
           | once a step that takes pacman's db (`pacman_db`, declared,
           | 2026-09-07) has not succeeded — failed, killed, Ctrl-C,
           | skipped — every later one is Skipped with `pacman did not
           | finish; repo deps would be installed onto an un-upgraded
           | system`. Skipped, not failed, and shown in the report, the log
           | and the console. Steps off the db (flatpak, cargo, …) still
           | run: they cannot make a partial upgrade. One function
           | (`executor::held_back`) for `update` and `--parallel`, where a
           | db step no longer runs in the background whatever else it
           | declares; the TUI's one-shell script guards the step on
           | pacman's recorded exit code. Ctrl-C there still ends the
           | whole run, as before, but the step it lands in is now recorded
           | as exit 130 rather than read as never started, and the
           | keepalive's trap no longer replaces that one. A #22 retry keeps
           | a held-back source on with pacman, and a pacman skipped for
           | want of sudo is retried too, so the retry is never aur
           | alone. `ignore_failures` cannot lift
           | it: pacman is never ignorable (#23). A plan with no pacman step
           | (`--only aur`, a #22 retry of aur alone) is unchanged — nothing
           | in this run synced; whether to warn about a sync db newer than
           | the last full upgrade is a separate design question.
           | Lead review: a held step brings every earlier step that did not
           | succeed into the #22 retry, whatever its record says — a lost
           | status file reads pacman as "cancelled", and aur retried alone
           | is the partial upgrade this entry stops. A plan with the AUR
           | helper and no pacman step (`--only aur`, toggles) says so: the
           | helper uses the current sync db. Whether to warn when that db is
           | newer than the last full upgrade is still open.

2026-11-23 | missing privilege tool fails the update run (follow-up to #85)
           | A privileged step skipped for want of sudo/doas/pkexec stays
           | Skipped with its reason, but makes the run fail: exit 0 would
           | claim an upgrade that never ran. This follows the step's
           | privilege requirement, not its source name. `ignore_failures`
           | covers failed commands only, not this skip. A held-back or
           | cancelled step alone does not fail the run.

2026-11-24 | JSON output for status, why, overlaps and cleanup (#31)
           | Each takes `--format text|json`, default text; JSON implies
           | `--no-color`. One object per command, followed by a newline,
           | with `schema: 1` and `command`, from the same scan, summaries
           | and analyzers as text. Diagnostics stay on stderr. Stability:
           | unstable until 1.0 — the `schema` number bumps on any breaking
           | change (rename/remove/retype a field); adding fields is not
           | breaking. `--check` conflicts with an explicit `--format`:
           | its one-line count and exit codes are a separate status-bar
           | contract, unchanged; JSON users read `status --format json`.
           | Unknown or unchecked counts are null, never zero, and cached
           | index counts carry `count_is_floor`. Cache total and reclaimable
           | bytes stay side by side. Cleanup JSON lists every item:
           | truncation and `--all` are text presentation, not scan data.
           | `stale_services` is null when disabled. `stale_services_scope`
           | is `"user"` for nonempty findings, null otherwise.
           | Overlaps keep the configured minimum confidence. Confidence
           | labels serialize lowercase, including dependency-tree edges.
           | Cache tokens keep their spelling: install reason `Explicit/Dependency/Unknown`,
           | Flatpak and stale unit scope `System/User`, pacfile kind `Pacnew/Pacsave`,
           | and source kind `Pacman/Aur/Flatpak/Cargo/Rustup/Brew/Fwupd/Npm/GoBin/Uv`.
           | Confidence is lowercase and why verdicts are lowercase snake_case.
           | Changing any enum token value is breaking and bumps `schema`.
           | A missing `why` name stays an error, exit 1 with empty stdout.
           | `migrate` and `history` are deferred; interactive commands and
           | the TUI take no format flag.

2026-12-11 | the AUR helper runs -Syu, not -Sua
           | Owner decision. Running the helper alone with `-Sua` risked
           | a partial upgrade (§3) and needed the #85 sync db note.
           | The helper now syncs and upgrades repo packages as well as
           | AUR packages, including with `--only aur`, `--disable pacman`,
           | the dashboard toggle or a #22 retry. If pacman also runs, the
           | helper repeats the repo sync and check. The #85 note is gone
           | from CLI and TUI. The hold-back after an unsuccessful pacman
           | step stays: the helper would only retry that upgrade.

2026-12-20 | Missing evidence stays unknown (audit after #31)
           | A failed subquery fails its source. Only settled rows have counts.
           | Keep Flatpak runtime edges. Inventories without reverse links
           | prove nothing about removal. Log open errors stop startup with
           | exit 1 so an update cannot start without its audit trail.

2026-12-21 | A missing log stops only what changes the system
           | Narrows the entry above: `update` and `pacman` still exit 1
           | without a log file. Every other command, the TUI included, warns
           | and runs without file logging; the per-day update logs are
           | written separately and still fail on their own.

2026-12-20 | One scan per timer tick (#32)
           | Install user units manually. Notifications default off and count
           | only observed updates. Writers create separate files so a reader
           | cannot unlink another process’s unfinished scan. Last rename wins.

2026-12-20 | Owned bytes and inclusive estimates (#66)
           | §3 takes precedence over the issue premise. Follow newly unused
           | dependencies and runtimes until no more qualify. Keep shared and
           | explicit packages. Missing sizes or ambiguous names yield unknown.
           | Never add these estimates or promise disk space after removal.

2026-12-20 | Rank by exclusive size (#67)
           | Dashboard s opens storage after the scan. Bars compare recorded
           | bytes to the largest entry. Unknown sizes sort last. Enter shows
           | the selected estimate separately so rows never imply a total.

2026-12-20 | Storage sits beside cleanup (#68)
           | Storage ranks measured paths alongside package bytes. No grand
           | total across shared Flatpak data. Cleanup keeps orphan evidence
           | and suggestions. Both views use the scan’s cache measurements.

2026-12-20 | Downgrade evidence only (#9, superseded 2026-12-21)
           | Match regular cache filenames to installed alpm packages and use
           | version comparison, never filename order. The log must support a
           | previous-version label. §3 forbids partial upgrades. A filename
           | cannot prove a coherent rollback so omit both command and action.

2026-12-20 | Command copies on the overlap screen (#18)
           | Reuse scanned executables, never package-name guesses. A command
           | row shows the PATH winner even outside tracked directories. Join
           | versions only by known source and package. No migration actions.

2026-12-20 | pipx checks and upgrades (#14)
           | pipx 1.22 lists user environments and reports outdated versions
           | separately. Disable maintenance during checks. A broken interpreter
           | can make list omit the app. Keep the error from the second report
           | and any surviving inventory. Upgrade-all is unprivileged.

2026-12-21 | Failed probes and incomplete reports (#14, #68)
           | Check pipx even after empty inventory. Require Devices on fwupd
           | success. Failed disk measurements give unknown, even with stdout.

2026-12-21 | Unverified removal impact and stale history (#31, #9)
           | Unknown impact suppresses removal advice. Bind the TUI report to
           | the selected package and pacman history to alpm sources. Reload
           | history after replacement. A settled scan may still have unchecked rows.

2026-12-21 | Reader PATH and timer database (#18, #32)
           | A shared scan stores ownership. Recheck command order and the
           | winner in the launch directory on cache hits. Keep timer sync
           | locks in a separate user runtime directory.

2026-12-21 | Virtual providers are not removal evidence (#66)
           | If a used alias has multiple providers, graph traversal order
           | cannot establish which becomes unused. Withhold estimates for
           | affected dependencies and unresolved reverse consumers.

2026-12-21 | Keep Flatpak ref identity (#67, #68)
           | Cache schema 22 restores refs lost by version-based deduplication.
           | Count installed refs per kind and scope, overlaps per app and scope,
           | and pending IDs once. Conflicting versions remain unknown.

2026-12-21 | Check executable access with effective credentials. Reject old
           | status caches. Keep timer units manual until both release paths
           | can install them together without triggering publication.

2026-12-21 | Flatpak schema 23 stores installation names. Group branches per
           | installation, mark conflicting versions unknown, and offer removal
           | only for one exact app ref. Reject ambiguous CLI selections.

2026-12-21 | Fit help in two columns at normal terminal sizes. Keep keys
           | unchanged and show storage, cleanup and history controls.

2026-12-21 | Show one duplicate command count. Keep PATH detail under o.

2026-12-21 | Separate app confidence filtering from duplicate command results.

2026-12-21 | Show winner and copy count before opening command detail.

2026-12-21 | Keep scope and advisory labels short enough for 80 columns.

2026-12-21 | Show storage position and the current Enter action.

2026-12-21 | Use effective access for both scan paths, including copy discovery.

2026-12-21 | Count app overlaps separately. Verify target before removal.
           | Fit help at 76 columns. Empty storage offers only Back.

2026-12-21 | Scanned plans address each Flatpak installation by name. CLI
           | update keeps PATH-only detection and states its two default targets.

2026-12-21 | List failed or unchecked overlap sources in text and JSON.
           | Keep partial matches visible and withhold a clean verdict.

2026-12-21 | Cache schema 24 records inventory and ownership failures apart
           | from update checks. Keep known copies on partial -Qo output.
           | An update-only error still affects status, never overlap coverage.

2026-12-21 | Show exact Flatpak argv and privilege on the dashboard. Use p
           | to cycle additional lines after three, preserving room for alerts.
           | A missing privilege tool marks affected steps skipped. Only u runs.

2026-12-21 | Check pacman -Qo stdout and C-locale stderr against each path.
           | Its exit status counts unowned paths. Missing answers still warn.

2026-12-21 | Show every update step in execution order. Drop p paging.
           | When commands cannot fit, withhold execution until resize or deselection.
           | Pass the displayed plan to u and reject a changed plan or terminal size.

2026-12-21 | Count sudo validation and optional timestamp refresh in the
           | dashboard plan. Show the refresh interval. Quote complex arguments
           | alike in the preview, console and log so sh -c stays one argument.

2026-12-21 | Use Bash ANSI-C quoting for displayed arguments with controls.
           | The dashboard drops literal newlines. Count the visible escapes
           | before enabling u. Keep the original argv for execution.

2026-12-21 | Cached downgrade commands as advice (#9)
           | Supersedes 2026-12-20. §3 forbids -Sy without -Su. A local
           | pacman -U does no sync. Show a copyable command per older
           | archive in the default cache, never a step in a plan. Use the
           | detected privilege tool or label the command as requiring root.
           | A matching .sig is not verification. Name direct dependents,
           | explain conflict checks and warn about -Syu and IgnorePkg.

2026-12-21 | Expand the permanent package why pane with Enter (#9)
           | The stacked pane only has seven rows at 80x24. Show the archive
           | count there. Let the reader scroll the full report without moving
           | the package cursor. Use ratatui's wrapped line count to clamp it.
           | Esc returns to the same filtered list. No execution keys.

2026-12-21 | Bound cache evidence to the scan (#9)
           | State default-directory coverage even without matches. Use the
           | scanned pacman Architecture list plus any. Label host fallback
           | if unavailable. A reinstall of the current version preserves
           | previous-version evidence. Installs and removals end it.

2026-12-21 | Never wrap downgrade commands in the TUI (#9)
           | A pasted line break may start another shell command. Prefix
           | incomplete previews with #, mark truncation and point to CLI why.
           | Supersede the earlier ratatui line-count choice. Lay out prose
           | at grapheme boundaries and count those rows for scrolling. No
           | unstable rendered-line-info feature required.

2026-12-22 | Hold finished console output with update.hold_console (#25)
           | Esc already leaves a running console. Reuse it after completion.
           | Push the title once per run and pop on exit. Read step indices
           | from the shell status file, never from child terminal output.
           | Very short steps can finish between samples. No inferred counts.

2026-12-22 | Estimate listed pacman upgrades at scan time (#19)
           | Read exact name/version matches from checkupdates' private DB.
           | Assume a cold cache. Size fields are rounded. Compare with free
           | bytes on the first configured CacheDir and RootDir at scan time.
           | Dependencies and changes since the scan are outside the estimate.
           | Never wait on this in update. Other sources remain unknown.

2026-12-22 | Hooks surround every runnable upgrade plan (#20)
           | Filters and retries change the middle only. No executable
           | update means no hooks. Only package steps determine sudo priming.
           | Run /bin/sh -c as the user. A failed pre aborts even parallel
           | work. Join all workers before post. Ordinary update failures
           | still get post. A session interrupt stops the shell immediately.
           | Report post errors without changing the upgrade exit status.

2026-12-24 | One password lasts the whole run (user decision)
           | `sudo_loop` is on by default, every 60 s. It was opt-in, since a
           | warm timestamp serves anything running as the user (2026-07-12,
           | 2026-09-21). But two nvidia DKMS builds alone outlast sudo's five
           | minutes, so an ordinary kernel update stopped at paru for a
           | second password. The cost stands, ends with the run, and `false`
           | brings the old behaviour back.
           | The dashboard runs `sudo -k` after the last step that needs sudo,
           | so a cargo or go build finds it locked. AUR builds do not: paru
           | needs sudo. Nor does the shell lock: its question about services
           | comes last and needs sudo, and would ask for the password again.

2026-12-24 | After an update: which services, and is a reboot due (user request)
           | Both only when the run changed pacman's database, whatever else
           | failed. arch-update and cachy-update ask with a numbered list of
           | system services; ours has forty with the user's own, so one line
           | comes first: `y` the quiet helpers, `p` the list, enter nothing.
           | Never after a transaction that did not complete.
           | Unasked restarts (full auto, `restart_services = "auto"`): only a
           | short list of system helpers that hold no connection, job or
           | window. needrestart restarts all but a list; a daemon it does not
           | know is then a guess, so ours is the other way round. Never the
           | user's own services. Not when the running kernel's modules are
           | gone: a service that needs one would stay down until the reboot.
           | It is `paclens restart --auto`, shown in the plan, run right after
           | the last step on pacman's db (since 2026-12-25; it was last), so
           | the shell and the dashboard cannot differ and sudo can be locked
           | before cargo and the rest build.
           | sudo lists the system's own by name only where it is unlocked.
           | Reboot: besides the kernel, core packages upgraded since the boot
           | by pacman's log. So it clears itself, and upgrades made outside
           | paclens count. Not Mesa, Wayland or Xorg, which the distributions'
           | hooks include: logging out is enough. One notification, when a
           | run makes it due, and none where such a hook is installed.

2026-12-24 | Services can be restarted from paclens (user request)
           | `S` or `paclens restart`. Nothing is picked beforehand: a stale
           | service can be the app you work in. Left out, by name: whatever
           | would end the session or paclens itself, and apps that are no
           | service, to be reopened by hand. The list is read live, since a
           | scan can predate the update. Where the system's cannot be listed
           | they are one entry that runs `sudo checkservices`, which lists
           | them and asks for itself.

2026-12-24 | The wheel scrolls what is under it (user request)
           | Every pane and the run console, which keeps 5000 lines. `l`
           | twice reaches the attention pane from the keyboard. The cost:
           | the terminal needs shift held to select text. Buttons are
           | reported, movement is not. Scrolling is not a key press: it
           | dismisses no message and cancels no shown command. Prompts are
           | read from the live screen, so full auto never answers a line
           | that was scrolled to. In a pager the wheel sends arrow keys.

2026-12-24 | `u` shows the commands, a second `u` runs them (user decision)
           | The block of commands took a third of the dashboard all day for
           | one moment's use. Replaces the always-visible preview
           | (2026-12-21) and "u runs directly" (2026-07-08). Same pattern as
           | `R`, `p`, `a` and `b`. Still the whole argv, only the plan on
           | screen runs, any other key cancels, and a changed plan is shown
           | again.

2026-12-24 | Go: only a build with a module checksum is updated
           | Since Go 1.24 a local checkout gets a made-up version instead of
           | `(devel)`, so `@latest` would have overwritten it. The step is
           | now one pipeline, and a failed install fails it: `; true` hid it.

2026-12-24 | Three looks to live with (#39, superseded 2026-12-25)
           | `v` cycles them for one run. Keep one with `general.look`.
           | Plain stays the default, with rounded panes. Bars leaves the
           | sides open and puts comparisons in spare space. Solid reverses
           | titles, keys and selection against the terminal's own background.
           | Both colour sources and highlight version changes. The first
           | trial's `color` selects bars. No colour means plain ASCII.
           | Same words and numbers, same room for commands in every look.
           | Bars compare exact pending counts and listed sizes to their
           | respective largest, changes to the run and reclaimable bytes
           | to the measured cache. During a scan only measured work gets a
           | bar. Last time's package count stays a guide in text.
           | Show steps exited in the console and on the dashboard. Count
           | distinct exit records from the session, including failures and
           | background work. A held step never ran. A step is not a source
           | (Flatpak can have several), and only the final report says
           | whether the run succeeded.

2026-12-24 | Cleanup and removal get keys, one item at a time (#42 #48)
           | Replaces "no action keys" (2026-07-11). `R` works only with the
           | why report open, in the package list and on an orphan. It needs
           | a finished scan and a confirmed "nothing needs it"; otherwise
           | it says what stops it. Kernels, `base`, boot loaders and
           | microcode are refused: no package needs them, the machine does.
           | So is a package with a running program, checked at the key press:
           | here the graph called the running Hyprland an orphan.
           | `p` and `a` clean one cache each, with the command the figure
           | was measured for. First press shows, second runs, any other key
           | forgets. `pacman -Rns` and flatpak still ask themselves.
           | Unused runtimes stay text: `--unused` is a group, and which
           | extensions are in use is inferred.

2026-12-24 | Speed, measured (#40): nothing needs squeezing
           | Release build, 20 threads, 1737 packages, medians.
           | First TUI frame from a warm cache 32 ms (target was 200).
           | `status` 24 ms, `why glibc` 26 ms. Cache 1.1 MB: read 7.7 ms,
           | write 3.9 ms, so TOML stays (the bar to leave it is 500 ms).
           | Graph rebuild 0.7 ms. `pacman -Qi` parse 7.6 ms. Frames 0.5 ms
           | (dashboard) and 2.7 ms (package list) at 200x60.
           | A full scan takes 4 to 5.6 s, and the TUI does not wait for it.
           | Not measured: large ~/.var/app folders, none here.

2026-12-24 | The AUR package's check() stays on --release (#76)
           | From nothing: build 57 s, then test build 36 s with --release
           | or 40 s with the dev profile, which shares no dependencies.
           | Turning LTO off through the environment would overwrite the
           | binary package() installs. No option was faster and safe.

2026-12-24 | The timer has a command, and may update (#88)
           | `paclens timer on` writes the user units #32 left to copy by
           | hand, with your PATH and this binary's path in them. It never
           | touches a unit it did not write. Still no daemon.
           | `--update` installs on a tick only what `parallel` already runs
           | beside pacman: steps that need no password and ask nothing,
           | from sources with something pending. Turning it on prints those
           | commands, and that is the yes §2 asks for. pacman and the AUR
           | stay out: nobody is there to answer, and `--noconfirm` is ruled
           | out (§3). `pre_commands` still run first and still stop it.
           | A pacman hook was the other way asked for. It runs as root in
           | the middle of a transaction, so a build or a Flatpak pull there
           | would run as the wrong user and hold pacman up.
2026-12-24 | `update` takes sources and packages, and `--raw` (#88)
           | `update uv:ruff cargo` names a source or packages in one. Not
           | for pacman or AUR packages: one ahead of the rest is a partial
           | upgrade (§3). go updates as a whole. A name starting with `-`
           | is refused, or it would be an option of the tool.
           | `--raw` drops the view, the `sudo -v` first and the report. It
           | keeps the hooks, the log and the hold on the AUR helper after a
           | failed pacman (#85): those are not decoration.
2026-12-24 | Rebuild an AUR package (#35)
           | `b` twice in the package list, or `paclens rebuild`. The first
           | press shows the command and any other key forgets it, since a
           | list is where keys get pressed by reflex. This adds a second key
           | that runs something, beside the dashboard's `u` (2026-09-08):
           | it is one package, never an upgrade. Finding out which packages
           | need it is not built.
2026-12-24 | Keep-counts and the privilege tool are yours (#36)
           | The figure is measured for the command next to it, and the scan
           | stores both. With fewer kept of uninstalled packages there are
           | two prunes whose dry runs overlap, so the overlap is measured
           | and taken off. Defaults do not change: three of everything.
           | `sudo-rs` and `run0` run only when named, and only sudo is
           | primed. The AUR helper keeps its own setting.
2026-12-24 | Orphans that were only needed to build (#34)
           | Read from the `.SRCINFO` paru and yay keep, so no network. The
           | label says what an orphan was for; it does not make it safer to
           | remove. A cleaned clone means no label. pikaur is left out until
           | its layout is checked.
2026-12-24 | AUR comments are a link (#33)
           | They have no API, and a scraped page breaks without warning.
2026-12-24 | `checking ~2s` (#62)
           | The time the last check took, shown until this one takes longer.
           | Text, not a bar: a bar in a 13-column cell adds nothing, and one
           | that reaches its end while work goes on is ruled out (§3).
           | A failed check's time is not kept.
2026-12-24 | A row says what its lane is doing (#61)
           | The dashboard's status cell reads `read 812/1713`, `checking` or
           | `sizes 8/13` while a source is out. Only two things have a real
           | count: records as `pacman -Qi` prints them, and one `du` per
           | Flatpak app. An update check is one network call, so it is named
           | and never given a number.
           | pacman's total is the last scan's, a guide and not a fact: it is
           | dropped once passed, and a first scan shows the count alone. App
           | sizes count finished ones, so the row lands instead of sitting
           | at 13/13. A number that does not fit is left out, never cut.
           | The counts are events beside the partial results, not part of
           | `ScanResult`: they are gone when the scan is and never cached.
           | `CommandRunner::run` is unchanged; `run_counting` falls back to
           | it, so a runner with nothing to report stays as it was.
           | Watching it showed the AUR row climbing `0 2`, `0 4` on a first
           | scan: its updates land before its packages, and each partial
           | added them to the ones carried over. A source still out now shows
           | the last scan's numbers or nothing.
2026-12-24 | A failed run as a prompt for an AI chat (#84)
           | `p` on the dashboard, `transcript --prompt` in the shell, one
           | pure builder. paclens writes text and stops there: no request,
           | no account, no key. All of it is on screen before `y` copies
           | it, through the terminal (OSC 52), which never says whether it
           | took it, so the view names the other way.
           | The dashboard's pacman step now leaves the same transcript as
           | the shell's (#81), between two marks in the console's stream.
           | Other steps' output is still not kept (2026-07-08) and the
           | prompt says so. A transcript not made during the failed run is
           | not used. Password prompts, logins in URLs, the user's own hook
           | commands (they may carry a token) and characters that draw
           | nothing are taken out; paths and package names stay.
           | Handing the text to a site or an agent is a separate decision.

2026-12-24 | `parallel` in the config, and in the dashboard
           | Asked for by the user; settles what 2026-09-21 left open. The
           | console stays one pty: the quiet steps write to files and what
           | they said follows once pacman and the helper are done, as in
           | the shell. The plan marks them `&`. Off by default, because a
           | source can fail when pacman replaces what it runs on.
           | cargo now waits for rustup (`ActionStep::after`): it compiles
           | with the toolchain rustup is replacing. ^C ends them all, and
           | one cut short is a failure, not a skip.
           | A background step has no terminal, in the shell too: with
           | /dev/tty it could draw pacman's question over a replacement
           | and full auto would say yes to that. It also keeps the run's
           | sudo out of its reach.

2026-12-24 | Full auto in the shell: `paclens update --auto` (#27)
           | Asked for by the user; replaces "TUI only" in the entry below.
           | The flag shows the same warning and needs a `y`; `auto_answer`
           | in the config skips it, as on the dashboard. Without a terminal
           | on both ends it is off, and says so.
           | The helper used to get the user's own terminal, where nothing
           | can type for them. So the run starts itself again on a pty and
           | passes everything through: the view, hooks, `--parallel` and
           | the one sudo prompt stay as they were. A shared session (#82)
           | was refused for paru: less and sudo read /dev/tty and would
           | fight the passthrough for keys. pacman's question is answered
           | by its view, the helper's by the outer side, both by the rules
           | below. The run says which kind of step it is in, so a hook's
           | question stays the user's. ^C waits for the helper to clean up,
           | because the run leads the session and its death hangs up.
           | The marker is a line at each pacman and AUR step, the view's
           | header, and the window title.

2026-12-23 | Full auto answers one question, from the program that asks (#27)
           | Supersedes the decision of 2026-12-22 below. Off by default.
           | `a` warns first and lasts for the session; `auto_answer` in the
           | config is the lasting opt-in. A marker shows while it is on.
           | Only the whole line "Proceed with installation? [Y/n]" is
           | answered, never `--noconfirm`: replacements, conflicts, keys,
           | providers and PKGBUILD review stop the run and notify (§3).
           | Only in the pacman and AUR steps: hooks share the terminal and
           | may run pacman too, and their questions stay the user's.
           | Who drew it: the answer is sent only while one pacman (or paru)
           | runs under our session with no child of its own. A downloader
           | is a child, so it is gone or the answer is not sent. Who reads
           | it: pacman waits there until answered. Left open: something
           | kills pacman between the check and the key, a few microseconds.
           | paru asks for itself only when its config skips PKGBUILD review,
           | which the warning names. With `NewsOnUpgrade` it asks the same
           | words after Arch news, so there paru's question stays manual.
           | It implies the sudo loop, and the warning says so. TUI only
           | (superseded 2026-12-24).

2026-12-22 | Show manual prompt hints, defer automatic answers (#27)
           | A downloader can write a convincing table before pacman asks.
           | A queued answer can reach a different reader. The shared PTY
           | proves neither identity nor delivery. Keep every question and
           | pager manual, even with a complete table. A quiet screen drives
           | hints only. Notifications remain scoped to background scans.

2026-12-22 | F2 dismisses held output (#25)
           | Supersedes Esc for a finished run. A hide key already queued
           | when the run ends must not dismiss output held for reading.

2026-12-22 | Explain unavailable per-package exclusions (#26, paru superseded 2026-12-23)
           | Repo holds can cause a partial upgrade. Flatpak ref lists age
           | and masks persist. Paru 2.2.1 passed --ignore through to pacman
           | -Q, which rejected the read-only probe. No AUR upgrade behavior
           | proved for any helper. Keep full commands, including retries.

2026-12-22 | npm only in a verified private prefix (#13)
           | Supersedes 2026-10-08 for npm. npm prefix/root and pacman -Qo
           | are safety probes during detection, never an outdated scan.
           | Require user-owned writable directories and unowned modules,
           | reject links and pin --prefix. Recheck at TUI dispatch.
           | npm 12.2.3 Arborist uses * for global registry packages. Major
           | changes are possible. Latest is a candidate, never a promise.

2026-12-22 | Cleanup after successful upgrades (#7)
           | Default on. Only a complete successful run and a settled scan
           | with an actionable finding open cleanup. Navigation defers to
           | a dashboard reminder. Failed or cancelled runs retain their
           | outcome. n moves through advisory items, urgent first. A missing
           | service check or incomplete config walk cannot claim a clean tree.

2026-12-23 | Session holds for paru only (#26)
           | Supersedes the paru decision of 2026-12-22. Query mode did
           | not establish sync behavior. In paru v2.2.1, --ignore feeds
           | libalpm and the AUR resolver and is forwarded to pacman.
           | Require a literal foreign AUR name absent from a complete
           | local -Sl inventory, even at equal versions. Space toggles it.
           | Holds survive retries and source toggles. Revalidate on final
           | scans. No pkgbase in this scan, so split siblings are unknown.
           | Libraries can move ahead and dependencies may still prompt.
           | No changes to pacman, Flatpak, other helpers or CLI commands.
           | A failed package list does not prove removal: AUR goes off until
           | the user turns it on. A held name that moves to a repo is
           | pacman's, and -Syu may upgrade it. Holding it there would be a
           | partial upgrade (§3), so the notice names the repo, nothing blocks.

2026-12-25 | The desktop app will use Rune, not GPUI (user decision, #83)
           | Its window paints in 41 ms against 355, it draws without a GPU,
           | and it builds 195 packages against 507. The cost: more memory, a
           | larger binary, and a pre-release git dependency, so no crates.io
           | release of the app until Rune has one.

2026-12-25 | Updates stay in the dashboard
           | Replaces opening the console on start (2026-07-08). The two
           | presses of `u` stay. First show every command, then run that
           | exact plan if it still fits. Activity replaces pending packages
           | and attention. See the interface decision below for placement.
           | Only our initial `sudo -v`, with pty echo off and the usual
           | prompt, gets a field. Recheck the stage and echo on each key.
           | Other prompts and pagers get the terminal, except pacman's
           | exact installation question beside its live plan. There y/n
           | submits the answer. Full auto keeps its own caller checks.
           | F4 toggles the terminal. Esc returns from it, then hides the run.
           | A terminal that opened for a y/n closes once it is answered. One
           | opened by F4 or for a pager stays.
           | The recorder's marks delimit the bytes for the shell view's
           | Run model. Poll pacman.log even in silence. Show elapsed time
           | and a labelled hook median, never an estimated finish. Parallel
           | output stays off the pty until joined. Its last line and the
           | step status are enough to follow a build. The report decides
           | the outcome. Keep failures, reboot and services in the dashboard.

2026-12-25 | `a` opens the auto settings (user decision)
           | One letter each for full auto, parallel, restarts, the sudo
           | loop, the reboot notice and the cleanup screen. They hold for
           | the session; `w` writes them to the config, the first time
           | paclens edits that file. Only lines that differ change, and the
           | result must parse to the old file plus those values, or nothing
           | is written. Full auto keeps its warning, and `u` still shows
           | the commands before a second `u` runs them.

2026-12-25 | Show a source while checking or when it has something to report
           | Dashboard, live steps and plain status share one scan predicate:
           | packages, updates, a scan error or an unchecked source. Keep
           | selection and scroll by ID. Hidden sources contribute no plan
           | steps or notes. Explicit status requests still report absence.
           | Keep the cache, JSON and scan-free CLI update complete.

2026-12-25 | Sources stay in place through the update (user choice B)
           | One dashboard replaces the quadrants and looks (#39). Accept
           | old general.look silently. The source cursor drives the full
           | height preview. Keep the target version when both do not fit.
           | Attention below Sources carries findings.
           | Left and right cycle through the three panes. Esc returns to
           | Sources. On small screens the focused pane gets the whole page.
           | During a run the counts still describe the scan. Step state
           | follows each source ID, including multiple steps per source.
           | Pacman phases replace Attention. Show measured progress and
           | parallel work beside them. Keep F4 and the full-width question.
           | One frame per pane. Invert the focused title and shade the
           | selected row. Keep ASCII pointers and brackets without colour.
           | Show removal impact before cache advice in why.
           | A clipped action is unsafe even for one package. Review takes
           | the full width. Require the same key, plan and terminal size
           | after a complete rendering for cleanup, rebuild and removal too.
           | x now reviews the migration before x copies. Keep its timestamp
           | stable through review. After a clean copy and verification, R
           | reviews source removal before R runs it. Never batch cleanup.

2026-12-25 | Words on the dashboard are for exceptions (user decision)
           | No "ok", source count, scan age under an hour or auto settings
           | (`a` shows them). Attention is as tall as its findings, Sources
           | takes the rest, its rows stay together. A cached count keeps its `N+`
           | and "cached" in its row, the refresh command stands in the pane
           | of that source. An unknown reboot state is still said. Tall
           | windows get a big title. fwupd lost its tick: it is report-only.

2026-12-25 | Updates show sizes, and join their source (user decision)
           | Download and net change per package, from `pacman -Si` and
           | flatpak's own columns. Tools that report none leave a blank.
           | No net change once a tool rounds too coarsely (pacman 2 GiB,
           | flatpak 1 GB). The selected row runs through both borders into
           | the pane; the live update does the same. The pane is "Updates",
           | with the source's name only when it is alone on a small window.
           | The Pending column repeated it and is gone.

2026-12-25 | One place and one way to answer a question (user request)
           | sudo, pacman and every other tool ask in the pane beside the
           | sources: what it is about, then the tool's own line with the
           | typed text and the cursor. Keys are the terminal's: type,
           | correct, enter, and enter alone takes the tool's default. This
           | replaces the full-width y/n view and the jump to the terminal.
           | Only a pager still takes the whole terminal, and gives it back
           | at the next question or when it closes. F4 as before.
           | A password shows a star per key. paclens keeps the count, never
           | the keys. A clear question takes keys after 80 ms instead of
           | 600, since keys typed before that are lost. Full auto keeps 600.

2026-12-25 | One Pac-Man for every source (user request)
           | The owner likes the pacman skin and asked to extract it, make it
           | as small as it goes, and use it for paru and the others. The bar
           | is now `src/skin.rs`: pieces without colours, painted by the
           | shell and by the dashboard, which had plain bars. The trial
           | layouts (inline, inline-grow, nom, receipt), the arcade motif
           | and `[update] layout`/`motif` are removed; old config files
           | still load. `lands` is the only one. This ends the trial of
           | 2026-10-16 and the "stay selectable" of 2026-11-18.
           | For a tool that is not pacman, `skin::Work` reads its output:
           | makepkg's headings, curl's table, git, cargo and ninja counts,
           | any figure before a `%`. It shows the package, the step, a bar
           | only where a real figure is printed, and what is finished. An
           | AUR build without figures gets no bar: a share of its steps
           | would be a guess (§3). He chews as output arrives and shuts his
           | mouth after two seconds without any. Five lines of output stay
           | below; F4 has all of it. In the shell, tools other than pacman
           | still print as they are.

2026-12-25 | T previews the palette on the active screen
           | Default to terminal (also old dark and light). Leave the
           | terminal background alone unless a named palette supplies it.
           | Ten built-in palettes share nine roles for background, selected
           | row, line, text, secondary text, focus, warning, success and
           | failure. Use regular text on selection for contrast. No files
           | to install. Without COLORTERM=truecolor or 24bit use terminal
           | and explain the fallback in the picker. ASCII overrides both.
           | Arrows preview, Esc restores, Enter uses config::save for
           | general.color_theme only. A picker cannot confirm a command.
           | Keep typed input with the filter, password or child terminal.
           | Child colours survive. CLI and paclens pacman retain ANSI.


2026-12-27 | What a run may do is fixed when it is shown (review of 57 commits)
           | Full auto answers only a program that is running, in front of
           | the terminal, and has no other reader beside it; a line you
           | typed at is yours. ^C in pacman's view ends the whole run, as
           | everywhere else. Automatic restarts need a finished transaction
           | in what pacman logged since this run began. The timer writes down the
           | sources it showed: one installed later needs its own yes.
           | `--config` goes along to every paclens that paclens starts; a
           | path that is not UTF-8 is refused, as in the commands shown.

2026-12-27 | Search and install, in every source at once (§5 reworded)
           | The owner's decision: updates, removal and cleanup were there,
           | finding and adding a package was not. §5 said "not a package
           | manager"; it meant "does not reimplement one", and says so now.
           | `search` asks each source's own search (AUR and PyPI over HTTP
           | with curl; PyPI only by exact name, it has no search). Not brew,
           | go or rustup: no output here to test a parser against, or no
           | search. A source that did not answer is named, never left out
           | in silence. Text from the network loses its control characters,
           | and a name that could not be a package's is dropped.
           | `install` takes the identical name only; near spellings are
           | rows for a person to pick from, never picked for them. Several
           | sources: it asks, and with nobody there it stops, also when a
           | source did not answer. Results carry an id `install` takes, and
           | `--dry-run` answers in JSON, for scripts and AI agents.
           | Tools that ask for themselves (pacman, helper, flatpak) do;
           | cargo, uv, pipx and npm would start at once and run code from
           | the internet, so paclens asks, and no is the default.
           | `pacman -Qu` not empty means pacman's database is ahead of the
           | system: then `-Syu` with the package, not `-S` (§3).
           | For the AUR: maintainer, votes and age are shown, no verdict.
           | What needs sudo runs first. Enter takes row 1 only when it is
           | the name typed.

2026-12-27 | sudo stays unlocked only for steps that need it (user decision)
           | Replaces, for the shell, the 2026-12-24 choice to leave it open
           | for all. pacman, the AUR helper, restarts and the user's hooks
           | keep the terminal. Every other step runs without a controlling
           | terminal (`TIOCNOTTY`): it prints, reads keys and gets ^C as
           | before, but sudo files a remembered password under terminal and
           | session, so nothing there finds it. No second password for the
           | service question, and no `sudo -k`. A step that calls sudo itself
           | fails instead. With `timestamp_type=global` in sudoers it does
           | not help. AUR builds are still in reach: paru needs sudo. The
           | dashboard keeps its `sudo -k`.

2026-12-27 | What is installed is what was found (Sol's review)
           | An id says where: `pacman:extra/fd`, `flatpak:user/flathub/…`.
           | A bare pacman name means the first repository in pacman.conf, as
           | it does to pacman. Flatpak's two installations are searched one
           | by one. uv and pipx with an index of their own are not searched,
           | npm scopes from another registry are left out. Only a 404 is
           | "not there"; any other failure is named. Hooks run after a yes.

2026-12-27 | The question about services: all, helpers, choose (user request)
           | After an update `a` restarts every service offered, `h` the
           | quiet helpers, `c` opens the list, enter or esc is later. In the
           | list `0` is all, esc or an empty line none. Still nothing is
           | picked beforehand, and what would end the session is still left
           | out, so all cannot take it. Where only `checkservices` can list
           | the system's own, all is the user's: it runs by its number alone. `update` no longer says what it
           | leaves out (npm it cannot write to, named Flatpak installations)
           | unless npm was asked for by name; `status` does.

2026-12-27 | `tui::live`: one run with nothing drawn, for the desktop app
           | The app shows runs from the dashboard's own engine, so there is
           | one place that knows prompts, sudo and progress. The app has its
           | own repository and its own rules on what it shows (user decision).
           | pacman's "Proceed?" is answered for the person only when its list
           | is, package for package and version for version, what they just
           | confirmed; anything else is asked. It is never `--noconfirm`.

2026-12-27 | Search and install in the TUI: `/` on the dashboard (user's pick)
           | Laid out like the dashboard: sources left, results right, the
           | package under them. Marks hold across sources and searches; `i`
           | shows the commands, a second `i` runs exactly those, and that is
           | the yes for tools that do not ask. A source that fails keeps its
           | marks. Same search, plan and run as the CLI. What needs no sudo
           | always runs beside pacman, in a session of its own without the
           | password. Before each `i` paclens asks again whether updates are
           | pending and whether uv, pipx and npm still install from where
           | the package was found.

2026-12-27 | The desktop app has its own repository (user decision, #83)
           | paclens stays one plain cargo package with nothing graphical in
           | it. `paclens-gui` depends on it for the scan, the analysis and
           | the plans, so both show the same thing. For that `lib.rs` makes
           | those modules public. It is no API promise: they change when
           | paclens needs it, and the app follows.

2026-12-27 | Scan latency and package navigation
           | Two independent 350 ms stand-ins for the update check and news
           | took 757 ms together in release status. Starting them alongside
           | each other cut that to 375 ms. Pipe closure wakes the runner
           | between progress samples. The timeout covers inherited pipes too.
           | Search defers global npm checks until an install needs them.
           | The UI reads scan events before drawing, polls active jobs every
           | 30 ms and checks the idle clock and lock once per second. Keys
           | still wake it immediately. Package geometry, cursor and details
           | use one ordering per frame. Only visible rows need styled cells.
           | CLI history labels truncated logs. Package queries skip session logs.
           | Release comparison against e2f14f8, isolated PATH and XDG dirs.
           | A 145x40 no-color PTY replayed through vt100, seven-run medians.
           | With qi_small_system.txt and empty update output, the first
           | dashboard took 10 then 8 ms. The first populated pacman counts
           | took 265 then 47 ms. A fresh copy of the local scan with 1547
           | pacman packages opened in 25 ms in both builds. Sending 80 j
           | keys in that list, Esc and q took 114 then 51 ms to exit.
           | These are local fixture timings. Live network time varies.

2026-12-27 | A migration stops at the first failure
           | A second run could reuse the same timestamp, and a failed
           | backup did not stop later copies. Only parent directories use
           | mkdir -p. The reviewed backup and any new profile are created
           | exclusively at execution. Both executors keep the steps serial.
           | A cancelled or failed copy cannot arm removal. Only a complete
           | run gets rollback commands, since a partial backup may be unusable.

2026-12-28 | One pass over the whole program (user request)
           | The TUI opens on the last scan, stale or not, and checks behind
           | it. Numbers older than the check are dimmed and dated, and no
           | plan is built from them: an early `u` is kept until the check is
           | over, and nothing runs after one that failed. Another schema is
           | still never shown.
           | Every screen has one frame: wordmark and facts, bordered panes,
           | a key line. Reviews and settings are popups over a dimmed page.
           | `draw`, `app` and the scanner are split by screen and by lane.
           | `status --refresh` went from 4.1 to 1.8 s here: the
           | slow lookups run beside each other.

2026-12-28 | What an audit of the rules found (Sol)
           | `paclens pacman -S x` is refused while updates are pending: it
           | was a partial upgrade. Every removal, also `R`, asks `why` first
           | on the scan it is planned from; after a migration that is the
           | scan made after the copy. Who provides a dependency comes from
           | pacman's own Required By, and is Unknown where it names none. Rollback lines are absolute and quoted. A `pacman
           | -Qu` that fails with a message is an error, not "nothing". A run
           | ends when its step does, even if a child keeps the terminal.
           | Each `--config` file has its own scan cache.

2026-12-28 | go is a step only where go installed something
           | Its step is a shell loop over the bin directory, which put a
           | wall of text in every plan. A missing directory is success.

2026-12-30 | Exit codes and errors an agent can read
           | 0 done, 1 failed, 2 wrong usage, 3 needs a person, 4 refused by a
           | rule, 5 not found or ambiguous. Older meanings stay: `status
           | --check` 0/1/2 for status bars, 130 for ^C under full auto. With
           | `--format json` an error is one object on stdout, the text still on
           | stderr. Replaces "exit 1 with empty stdout" of 2026-11-24.

2026-12-30 | An agent prepares, a person runs
           | `--by` and `--reason` say who asks. They are shown before the tool's
           | questions, as a claim. Previews carry `hand_over`, the one command.
           | It looks everything up again when it runs: a preview is no promise.
           | Each run adds one `run:` line to the update log, which now is private
           | (0600) and at most 5 MiB, oldest days first. `history` shows the runs
           | for someone else. Nothing reads from it what is installed.

2026-12-30 | `update --unattended`: nobody is there
           | Off until `unattended = true`, the explicit yes of §4. It answers
           | what full auto answers. Any other question, a password or a long
           | silence ends that step, and exit 3 says a person is needed.
           | It scans first, against 2026-09-17: nobody reads the tools' own
           | lists, and the report needs the versions before.
           | The way to root is the user's and is tried before the first step,
           | hooks included. sudo only, `-n` or its own SUDO_ASKPASS, which gets
           | one try per command. No password passes through paclens. The
           | process is short-lived and in the foreground of its clock, so §11's
           | "no background privileged process" holds.
           | pacman is never killed: ^C at most, and paclens waits for it.
           | The AUR is left out, as the timer does.

2026-12-31 | Unattended, after review
           | Once pacman has its yes or logs "transaction started", silence does
           | not end it, and a stop from outside waits for it and starts nothing
           | more. "transaction completed" is not the end: hooks follow. Its
           | terminal stays open while it lives. One question still ends with ^C
           | after the yes: `:: … [Y/n]` from pacman itself, before it writes.
           | Flatpak is left out: its update removes end-of-life runtimes, and
           | --noninteractive says yes. Nothing is removed that was not asked for.
           | Each root command needs a rule sudo itself names, or SUDO_ASKPASS;
           | a remembered login proves nothing. A hook's sudo needs a rule too.
           | paclens prints a sudoers line for its own steps only.
           | pacman.log's changes count if our pacman ended well or was seen to
           | start writing. They are what changed while it ran, not proof of who.
           | Log writes and the cut share one file lock.
           | A stopped step is exit 3 before `ignore_failures` is looked at.
           | pacman's log is where `pacman-conf LogFile` says.
           | A JSON search that finds nothing is exit 0, as before.
```

---

## 14. Releases

`CLAUDE.md` says what the numbers mean — a minor is a capability you can point
at, a patch is fixes and polish. This is when each one happens.

**A milestone is not a release.** The milestones are deliberately different
sizes; one theme is eighteen issues and another is five. Tying a tag to a
milestone boundary therefore means months with nothing to install, followed by
a release too large for anyone to read the notes for. A milestone is a theme
you work through. A minor is a sentence you can write once some slice of it is
finished.

Broader sources alone should produce several minors:

- *"paclens now works with yay and pikaur, not just paru."*
- *"paclens now sees cargo-installed binaries."*
- *"overlaps now span every source, not just Flatpak against pacman."*

None of those is a milestone boundary and every one of them is a release.

The test for a minor has the same shape as the one in §1: **can you say what it
does in one sentence with no "except" in it?** If the sentence needs a caveat —
the source is detected but not updatable, the overlap is found but not
explained — it is not done. Shipping it spends the single impression a new user
gives you on something visibly half-built.

**A patch ships whenever there are fixes worth having and nothing new.** There
is no minimum size. One wrong number is enough on its own: §3 says a number that
would mislead is not shown, and a number that ships wrong is the same defect a
release later.

### What forces a release rather than invites one

- **A parser break.** Upstream changes its output, paclens reads it wrong, and
  everything downstream is wrong with it — the update count, the graph, the
  reclaimable figure. §10 lists the fragile points. When one of them goes, the
  tool is lying until a tag ships, so it ships the same day.
- **Anything touching privilege.** A defect in what runs as root, or in what
  the AUR helper is handed, does not wait for company.

**The minor is the maintainer's call, not the changelog's.** Work accumulates
on patches until it feels substantial enough to be worth a number — capability
by capability is the test in this section, and whether enough of them have
landed is a judgement only the person shipping it makes. Do not propose a minor
because the diff looks big; propose the release, and let the number be asked
for (2026-09-14).

Everything else is judgement, with one guardrail: **do not let `main` sit far
ahead of a tag while it carries something user-visible.** Unreleased work helps
nobody, and once paclens is on the AUR the tag is the only thing most people
ever see. A month is roughly where that starts costing something.

### Publishing outranks features

Until paclens is installable — an AUR package and a crates.io entry, not just a
git tag — the version number is a private note to yourself, and every capability
added before then reaches exactly the same zero users. Distribution is not the
reward for finishing the features; it is the thing that makes finishing them
matter.

---

## 15. Amending this

Rules move to defaults, and defaults become rules, when the evidence changes.
That is fine — it is what the decisions log in §13 is for. What is not fine is a rule
quietly eroding because it was inconvenient one afternoon.

So: changing anything here is a deliberate act. Record it, date it, and say what
changed your mind.
