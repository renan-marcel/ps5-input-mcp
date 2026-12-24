//! Environment and optional multi-console target configuration.
//!
//! Classic single-console mode (default when `PS5_TARGETS` / `PS5_TARGETS_FILE`
//! are unset):
//! - `PS5_HOST` (required for console calls)
//! - `PS5_INPUT_PIN` (6-digit PIN from PS5 toast or `/data/ps5-input-mcp/pin.txt`)
//! - `PS5_INPUT_PORT` (default `9096`)
//! - `PS5_ELFLDR_PORT` (default `9021`)
//! - `PS5_PAYLOAD_PATH` (optional local path to `ps5-inputd.elf`)
//!
//! Optional multi-console mode:
//! - `PS5_TARGETS`: inline JSON object mapping target name -> `{ host, pin, port?, elfldr_port?, payload_path? }`
//! - `PS5_TARGETS_FILE`: path to a JSON file with the same schema
//! - `PS5_DEFAULT_TARGET`: optional default target name when `target` arg is omitted

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

use ps5_input_protocol::{DEFAULT_ELFLDR_PORT, DEFAULT_PORT};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetConfig {
    pub name: Option<String>,
    pub host: String,
    pub port: u16,
    pub elfldr_port: u16,
    pub pin: Option<String>,
    pub payload_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct TargetRegistry {
    single: Option<TargetConfig>,
    targets: BTreeMap<String, TargetConfig>,
    default_target: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawTargetEntry {
    host: String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    elfldr_port: Option<u16>,
    #[serde(default)]
    pin: Option<String>,
    #[serde(default)]
    payload_path: Option<String>,
}

fn parse_port(val: Option<String>, default: u16) -> Result<u16, String> {
    match val {
        None => Ok(default),
        Some(s) if s.trim().is_empty() => Ok(default),
        Some(s) => s
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("invalid port value: '{s}'")),
    }
}

impl TargetRegistry {
    pub fn from_env() -> Result<Self, String> {
        let mut map = BTreeMap::new();
        for (k, v) in env::vars() {
            map.insert(k, v);
        }
        Self::from_map(&map)
    }

    pub fn from_map(env_map: &BTreeMap<String, String>) -> Result<Self, String> {
        let default_port = parse_port(env_map.get("PS5_INPUT_PORT").cloned(), DEFAULT_PORT)?;
        let default_elfldr =
            parse_port(env_map.get("PS5_ELFLDR_PORT").cloned(), DEFAULT_ELFLDR_PORT)?;
        let default_payload = env_map
            .get("PS5_PAYLOAD_PATH")
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);

        let raw_targets_json = if let Some(inline) =
            env_map.get("PS5_TARGETS").filter(|s| !s.trim().is_empty())
        {
            Some(inline.clone())
        } else if let Some(path) = env_map
            .get("PS5_TARGETS_FILE")
            .filter(|s| !s.trim().is_empty())
        {
            Some(
                fs::read_to_string(path)
                    .map_err(|e| format!("failed to read PS5_TARGETS_FILE '{path}': {e}"))?,
            )
        } else {
            None
        };

        if let Some(json_str) = raw_targets_json {
            let parsed: BTreeMap<String, RawTargetEntry> = serde_json::from_str(&json_str)
                .map_err(|e| format!("invalid PS5_TARGETS JSON: {e}"))?;
            if parsed.is_empty() {
                return Err("PS5_TARGETS must contain at least one target".to_string());
            }

            let mut targets = BTreeMap::new();
            for (name, entry) in parsed {
                let host = entry.host.trim().to_string();
                if host.is_empty() {
                    return Err(format!("target '{name}' has an empty host"));
                }
                targets.insert(
                    name.clone(),
                    TargetConfig {
                        name: Some(name),
                        host,
                        port: entry.port.unwrap_or(default_port),
                        elfldr_port: entry.elfldr_port.unwrap_or(default_elfldr),
                        pin: entry.pin.filter(|s| !s.trim().is_empty()),
                        payload_path: entry
                            .payload_path
                            .filter(|s| !s.trim().is_empty())
                            .map(PathBuf::from)
                            .or_else(|| default_payload.clone()),
                    },
                );
            }

            let default_target = env_map
                .get("PS5_DEFAULT_TARGET")
                .filter(|s| !s.trim().is_empty())
                .cloned();
            if let Some(ref def) = default_target {
                if !targets.contains_key(def) {
                    return Err(format!(
                        "PS5_DEFAULT_TARGET '{def}' is not present in PS5_TARGETS"
                    ));
                }
            }

            return Ok(Self {
                single: None,
                targets,
                default_target,
            });
        }

        // Classic single-console mode.
        let single = env_map
            .get("PS5_HOST")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|host| TargetConfig {
                name: None,
                host: host.to_string(),
                port: default_port,
                elfldr_port: default_elfldr,
                pin: env_map
                    .get("PS5_INPUT_PIN")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                payload_path: default_payload,
            });

        Ok(Self {
            single,
            targets: BTreeMap::new(),
            default_target: None,
        })
    }

    pub fn is_multi_console(&self) -> bool {
        !self.targets.is_empty()
    }

    pub fn target_names(&self) -> Vec<String> {
        self.targets.keys().cloned().collect()
    }

    pub fn resolve(&self, requested: Option<&str>) -> Result<&TargetConfig, String> {
        let requested = requested.map(str::trim).filter(|s| !s.is_empty());

        if self.is_multi_console() {
            if let Some(name) = requested {
                return self.targets.get(name).ok_or_else(|| {
                    let avail = self.target_names().join(", ");
                    format!("unknown target '{name}'. Configured targets: [{avail}]")
                });
            }
            if let Some(ref def) = self.default_target {
                if let Some(cfg) = self.targets.get(def) {
                    return Ok(cfg);
                }
            }
            if self.targets.len() == 1 {
                if let Some(cfg) = self.targets.values().next() {
                    return Ok(cfg);
                }
            }
            let avail = self.target_names().join(", ");
            return Err(format!(
                "multiple targets configured ({avail}); pass 'target' or set PS5_DEFAULT_TARGET"
            ));
        }

        if let Some(name) = requested {
            return Err(format!(
                "target '{name}' requested, but multi-console mode is not enabled (set PS5_TARGETS or PS5_TARGETS_FILE)"
            ));
        }

        self.single.as_ref().ok_or_else(|| {
            "PS5_HOST is not set (configure PS5_HOST or PS5_TARGETS)".to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_single_console_mode() {
        let mut env = BTreeMap::new();
        env.insert("PS5_HOST".into(), "192.0.2.10".into());
        env.insert("PS5_INPUT_PIN".into(), "123456".into());

        let reg = TargetRegistry::from_map(&env).unwrap();
        assert!(!reg.is_multi_console());
        let cfg = reg.resolve(None).unwrap();
        assert_eq!(cfg.host, "192.0.2.10");
        assert_eq!(cfg.port, DEFAULT_PORT);
        assert_eq!(cfg.pin.as_deref(), Some("123456"));
        assert!(reg.resolve(Some("dev")).is_err());
    }

    #[test]
    fn optional_multi_console_mode() {
        let mut env = BTreeMap::new();
        env.insert(
            "PS5_TARGETS".into(),
            r#"{"fw403":{"host":"192.0.2.4","pin":"111111"},"fw1360":{"host":"192.0.2.13","pin":"222222","port":9099}}"#
                .into(),
        );
        env.insert("PS5_DEFAULT_TARGET".into(), "fw1360".into());

        let reg = TargetRegistry::from_map(&env).unwrap();
        assert!(reg.is_multi_console());
        assert_eq!(reg.resolve(None).unwrap().host, "192.0.2.13");
        assert_eq!(reg.resolve(None).unwrap().port, 9099);
        assert_eq!(reg.resolve(Some("fw403")).unwrap().host, "192.0.2.4");
        assert!(reg.resolve(Some("missing")).is_err());
    }
}
