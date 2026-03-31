//! Opt-in command shaping that rewrites selected commands into machine-friendly variants.
//!
//! Shaping is disabled by default and only applies to direct external commands. The
//! original command remains the tracking source of truth, while `effective_cmd` records
//! the shaped command that actually ran.

use crate::config::ExecutionShapingConfig;

pub const GIT_STATUS_PORCELAIN_V1: &str = "git_status_porcelain_v1";
const KNOWN_PROFILES: &[&str] = &[GIT_STATUS_PORCELAIN_V1];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandShape {
    pub cmd_name: String,
    pub args: Vec<String>,
    pub effective_cmd: String,
    pub injected_profile: Option<String>,
    pub content_kind: Option<String>,
}

impl CommandShape {
    pub fn passthrough(cmd_name: &str, args: &[String]) -> Self {
        Self {
            cmd_name: cmd_name.to_string(),
            args: args.to_vec(),
            effective_cmd: render_command(cmd_name, args),
            injected_profile: None,
            content_kind: None,
        }
    }
}

pub fn shape_external_command(
    cmd_name: &str,
    args: &[String],
    config: &ExecutionShapingConfig,
) -> CommandShape {
    let original = CommandShape::passthrough(cmd_name, args);
    if !config.enabled {
        return original;
    }

    for profile in config.active_profiles() {
        let shaped = match profile.as_str() {
            GIT_STATUS_PORCELAIN_V1 => apply_git_status_porcelain_v1(cmd_name, args),
            _ => None,
        };
        if let Some(shape) = shaped {
            return shape;
        }
    }

    original
}

pub fn is_known_profile(name: &str) -> bool {
    KNOWN_PROFILES.contains(&name)
}

fn apply_git_status_porcelain_v1(cmd_name: &str, args: &[String]) -> Option<CommandShape> {
    if cmd_name != "git" || args.len() != 1 || args[0] != "status" {
        return None;
    }

    let shaped_args = vec![
        "status".to_string(),
        "--porcelain=v1".to_string(),
        "--branch".to_string(),
    ];

    Some(CommandShape {
        cmd_name: cmd_name.to_string(),
        effective_cmd: render_command(cmd_name, &shaped_args),
        args: shaped_args,
        injected_profile: Some(GIT_STATUS_PORCELAIN_V1.to_string()),
        content_kind: None,
    })
}

fn render_command(cmd_name: &str, args: &[String]) -> String {
    std::iter::once(cmd_name.to_string())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shape_external_command_passthrough_when_disabled() {
        let shape = shape_external_command(
            "git",
            &["status".to_string()],
            &ExecutionShapingConfig::default(),
        );
        assert_eq!(shape.effective_cmd, "git status");
        assert!(shape.injected_profile.is_none());
    }

    #[test]
    fn test_shape_external_command_applies_git_status_profile() {
        let shape = shape_external_command(
            "git",
            &["status".to_string()],
            &ExecutionShapingConfig {
                enabled: true,
                profiles: vec!["git-status-porcelain-v1".to_string()],
            },
        );
        assert_eq!(shape.effective_cmd, "git status --porcelain=v1 --branch");
        assert_eq!(
            shape.injected_profile.as_deref(),
            Some(GIT_STATUS_PORCELAIN_V1)
        );
    }

    #[test]
    fn test_shape_external_command_skips_non_exact_git_status() {
        let shape = shape_external_command(
            "git",
            &["status".to_string(), "--short".to_string()],
            &ExecutionShapingConfig {
                enabled: true,
                profiles: vec![GIT_STATUS_PORCELAIN_V1.to_string()],
            },
        );
        assert_eq!(shape.effective_cmd, "git status --short");
        assert!(shape.injected_profile.is_none());
    }
}
