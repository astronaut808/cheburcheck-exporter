use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use querying::{CheckVerdict, target::Target};

use crate::{
    config::{TargetConfig, dynamic_supported},
    dynamic_checker::DynamicSnapshot,
    static_checker::{DatabaseSnapshot, StaticSnapshot},
};

#[derive(Clone, Default)]
pub struct DynamicState {
    pub snapshot: Option<Arc<DynamicSnapshot>>,
    pub success: bool,
    pub last_fetch: Option<f64>,
}

impl DynamicState {
    pub fn record_success(&mut self, snapshot: DynamicSnapshot, timestamp: f64) {
        self.snapshot = Some(Arc::new(snapshot));
        self.success = true;
        self.last_fetch = Some(timestamp);
    }

    pub fn record_failure(&mut self) {
        self.success = false;
    }
}

#[derive(Clone, Copy, Default)]
pub struct CreditsState {
    pub last_fetch: Option<(u64, f64)>,
    pub success: bool,
}

struct Exposition(BTreeMap<&'static str, Vec<String>>);

impl Exposition {
    fn new() -> Self {
        Self(BTreeMap::new())
    }

    fn gauge(
        &mut self,
        metric: &'static str,
        labels: &[(&str, &str)],
        value: impl std::fmt::Display,
    ) {
        let mut line = metric.to_string();
        if !labels.is_empty() {
            line.push('{');
            for (index, (key, value)) in labels.iter().enumerate() {
                if index != 0 {
                    line.push(',');
                }
                line.push_str(key);
                line.push_str("=\"");
                line.push_str(&escape(value));
                line.push('"');
            }
            line.push('}');
        }
        line.push(' ');
        line.push_str(&value.to_string());
        self.0.entry(metric).or_default().push(line);
    }

    fn finish(self) -> String {
        let mut output = String::new();
        for (metric, lines) in self.0 {
            output.push_str("# HELP ");
            output.push_str(metric);
            output.push_str(" Current Cheburcheck exporter snapshot.\n# TYPE ");
            output.push_str(metric);
            output.push_str(" gauge\n");
            for line in lines {
                output.push_str(&line);
                output.push('\n');
            }
        }
        output.push_str("# EOF\n");
        output
    }
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

fn kind(target: &str) -> &'static str {
    match Target::from(target) {
        Target::Domain(_) => "domain",
        Target::Ipv4(_) => "ipv4",
        Target::Ipv6(_) => "ipv6",
        Target::Ipv4Subnet(_) => "ipv4_subnet",
        Target::Ipv6Subnet(_) => "ipv6_subnet",
        Target::Asn(_) => "asn",
    }
}

pub fn render(
    targets: &[TargetConfig],
    static_state: &[StaticSnapshot],
    dynamic_state: &[DynamicState],
    database: &DatabaseSnapshot,
    dynamic_enabled: bool,
    credits: CreditsState,
) -> String {
    let mut out = Exposition::new();
    out.gauge(
        "cheburcheck_database_update_success",
        &[],
        u8::from(database.update_success),
    );
    if let Some(timestamp) = database.last_update {
        out.gauge(
            "cheburcheck_database_last_update_timestamp_seconds",
            &[],
            timestamp,
        );
    }
    out.gauge("cheburcheck_database_domains", &[], database.domains);
    out.gauge(
        "cheburcheck_database_ipv4_addresses",
        &[],
        database.ipv4_addresses,
    );
    if dynamic_enabled {
        out.gauge(
            "cheburcheck_api_credits_fetch_success",
            &[],
            u8::from(credits.success),
        );
        if let Some((balance, timestamp)) = credits.last_fetch {
            out.gauge("cheburcheck_api_credits", &[], balance);
            out.gauge(
                "cheburcheck_api_credits_last_fetch_timestamp_seconds",
                &[],
                timestamp,
            );
        }
    }

    for (index, target) in targets.iter().enumerate() {
        let Some(state) = static_state.get(index) else {
            continue;
        };
        let basic = [
            ("name", target.name.as_str()),
            ("target", target.target.as_str()),
        ];
        out.gauge(
            "cheburcheck_target_check_success",
            &basic,
            u8::from(state.success),
        );
        if state.last_check > 0.0 {
            out.gauge(
                "cheburcheck_target_last_check_timestamp_seconds",
                &basic,
                state.last_check,
            );
            out.gauge(
                "cheburcheck_target_check_duration_seconds",
                &basic,
                state.duration,
            );
        }
        if let Some(timestamp) = state.last_success {
            out.gauge(
                "cheburcheck_target_last_success_timestamp_seconds",
                &basic,
                timestamp,
            );
        }
        if let Some(check) = &state.check {
            let (blocked, rkn_domain, cdn) = match &check.verdict {
                CheckVerdict::Clear => (false, None, None),
                CheckVerdict::Blocked {
                    rkn_domain,
                    cdn_provider_subnets,
                } => (true, rkn_domain.as_ref(), Some(cdn_provider_subnets)),
            };
            out.gauge("cheburcheck_target_blocked", &basic, u8::from(blocked));
            out.gauge(
                "cheburcheck_target_rkn_domain_match",
                &basic,
                u8::from(rkn_domain.is_some()),
            );
            out.gauge(
                "cheburcheck_target_rkn_subnet_match",
                &basic,
                u8::from(!check.rkn_subnets.is_empty()),
            );
            out.gauge(
                "cheburcheck_target_cdn_match",
                &basic,
                u8::from(cdn.is_some_and(|entries| !entries.is_empty())),
            );
            out.gauge("cheburcheck_target_resolved_ips", &basic, check.ips.len());
            out.gauge(
                "cheburcheck_target_blocked_subnets",
                &basic,
                check.rkn_subnets.len(),
            );
            out.gauge(
                "cheburcheck_target_cdn_providers",
                &basic,
                cdn.map_or(0, HashMap::len),
            );
            out.gauge(
                "cheburcheck_target_reverse_lookup_records",
                &basic,
                check.reverse_lookup.len(),
            );
            let geo = &check.geo;
            out.gauge(
                "cheburcheck_target_info",
                &[
                    basic[0],
                    basic[1],
                    ("target_type", kind(&target.target)),
                    ("country_code", geo.country_code.as_deref().unwrap_or("")),
                    ("asn", geo.asn.as_deref().unwrap_or("")),
                    ("organisation", geo.organisation.as_deref().unwrap_or("")),
                ],
                1,
            );
            if let Some(domain) = rkn_domain {
                out.gauge(
                    "cheburcheck_target_rkn_domain_info",
                    &[basic[0], basic[1], ("domain", domain)],
                    1,
                );
            }
            for ip in &check.ips {
                let ip = ip.to_string();
                out.gauge(
                    "cheburcheck_target_resolved_ip_info",
                    &[basic[0], basic[1], ("ip", &ip)],
                    1,
                );
            }
            for subnet in &check.rkn_subnets {
                let subnet = subnet.to_string();
                out.gauge(
                    "cheburcheck_target_blocked_subnet_info",
                    &[basic[0], basic[1], ("subnet", &subnet)],
                    1,
                );
            }
            if let Some(providers) = cdn {
                for records in providers.values() {
                    for record in records {
                        let cidr = record.cidr.to_string();
                        out.gauge(
                            "cheburcheck_target_cdn_network_info",
                            &[
                                basic[0],
                                basic[1],
                                ("provider", &record.provider),
                                ("cidr", &cidr),
                                ("region", record.region.as_deref().unwrap_or("")),
                            ],
                            1,
                        );
                    }
                }
            }
            for ptr in &check.reverse_lookup {
                out.gauge(
                    "cheburcheck_target_reverse_lookup_info",
                    &[basic[0], basic[1], ("ptr", ptr)],
                    1,
                );
            }
            if let Some(asn) = &check.asn_info {
                out.gauge(
                    "cheburcheck_target_asn_prefixes",
                    &basic,
                    asn.prefixes.len(),
                );
                out.gauge(
                    "cheburcheck_target_asn_blocked_prefixes",
                    &basic,
                    asn.blocked_prefixes.len(),
                );
                for prefix in &asn.prefixes {
                    out.gauge(
                        "cheburcheck_target_asn_prefix_info",
                        &[
                            basic[0],
                            basic[1],
                            ("prefix", prefix),
                            (
                                "blocked",
                                if asn.blocked_prefixes.contains(prefix) {
                                    "true"
                                } else {
                                    "false"
                                },
                            ),
                        ],
                        1,
                    );
                }
            }
        }
        if !dynamic_enabled || !dynamic_supported(&target.target) {
            continue;
        }
        let Some(dynamic) = dynamic_state.get(index) else {
            continue;
        };
        out.gauge(
            "cheburcheck_dynamic_check_success",
            &basic,
            u8::from(dynamic.success),
        );
        if let Some(timestamp) = dynamic.last_fetch {
            out.gauge(
                "cheburcheck_dynamic_last_fetch_timestamp_seconds",
                &basic,
                timestamp,
            );
        }
        if let Some(snapshot) = &dynamic.snapshot {
            out.gauge(
                "cheburcheck_dynamic_online_probes",
                &basic,
                snapshot.online_probes,
            );
            out.gauge(
                "cheburcheck_dynamic_responded_probes",
                &basic,
                snapshot.responded_probes,
            );
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for probe in &snapshot.probes {
                let probe_labels = [
                    basic[0],
                    basic[1],
                    ("probe_id", probe.probe_id.as_str()),
                    ("region", probe.region.as_deref().unwrap_or("")),
                    ("provider", probe.provider.as_deref().unwrap_or("")),
                    ("asn", probe.asn.as_deref().unwrap_or("")),
                ];
                if let Some(cached) = probe.cached {
                    out.gauge(
                        "cheburcheck_dynamic_probe_cached",
                        &probe_labels,
                        u8::from(cached),
                    );
                }
                for verdict in &probe.verdicts {
                    out.gauge(
                        "cheburcheck_dynamic_probe_verdict",
                        &[
                            probe_labels[0],
                            probe_labels[1],
                            probe_labels[2],
                            probe_labels[3],
                            probe_labels[4],
                            probe_labels[5],
                            ("verdict", verdict),
                        ],
                        1,
                    );
                    *counts.entry(verdict).or_default() += 1;
                }
                out.gauge(
                    "cheburcheck_dynamic_probe_cdn_unblocked",
                    &probe_labels,
                    u8::from(probe.cdn_unblocked),
                );
                if let Some(hop) = probe.dpi_hop {
                    out.gauge("cheburcheck_dynamic_probe_dpi_hop", &probe_labels, hop);
                }
                if let Some(hop) = probe.target_hop {
                    out.gauge("cheburcheck_dynamic_probe_target_hop", &probe_labels, hop);
                }
                for host in &probe.host_results {
                    out.gauge(
                        "cheburcheck_dynamic_host_result",
                        &[
                            probe_labels[0],
                            probe_labels[1],
                            probe_labels[2],
                            probe_labels[3],
                            ("host_id", &host.host_id),
                            ("host", &host.host),
                            ("evidence", &host.evidence),
                        ],
                        1,
                    );
                    if let Some(bytes) = host.data_timeout_bytes {
                        out.gauge(
                            "cheburcheck_dynamic_host_data_timeout_bytes",
                            &[
                                probe_labels[0],
                                probe_labels[1],
                                probe_labels[2],
                                ("host_id", &host.host_id),
                            ],
                            bytes,
                        );
                    }
                }
                if let Some(dns) = &probe.dns {
                    out.gauge(
                        "cheburcheck_dynamic_dns_spoofing",
                        &probe_labels,
                        u8::from(dns.spoofing_detected),
                    );
                    out.gauge(
                        "cheburcheck_dynamic_dns_suspicious_providers",
                        &probe_labels,
                        dns.suspicious_provider_count,
                    );
                    out.gauge(
                        "cheburcheck_dynamic_dns_verdict_threshold",
                        &probe_labels,
                        dns.verdict_threshold,
                    );
                    out.gauge(
                        "cheburcheck_dynamic_dns_samples_per_protocol",
                        &probe_labels,
                        dns.samples_per_protocol,
                    );
                    for observation in &dns.observations {
                        let dns_labels = [
                            probe_labels[0],
                            probe_labels[1],
                            probe_labels[2],
                            ("dns_provider", observation.provider.as_str()),
                            ("protocol", observation.protocol.as_str()),
                            ("outcome", observation.outcome.as_str()),
                        ];
                        out.gauge("cheburcheck_dynamic_dns_observation_info", &dns_labels, 1);
                        out.gauge(
                            "cheburcheck_dynamic_dns_ipv4_answers",
                            &dns_labels,
                            observation.ipv4_count,
                        );
                        out.gauge(
                            "cheburcheck_dynamic_dns_ipv6_answers",
                            &dns_labels,
                            observation.ipv6_count,
                        );
                        out.gauge(
                            "cheburcheck_dynamic_dns_observation_suspected_spoofing",
                            &dns_labels,
                            u8::from(observation.suspected_spoofing),
                        );
                    }
                }
            }
            for (verdict, count) in counts {
                out.gauge(
                    "cheburcheck_dynamic_verdict_count",
                    &[basic[0], basic[1], ("verdict", verdict)],
                    count,
                );
            }
        }
    }
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use querying::{Check, geoip::IpInfo};
    use std::{collections::HashSet, net::IpAddr};

    #[test]
    fn snapshot_replaces_old_ip_series() {
        let target = vec![TargetConfig {
            name: "vps".into(),
            target: "example.com".into(),
        }];
        let make = |ip: &str| StaticSnapshot {
            check: Some(Arc::new(Check {
                verdict: CheckVerdict::Clear,
                geo: IpInfo::default(),
                ips: vec![ip.parse::<IpAddr>().unwrap()],
                reverse_lookup: vec![],
                rkn_subnets: HashSet::new(),
                asn_info: None,
            })),
            success: true,
            last_check: 1.0,
            last_success: Some(1.0),
            duration: 0.1,
        };
        let first = render(
            &target,
            &[make("1.1.1.1")],
            &[],
            &DatabaseSnapshot::default(),
            false,
            CreditsState::default(),
        );
        let second = render(
            &target,
            &[make("1.1.1.2")],
            &[],
            &DatabaseSnapshot::default(),
            false,
            CreditsState::default(),
        );
        assert!(first.contains("ip=\"1.1.1.1\""));
        assert!(!second.contains("ip=\"1.1.1.1\""));
        assert!(second.contains("ip=\"1.1.1.2\""));
    }

    #[test]
    fn blocked_check_maps_original_rkn_data() {
        let target = vec![TargetConfig {
            name: "vps".into(),
            target: "203.0.113.10".into(),
        }];
        let check = Check {
            verdict: CheckVerdict::Blocked {
                rkn_domain: Some("example.com".into()),
                cdn_provider_subnets: HashMap::new(),
            },
            geo: IpInfo::default(),
            ips: vec!["203.0.113.10".parse().unwrap()],
            reverse_lookup: vec!["ptr.example.com".into()],
            rkn_subnets: ["203.0.113.0/24".parse::<ipnet::IpNet>().unwrap()]
                .into_iter()
                .collect(),
            asn_info: None,
        };
        let state = StaticSnapshot {
            check: Some(Arc::new(check)),
            success: true,
            last_check: 10.0,
            last_success: Some(10.0),
            duration: 0.2,
        };
        let text = render(
            &target,
            &[state],
            &[],
            &DatabaseSnapshot::default(),
            false,
            CreditsState::default(),
        );
        assert!(
            text.contains("cheburcheck_target_blocked{name=\"vps\",target=\"203.0.113.10\"} 1")
        );
        assert!(text.contains(
            "cheburcheck_target_rkn_domain_match{name=\"vps\",target=\"203.0.113.10\"} 1"
        ));
        assert!(text.contains("subnet=\"203.0.113.0/24\""));
        assert!(text.contains("ptr=\"ptr.example.com\""));
    }

    #[test]
    fn escaping_produces_valid_labels() {
        assert_eq!(escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }

    #[test]
    fn failed_dynamic_fetch_keeps_last_probe_and_replacement_removes_it() {
        use crate::dynamic_checker::DynamicProbe;
        let target = vec![TargetConfig {
            name: "vps".into(),
            target: "1.1.1.1".into(),
        }];
        let probe = |id: &str| DynamicProbe {
            probe_id: id.into(),
            cached: None,
            region: None,
            provider: None,
            asn: None,
            cdn_unblocked: false,
            verdicts: vec!["tspu_block".into()],
            dpi_hop: Some(7),
            target_hop: None,
            host_results: vec![],
            dns: None,
        };
        let mut state = DynamicState::default();
        state.record_success(
            DynamicSnapshot {
                online_probes: 1,
                responded_probes: 1,
                probes: vec![probe("old")],
            },
            100.0,
        );
        state.record_failure();
        let failed = render(
            &target,
            &[StaticSnapshot::default()],
            std::slice::from_ref(&state),
            &DatabaseSnapshot::default(),
            true,
            CreditsState::default(),
        );
        assert!(failed.contains("probe_id=\"old\""));
        assert!(failed.contains("verdict=\"tspu_block\""));
        assert!(failed.contains("cheburcheck_dynamic_verdict_count{name=\"vps\",target=\"1.1.1.1\",verdict=\"tspu_block\"} 1"));
        assert!(
            failed.contains("cheburcheck_dynamic_check_success{name=\"vps\",target=\"1.1.1.1\"} 0")
        );
        state.record_success(
            DynamicSnapshot {
                online_probes: 1,
                responded_probes: 1,
                probes: vec![probe("new")],
            },
            200.0,
        );
        let replaced = render(
            &target,
            &[StaticSnapshot::default()],
            &[state],
            &DatabaseSnapshot::default(),
            true,
            CreditsState::default(),
        );
        assert!(!replaced.contains("probe_id=\"old\""));
        assert!(replaced.contains("probe_id=\"new\""));
    }
}
