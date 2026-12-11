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

/// One object and one trailing newline for every successful JSON command.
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
