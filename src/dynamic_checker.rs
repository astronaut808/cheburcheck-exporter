use futures_util::StreamExt;
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;
use thiserror::Error;

const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 1024 * 1024;
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const STREAM_TOTAL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicSnapshot {
    pub online_probes: u64,
    pub responded_probes: u64,
    pub probes: Vec<DynamicProbe>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicProbe {
    pub probe_id: String,
    pub region: Option<String>,
    pub provider: Option<String>,
    pub asn: Option<String>,
    pub cdn_unblocked: bool,
    pub verdicts: Vec<String>,
    pub dpi_hop: Option<u8>,
    pub target_hop: Option<u8>,
    pub host_results: Vec<HostResult>,
    pub dns: Option<DnsResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostResult {
    pub host_id: String,
    pub host: String,
    pub evidence: String,
    pub data_timeout_bytes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsResult {
    pub spoofing_detected: bool,
    pub suspicious_provider_count: u8,
    pub verdict_threshold: u8,
    pub samples_per_protocol: u8,
    pub observations: Vec<DnsObservation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsObservation {
    pub provider: String,
    pub protocol: String,
    pub outcome: String,
    pub suspected_spoofing: bool,
    pub ipv4_count: u16,
    pub ipv6_count: u16,
}

#[derive(Debug, Error)]
pub enum DynamicError {
    #[error("invalid Cheburcheck base URL: {0}")]
    InvalidBaseUrl(String),
    #[error("Cheburcheck API rate limited the {endpoint} request (HTTP 429)")]
    RateLimited { endpoint: &'static str },
    #[error("Cheburcheck API returned HTTP {status} for {endpoint}")]
    HttpStatus {
        endpoint: &'static str,
        status: StatusCode,
    },
    #[error("Cheburcheck request for {endpoint} failed: {source}")]
    Request {
        endpoint: &'static str,
        #[source]
        source: reqwest::Error,
    },
    #[error("Cheburcheck check response has no probe job id")]
    MissingJobId,
    #[error("Cheburcheck check response has an invalid probe job id: {0}")]
    InvalidJobId(String),
    #[error("invalid JSON in Cheburcheck {event} event: {source}")]
    InvalidJson {
        event: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("invalid Cheburcheck SSE stream: {0}")]
    InvalidStream(String),
    #[error("Cheburcheck probe stream was idle for too long")]
    IdleTimeout,
    #[error("Cheburcheck probe stream exceeded its time limit")]
    StreamTimeout,
    #[error("Cheburcheck probe stream ended before its done event")]
    IncompleteStream,
}

impl DynamicError {
    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Self::RateLimited { .. })
    }
}

/// Runs the two upstream requests in sequence and consumes the probe SSE stream once.
/// There are deliberately no retries here: callers schedule this at the upstream cache interval.
pub async fn fetch(
    client: &Client,
    base_url: &str,
    target: &str,
) -> Result<DynamicSnapshot, DynamicError> {
    let base = origin_url(base_url)?;
    let mut check_url = base
        .join("/api/v1/check")
        .map_err(|error| DynamicError::InvalidBaseUrl(error.to_string()))?;
    check_url.query_pairs_mut().append_pair("target", target);

    let check = client
        .get(check_url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|source| DynamicError::Request {
            endpoint: "check",
            source,
        })?;
    ensure_success("check", check.status())?;
    let check: CheckResponse = check.json().await.map_err(|source| DynamicError::Request {
        endpoint: "check",
        source,
    })?;
    let job_id = check.id.ok_or(DynamicError::MissingJobId)?;
    if !is_uuid(&job_id) {
        return Err(DynamicError::InvalidJobId(job_id));
    }

    let probe_url = base
        .join(&format!("/api/v1/probe/{job_id}"))
        .map_err(|error| DynamicError::InvalidBaseUrl(error.to_string()))?;
    let response = client
        .get(probe_url)
        .header(reqwest::header::ACCEPT, "text/event-stream")
        .timeout(STREAM_TOTAL_TIMEOUT + Duration::from_secs(30))
        .send()
        .await
        .map_err(|source| DynamicError::Request {
            endpoint: "probe",
            source,
        })?;
    ensure_success("probe", response.status())?;

    let mut stream = response.bytes_stream();
    let mut parser = SseParser::default();
    let mut snapshot = SnapshotBuilder::default();
    let deadline = tokio::time::Instant::now() + STREAM_TOTAL_TIMEOUT;

    loop {
        let next = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return Err(DynamicError::StreamTimeout),
            next = tokio::time::timeout(STREAM_IDLE_TIMEOUT, stream.next()) => next,
        };
        let chunk = match next {
            Err(_) => return Err(DynamicError::IdleTimeout),
            Ok(Some(Err(source))) => {
                return Err(DynamicError::Request {
                    endpoint: "probe stream",
                    source,
                });
            }
            Ok(Some(Ok(chunk))) => chunk,
            Ok(None) => break,
        };
        for event in parser.push(&chunk)? {
            snapshot.handle(event)?;
        }
    }
    for event in parser.finish()? {
        snapshot.handle(event)?;
    }
    snapshot.finish()
}

fn origin_url(base_url: &str) -> Result<Url, DynamicError> {
    let url =
        Url::parse(base_url).map_err(|error| DynamicError::InvalidBaseUrl(error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(DynamicError::InvalidBaseUrl(base_url.to_owned()));
    }
    Ok(url)
}

fn ensure_success(endpoint: &'static str, status: StatusCode) -> Result<(), DynamicError> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        Err(DynamicError::RateLimited { endpoint })
    } else if !status.is_success() {
        Err(DynamicError::HttpStatus { endpoint, status })
    } else {
        Ok(())
    }
}

fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            matches!(index, 8 | 13 | 18 | 23) && byte == b'-'
                || !matches!(index, 8 | 13 | 18 | 23) && byte.is_ascii_hexdigit()
        })
}

