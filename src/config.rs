use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::midir_port::LAUNCHPAD_PORT;

/// Port pads on the Destination page.
pub const MAX_OUTPUTS: usize = 8;
pub const DEFAULT_PROFILE: &str = "gr1";

/// Which MIDI ports to use, matched by name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_launchpad")]
    pub launchpad: String,
    #[serde(default = "default_outputs", rename = "output")]
    pub outputs: Vec<OutputConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputConfig {
    /// Part of the port name, ignoring case. `None` only shows in the TUI log.
    pub port: Option<String>,
    #[serde(default = "default_profile")]
    pub profile: String,
}

fn default_launchpad() -> String {
    LAUNCHPAD_PORT.to_string()
}

fn default_profile() -> String {
    DEFAULT_PROFILE.to_string()
}

fn default_outputs() -> Vec<OutputConfig> {
    vec![OutputConfig {
        port: None,
        profile: default_profile(),
    }]
}

impl Default for Config {
    fn default() -> Self {
        Config {
            launchpad: default_launchpad(),
            outputs: default_outputs(),
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        match config.outputs.len() {
            0 => Err("needs at least one [[output]]".to_string()),
            n if n > MAX_OUTPUTS => Err(format!("{n} outputs; at most {MAX_OUTPUTS}")),
            _ => Ok(config),
        }
    }

    /// The defaults if there is no file.
    pub fn load(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

pub fn default_path() -> Option<PathBuf> {
    config_path(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

fn config_path(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let config = xdg_config_home
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("launchpad-sequencer/config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(port: Option<&str>, profile: &str) -> OutputConfig {
        OutputConfig {
            port: port.map(str::to_string),
            profile: profile.to_string(),
        }
    }

    #[test]
    fn maps_the_launchpad_and_each_output_in_order() {
        let config = Config::parse(
            r#"
            launchpad = "Launchpad X"

            [[output]]
            port = "UM-ONE"
            profile = "gr1"

            [[output]]
            port = "Minilogue"
            profile = "generic"
            "#,
        )
        .unwrap();
        assert_eq!(config.launchpad, "Launchpad X");
        assert_eq!(
            config.outputs,
            vec![
                output(Some("UM-ONE"), "gr1"),
                output(Some("Minilogue"), "generic")
            ]
        );
    }

    #[test]
    fn missing_keys_take_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
        assert_eq!(
            Config::default(),
            Config {
                launchpad: "LPX MIDI".to_string(),
                outputs: vec![output(None, "gr1")],
            }
        );
        let config = Config::parse("[[output]]\nport = \"UM-ONE\"").unwrap();
        assert_eq!(config.launchpad, "LPX MIDI");
        assert_eq!(config.outputs, vec![output(Some("UM-ONE"), "gr1")]);
    }

    #[test]
    fn bad_files_are_errors() {
        assert!(
            Config::parse("output = []")
                .unwrap_err()
                .contains("at least one")
        );
        let nine = "[[output]]\n".repeat(9);
        assert_eq!(Config::parse(&nine).unwrap_err(), "9 outputs; at most 8");
        assert!(Config::parse("launchpd = \"x\"").is_err(), "unknown key");
        assert!(Config::parse("[[output]]\nport = 3").is_err());
    }

    #[test]
    fn load_uses_defaults_without_a_file_and_names_a_bad_one() {
        let dir = std::env::temp_dir().join(format!("lpseq-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Config::load(&dir.join("none.toml")), Ok(Config::default()));
        let bad = dir.join("bad.toml");
        std::fs::write(&bad, "launchpad = ").unwrap();
        let err = Config::load(&bad).unwrap_err();
        assert!(err.starts_with(&bad.display().to_string()), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn path_follows_xdg_config_home_else_home() {
        let path =
            |x: Option<&str>, h: Option<&str>| config_path(x.map(Into::into), h.map(Into::into));
        assert_eq!(
            path(Some("/x"), Some("/h")),
            Some(PathBuf::from("/x/launchpad-sequencer/config.toml"))
        );
        assert_eq!(
            path(Some(""), Some("/h")),
            Some(PathBuf::from("/h/.config/launchpad-sequencer/config.toml"))
        );
        assert_eq!(path(None, None), None);
    }
}
