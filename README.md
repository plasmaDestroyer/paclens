# paclens

A TUI-first **pacman + AUR + Flatpak** inspection and update tool for **Arch Linux**.

On Garuda and Omarchy it runs the distro's own updater. On SteamOS and distros
without pacman it covers everything except the system's own packages.

paclens puts pacman, the AUR, Flatpak and a dozen other tools (cargo, uv, npm,
brew, mise, AppImages …) on one dashboard: update them all from one place, ask *why* anything is installed and what removing it would break,
spot apps you have installed both natively **and** as a Flatpak, and see what
orphans and caches are eating your disk — all without paclens ever touching
your system uninvited.

```
 paclens   2 updates available                                2 sources selected
+[Sources]----------------------------++ pending updates - pacman (2) ---------+
|      SOURCE   INST  UPD STATUS      || linux                 6.9.1 -> 6.9.2 |
|> [x] pacman   1832    2 * ok        || mesa                    24.0 -> 24.1 |
|  [x] flatpak    12    0 * ok        ||                                      |
+-------------------------------------+|                                      |
+ Attention --------------------------+|                                      |
| - config files  3 to merge          ||                                      |
| - orphans       3                   ||                                      |
| - scanned       just now            ||                                      |
+ Auto off  Parallel on  Restart ask -++--------------------------------------+
u update  ^v move  <> pane  enter open  space toggle  a auto  ? keys  q quit
```

paclens is a front end, **not** a package manager of its own. It wraps `pacman` and `flatpak`, reads
their state, and presents it. Updates run the real commands in a terminal
emulated inside the TUI — sudo and pacman prompt you exactly as they would in
your shell. It removes a package only from its `why` report, only when nothing
needs it, and only one at a time.

## Features

- **One dashboard** — browse sources with ↑/↓. The right pane previews
  the selected source’s updates. Empty sources disappear once checked unless
  they failed. Attention shows findings, `a` the auto settings.
  Press `u` to review the commands. While updating, the same table shows step
  status alongside pacman phases, transfers and parallel activity.
- **Accurate update detection** — `checkupdates` (pacman-contrib) so counts
  are right even with a stale sync DB; falls back to `pacman -Qu` with a
  staleness warning. Flatpak apps *and* runtimes. AUR packages via `paru`
  (their own source; `paru -Syu` runs unprivileged in the console), with
  optional `--devel` checks for `-git` packages.
- **Live updates** — see the download percentage at a glance. During a hook,
  watch elapsed time alongside the historical median when available.
  Type the sudo password in the hidden field. Press F4 for the underlying
  terminal. Detected prompts and pagers open it automatically. Ctrl-C
  interrupts the run. One sudo password covers the run by default.
  Set `update.sudo_loop = false` to turn off the keepalive.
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
  exact steps. Press `x` to review and `x` again to copy. The plan backs up
  existing targets first and contains no `rm`. A backup name collision, an
  unexpected new target or a failed step stops the run. Inspect any partial
  copies before retrying. After a clean copy, launch
  the new installation and verify it works. Press `R` to review source
  removal and `R` again to confirm.
- **Cleanup report** — orphan candidates derived from the dependency graph
  (no `pacman -Qtd`), unused Flatpak runtimes, and cache sizes with an
  *honest* reclaimable figure: an 11 GiB pacman cache that `paccache -rk3`
  would free nothing from says exactly that, rather than implying the total is
  cleanable. The AUR build cache (`~/.cache/paru`) gets its own row. Review
  one action at a time before running it.
- **Honest confidence** — every inference is labeled `confirmed`, `inferred`,
  or `unknown`. paclens never presents a guess as a fact.
