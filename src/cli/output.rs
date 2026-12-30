//! Machine output shares the read-only commands' models, never styled text.
use clap::ValueEnum;
use serde::Serialize;

pub const JSON_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    #[default]
    Text,
    Json,
}

/// Why a command did not do what was asked: its exit code (design §13,
/// 2026-12-30). 0 is done. `status --check` keeps codes of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Failed = 1,
    Usage = 2,
    /// Somebody has to be at a terminal, for a question or a password.
    NeedsPerson = 3,
    /// A rule of paclens says no.
    Refused = 4,
    /// Nothing goes by that name, or several things do.
    NotFound = 5,
}

impl Kind {
    pub fn stop(self, message: impl Into<String>) -> anyhow::Error {
        self.ids(message, Vec::new())
    }

    /// `ids`: what was probably meant, as `install` takes it.
    pub fn ids(self, message: impl Into<String>, ids: Vec<String>) -> anyhow::Error {
        let message = message.into();
        let said = false;
        Stop {
            kind: self,
            message,
            ids,
            said,
        }
        .into()
    }

    /// Everything is printed already; only the exit code is left to give.
    pub fn said(self) -> anyhow::Error {
        let (message, ids) = (String::new(), Vec::new());
        Stop {
            kind: self,
            message,
            ids,
            said: true,
        }
        .into()
    }
}

#[derive(Debug)]
pub struct Stop {
    pub kind: Kind,
    message: String,
    ids: Vec<String>,
    pub said: bool,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Stop {}

/// The error as the one JSON object of a command that was asked for JSON.
pub fn json_error(command: &str, err: &anyhow::Error) -> anyhow::Result<String> {
    #[derive(Serialize)]
    struct Error<'a> {
        code: u8,
        kind: Kind,
        message: String,
        ids: &'a [String],
    }
    #[derive(Serialize)]
    struct Payload<'a> {
        error: Error<'a>,
    }
    let stop = err.downcast_ref::<Stop>();
    let kind = stop.map_or(Kind::Failed, |s| s.kind);
    let error = Error {
        code: kind as u8,
        kind,
        message: format!("{err:#}"),
        ids: stop.map_or(&[], |s| s.ids.as_slice()),
    };
    json(command, &Payload { error })
}

/// One object and one trailing newline for every JSON command.
pub fn json(command: &str, payload: &impl Serialize) -> anyhow::Result<String> {
    #[derive(Serialize)]
    struct Envelope<'a, T> {
        schema: u32,
        command: &'a str,
        #[serde(flatten)]
        payload: &'a T,
    }
    let mut out = serde_json::to_string(&Envelope {
        schema: JSON_SCHEMA,
        command,
        payload,
    })?;
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_enum_tokens_are_part_of_the_schema() {
        use crate::analyzer::{Verdict, pacfiles::PacFileKind, services::UnitScope};
        use crate::model::{Confidence, FlatpakScope, InstallReason, SourceKind};

        fn assert_tokens<T: Serialize, const N: usize>(values: [T; N], tokens: [&str; N]) {
            assert_eq!(
                serde_json::to_value(values.as_slice()).unwrap(),
                serde_json::json!(tokens.as_slice())
            );
        }

        assert_tokens(
            [
                InstallReason::Explicit,
                InstallReason::Dependency,
                InstallReason::Unknown,
            ],
            ["Explicit", "Dependency", "Unknown"],
        );
        assert_tokens(
            [FlatpakScope::System, FlatpakScope::User],
            ["System", "User"],
        );
        assert_tokens([UnitScope::System, UnitScope::User], ["System", "User"]);
        assert_tokens(
            [PacFileKind::Pacnew, PacFileKind::Pacsave],
            ["Pacnew", "Pacsave"],
        );
        use SourceKind::*;
        assert_tokens(
            [
                Pacman, Aur, Flatpak, Cargo, Rustup, Brew, Fwupd, Npm, GoBin, Uv,
            ],
            [
                "Pacman", "Aur", "Flatpak", "Cargo", "Rustup", "Brew", "Fwupd", "Npm", "GoBin",
                "Uv",
            ],
        );
        assert_tokens(
            [
                Confidence::Confirmed,
                Confidence::Inferred,
                Confidence::Unknown,
            ],
            ["confirmed", "inferred", "unknown"],
        );
        assert_tokens(
            [
                Verdict::LikelySafe,
                Verdict::IsADependency,
                Verdict::Unclear,
            ],
            ["likely_safe", "is_a_dependency", "unclear"],
        );
    }

    #[test]
    fn an_error_is_an_object_with_its_exit_code() {
        let parse = |err: &anyhow::Error| -> serde_json::Value {
            serde_json::from_str(&json_error("install", err).unwrap()).unwrap()
        };
        let several = Kind::NotFound.ids("which one?", vec!["pacman:extra/a".into()]);
        // Words around it do not hide what it is.
        let json = parse(&several.context("while looking"));
        assert_eq!(json["command"], "install");
        assert_eq!(json["error"]["code"], 5);
        assert_eq!(json["error"]["kind"], "not_found");
        assert_eq!(json["error"]["message"], "while looking: which one?");
        assert_eq!(json["error"]["ids"][0], "pacman:extra/a");
        let json = parse(&anyhow::anyhow!("no idea"));
        assert_eq!(
            (&json["error"]["code"], &json["error"]["kind"]),
            (&1.into(), &"failed".into())
        );
    }

    #[test]
    fn envelope_is_one_object_with_escaped_control_characters_and_a_newline() {
        #[derive(Serialize)]
        struct Payload<'a> {
            name: &'a str,
        }
        let text = json("why", &Payload { name: "x\x1b[31m" }).unwrap();
        assert!(!text.contains('\x1b'));
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().count(), 1);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["schema"], 1);
        assert_eq!(value["command"], "why");
        assert_eq!(value["name"], "x\x1b[31m");
    }
}
