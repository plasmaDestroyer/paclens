//! Processes still running against files an upgrade replaced (design §3, #4).
//!
//! Most upgrades do not need a reboot; they need a handful of services
//! bounced. A running process keeps its old library mapped even after the file
//! is gone, so it works until it tries to load something new — and then fails
//! hours later, far from the upgrade that caused it.
//!
//! Every finding here is **inferred** (P3). A deleted mapping proves the file
//! on disk changed, not that anything is broken: a long-lived process may
//! never touch the missing code, and restarting is a cost of its own. So this
//! reports, and what gets restarted is picked by hand from a list.

use serde::{Deserialize, Serialize};

/// Which manager owns the unit, which decides whether restarting it needs
/// privilege — and whether paclens could see it at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitScope {
    /// `systemctl --user` — the caller's own session, no privilege needed.
    User,
    /// `sudo systemctl` — system-wide.
    System,
}

/// One process the scanner found holding a deleted file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleProcess {
    pub pid: u32,
    /// `/proc/<pid>/comm` — the short name, which is what a reader recognises.
    pub comm: String,
    /// The systemd unit from the process's cgroup, when it has one. A process
    /// outside any unit (a bare fork, a container) has none, and there is no
    /// command to suggest for it.
    pub unit: Option<String>,
    pub scope: Option<UnitScope>,
    /// The replaced file that made this a finding. `checkservices` reports
    /// only the unit; naming the file is the difference between "something
    /// changed" and "the binary you are running is gone".
    #[serde(default)]
    pub file: String,
}

/// A unit worth restarting, with the processes that say so.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StaleUnit {
    pub unit: String,
    pub scope: UnitScope,
    /// Process names, deduplicated, in the order found.
    pub processes: Vec<String>,
    /// The replaced files behind those processes, deduplicated.
    pub files: Vec<String>,
    /// Restarting this one ends the session it belongs to.
    pub session_critical: bool,
}

impl StaleUnit {
    /// A restart command only for a service safe to suggest restarting.
    pub fn restart_command(&self) -> Option<String> {
        if self.session_critical || !self.unit.ends_with(".service") {
            return None;
        }
        Some(match self.scope {
            UnitScope::User => format!("systemctl --user restart {}", self.unit),
            UnitScope::System => format!("sudo systemctl restart {}", self.unit),
        })
    }
}

/// Login screens: restarting one ends the session it started. As patterns for
/// `checkservices -i`, which reads them as grep does.
const DISPLAY_MANAGERS: &[&str] = &[
    "gdm.service",
    "sddm.service",
    "lightdm.service",
    "greetd.service",
    "ly.*.service",
    "plasmalogin.service",
    "cosmic-greeter.service",
];

/// Names, as `/proc` cuts them, of programs every window hangs off. A desktop
/// can run one as a service, under any unit name.
const COMPOSITORS: &[&str] = &[
    "Hyprland",
    "kwin_wayland",
    "kwin_wayland_wr",
    "kwin_x11",
    "gnome-shell",
    "sway",
    "niri",
    "river",
    "labwc",
    "wayfire",
    "cosmic-comp",
    "Xorg",
    "Xwayland",
];

/// The system half, which only root can see. `checkservices` lists what it
/// found and asks before it restarts any of it; it leaves out logind and dbus
/// by itself, and the login screens because it is told to.
pub fn system_check_command() -> Vec<String> {
    let mut command: Vec<String> = ["checkservices", "-P", "-F"].map(String::from).into();
    for name in DISPLAY_MANAGERS {
        command.extend(["-i".to_string(), name.to_string()]);
    }
    command
}

/// The same search, only listing what it found.
pub fn system_list_command() -> Vec<String> {
    let mut command = system_check_command();
    command.extend(["-L", "-R"].map(String::from));
    command
}

/// The services in what [`system_list_command`] printed: one quoted name a line.
pub fn parse_system_list(text: &str) -> Vec<StaleUnit> {
    let mut units: Vec<StaleUnit> = Vec::new();
    for line in text.lines() {
        let quoted = line
            .trim()
            .strip_prefix('\'')
            .and_then(|l| l.strip_suffix('\''));
        let Some(name) = quoted.filter(|n| n.ends_with(".service")) else {
            continue;
        };
        if units.iter().all(|u| u.unit != name) {
            units.push(StaleUnit {
                unit: name.to_string(),
                scope: UnitScope::System,
                processes: Vec::new(),
                files: Vec::new(),
                session_critical: is_session_critical(name),
            });
        }
    }
    units
}