- **Startup** — the TUI opens on the last scan at once, says how old it is, and
  checks behind it. Nothing runs on old numbers: `u` waits for the check.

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
| `T` | TUI | preview themes with ↑/↓, Enter saves, Esc restores |
| `←/→` `h/l` | dashboard | cycle Sources, pending updates and Attention in either direction |
| `esc` | dashboard | return focus to Sources |
| `←/→` `h/l` | packages, overlaps, cleanup, storage, history | list / details |
| `space` | dashboard | toggle a source in/out of the update plan |
| `u` | dashboard | review commands, press again to run, or return to a hidden update |
| `/` | dashboard | search every source: `space` marks, `i` shows the commands, `i` again installs |
| `F4` | update | toggle the real terminal |
| `esc` | update | return from the terminal, then hide the run |
| `j/k` / `y/n` | installation question | scroll packages / submit yes or no |
| `enter` / `F2` | finished update | close / dismiss held output |
| `p` / `S` | finished update | inspect a failure / review stale services |
| `enter` / `i` | dashboard | open the selected source's package list |
| `o` / `c` / `s` | dashboard | overlaps / cleanup / storage |
| `S` | dashboard | restart stale services: pick, see the command, `enter` runs it |
| `H` | dashboard | history screen — what past upgrades changed |
| `p` | dashboard | the failed run as a prompt for an AI chat; `y` copies it, nothing is sent |
| `a` | dashboard | auto settings, one letter each: `a` full auto, `p` parallel, `r` restart services, `s` one password, `n` reboot notice, `c` cleanup after. `w` saves them to the config |
| `r` / `L` | dashboard | refresh scan / view the update log |
| `enter` | package list | expand why, including cached downgrade advice. Scroll with `j` / `k`, close with `esc` |
| `/` | package list | fuzzy filter |
| `s` | package list | cycle sort: size → updates → reason → name |
| `b` | package list | rebuild an AUR package: shows the command, `b` again runs it |
| `[` `]` | package list | move the divider between the table and the pane |
| `enter` | overlaps | migration report for the selected overlap |
| `d` | overlaps | flip the migration direction |
| `x` | migration | review the backup and copy commands, then press `x` to run |
| `R` | after a clean copy | verify the target first, then review removal and press `R` again to run |
| `enter` | cleanup | why report for the selected orphan |
| `R` | open why report | remove that package: shows the command, `R` again runs it. Not offered when something needs it or paclens cannot tell |
| `p` / `a` | cleanup | clean the pacman cache / AUR build files: shows the command, the same key again runs it |
| `enter` / `l` | history | scroll the selected transaction's packages |
| `esc` | everywhere | back / unwind |
| mouse wheel | everywhere | scroll the pane under it, or the output of a run. Hold shift to select text with the mouse |
| `pgup` / `pgdn` | terminal | scroll its output; with shift while it runs |
| `q` | everywhere | quit |

After an update, `paclens update` asks about stale services: `a` restarts all,
`h` only small system helpers, `c` opens the list, `enter` skips. Full auto restarts only
the helpers, and none while a new kernel waits for a reboot. Set
`restart_services` under `[update]` to `ask`, `auto` or `never`.

paclens also says when a reboot is due (kernel, systemd, glibc, dbus, microcode,
firmware, nvidia driver), once as a desktop notification: `notify_reboot`.

Press `h` for sources and `l` for changes, then `l` again for attention.
The wheel scrolls the section under it. A review that cannot show every
command blocks execution. Enlarge the window or narrow the selection.
The old `general.look` setting is accepted and ignored.

During a scan, only measured work gets a bar. A run shows how many steps
have exited, including failures, even after you hide the run with `esc`.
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
paclens search ripgrep    # every source at once: repos, AUR, Flatpak, cargo, uv, npm
paclens install ripgrep   # asks which source if several have it, then runs that tool (--dry-run to look)
paclens install aur:paru flatpak:org.gimp.GIMP   # from these
paclens rebuild <aur-package>  # build it again at the same version
paclens update --disable pacman,aur  # every source but these (--only a,b: just these; status takes both too)
paclens cleanup           # one line per finding; --all for the lists
paclens update --auto     # answers "Proceed with installation?" for you, after a warning
paclens update --parallel # flatpak, cargo and the like run beside pacman (`update.parallel` for always, dashboard too)
paclens restart           # pick stale services to restart
paclens why firefox       # why is this installed, what breaks without it
paclens overlaps          # Flatpak/native duplicates with tradeoffs
paclens migrate firefox         # where both sides keep data + the steps
paclens migrate firefox --to flatpak   # pick the direction
paclens migrate firefox --run   # run the copy: plan, y/N, backup, rollback block
paclens history                 # what past upgrades changed, newest first
paclens history --package firefox   # one package in the last 4 MiB of pacman.log
paclens history --limit 5       # only the last five
paclens pacman -Syu             # pacman under the live view; installs and upgrades (-S) only
paclens transcript              # the last pacman run under the view (`pacman` or `update`), as printed; plain lines in a pipe
paclens transcript --prompt     # the last failed run as a prompt for an AI chat (| wl-copy)
```

(Or press `c` on the dashboard for the same report in the TUI.)

Exit codes: 0 done, 1 failed, 2 wrong usage, 3 needs a person, 4 refused by a
rule, 5 not found or ambiguous. `search --format json` that finds nothing is 0,
with an empty list. `status --check` keeps its own: 0 up to date,
1 updates, 2 unknown. ^C under full auto is 130. With `--format json` an error
is a JSON object on stdout too.

## For AI agents

`paclens skill` prints a skill file; save it where your agent looks, for
Claude Code `~/.claude/skills/paclens/SKILL.md`. The agent searches and
previews, and hands you one command. You run it, and see who says they asked
and why before the tool's own questions:

```sh
paclens install pacman:extra/ripgrep --by=claude '--reason=to search the code'
```

The name is a claim, not proof. `--dry-run --format json` on `install` and
`update` gives the agent the commands and that line.

Every run leaves one line in `~/.local/share/paclens/logs`: who asked, the
commands, what changed while it ran, the result. Private to you, 5 MiB at most.
`paclens history` shows the runs someone else asked for.

## Unattended updates

```sh
paclens update --unattended                 # nobody is here
paclens update --unattended --dry-run       # what it would run, and whether it could (always exit 0)
paclens update --unattended --format json   # the report for a program
```

Off until `unattended = true` under `[update]`: nobody then looks at what gets
installed. It answers pacman's "Proceed with installation?" and nothing else.
Another question, a password, or an hour of silence ends that step. Once
pacman has its yes, silence never ends it: paclens waits until it is through. The report
says what changed while it ran, what failed and what needs you: questions, `.pacnew` files,
a reboot, services, news. Exit 3 means a question, a password or a stop was in the way.
The AUR is left out, as with the timer, and so is Flatpak: its update also
removes runtimes that are out of support. The report lists what waits there. It
never reboots. `restart_services = "never"` also stops it from restarting the
few small helpers.

pacman needs root. How is your choice; paclens never sees a password and never
writes to `/etc`. With no way in, it exits 3 before anything has run.

| Way | What it gives away |
|---|---|
| A sudoers rule for one command (below) | Any program running as you can start a full upgrade and answer its questions |
| `SUDO_ASKPASS=/path/to/program` | Whatever can run that program has your password, so all of root. paclens lets it try once per command: a wrong one counts as two failed tries, and Arch locks the account for 10 minutes after three |
| `NOPASSWD: ALL` | Any program running as you is root, build scripts from cargo and npm included |
| A group with a rule of its own | The same as its rule, for everyone in it |

```
# sudo visudo -f /etc/sudoers.d/paclens
YOU ALL=(root) NOPASSWD: /usr/bin/pacman -Syu
```

paclens asks sudo about each command first (`sudo -n -ll -- COMMAND`) and runs
nothing unless a NOPASSWD rule covers it, or `SUDO_ASKPASS` gets it in. With
`Defaults listpw=always` sudo will not say, so the answer is no. Your own
`pre_commands` and `post_commands` get no `SUDO_ASKPASS`: a plain
`sudo COMMAND` there needs a rule of its own, anything more involved is refused. A `sudo`
inside a script they start is not seen.

With no way in, the error shows the rule for the steps that were due. It covers
just those commands. It does not cover AUR helpers (they call
pacman with other arguments), `pacman -S NAME`, `sudo` in your own
`pre_commands`, or restarting system services. `/usr/bin/pacman` without the
arguments would be all of root: `pacman -U` runs any package's scripts.

On a clock, as a systemd user timer:

```ini
# ~/.config/systemd/user/paclens-update.service
[Service]
Type=oneshot
ExecStart=/usr/bin/paclens update --unattended
TimeoutStartSec=infinity
# Stopping the unit tells only paclens, which waits for pacman to end.
KillMode=mixed
TimeoutStopSec=infinity

