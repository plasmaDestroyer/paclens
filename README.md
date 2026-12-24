# paclens

A TUI-first **pacman + AUR + Flatpak** inspection and update tool for **Arch Linux**.

paclens puts pacman, the AUR, Flatpak and cargo on one dashboard: update them
all from one place, ask *why* anything is installed and what removing it would break,
spot apps you have installed both natively **and** as a Flatpak, and see what
orphans and caches are eating your disk — all without paclens ever touching
your system uninvited.

```
+ paclens -------------------------------------------------------------------+
| + sources -----------------------++ pending updates · pacman (62) --------+ |
| |       SOURCE       INST  UPD   || linux    6.9.1  -> 6.9.2              | |
| | > [x] pacman       1832   62   || mesa     24.0   -> 24.1               | |
| |   [x] flatpak        12    0   || ...                                   | |
| +--------------------------------+|                                       | |
| + attention ---------------------+|                                       | |
| | - plan          2 sources      ||                                       | |
| | - config files  3 to merge     ||                                       | |
| | - orphans       3              ||                                       | |
| +--------------------------------++---------------------------------------+ |
| enter packages  .  space toggle  .  u update  .  ? keys  .  q quit          |
+-----------------------------------------------------------------------------+
```

paclens is **not** a package manager. It wraps `pacman` and `flatpak`, reads
their state, and presents it. Updates run the real commands in a terminal
emulated inside the TUI — sudo and pacman prompt you exactly as they would in
your shell. It removes a package only from its `why` report, only when nothing
needs it, and only one at a time.

## Features

- **One dashboard** — sources, pending updates, cache/orphan/overlap counts,
  and the update plan, live on one screen.
- **Accurate update detection** — `checkupdates` (pacman-contrib) so counts
  are right even with a stale sync DB; falls back to `pacman -Qu` with a
  staleness warning. Flatpak apps *and* runtimes. AUR packages via `paru`
  (their own source row; `paru -Syu` runs unprivileged in the console), with
  optional `--devel` checks for `-git` packages.
- **Updates in a real terminal** — the update runs on a pty inside the TUI:
  sudo's password prompt, pacman's questions, colors and progress bars all
  work untouched. Ctrl-C interrupts the command, not the TUI. Optionally
  (`update.sudo_loop`, off by default) authenticate once at the start and keep
  the timestamp warm for the run, so a long AUR build does not stop halfway
  for a second prompt — sudo only, and it ends with the run.
- **`why` inspector** — install reason, reverse-dependency chain as a tree
  with per-edge confidence labels, what a removal would break or orphan, and
  a cautious verdict. Works for pacman, AUR (with PKGBUILD/VCS caveats),
  Flatpak apps and runtimes.
- **Overlap detector** — finds apps installed both natively and as Flatpaks
  (curated map → reverse-DNS → display name, each with a decreasing
  confidence label) and shows a side-by-side tradeoff: versions, profile
  locations and sizes, sandboxing, integration, which install is likely the
  one you actually use.
- **Migration advisory, then execution** — for each overlap, where both sides
  keep their config/data/cache (curated map at full confidence, XDG-convention
  guesses labeled as such), which direction consolidation would go, and the
  exact steps. `x` runs the copy: existing targets are staged into a
  timestamped backup directory first, the plan contains no `rm` anywhere, and
  the rollback commands are printed when it finishes. The source side is
  removed only after you launch the app and confirm it works — a separate,
  deliberate `R`.
- **Cleanup report** — orphan candidates derived from the dependency graph
  (no `pacman -Qtd`), unused Flatpak runtimes, and cache sizes with an
  *honest* reclaimable figure: an 11 GiB pacman cache that `paccache -rk3`
  would free nothing from says exactly that, rather than implying the total is
  cleanable. The AUR build cache (`~/.cache/paru`) gets its own row. Every
  suggestion is text for *you* to run.