#[derive(Deserialize)]
struct CheckResponse {
    id: Option<String>,
}

#[derive(Deserialize)]
struct StartedEvent {
    online_probes: u64,
}

#[derive(Deserialize)]
struct DoneEvent {
    status: String,
    response_count: u64,
    online_probes: u64,
}

#[derive(Deserialize)]
struct ProbeEvent {
    probe_id: String,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    asn: Option<String>,
    #[serde(default)]
    cdn_unblocked: bool,
    #[serde(default)]
    verdicts: Vec<String>,
    #[serde(default)]
    dpi_hop: Option<u8>,
    #[serde(default)]
    target_hop: Option<u8>,
    #[serde(default)]
    host_results: Option<Vec<HostResultEvent>>,
    #[serde(default)]
    dns: Option<DnsResultEvent>,
}

#[derive(Deserialize)]
struct HostResultEvent {
    host_id: String,
    host: String,
    probe_evidence: Value,
}

#[derive(Deserialize)]
struct DnsResultEvent {
    spoofing_detected: bool,
    #[serde(default)]
    suspicious_provider_count: u8,
    #[serde(default)]
    verdict_threshold: u8,
    #[serde(default)]
    samples_per_protocol: u8,
    #[serde(default)]
    observations: Vec<DnsObservationEvent>,
}

#[derive(Deserialize)]
struct DnsObservationEvent {
    provider: String,
    protocol: String,
    outcome: Value,
    #[serde(default)]
    suspected_spoofing: bool,
    #[serde(default)]
    metadata: DnsMetadataEvent,
}

#[derive(Default, Deserialize)]
struct DnsMetadataEvent {
    #[serde(default)]
    ipv4_count: u16,
    #[serde(default)]
    ipv6_count: u16,
}

impl From<ProbeEvent> for DynamicProbe {
    fn from(probe: ProbeEvent) -> Self {
        Self {
            probe_id: probe.probe_id,
            region: probe.region,
            provider: probe.provider,
            asn: probe.asn,
            cdn_unblocked: probe.cdn_unblocked,
            verdicts: probe.verdicts,
            dpi_hop: probe.dpi_hop,
            target_hop: probe.target_hop,
            host_results: probe
                .host_results
                .unwrap_or_default()
                .into_iter()
                .map(|result| HostResult {
                    host_id: result.host_id,
                    host: result.host,
                    evidence: json_type_or_value(result.probe_evidence.clone()),
                    data_timeout_bytes: result
                        .probe_evidence
                        .get("bytes")
                        .and_then(Value::as_u64)
                        .and_then(|value| u32::try_from(value).ok()),
                })
                .collect(),
            dns: probe.dns.map(|dns| DnsResult {
                spoofing_detected: dns.spoofing_detected,
                suspicious_provider_count: dns.suspicious_provider_count,
                verdict_threshold: dns.verdict_threshold,
                samples_per_protocol: dns.samples_per_protocol,
                observations: dns
                    .observations
                    .into_iter()
                    .map(|observation| DnsObservation {
                        provider: observation.provider,
                        protocol: observation.protocol,
                        outcome: json_type_or_value(observation.outcome),
                        suspected_spoofing: observation.suspected_spoofing,
                        ipv4_count: observation.metadata.ipv4_count,
                        ipv6_count: observation.metadata.ipv6_count,
                    })
                    .collect(),
            }),
        }
    }
}

