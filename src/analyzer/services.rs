//! A deleted mapping proves the file changed, not that anything is broken: always inferred.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitScope {
    User,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleProcess {
    pub pid: u32,
    /// `/proc/<pid>/comm`.
    pub comm: String,
    /// `None` outside any unit, where there is no restart command to suggest.
    pub unit: Option<String>,
    pub scope: Option<UnitScope>,
    /// The replaced file.
    #[serde(default)]
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StaleUnit {
    pub unit: String,
    pub scope: UnitScope,
    pub processes: Vec<String>,
    pub files: Vec<String>,
    /// Restarting this one ends the session it belongs to.
    pub session_critical: bool,
}

impl StaleUnit {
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

/// Login screens: restarting one ends the session it started.
/// Patterns for `checkservices -i`, which reads them as grep does.
const DISPLAY_MANAGERS: &[&str] = &[
    "gdm.service",
    "sddm.service",
    "lightdm.service",
    "greetd.service",
    "ly.*.service",
    "plasmalogin.service",
    "cosmic-greeter.service",
];

/// Names as `/proc` cuts them. A desktop can run one as a service, under any unit name.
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

/// Only root sees the system half. `checkservices` asks before it restarts anything
/// and leaves out logind and dbus by itself.
pub fn system_check_command() -> Vec<String> {
    let mut command: Vec<String> = ["checkservices", "-P", "-F"].map(String::from).into();
    for name in DISPLAY_MANAGERS {
        command.extend(["-i".to_string(), name.to_string()]);
    }
    command
}

pub fn system_list_command() -> Vec<String> {
    let mut command = system_check_command();
    command.extend(["-L", "-R"].map(String::from));
    command
}

/// One quoted name a line.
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

/// Helpers that hold no connection, job or window. The only ones restarted without
/// a person picking them, so a service not named here is asked about.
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

/// Never a service of the user's own session: it can be the app they work in, or their sound.
pub fn is_quiet_helper(unit: &StaleUnit) -> bool {
    unit.scope == UnitScope::System && QUIET_HELPERS.contains(&unit.unit.as_str())
}

/// The units `pid` and everything that started it run in.
/// Restarting one would end the run that asked for it.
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

fn is_session_critical(unit: &str) -> bool {
    const CRITICAL: &[&str] = &[
        "display-manager.service",
        "graphical-session.target",
        "plasma-ksmserver.service",
        "dbus-broker.service",
        "dbus.service",
        // Restarting logind ends every session it tracks.
        "systemd-logind.service",
    ];
    // `session-9.scope` is the login session, `user@1000.service` the whole user manager.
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

/// Reads `0::/user.slice/user-1000.slice/user@1000.service/app.slice/foo.service`.
/// The first part under the slices is the unit: a service in a container is the container.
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

/// Only executable code under `/usr`: not a replaced font, a `/memfd:` JIT region
/// or a developer's own build.
pub fn mapping_matters(perms: &str, path: &str) -> bool {
    perms.chars().nth(2) == Some('x') && path.starts_with("/usr/")
}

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
    // Session-critical last, so the risky ones do not head the list.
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
        assert_eq!(unit_from_cgroup("0::/user.slice/user-1000.slice"), None);
        assert_eq!(unit_from_cgroup(""), None);
    }

    #[test]
    fn a_finding_is_executable_package_code_and_nothing_else() {
        assert!(mapping_matters("r-xp", "/usr/lib/libcrypto.so.3"));
        assert!(mapping_matters("r-xp", "/usr/bin/Hyprland"));
        assert!(!mapping_matters("r--p", "/usr/lib/locale/locale-archive"));
        assert!(!mapping_matters("rw-p", "/usr/share/icons/cache"));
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