/// System helpers that hold no connection, job or window: they come back
/// within a second and nobody notices. The only ones restarted without a
/// person picking them, so a service not named here waits for one.
const QUIET_HELPERS: &[&str] = &[
    "accounts-daemon.service",
    "avahi-daemon.service",
    "colord.service",
    "switcheroo-control.service",
    "systemd-hostnamed.service",
    "systemd-journald.service",
    "systemd-localed.service",
    "systemd-oomd.service",
    "systemd-resolved.service",
    "systemd-timedated.service",
    "systemd-timesyncd.service",
    "systemd-udevd.service",
    "systemd-userdbd.service",
    "upower.service",
];

/// Can this one be restarted without asking? Never a service of the user's
/// own session: it can be the app they work in, or their sound.
pub fn is_quiet_helper(unit: &StaleUnit) -> bool {
    unit.scope == UnitScope::System && QUIET_HELPERS.contains(&unit.unit.as_str())
}

/// The units `pid` and everything that started it run in, given each process's
/// parent and cgroup. Restarting one would end the run that asked for it.
pub fn own_units(mut pid: u32, read: impl Fn(u32) -> Option<(u32, String)>) -> Vec<String> {
    let mut units = Vec::new();
    while pid > 1
        && let Some((parent, cgroup)) = read(pid)
    {
        if let Some((unit, _)) = unit_from_cgroup(&cgroup)
            && !units.contains(&unit)
        {
            units.push(unit);
        }
        pid = parent;
    }
    units
}

/// Units whose restart takes the graphical session — and everything running
/// inside it — down with them. Never suggested casually.
fn is_session_critical(unit: &str) -> bool {
    const CRITICAL: &[&str] = &[
        "display-manager.service",
        "graphical-session.target",
        "plasma-ksmserver.service",
        "dbus-broker.service",
        "dbus.service",
        // Restarting logind ends every session it tracks. checkservices
        // refuses to touch this one too, along with dbus-broker.
        "systemd-logind.service",
    ];
    // `session-9.scope` is the login session itself, and `user@1000.service`
    // is the whole user manager: both take everything with them.
    let login = DISPLAY_MANAGERS
        .iter()
        .any(|name| match name.split_once(".*") {
            Some((start, _)) => {
                unit == format!("{start}.service") || unit.starts_with(&format!("{start}@"))
            }
            None => unit == *name,
        });
    login
        || unit.starts_with("session-") && unit.ends_with(".scope")
        || unit.starts_with("user@")
        || unit.starts_with("user-") && unit.ends_with(".slice")
        || CRITICAL.contains(&unit)
}

/// The unit and scope named by a cgroup v2 line, e.g.
/// `0::/user.slice/user-1000.slice/user@1000.service/app.slice/foo.service`.
///
/// As systemd reads it: the first part under the slices is the unit, so a
/// service inside a container is the container, never a namesake out here. A
/// process sitting directly in a slice has none. A scope is a finding, never a
/// restart command.
pub fn unit_from_cgroup(cgroup: &str) -> Option<(String, UnitScope)> {
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    let mut parts = path
        .split('/')
        .filter(|p| !p.is_empty() && !p.ends_with(".slice"));
    let first = parts.next()?;
    let (unit, scope) = match parts.next() {
        Some(unit) if first.starts_with("user@") && first.ends_with(".service") => {
            (unit, UnitScope::User)
        }
        _ => (first, UnitScope::System),
    };
    (unit.ends_with(".service") || unit.ends_with(".scope")).then(|| (unit.to_string(), scope))
}

/// Does this deleted mapping mean anything?
///
/// Two conditions, and both are needed. The mapping must be **executable** —
/// code the process can still jump into is what a restart fixes, while a
/// replaced font, locale archive or icon cache is not a reason to bounce
/// anything. And it must live under `/usr`, which is where package content
/// is: that rules out `/memfd:` JIT regions, deleted temp files, and a
/// developer's own build under `/home`.
///
/// Either condition alone is too loose, measurably. On one real machine 121
/// processes held some deleted mapping, 3 held an executable one, and only 2
/// held an executable one under `/usr` — the third was a Qt JIT memfd.
/// `checkservices`, which `arch-update` shells out to, takes the executable
/// half and then excludes `/memfd:` by name.
pub fn mapping_matters(perms: &str, path: &str) -> bool {
    // maps permissions are four characters, `r-xp`; the third is the
    // executable bit.
    perms.chars().nth(2) == Some('x') && path.starts_with("/usr/")
}