- **Honest confidence** — every inference is labeled `confirmed`, `inferred`,
  or `unknown`. paclens never presents a guess as a fact.
- **Fast** — providers scan in parallel; the TUI opens instantly on the
  cached scan and refreshes in the background.

## Install

From the AUR. `paclens-bin` is the prebuilt binary and installs in seconds;
`paclens` compiles from source, which needs a Rust toolchain and a few minutes.
They are the same program — pick whichever you would rather wait for:

```sh
paru -S paclens-bin   # prebuilt
paru -S paclens       # from source
```

From crates.io, without an AUR helper. Same split — `binstall` fetches the
prebuilt binary, `install` compiles it:

```sh
cargo binstall paclens   # prebuilt
cargo install paclens --locked
```

From source:

```sh
git clone https://github.com/plasmaDestroyer/paclens
cd paclens
cargo install --path . --locked
```

`pacman-contrib` is a hard dependency — `checkupdates` is what makes the update
counts accurate rather than a reading of a possibly-stale sync DB, and
`paccache` is what makes the reclaimable cache figure honest.

**AUR helper — optional, and your choice.** paclens uses whichever of `paru`,
`yay` or `pikaur` it finds, preferring them in that order, and you can pin one
in the config. paru is the one I use and the one best tested; the others are
supported because forcing a second AUR helper on someone who already has one
would be rude. Without any of them, AUR packages still *list* — only update
detection and the update step go away.

`flatpak` is optional too; without it the Flatpak sources simply do not appear.

## Usage

`paclens` opens the TUI. Keys:

| Key | Where | Action |
|---|---|---|
| `↑/↓` `j/k` | everywhere | move |
| `←/→` `h/l` | dashboard, history | switch pane focus |
| `space` | dashboard | toggle a source in/out of the update plan |
| `u` | dashboard | show the commands an update runs, the same key again runs them (pty console; sudo/pacman prompt as usual) |
| `enter` / `i` | dashboard | open the selected source's package list |
| `o` / `c` | dashboard | overlap screen / cleanup screen |
| `S` | dashboard | restart services that still run replaced files: pick them, see the command, `enter` runs it |
| `H` | dashboard | history screen — what past upgrades changed |
| `p` | dashboard | the failed run as a prompt for an AI chat; `y` copies it, nothing is sent |
| `r` / `L` | dashboard | refresh scan / view the update log |
| `enter` | package list | expand why, including cached downgrade advice. Scroll with `j` / `k`, close with `esc` |
| `/` | package list | fuzzy filter |
| `s` | package list | cycle sort: size → updates → reason → name |
| `b` | package list | rebuild an AUR package: shows the command, `b` again runs it |
| `[` `]` | package list | move the divider between the table and the pane |
| `enter` | overlaps | migration report for the selected overlap |
| `d` | overlaps | flip the migration direction |
| `x` | overlaps | run the migration copy — backup first, unprivileged |
| `R` | overlaps | remove the source side — armed only after a clean copy |
| `enter` | cleanup | why report for the selected orphan |
| `R` | open why report | remove that package: shows the command, `R` again runs it. Not offered when something needs it or paclens cannot tell |
| `p` / `a` | cleanup | clean the pacman cache / AUR build files: shows the command, the same key again runs it |
| `enter` / `l` | history | scroll the selected transaction's packages |
| `esc` | everywhere | back / unwind |
| mouse wheel | everywhere | scroll the pane under it, or the output of a run. Hold shift to select text with the mouse |
| `pgup` / `pgdn` | finished run | scroll its output; with shift while it runs |
| `v` | dashboard and lists | cycle `plain` (rounded panes), `bars` (open sections and comparisons), `solid` (filled headings and selection). Save a favourite with `look` under `[general]` |
| `q` | everywhere | quit |

After an update that changed packages, `paclens update` asks about services
still running the old files: `y` restarts a few system helpers nobody notices,
`p` lets you pick, `enter` leaves it. Full auto restarts only those helpers and
names the rest. It never touches your own services, and with a new kernel it
leaves everything to the reboot. `restart_services` under `[update]` is `ask`,
`auto` or `never`.

