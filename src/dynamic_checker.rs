use futures_util::StreamExt;
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;
use thiserror::Error;

const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 1024 * 1024;
const MAX_CHECK_CONTEXT_BYTES: usize = 4096;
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
    #[error("Cheburcheck check response has an invalid probe context")]
    InvalidJobId,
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

pub fn client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("cheburcheck-exporter/", env!("CARGO_PKG_VERSION")))
        .build()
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
            source: source.without_url(),
        })?;
    ensure_success("check", check.status())?;
    let check: CheckResponse = check.json().await.map_err(|source| DynamicError::Request {
        endpoint: "check",
        source: source.without_url(),
    })?;
    let job_id = check.id.ok_or(DynamicError::MissingJobId)?;
    let probe_url = probe_url(&base, &job_id)?;
    let response = client
        .get(probe_url)
        .header(reqwest::header::ACCEPT, "text/event-stream")
        .timeout(STREAM_TOTAL_TIMEOUT + Duration::from_secs(30))
        .send()
        .await
        .map_err(|source| DynamicError::Request {
            endpoint: "probe",
            source: source.without_url(),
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
                    source: source.without_url(),
                });
            }
            Ok(Some(Ok(chunk))) => chunk,
            Ok(None) => break,
        };
        for event in parser.push(&chunk)? {
            snapshot.handle(event)?;
            if snapshot.done {
                return snapshot.finish();
            }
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

fn probe_url(base: &Url, context: &str) -> Result<Url, DynamicError> {
    // The context is opaque: current servers sign it, older servers return a UUID.
    // Validate transport safety only; the upstream server verifies the signature.
    if context.is_empty()
        || context.len() > MAX_CHECK_CONTEXT_BYTES
        || matches!(context, "." | "..")
        || !context
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(DynamicError::InvalidJobId);
    }
    let mut url = base
        .join("/api/v1/probe/")
        .map_err(|error| DynamicError::InvalidBaseUrl(error.to_string()))?;
    url.path_segments_mut()
        .map_err(|()| DynamicError::InvalidBaseUrl("URL cannot contain path segments".into()))?
        .pop_if_empty()
        .push(context);
    Ok(url)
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
    use axum::{
        Json, Router,
        body::Body,
        extract::{Path, Query},
        response::Response,
        routing::get,
    };
    use std::{
        collections::HashMap,
        convert::Infallible,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    // Synthetic JWT-shaped fixture with a deliberately invalid signature.
    const SIGNED_CONTEXT: &str =
        "eyJhbGciOiJIUzI1NiJ9.eyJ0YXJnZXQiOiJleGFtcGxlLmNvbSJ9.example_signature-123"; // gitleaks:allow
    const LEGACY_ID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    struct TestServer {
        origin: String,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn serve(app: Router) -> TestServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        TestServer { origin, task }
    }

    #[tokio::test]
    async fn http_accepts_signed_context_and_legacy_uuid_and_finishes_without_eof() {
        for context in [SIGNED_CONTEXT, LEGACY_ID] {
            let requests = Arc::new(AtomicUsize::new(0));
            let check_requests = requests.clone();
            let probe_requests = requests.clone();
            let app = Router::new()
                .route("/api/v1/check", get(move |Query(query): Query<HashMap<String, String>>| {
                    let requests = check_requests.clone();
                    async move {
                        assert_eq!(query.get("target").map(String::as_str), Some("example.com"));
                        requests.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({"id": context}))
                    }
                }))
                .route("/api/v1/probe/{context}", get(move |Path(received): Path<String>| {
                    let requests = probe_requests.clone();
                    async move {
                        assert_eq!(received, context);
                        requests.fetch_add(1, Ordering::SeqCst);
                        let stream = futures_util::stream::iter([
                            Ok::<_, Infallible>("event: started\ndata: {\"online_probes\":1}\n\nevent: res"),
                            Ok("ult\ndata: {\"probe_id\":\"7\",\"verdicts\":[\"cdn_block\"],\"dpi_hop\":0,\"host_results\":[{\"host_id\":\"cdn\",\"host\":\"Blacklist\",\"probe_evidence\":{\"type\":\"DataTimeout\",\"bytes\":16384}}]}\n\nevent: done\ndata: {\"status\":\"done\",\"response_count\":1,\"online_probes\":1}\n\n"),
                        ]).chain(futures_util::stream::pending());
                        Response::builder()
                            .header("content-type", "text/event-stream")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    }
                }));
            let server = serve(app).await;
            let snapshot = tokio::time::timeout(
                Duration::from_secs(2),
                fetch(&client().unwrap(), &server.origin, "example.com"),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(requests.load(Ordering::SeqCst), 2);
            assert_eq!(snapshot.responded_probes, 1);
            assert_eq!(snapshot.probes[0].verdicts, ["cdn_block"]);
            assert_eq!(snapshot.probes[0].dpi_hop, Some(0));
            assert_eq!(
                snapshot.probes[0].host_results[0].data_timeout_bytes,
                Some(16384)
            );

            let mut state = crate::metrics::DynamicState::default();
            state.record_success(snapshot, 123.0);
            let metrics = crate::metrics::render(
                &[crate::config::TargetConfig {
                    name: "test".into(),
                    target: "example.com".into(),
                }],
                &[crate::static_checker::StaticSnapshot::default()],
                &[state],
                &crate::static_checker::DatabaseSnapshot::default(),
                true,
            );
            assert!(metrics.contains(
                "cheburcheck_dynamic_check_success{name=\"test\",target=\"example.com\"} 1"
            ));
            assert!(metrics.contains("cheburcheck_dynamic_verdict_count{name=\"test\",target=\"example.com\",verdict=\"cdn_block\"} 1"));
            assert!(!metrics.contains(context));
        }
    }

    #[test]
    fn context_cannot_change_url_origin_or_route_or_exceed_limits() {
        let base = Url::parse("https://cheburcheck.ru").unwrap();
        for context in [
            "",
            ".",
            "..",
            "../check",
            "https://elsewhere.test",
            "token?x=1",
            "token#x",
            "token%2Fother",
            "a b",
            "a\nb",
            "токен",
        ] {
            let error = probe_url(&base, context).unwrap_err();
            assert!(matches!(error, DynamicError::InvalidJobId));
            assert_eq!(
                error.to_string(),
                "Cheburcheck check response has an invalid probe context"
            );
        }
        assert!(probe_url(&base, &"a".repeat(MAX_CHECK_CONTEXT_BYTES + 1)).is_err());
        let url = probe_url(&base, SIGNED_CONTEXT).unwrap();
        assert_eq!(url.origin(), base.origin());
        assert_eq!(url.path(), format!("/api/v1/probe/{SIGNED_CONTEXT}"));
        assert!(url.query().is_none());
        assert!(url.fragment().is_none());
    }

    #[tokio::test]
    async fn http_reports_rate_limits_and_expired_context_without_retrying() {
        for (check_status, probe_status, endpoint) in [
            (StatusCode::TOO_MANY_REQUESTS, StatusCode::OK, "check"),
            (StatusCode::OK, StatusCode::TOO_MANY_REQUESTS, "probe"),
            (StatusCode::OK, StatusCode::UNAUTHORIZED, "probe"),
        ] {
            let requests = Arc::new(AtomicUsize::new(0));
            let check_requests = requests.clone();
            let probe_requests = requests.clone();
            let server = serve(
                Router::new()
                    .route(
                        "/api/v1/check",
                        get(move || {
                            let requests = check_requests.clone();
                            async move {
                                requests.fetch_add(1, Ordering::SeqCst);
                                (
                                    check_status,
                                    Json(serde_json::json!({"id": SIGNED_CONTEXT})),
                                )
                            }
                        }),
                    )
                    .route(
                        "/api/v1/probe/{context}",
                        get(move || {
                            let requests = probe_requests.clone();
                            async move {
                                requests.fetch_add(1, Ordering::SeqCst);
                                probe_status
                            }
                        }),
                    ),
            )
            .await;
            let error = fetch(&client().unwrap(), &server.origin, "example.com")
                .await
                .unwrap_err();
            if probe_status == StatusCode::UNAUTHORIZED {
                assert!(matches!(
                    error,
                    DynamicError::HttpStatus {
                        status: StatusCode::UNAUTHORIZED,
                        endpoint: "probe"
                    }
                ));
            } else {
                assert!(
                    matches!(error, DynamicError::RateLimited { endpoint: actual } if actual == endpoint)
                );
            }
            assert!(!format!("{error:?} {error}").contains(SIGNED_CONTEXT));
            assert_eq!(
                requests.load(Ordering::SeqCst),
                if endpoint == "check" { 1 } else { 2 }
            );
        }
    }

    #[tokio::test]
    async fn http_does_not_follow_probe_redirects() {
        let server = serve(
            Router::new()
                .route(
                    "/api/v1/check",
                    get(|| async { Json(serde_json::json!({"id": SIGNED_CONTEXT})) }),
                )
                .route(
                    "/api/v1/probe/{context}",
                    get(|| async { axum::response::Redirect::temporary("/unexpected") }),
                )
                .route("/unexpected", get(|| async { StatusCode::IM_A_TEAPOT })),
        )
        .await;
        assert!(matches!(
            fetch(&client().unwrap(), &server.origin, "example.com").await,
            Err(DynamicError::HttpStatus {
                endpoint: "probe",
                status: StatusCode::TEMPORARY_REDIRECT
            })
        ));
    }

    #[tokio::test]
    async fn http_stream_transport_errors_do_not_expose_signed_context() {
        let server = serve(
            Router::new()
                .route(
                    "/api/v1/check",
                    get(|| async { Json(serde_json::json!({"id": SIGNED_CONTEXT})) }),
                )
                .route(
                    "/api/v1/probe/{context}",
                    get(|| async {
                        let stream = futures_util::stream::once(async {
                            Ok::<_, std::io::Error>(
                                "event: started\ndata: {\"online_probes\":1}\n\n",
                            )
                        })
                        .chain(futures_util::stream::once(async {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            Err(std::io::Error::other("test stream disconnected"))
                        }));
                        Body::from_stream(stream)
                    }),
                ),
        )
        .await;
        let error = fetch(&client().unwrap(), &server.origin, "example.com")
            .await
            .unwrap_err();
        assert!(matches!(&error, DynamicError::Request { source, .. } if source.url().is_none()));
        assert!(!format!("{error:?} {error}").contains(SIGNED_CONTEXT));
    }

    #[test]
    fn rejects_done_with_missing_results() {
        let mut snapshot = SnapshotBuilder::default();
        snapshot
            .handle(SseEvent {
                kind: Some("started".into()),
                data: r#"{"online_probes":1}"#.into(),
            })
            .unwrap();
        snapshot
            .handle(SseEvent {
                kind: Some("done".into()),
                data: r#"{"status":"done","response_count":1,"online_probes":1}"#.into(),
            })
            .unwrap();
        assert!(matches!(
            snapshot.finish(),
            Err(DynamicError::InvalidStream(_))
        ));
    }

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