fn json_type_or_value(value: Value) -> String {
    value
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

#[derive(Default)]
struct SnapshotBuilder {
    online_probes: Option<u64>,
    responded_probes: Option<u64>,
    probes: Vec<DynamicProbe>,
    seen_probe_ids: HashSet<String>,
    done: bool,
}

impl SnapshotBuilder {
    fn handle(&mut self, event: SseEvent) -> Result<(), DynamicError> {
        if self.done {
            return Err(DynamicError::InvalidStream(
                "event received after done".into(),
            ));
        }
        match event.kind.as_deref() {
            Some("started") => {
                if self.online_probes.is_some() {
                    return Err(DynamicError::InvalidStream(
                        "duplicate started event".into(),
                    ));
                }
                let started: StartedEvent =
                    serde_json::from_str(&event.data).map_err(|source| {
                        DynamicError::InvalidJson {
                            event: "started",
                            source,
                        }
                    })?;
                self.online_probes = Some(started.online_probes);
            }
            Some("result") => {
                if self.online_probes.is_none() {
                    return Err(DynamicError::InvalidStream(
                        "result before started event".into(),
                    ));
                }
                let probe: ProbeEvent = serde_json::from_str(&event.data).map_err(|source| {
                    DynamicError::InvalidJson {
                        event: "result",
                        source,
                    }
                })?;
                if !self.seen_probe_ids.insert(probe.probe_id.clone()) {
                    return Err(DynamicError::InvalidStream("duplicate probe result".into()));
                }
                self.probes.push(probe.into());
            }
            Some("done") => {
                let done: DoneEvent = serde_json::from_str(&event.data).map_err(|source| {
                    DynamicError::InvalidJson {
                        event: "done",
                        source,
                    }
                })?;
                if self.online_probes != Some(done.online_probes)
                    || done.status != "done"
                    || done.response_count > done.online_probes
                {
                    return Err(DynamicError::InvalidStream("invalid done event".into()));
                }
                self.responded_probes = Some(done.response_count);
                self.done = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(self) -> Result<DynamicSnapshot, DynamicError> {
        if !self.done {
            return Err(DynamicError::IncompleteStream);
        }
        if self.responded_probes != Some(self.probes.len() as u64) {
            return Err(DynamicError::InvalidStream(
                "result count differs from done event".into(),
            ));
        }
        Ok(DynamicSnapshot {
            online_probes: self.online_probes.ok_or(DynamicError::IncompleteStream)?,
            responded_probes: self
                .responded_probes
                .ok_or(DynamicError::IncompleteStream)?,
            probes: self.probes,
        })
    }
}

#[derive(Debug)]
struct SseEvent {
    kind: Option<String>,
    data: String,
}

#[derive(Default)]
struct SseParser {
    line: Vec<u8>,
    event: Option<String>,
    data: String,
}

impl SseParser {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, DynamicError> {
        let mut events = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                self.process_line(&mut events)?;
            } else {
                if self.line.len() >= MAX_SSE_LINE_BYTES {
                    return Err(DynamicError::InvalidStream(
                        "SSE line exceeds size limit".into(),
                    ));
                }
                self.line.push(byte);
            }
        }
        Ok(events)
    }

    fn finish(&mut self) -> Result<Vec<SseEvent>, DynamicError> {
        let mut events = Vec::new();
        if !self.line.is_empty() {
            self.process_line(&mut events)?;
        }
        self.dispatch(&mut events)?;
        Ok(events)
    }

    fn process_line(&mut self, events: &mut Vec<SseEvent>) -> Result<(), DynamicError> {
        if self.line.last() == Some(&b'\r') {
            self.line.pop();
        }
        let line = std::str::from_utf8(&self.line)
            .map_err(|_| DynamicError::InvalidStream("SSE is not UTF-8".into()))?
            .to_owned();
        self.line.clear();
        if line.is_empty() {
            return self.dispatch(events);
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = line.split_once(':').unwrap_or((&line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => {
                let extra = value.len() + usize::from(!self.data.is_empty());
                if self.data.len().saturating_add(extra) > MAX_SSE_EVENT_BYTES {
                    return Err(DynamicError::InvalidStream(
                        "SSE event exceeds size limit".into(),
                    ));
                }
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        Ok(())
    }

    fn dispatch(&mut self, events: &mut Vec<SseEvent>) -> Result<(), DynamicError> {
        if self.data.len() > MAX_SSE_EVENT_BYTES {
            return Err(DynamicError::InvalidStream(
                "SSE event exceeds size limit".into(),
            ));
        }
        if !self.data.is_empty() {
            events.push(SseEvent {
                kind: self.event.take(),
                data: std::mem::take(&mut self.data),
            });
        } else {
            self.event = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(parser: &mut SseParser, builder: &mut SnapshotBuilder, input: &[u8]) {
        for event in parser.push(input).unwrap() {
            builder.handle(event).unwrap();
        }
    }

    #[test]
    fn parses_fragmented_sse_with_multiple_verdicts() {
        let mut parser = SseParser::default();
        let mut builder = SnapshotBuilder::default();
        apply(
            &mut parser,
            &mut builder,
            b": keepalive\r\nevent: started\r\ndata: {\"online_probes\":2}\r\n\r\n",
        );
        apply(&mut parser, &mut builder, b"event: result\ndata: {\"probe_id\":\"7\",\"region\":\"Ural\",\"verdicts\":[\"tspu_block\",\"dns_spoofing\"],\"host_results\":[{\"host_id\":\"h\",\"host\":\"Blacklist\",\"probe_evidence\":{\"type\":\"DataTimeout\",\"bytes\":3}}],\"dns\":{\"spoofing_detected\":true,\"observations\":[{\"provider\":\"x\",\"protocol\":\"Doh\",\"outcome\":{\"type\":\"Answer\"},\"suspected_spoofing\":true,\"metadata\":{\"ipv4_count\":1,\"ipv6_count\":2}}]}}\n\n");
        apply(&mut parser, &mut builder, b"event: done\ndata: {\"status\":\"done\",\"response_count\":1,\"online_probes\":2}\n\n");
        for event in parser.finish().unwrap() {
            builder.handle(event).unwrap();
        }

        let snapshot = builder.finish().unwrap();
        assert_eq!(snapshot.online_probes, 2);
        assert_eq!(snapshot.responded_probes, 1);
        assert_eq!(snapshot.probes[0].verdicts, ["tspu_block", "dns_spoofing"]);
        assert_eq!(snapshot.probes[0].host_results[0].evidence, "DataTimeout");
        assert_eq!(
            snapshot.probes[0].dns.as_ref().unwrap().observations[0].outcome,
            "Answer"
        );
    }

    #[test]
    fn reports_rate_limiting_distinctly() {
        assert!(matches!(
            ensure_success("probe", StatusCode::TOO_MANY_REQUESTS),
            Err(DynamicError::RateLimited { endpoint: "probe" })
        ));
    }

    #[test]
    fn eof_without_done_is_incomplete() {
        let mut parser = SseParser::default();
        let mut builder = SnapshotBuilder::default();
        apply(
            &mut parser,
            &mut builder,
            b"event: started\ndata: {\"online_probes\":1}\n\n",
        );
        for event in parser.finish().unwrap() {
            builder.handle(event).unwrap();
        }
        assert!(matches!(
            builder.finish(),
            Err(DynamicError::IncompleteStream)
        ));
    }

    #[test]
    fn rejects_oversized_partial_line() {
        let mut parser = SseParser::default();
        let input = vec![b'x'; MAX_SSE_LINE_BYTES + 1];
        assert!(matches!(
            parser.push(&input),
            Err(DynamicError::InvalidStream(_))
        ));
    }
}