# ~/.config/systemd/user/paclens-update.timer
[Timer]
OnCalendar=daily
Persistent=true
[Install]
WantedBy=timers.target
```

Do not put a time limit around it: a kill in the middle of pacman can leave
the system half updated. A normal stop waits until pacman is through.

`--refresh` forces a re-scan, `--no-color` gives plain ASCII output,
`--config <path>` uses an alternate config, `--debug` logs more. `search --limit`
and every other flag: `paclens <command> --help`.

## Configuration

`~/.config/paclens/config.toml`, created with defaults on first run. See
[`config.default.toml`](config.default.toml) for the full annotated schema:
cache TTL, source toggles, provider timeout, why depth, overlap ignore list
and extra mappings, orphan ignore list, color theme and log level.

### Terminal colours

Press `T` to try a palette on the current screen. Use Up and Down to preview,
Enter to save `general.color_theme` or Esc to cancel. A filter, password field
or child terminal receives its own input, including `T`.

The default `terminal` follows your ANSI colours and leaves the background
alone. Older `dark` and `light` settings still select it. For a built-in
palette, your terminal must advertise `COLORTERM=truecolor` or `24bit`.
Otherwise the picker reports the fallback to `terminal`.

- Dark palettes include `catppuccin-mocha`, `rose-pine`, `everforest`,
  `gruvbox`, `nord`, `kanagawa` and `flexoki-dark`.
- Light palettes include `catppuccin-latte`, `gruvbox-light` and `flexoki-light`.

`none`, `--no-color` and non-empty `NO_COLOR` override the picker and use
ASCII. Named palettes apply only to the TUI. The CLI and `paclens pacman`
keep their ANSI colours. The embedded terminal preserves child colours.

## Design principles

1. **Explain before acting.** Nothing runs without showing exactly what will.
2. **Safety over aggression.** When in doubt, do nothing.
3. **Honest confidence.** Inference is labeled, never promoted.
4. **The pipeline.** scan → analyze → plan → confirm → execute. No "fix all" button.
5. **One source of truth.** Every view reads from the same scan.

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

`--update` runs your own Flatpaks, cargo, rustup, uv, pipx, npm, pnpm, go, brew,
mise, GitHub CLI extensions, AppImages in Gear Lever, and Podman containers
marked for auto-update.
pacman and the AUR are never updated this way: they need your password and
your answers. Set `notifications = "on_updates"` in `[general]` to be told when
something is waiting. Run `paclens timer on` again after changing your `PATH`
or moving the binary.