/// Group the processes into units worth restarting, most processes first.
///
/// A process with no unit is dropped rather than listed: there is no command
/// to suggest for it, and a finding a reader cannot act on is noise.
pub fn stale_units(processes: &[StaleProcess]) -> Vec<StaleUnit> {
    let mut out: Vec<StaleUnit> = Vec::new();
    for p in processes {
        let (Some(unit), Some(scope)) = (p.unit.as_ref(), p.scope) else {
            continue;
        };
        match out.iter_mut().find(|u| &u.unit == unit && u.scope == scope) {
            Some(existing) => {
                if !existing.processes.contains(&p.comm) {
                    existing.processes.push(p.comm.clone());
                }
                if !p.file.is_empty() && !existing.files.contains(&p.file) {
                    existing.files.push(p.file.clone());
                }
            }
            None => out.push(StaleUnit {
                unit: unit.clone(),
                scope,
                processes: vec![p.comm.clone()],
                files: if p.file.is_empty() {
                    Vec::new()
                } else {
                    vec![p.file.clone()]
                },
                session_critical: is_session_critical(unit),
            }),
        }
    }
    for unit in &mut out {
        unit.session_critical |= unit.processes.iter().any(|p| COMPOSITORS.contains(&&**p));
    }
    // Session-critical last: they are the ones a reader must not run without
    // thinking, so they do not head the list.
    out.sort_by(|a, b| {
        a.session_critical
            .cmp(&b.session_critical)
            .then_with(|| b.processes.len().cmp(&a.processes.len()))
            .then_with(|| a.unit.cmp(&b.unit))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, comm: &str, cgroup: &str) -> StaleProcess {
        let (unit, scope) = match unit_from_cgroup(cgroup) {
            Some((u, s)) => (Some(u), Some(s)),
            None => (None, None),
        };
        StaleProcess {
            pid,
            comm: comm.to_string(),
            unit,
            scope,
            file: "/usr/lib/libcrypto.so.3".to_string(),
        }
    }

    #[test]
    fn cgroup_lines_name_the_unit_and_who_owns_it() {
        // Captured from a real machine.
        assert_eq!(
            unit_from_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire.service"
            ),
            Some(("pipewire.service".to_string(), UnitScope::User))
        );
        assert_eq!(
            unit_from_cgroup("0::/system.slice/NetworkManager.service"),
            Some(("NetworkManager.service".to_string(), UnitScope::System))
        );
        assert_eq!(
            unit_from_cgroup("0::/user.slice/user-1000.slice/session-9.scope"),
            Some(("session-9.scope".to_string(), UnitScope::System))
        );
        assert_eq!(
            unit_from_cgroup("0::/user.slice/user-1000.slice/user@1000.service"),
            Some(("user@1000.service".to_string(), UnitScope::System))
        );
        // A process sitting in a bare slice names nothing restartable.
        assert_eq!(unit_from_cgroup("0::/user.slice/user-1000.slice"), None);
        assert_eq!(unit_from_cgroup(""), None);
    }

    #[test]
    fn a_finding_is_executable_package_code_and_nothing_else() {
        assert!(mapping_matters("r-xp", "/usr/lib/libcrypto.so.3"));
        assert!(mapping_matters("r-xp", "/usr/bin/Hyprland"));
        // Mapped, but not code the process can run: a replaced font or locale
        // archive is not a reason to restart anything. This is the half that
        // took 121 processes down to 3 on a real machine.
        assert!(!mapping_matters("r--p", "/usr/lib/locale/locale-archive"));
        assert!(!mapping_matters("rw-p", "/usr/share/icons/cache"));
        // Executable, but not package content: a Qt JIT region is the false
        // positive `checkservices` has to exclude by name.
        assert!(!mapping_matters("r-xp", "/memfd:JITCode:QtQml"));
        assert!(!mapping_matters("r-xp", "/home/t/build/a.out"));
        assert!(!mapping_matters("r--p", "/etc/ld.so.cache"));
    }

    #[test]
    fn processes_group_by_unit_and_keep_their_names() {
        let procs = vec![
            proc(
                1,
                "pipewire",
                "0::/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire.service",
            ),
            proc(
                2,
                "pipewire-pulse",
                "0::/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire.service",
            ),
            proc(3, "nginx", "0::/system.slice/nginx.service"),
        ];
        let units = stale_units(&procs);
        assert_eq!(units.len(), 2);
        // Two processes beat one, so pipewire heads the list.
        assert_eq!(units[0].unit, "pipewire.service");
        assert_eq!(units[0].processes, vec!["pipewire", "pipewire-pulse"]);
        assert_eq!(units[0].scope, UnitScope::User);
        assert_eq!(
            units[0].restart_command(),
            Some("systemctl --user restart pipewire.service".to_string())
        );
        assert_eq!(
            units[1].restart_command(),
            Some("sudo systemctl restart nginx.service".to_string())
        );
    }

    #[test]
    fn the_same_name_for_user_and_system_is_two_units() {
        let units = stale_units(&[
            proc(1, "a", "0::/system.slice/sync.service"),
            proc(
                2,
                "b",
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/sync.service",
            ),
        ]);
        assert_eq!(units.len(), 2);
        assert_ne!(units[0].scope, units[1].scope);
    }

    #[test]
    fn a_service_inside_a_container_is_the_container() {
        let unit = |path: &str| unit_from_cgroup(&format!("0::{path}"));
        assert_eq!(
            unit("/system.slice/docker-ab.scope/system.slice/nginx.service"),
            Some(("docker-ab.scope".into(), UnitScope::System))
        );
        let user = "/user.slice/user-1000.slice/user@1000.service";
        assert_eq!(
            unit(&format!(
                "{user}/app.slice/box.service/user@0.service/x.service"
            )),
            Some(("box.service".into(), UnitScope::User))
        );
        assert_eq!(
            unit(user),
            Some(("user@1000.service".into(), UnitScope::System))
        );
        assert_eq!(unit("/user.slice/user-1000.slice"), None);
    }

    #[test]
    fn a_process_with_no_unit_is_not_a_finding() {
        let procs = vec![proc(1, "orphaned", "0::/user.slice/user-1000.slice")];
        assert!(
            stale_units(&procs).is_empty(),
            "nothing to suggest, so nothing to say"
        );
    }

    #[test]
    fn a_compositor_or_login_screen_run_as_a_service_ends_the_session() {
        let app = "0::/user.slice/user-1000.slice/user@1000.service/session.slice";
        let units = stale_units(&[
            proc(
                1,
                "kioworker",
                &format!("{app}/plasma-kwin_wayland.service"),
            ),
            proc(
                2,
                "kwin_wayland",
                &format!("{app}/plasma-kwin_wayland.service"),
            ),
        ]);
        assert_eq!(units[0].restart_command(), None);
        for unit in ["sddm.service", "ly.service", "ly@tty2.service"] {
            assert!(is_session_critical(unit), "{unit}");
        }
        assert!(!is_session_critical("lynx.service"));
        let check = system_check_command().join(" ");
        assert!(check.contains("-i sddm.service -i"), "{check}");
    }

    #[test]
    fn the_system_list_is_read_and_only_quiet_helpers_go_unasked() {
        let text = "\x1b[1m:: Services with broken maps files\nFound: 3\n\
            -------8<-------------------------------8<---------\n\
            'upower.service'\n'docker.service'\n'user@1000.service'\n'upower.service'\n\
            -------8<-------------------------------8<---------\n";
        let units = parse_system_list(text);
        let names: Vec<_> = units.iter().map(|u| u.unit.as_str()).collect();
        assert_eq!(
            names,
            ["upower.service", "docker.service", "user@1000.service"]
        );
        assert!(units[2].session_critical);
        let quiet: Vec<_> = units.iter().map(is_quiet_helper).collect();
        assert_eq!(quiet, [true, false, false]);
        let yours = StaleUnit {
            scope: UnitScope::User,
            ..units[0].clone()
        };
        assert!(!is_quiet_helper(&yours));
    }

    #[test]
    fn own_units_climb_to_the_service_that_started_the_terminal() {
        let tree = |pid| {
            Some(match pid {
                30 => (
                    20,
                    "0::/user.slice/user@1000.service/app.slice/term.scope".into(),
                ),
                20 => (
                    10,
                    "0::/user.slice/user@1000.service/app.slice/term.scope".into(),
                ),
                10 => (
                    1,
                    "0::/user.slice/user@1000.service/app.slice/t3code.service".into(),
                ),
                _ => return None,
            })
        };
        assert_eq!(own_units(30, tree), ["term.scope", "t3code.service"]);
        assert!(own_units(99, tree).is_empty());
    }

    #[test]
    fn session_critical_units_are_marked_and_sorted_last() {
        let procs = vec![
            proc(
                1,
                "Hyprland",
                "0::/user.slice/user-1000.slice/session-9.scope",
            ),
            proc(2, "nginx", "0::/system.slice/nginx.service"),
        ];
        let units = stale_units(&procs);
        assert_eq!(units[0].unit, "nginx.service", "safe ones first");
        assert!(!units[0].session_critical);
        assert_eq!(units[1].unit, "session-9.scope");
        assert_eq!(units[1].restart_command(), None);
        assert!(
            units[1].session_critical,
            "restarting the session scope ends the session"
        );
        assert!(is_session_critical("user@1000.service"));
        assert!(is_session_critical("display-manager.service"));
        assert!(!is_session_critical("pipewire.service"));
    }
}