When an update replaces the running kernel, systemd, glibc, dbus, microcode,
firmware or the nvidia driver, paclens says a reboot is due, on the dashboard
too, with one desktop notification (`notify_reboot = false` turns that off).

`plain` is the default. With `bars`, compare pending counts against the
largest exact count and package sizes against the largest in the list.
During a scan, only measured work gets a bar. A run shows how many steps
have exited, including failures, even after you hide the console with `esc`.
Press `u` to return to it.

Everything is also available headless:

```sh
paclens status            # dashboard summary to stdout
paclens update            # sudo once, then every source; the tools ask their own questions
paclens update --dry-run  # print the exact commands instead
paclens status --format json  # machine output (also why, overlaps, cleanup)
paclens status --check    # one line for a status bar: 0 up to date, 1 pending, 2 unknown
paclens update flatpak uv:ruff,black   # these sources, or these packages in one
paclens update --raw      # just the commands, one after another: no view, no report
paclens rebuild <aur-package>  # build it again at the same version
paclens update --disable pacman,aur  # every source but these (--only a,b: just these; status takes both too)
paclens cleanup           # one line per finding; --all for the lists
paclens update --auto     # answers "Proceed with installation?" for you, after a warning
paclens update --parallel # flatpak, cargo and the like run beside pacman (`update.parallel` for always, dashboard too)
paclens restart           # services still running replaced files: pick which to restart
paclens why firefox       # why is this installed, what breaks without it
paclens overlaps          # Flatpak/native duplicates with tradeoffs
paclens migrate firefox         # where both sides keep data + the steps
paclens migrate firefox --run   # run the copy: plan, y/N, backup, rollback block
paclens history                 # what past upgrades changed, newest first
paclens history --package firefox   # one package: every line the log has
paclens pacman -Syu             # pacman under the live view; installs and upgrades (-S) only
paclens transcript              # the last pacman run under the view (`pacman` or `update`), as printed
paclens transcript --prompt     # the last failed run as a prompt for an AI chat (| wl-copy)
```

(Or press `c` on the dashboard for the same report in the TUI.)

`--refresh` forces a re-scan, `--no-color` gives plain ASCII output,
`--config <path>` uses an alternate config.

## Configuration

`~/.config/paclens/config.toml`, created with defaults on first run. See
[`config.default.toml`](config.default.toml) for the full annotated schema:
cache TTL, source toggles, provider timeout, why depth, overlap ignore list
and extra mappings, orphan ignore list, color theme, log level, and the
pacman view's `[update] layout` and `motif`.

## Design principles

1. **Explain before acting.** Nothing runs without showing exactly what will.
2. **Safety over aggression.** When in doubt, do nothing.
3. **Honest confidence.** Inference is labeled, never promoted.
4. **The pipeline.** scan → analyze → plan → confirm → execute. No "fix all" button.
5. **One source of truth.** Every view reads from the same scan.

[`design.md`](design.md) is the full statement — what paclens will and will not
do to your system, and the reasoning behind every rule. Worth reading before you
let anything near your package manager.

## License

MIT — see [LICENSE](LICENSE).

### Checks and updates on a timer

```sh
paclens timer on             # check every hour
paclens timer on --update    # also install what needs no password
paclens timer status         # what it runs, and when
paclens timer off
```

Off until you turn it on. It is a systemd user timer, so nothing stays running
in between. `--every 1d` changes how often, `--only` and `--disable` choose the
sources `--update` covers, and the commands are shown when you turn it on.

`--update` runs your own Flatpaks, cargo, rustup, uv, pipx, npm, go and brew.
pacman and the AUR are never updated this way: they need your password and
your answers. Set `notifications = "on_updates"` in `[general]` to be told when
something is waiting. Run `paclens timer on` again after changing your `PATH`
or moving the binary.
