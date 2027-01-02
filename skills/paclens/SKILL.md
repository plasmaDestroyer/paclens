---
name: paclens
description: Look after the packages of this Arch Linux machine with paclens. Use to find, install or update software (pacman, AUR, Flatpak, cargo, uv, npm and more), or to explain what is installed and why.
---

# paclens

You prepare, the person runs. Add `--format json` wherever it is offered.

1. Search: `paclens search ripgrep --format json`. Take the `id` of the result
   you mean, as it is: `pacman:extra/ripgrep`. A bare name can mean several.
2. Preview: `paclens install ID --dry-run --format json --by YOUR-NAME --reason "why, in a line"`.
   Read `steps` and `blocked`. `pending_updates` above 0: the system is
   updated in the same go.
3. Give the person the `hand_over` command, exactly, to run in their own
   terminal. They see your name and reason first, then the tool's questions.

Updates go the same way: `paclens update --dry-run --format json --by … --reason …`.

To look, never to change: `paclens status`, `why NAME`, `overlaps` and
`cleanup` with `--format json`, and `paclens history`. An orphan in `cleanup`
is a question, not a package to delete: read its `may_be_needed`.

## Unattended

Only if the person set it up: `paclens update --unattended --format json`.
A `--dry-run` of it exits 0 even when it cannot run: read `blocked`.
Do not put a time limit on it; it ends by itself. Afterwards tell them what
`changed` while it ran, and everything in `needs_person`. AUR and Flatpak updates are
always left to them.

## Exit codes

- 0 done
- 1 failed: read the message, do not just retry
- 2 wrong usage
- 3 needs a person: hand it over
- 4 refused by a rule: do not work around it
- 5 not found, or ambiguous: `error.ids` has what may be meant. A JSON search
  that finds nothing is 0, with empty `results`

`paclens status --check` is different: 0 up to date, 1 updates, 2 unknown.

## Never

- answer a tool's question for the person, or use `--noconfirm`
- ask for, store or type a password, or write to `/etc/sudoers.d`
- turn on `unattended` in the config yourself
- update one pacman package alone (`pacman -Sy NAME`)
- remove packages because a list calls them orphans
