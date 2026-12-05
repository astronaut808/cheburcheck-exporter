use querying::target::Target;
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs,
    net::{IpAddr, SocketAddr},
    path::Path,
    time::Duration,
};

pub const MIN_DYNAMIC_INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default)]
    pub r#static: StaticConfig,
    #[serde(default)]
    pub dynamic: DynamicConfig,
    pub targets: Vec<TargetConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticConfig {
    #[serde(default = "default_static_interval")]
    pub interval: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicConfig {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default = "default_dynamic_interval")]
    pub interval: String,
    #[serde(default = "default_base_url")]
    pub base_url: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetConfig {
    pub name: String,
    pub target: String,
}

impl Default for StaticConfig {
    fn default() -> Self {
        Self {
            interval: default_static_interval(),
        }
    }
}

impl Default for DynamicConfig {
    fn default() -> Self {
        Self {
            enabled: None,
            interval: default_dynamic_interval(),
            base_url: default_base_url(),
        }
    }
}

fn default_listen() -> String {
    "0.0.0.0:10056".into()
}
fn default_static_interval() -> String {
    "5m".into()
}
fn default_dynamic_interval() -> String {
    "3h".into()
}
fn default_base_url() -> String {
    "https://cheburcheck.ru".into()
}

pub struct ValidatedConfig {
    pub listen: SocketAddr,
    pub static_interval: Duration,
    pub dynamic_interval: Duration,
    pub dynamic_enabled: bool,
    pub dynamic_base_url: reqwest::Url,
    pub targets: Vec<TargetConfig>,
}

impl Config {
    pub fn load(path: &Path) -> Result<ValidatedConfig, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("config read: {e}"))?;
        let parsed: Self = serde_yaml::from_str(&text).map_err(|e| format!("config parse: {e}"))?;
        parsed.validate(crate::dynamic_checker::token_source_configured())
    }

    fn validate(self, token_configured: bool) -> Result<ValidatedConfig, String> {
        let listen = self
            .listen
            .parse()
            .map_err(|e| format!("invalid listen: {e}"))?;
        let static_interval = parse_interval(&self.r#static.interval)?;
        let dynamic_interval = parse_interval(&self.dynamic.interval)?;
        let dynamic_enabled = self.dynamic.enabled.unwrap_or(token_configured);
        if self.dynamic.enabled == Some(true) && dynamic_interval < MIN_DYNAMIC_INTERVAL {
            return Err("dynamic interval must be at least 3h (upstream cache TTL)".into());
        }
        let base = reqwest::Url::parse(&self.dynamic.base_url)
            .map_err(|e| format!("invalid dynamic base_url: {e}"))?;
        if !matches!(base.scheme(), "https" | "http")
            || base.host_str().is_none()
            || base.path() != "/"
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err("dynamic base_url must be an HTTP(S) origin".into());
        }
        if self.targets.is_empty() || self.targets.len() > 20 {
            return Err("targets must contain 1 to 20 entries".into());
        }
        let mut names = HashSet::new();
        for target in &self.targets {
            if target.name.trim().is_empty()
                || target.name.len() > 100
                || target.target.trim().is_empty()
                || !names.insert(target.name.as_str())
            {
                return Err("target names must be nonempty and unique; targets nonempty".into());
            }
            validate_target(&target.target)?;
        }
        Ok(ValidatedConfig {
            listen,
            static_interval,
            dynamic_interval,
            dynamic_enabled,
            dynamic_base_url: base,
            targets: self.targets,
        })
    }
}

fn parse_interval(raw: &str) -> Result<Duration, String> {
    let duration =
        humantime::parse_duration(raw).map_err(|e| format!("invalid interval {raw}: {e}"))?;
    if duration.is_zero() {
        return Err("interval must be positive".into());
    }
    Ok(duration)
}

fn validate_target(raw: &str) -> Result<(), String> {
    if raw.trim() != raw
        || raw.contains(':') && raw.parse::<std::net::Ipv6Addr>().is_err() && !raw.contains('/')
    {
        return Err(format!(
            "invalid target {raw}: ports and URLs are not supported"
        ));
    }
    if let Target::Domain(domain) = Target::from(raw)
        && (domain != raw
            || domain.len() > 253
            || raw
                .get(..2)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("as"))
                && raw[2..].bytes().all(|b| b.is_ascii_digit())
            || domain.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
    {
        return Err(format!("invalid target {raw}"));
    }
    Ok(())
}

pub fn dynamic_supported(raw: &str) -> bool {
    match Target::from(raw) {
        Target::Domain(_) => true,
        Target::Ipv4(ip) => !Target::is_bogon(IpAddr::V4(ip)),
        Target::Ipv6(ip) => !Target::is_bogon(IpAddr::V6(ip)),
        Target::Ipv4Subnet(_) | Target::Ipv6Subnet(_) | Target::Asn(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_supported_targets() {
        for target in [
            "example.com",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "1.0.0.0/24",
            "2001:db8::/32",
            "AS13335",
        ] {
            validate_target(target).unwrap();
        }
    }
    #[test]
    fn parses_valid_yaml_configuration() {
        let config: Config = serde_yaml::from_str(
            "listen: '127.0.0.1:10056'\nstatic:\n  interval: 5m\ndynamic:\n  enabled: true\n  interval: 3h\n  base_url: https://cheburcheck.ru\ntargets:\n  - name: vps\n    target: 1.1.1.1\n",
        ).unwrap();
        let validated = config.validate(false).unwrap();
        assert_eq!(validated.targets.len(), 1);
        assert!(validated.dynamic_enabled);
        assert_eq!(validated.static_interval, Duration::from_secs(300));
    }
    #[test]
    fn rejects_ports_and_short_interval() {
        assert!(validate_target("1.2.3.4:443").is_err());
        let config: Config = serde_yaml::from_str("dynamic:\n  enabled: true\n  interval: 5m\ntargets:\n  - name: x\n    target: 1.1.1.1\n").unwrap();
        assert!(config.validate(false).is_err());
    }

    #[test]
    fn token_enables_dynamic_checks_unless_disabled_explicitly() {
        let example = include_str!("../config.example.yaml");
        let validate = |yaml: &str, token_configured| {
            serde_yaml::from_str::<Config>(yaml)
                .unwrap()
                .validate(token_configured)
                .unwrap()
                .dynamic_enabled
        };
        assert!(!validate(example, false));
        assert!(validate(example, true));
        let disabled = example.replace("dynamic:\n", "dynamic:\n  enabled: false\n");
        assert!(!validate(&disabled, true));
    }

    #[test]
    fn token_keeps_old_static_config_with_short_dynamic_interval_loadable() {
        let example = include_str!("../config.example.yaml");
        let legacy = example.replace("interval: \"6h\"", "interval: \"5m\"");
        let config: Config = serde_yaml::from_str(&legacy).unwrap();
        let validated = config.validate(true).unwrap();
        assert!(validated.dynamic_interval < MIN_DYNAMIC_INTERVAL);
        assert_eq!(validated.static_interval, Duration::from_secs(300));
    }

    #[test]
    fn dynamic_skips_unsupported_and_bogon_targets() {
        assert!(dynamic_supported("1.1.1.1"));
        assert!(dynamic_supported("example.com"));
        assert!(!dynamic_supported("AS13335"));
        assert!(!dynamic_supported("1.1.1.0/24"));
        assert!(!dynamic_supported("10.0.0.1"));
    }
}
