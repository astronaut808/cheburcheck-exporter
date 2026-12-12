use futures_util::StreamExt;
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{ACCEPT, AUTHORIZATION, HeaderValue},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    env,
    ffi::OsString,
    fs::{self, File},
    io::Read,
    path::Path,
    time::Duration,
};
use thiserror::Error;

const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 1024 * 1024;
const MAX_CHECK_CONTEXT_BYTES: usize = 4096;
const MAX_TOKEN_BYTES: usize = 512;
const TOKEN_ENV: &str = "CHEBURCHECK_API_TOKEN";
const TOKEN_FILE_ENV: &str = "CHEBURCHECK_API_TOKEN_FILE";
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const STREAM_TOTAL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub fn token_source_configured() -> bool {
    [TOKEN_ENV, TOKEN_FILE_ENV]
        .into_iter()
        .any(|name| env::var_os(name).is_some_and(|value| !value.is_empty()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicSnapshot {
    pub online_probes: u64,
    pub responded_probes: u64,
    pub probes: Vec<DynamicProbe>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicProbe {
    pub probe_id: String,
    pub cached: Option<bool>,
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
    #[error("dynamic checks require an HTTPS Cheburcheck origin; set dynamic.base_url")]
    InsecureOrigin,
    #[error("set CHEBURCHECK_API_TOKEN or CHEBURCHECK_API_TOKEN_FILE and restart the exporter")]
    MissingToken,
    #[error("set only one of CHEBURCHECK_API_TOKEN and CHEBURCHECK_API_TOKEN_FILE")]
    ConflictingTokenSources,
    #[error("cannot read CHEBURCHECK_API_TOKEN_FILE; check the mount and container permissions")]
    UnreadableTokenFile,
    #[error("Cheburcheck API token is empty or invalid; replace the configured token and restart")]
    InvalidToken,
    #[error(
        "Cheburcheck API rate limited the {endpoint} request (HTTP 429); check credits and consider increasing dynamic.interval"
    )]
    RateLimited { endpoint: &'static str },
    #[error(
        "Cheburcheck rejected authorization for {endpoint} (HTTP 401); verify the API token and signed context"
    )]
    Unauthorized { endpoint: &'static str },
    #[error(
        "Cheburcheck denied the {endpoint} request (HTTP 403); verify token access and target eligibility"
    )]
    Forbidden { endpoint: &'static str },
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
    #[error("invalid JSON in Cheburcheck {0}")]
    InvalidJson(&'static str),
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
    pub fn skip_remaining_targets(&self, credits_verified: bool) -> bool {
        matches!(self, Self::RateLimited { .. })
            || (!credits_verified && matches!(self, Self::Unauthorized { .. }))
    }
}

fn client(https_only: bool) -> Result<Client, reqwest::Error> {
    Client::builder()
        .https_only(https_only)
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .user_agent(concat!("cheburcheck-exporter/", env!("CARGO_PKG_VERSION")))
        .build()
}

pub struct DynamicClient {
    http: Client,
    origin: Url,
    authorization: HeaderValue,
}

impl DynamicClient {
    pub async fn new(origin: Url) -> Result<Self, DynamicError> {
        if origin.scheme() != "https" {
            return Err(DynamicError::InsecureOrigin);
        }
        let authorization =
            load_authorization(env::var_os(TOKEN_ENV), env::var_os(TOKEN_FILE_ENV)).await?;
        let http = client(true).map_err(|source| DynamicError::Request {
            endpoint: "client initialization",
            source: source.without_url(),
        })?;
        Ok(Self {
            http,
            origin,
            authorization,
        })
    }

    /// Gets a signed context without credentials, then opens one authenticated SSE stream.
    pub async fn fetch(&self, target: &str) -> Result<DynamicSnapshot, DynamicError> {
        let mut check_url = self.origin.clone();
        check_url.set_path("/api/v1/check");
        check_url.query_pairs_mut().append_pair("target", target);
        let check = send(
            "check",
            self.http.get(check_url).timeout(Duration::from_secs(30)),
        )
        .await?;
        let check: CheckResponse = check
            .json()
            .await
            .map_err(|_| DynamicError::InvalidJson("check response"))?;
        let job_id = check.id.ok_or(DynamicError::MissingJobId)?;
        let response = send(
            "probe",
            self.http
                .get(probe_url(&self.origin, &job_id)?)
                .header(ACCEPT, "text/event-stream")
                .header(AUTHORIZATION, self.authorization.clone())
                .timeout(STREAM_TOTAL_TIMEOUT + Duration::from_secs(30)),
        )
        .await?;
        read_snapshot(response).await
    }

    pub async fn credits(&self) -> Result<u64, DynamicError> {
        let mut url = self.origin.clone();
        url.set_path("/api/v1/credits");
        let response = send(
            "credits",
            self.http
                .get(url)
                .header(AUTHORIZATION, self.authorization.clone())
                .timeout(Duration::from_secs(30)),
        )
        .await?;
        let balance: CreditsResponse = response
            .json()
            .await
            .map_err(|_| DynamicError::InvalidJson("credits response"))?;
        Ok(balance.credits)
    }
}

async fn load_authorization(
    token: Option<OsString>,
    file: Option<OsString>,
) -> Result<HeaderValue, DynamicError> {
    let value = match (token, file) {
        (Some(_), Some(_)) => return Err(DynamicError::ConflictingTokenSources),
        (None, None) => return Err(DynamicError::MissingToken),
        (Some(token), None) => token
            .into_string()
            .map_err(|_| DynamicError::InvalidToken)?,
        (None, Some(path)) => {
            tokio::task::spawn_blocking(move || read_token_file(Path::new(&path)))
                .await
                .map_err(|_| DynamicError::UnreadableTokenFile)??
        }
    };
    bearer_header(value.trim_ascii())
}

fn read_token_file(path: &Path) -> Result<String, DynamicError> {
    if !fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Err(DynamicError::UnreadableTokenFile);
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A FIFO swapped in after metadata() must not block open().
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| DynamicError::UnreadableTokenFile)?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(DynamicError::UnreadableTokenFile);
    }

    let mut value = String::new();
    file.take((MAX_TOKEN_BYTES + 3) as u64)
        .read_to_string(&mut value)
        .map_err(|_| DynamicError::UnreadableTokenFile)?;
    if value.len() > MAX_TOKEN_BYTES + 2 {
        return Err(DynamicError::InvalidToken);
    }
    Ok(value)
}

fn bearer_header(token: &str) -> Result<HeaderValue, DynamicError> {
    let unpadded = token.trim_end_matches('=');
    if unpadded.is_empty()
        || token.len() > MAX_TOKEN_BYTES
        || !unpadded.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
        })
    {
        return Err(DynamicError::InvalidToken);
    }
    let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| DynamicError::InvalidToken)?;
    value.set_sensitive(true);
    Ok(value)
}

async fn send(
    endpoint: &'static str,
    request: reqwest::RequestBuilder,
) -> Result<Response, DynamicError> {
    let response = request
        .send()
        .await
        .map_err(|source| DynamicError::Request {
            endpoint,
            source: source.without_url(),
        })?;
    ensure_success(endpoint, response.status())?;
    Ok(response)
}

async fn read_snapshot(response: Response) -> Result<DynamicSnapshot, DynamicError> {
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

fn ensure_success(endpoint: &'static str, status: StatusCode) -> Result<(), DynamicError> {
    match status {
        status if status.is_success() => Ok(()),
        StatusCode::TOO_MANY_REQUESTS => Err(DynamicError::RateLimited { endpoint }),
        StatusCode::UNAUTHORIZED => Err(DynamicError::Unauthorized { endpoint }),
        StatusCode::FORBIDDEN => Err(DynamicError::Forbidden { endpoint }),
        status => Err(DynamicError::HttpStatus { endpoint, status }),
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
    let mut url = base.clone();
    url.set_path("/api/v1/probe/");
    url.path_segments_mut()
        .map_err(|()| DynamicError::InsecureOrigin)?
        .pop_if_empty()
        .push(context);
    Ok(url)
}

#[derive(Deserialize)]
struct CheckResponse {
    id: Option<String>,
}

#[derive(Deserialize)]
struct CreditsResponse {
    credits: u64,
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
    cached: Option<bool>,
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
            cached: probe.cached,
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
                let started: StartedEvent = serde_json::from_str(&event.data)
                    .map_err(|_| DynamicError::InvalidJson("started event"))?;
                self.online_probes = Some(started.online_probes);
            }
            Some("result") => {
                if self.online_probes.is_none() {
                    return Err(DynamicError::InvalidStream(
                        "result before started event".into(),
                    ));
                }
                let probe: ProbeEvent = serde_json::from_str(&event.data)
                    .map_err(|_| DynamicError::InvalidJson("result event"))?;
                if !self.seen_probe_ids.insert(probe.probe_id.clone()) {
                    return Err(DynamicError::InvalidStream("duplicate probe result".into()));
                }
                self.probes.push(probe.into());
            }
            Some("done") => {
                let done: DoneEvent = serde_json::from_str(&event.data)
                    .map_err(|_| DynamicError::InvalidJson("done event"))?;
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
        extract::{OriginalUri, Path, Query},
        http::HeaderMap,
        response::{IntoResponse, Response},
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
    const FIXTURE_TOKEN: &str = "credential-for-tests-only";

    impl DynamicClient {
        fn fixture(origin: &str) -> Self {
            Self {
                http: client(false).unwrap(),
                origin: Url::parse(origin).unwrap(),
                authorization: bearer_header(FIXTURE_TOKEN).unwrap(),
            }
        }
    }

    fn assert_authorized(headers: &HeaderMap) {
        let expected = format!("Bearer {FIXTURE_TOKEN}");
        assert_eq!(headers.get(AUTHORIZATION).unwrap(), expected.as_str());
    }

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
    async fn token_sources_fail_closed_and_hide_values() {
        assert!(matches!(
            load_authorization(None, None).await,
            Err(DynamicError::MissingToken)
        ));
        assert!(matches!(
            load_authorization(Some("".into()), Some("".into())).await,
            Err(DynamicError::ConflictingTokenSources)
        ));
        assert!(matches!(
            load_authorization(None, Some("".into())).await,
            Err(DynamicError::UnreadableTokenFile)
        ));
        for token in ["", " \r\n ", "fake\r\nX-Injection: example", "токен"] {
            assert!(matches!(
                load_authorization(Some(token.into()), None).await,
                Err(DynamicError::InvalidToken)
            ));
        }
        let value = load_authorization(Some(FIXTURE_TOKEN.into()), None)
            .await
            .unwrap();
        assert!(value.is_sensitive());
        assert!(!format!("{value:?}").contains(FIXTURE_TOKEN));
        assert!(matches!(
            DynamicClient::new(Url::parse("http://example.com").unwrap()).await,
            Err(DynamicError::InsecureOrigin)
        ));
    }

    #[tokio::test]
    async fn token_file_accepts_a_trailing_newline() {
        let token_path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/api-token.txt");
        let value = load_authorization(None, Some(token_path.into())).await;
        assert_eq!(value.unwrap(), bearer_header(FIXTURE_TOKEN).unwrap());
    }

    #[tokio::test]
    async fn token_file_rejects_non_regular_paths() {
        assert!(matches!(
            load_authorization(None, Some(env!("CARGO_MANIFEST_DIR").into())).await,
            Err(DynamicError::UnreadableTokenFile)
        ));
        #[cfg(unix)]
        assert!(matches!(
            load_authorization(None, Some("/dev/zero".into())).await,
            Err(DynamicError::UnreadableTokenFile)
        ));
    }

    #[test]
    fn malformed_sse_does_not_echo_remote_json() {
        let error = SnapshotBuilder::default()
            .handle(SseEvent {
                kind: Some("started".into()),
                data: format!(r#"{{"online_probes":"{FIXTURE_TOKEN}"}}"#),
            })
            .unwrap_err();
        assert!(matches!(error, DynamicError::InvalidJson("started event")));
        assert!(!format!("{error:?} {error}").contains(FIXTURE_TOKEN));
    }

    #[tokio::test]
    async fn http_accepts_signed_context_and_legacy_uuid_and_finishes_without_eof() {
        for context in [SIGNED_CONTEXT, LEGACY_ID] {
            let requests = Arc::new(AtomicUsize::new(0));
            let check_requests = requests.clone();
            let probe_requests = requests.clone();
            let app = Router::new()
                .route("/api/v1/check", get(move |headers: HeaderMap, Query(query): Query<HashMap<String, String>>| {
                    let requests = check_requests.clone();
                    async move {
                        assert!(!headers.contains_key(AUTHORIZATION));
                        assert_eq!(query.get("target").map(String::as_str), Some("example.com"));
                        requests.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({"id": context}))
                    }
                }))
                .route("/api/v1/probe/{context}", get(move |headers: HeaderMap, OriginalUri(uri): OriginalUri, Path(received): Path<String>| {
                    let requests = probe_requests.clone();
                    async move {
                        assert_authorized(&headers);
                        assert!(uri.query().is_none());
                        assert_eq!(received, context);
                        requests.fetch_add(1, Ordering::SeqCst);
                        let stream = futures_util::stream::iter([
                            Ok::<_, Infallible>("event: started\ndata: {\"online_probes\":1}\n\nevent: res"),
                            Ok("ult\ndata: {\"probe_id\":\"7\",\"cached\":true,\"verdicts\":[\"ok\",\"cdn_block\"],\"dpi_hop\":0,\"host_results\":[{\"host_id\":\"cdn\",\"host\":\"Blacklist\",\"probe_evidence\":{\"type\":\"DataTimeout\",\"bytes\":16384}}]}\n\nevent: done\ndata: {\"status\":\"done\",\"response_count\":1,\"online_probes\":1}\n\n"),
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
                DynamicClient::fixture(&server.origin).fetch("example.com"),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(requests.load(Ordering::SeqCst), 2);
            assert_eq!(snapshot.responded_probes, 1);
            assert_eq!(snapshot.probes[0].verdicts, ["ok", "cdn_block"]);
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
                crate::metrics::CreditsState::default(),
            );
            assert!(metrics.contains(
                "cheburcheck_dynamic_check_success{name=\"test\",target=\"example.com\"} 1"
            ));
            assert!(metrics.contains("cheburcheck_dynamic_verdict_count{name=\"test\",target=\"example.com\",verdict=\"cdn_block\"} 1"));
            assert!(metrics.contains("cheburcheck_dynamic_probe_cached{name=\"test\",target=\"example.com\",probe_id=\"7\",region=\"\",provider=\"\",asn=\"\"} 1"));
            assert!(!metrics.contains(context));
            assert!(!metrics.contains(FIXTURE_TOKEN));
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
    async fn http_reports_auth_and_rate_limit_errors_without_retrying() {
        for (check_status, probe_status, endpoint) in [
            (StatusCode::TOO_MANY_REQUESTS, StatusCode::OK, "check"),
            (StatusCode::OK, StatusCode::TOO_MANY_REQUESTS, "probe"),
            (StatusCode::OK, StatusCode::UNAUTHORIZED, "probe"),
            (StatusCode::OK, StatusCode::FORBIDDEN, "probe"),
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
                        get(move |headers: HeaderMap| {
                            let requests = probe_requests.clone();
                            async move {
                                assert_authorized(&headers);
                                requests.fetch_add(1, Ordering::SeqCst);
                                (probe_status, FIXTURE_TOKEN)
                            }
                        }),
                    ),
            )
            .await;
            let error = DynamicClient::fixture(&server.origin)
                .fetch("example.com")
                .await
                .unwrap_err();
            match probe_status {
                StatusCode::UNAUTHORIZED => assert!(matches!(
                    error,
                    DynamicError::Unauthorized { endpoint: "probe" }
                )),
                StatusCode::FORBIDDEN => assert!(matches!(
                    error,
                    DynamicError::Forbidden { endpoint: "probe" }
                )),
                _ => assert!(matches!(
                    error, DynamicError::RateLimited { endpoint: actual } if actual == endpoint
                )),
            }
            assert!(!format!("{error:?} {error}").contains(SIGNED_CONTEXT));
            assert!(!format!("{error:?} {error}").contains(FIXTURE_TOKEN));
            assert_eq!(
                requests.load(Ordering::SeqCst),
                if endpoint == "check" { 1 } else { 2 }
            );
        }
    }

    #[tokio::test]
    async fn http_does_not_follow_redirects_on_any_endpoint() {
        let requests = Arc::new(AtomicUsize::new(0));
        let unexpected_requests = requests.clone();
        let other = serve(Router::new().route(
            "/unexpected",
            get(move || {
                let requests = unexpected_requests.clone();
                async move {
                    requests.fetch_add(1, Ordering::SeqCst);
                    StatusCode::IM_A_TEAPOT
                }
            }),
        ))
        .await;
        let redirect = format!("{}/unexpected", other.origin);
        let probe_redirect = redirect.clone();
        let credits_redirect = redirect.clone();
        let server = serve(
            Router::new()
                .route(
                    "/api/v1/check",
                    get(move |Query(query): Query<HashMap<String, String>>| {
                        let redirect = redirect.clone();
                        async move {
                            if query.get("target").is_some_and(|target| target == "example.net") {
                                axum::response::Redirect::temporary(&redirect).into_response()
                            } else {
                                Json(serde_json::json!({"id": SIGNED_CONTEXT})).into_response()
                            }
                        }
                    }),
                )
                .route(
                    "/api/v1/probe/{context}",
                    get(move || async move { axum::response::Redirect::temporary(&probe_redirect) }),
                )
                .route(
                    "/api/v1/credits",
                    get(move || async move { axum::response::Redirect::temporary(&credits_redirect) }),
                ),
        )
        .await;
        let client = DynamicClient::fixture(&server.origin);
        for (error, endpoint) in [
            (client.fetch("example.net").await.unwrap_err(), "check"),
            (client.fetch("example.com").await.unwrap_err(), "probe"),
            (client.credits().await.unwrap_err(), "credits"),
        ] {
            assert!(matches!(
                error,
                DynamicError::HttpStatus {
                    endpoint: actual,
                    status: StatusCode::TEMPORARY_REDIRECT
                } if actual == endpoint
            ));
        }
        assert_eq!(requests.load(Ordering::SeqCst), 0);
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
        let error = DynamicClient::fixture(&server.origin)
            .fetch("example.com")
            .await
            .unwrap_err();
        assert!(matches!(&error, DynamicError::Request { source, .. } if source.url().is_none()));
        assert!(!format!("{error:?} {error}").contains(SIGNED_CONTEXT));
    }

    #[tokio::test]
    async fn http_rounds_poll_credits_once_and_keep_snapshots_after_auth_and_limits() {
        use crate::{AppState, config::TargetConfig, metrics::DynamicState, run_dynamic_round};
        use tokio::sync::RwLock;

        let credit_requests = Arc::new(AtomicUsize::new(0));
        let probe_requests = Arc::new(AtomicUsize::new(0));
        let credit_count = credit_requests.clone();
        let probe_count = probe_requests.clone();
        let server = serve(
            Router::new()
                .route("/api/v1/credits", get(move |headers: HeaderMap, OriginalUri(uri): OriginalUri| {
                    let count = credit_count.clone();
                    async move {
                        assert_authorized(&headers);
                        assert!(uri.query().is_none());
                        if count.fetch_add(1, Ordering::SeqCst) < 3 {
                            Json(serde_json::json!({"credits": 0})).into_response()
                        } else {
                            (StatusCode::UNAUTHORIZED, FIXTURE_TOKEN).into_response()
                        }
                    }
                }))
                .route("/api/v1/check", get(|| async {
                    Json(serde_json::json!({"id": SIGNED_CONTEXT}))
                }))
                .route("/api/v1/probe/{context}", get(move |headers: HeaderMap| {
                    let count = probe_count.clone();
                    async move {
                        assert_authorized(&headers);
                        match count.fetch_add(1, Ordering::SeqCst) {
                            0 | 1 | 3 => (
                                [(reqwest::header::CONTENT_TYPE, "text/event-stream")],
                                "event: started\ndata: {\"online_probes\":1}\n\n\
                                 event: result\ndata: {\"probe_id\":\"7\",\"cached\":false}\n\n\
                                 event: done\ndata: {\"status\":\"done\",\"response_count\":1,\"online_probes\":1}\n\n",
                            ).into_response(),
                            2 => StatusCode::UNAUTHORIZED.into_response(),
                            _ => StatusCode::TOO_MANY_REQUESTS.into_response(),
                        }
                    }
                })),
        ).await;
        let state = AppState {
            targets: ["example.com", "example.net"]
                .into_iter()
                .map(|target| TargetConfig {
                    name: target.into(),
                    target: target.into(),
                })
                .collect(),
            static_snapshots: Default::default(),
            dynamic_snapshots: RwLock::new(vec![DynamicState::default(); 2]),
            credits: Default::default(),
            database: Default::default(),
            dynamic_enabled: true,
        };
        let targets: Vec<_> = state.targets.iter().enumerate().collect();
        let client = DynamicClient::fixture(&server.origin);
        run_dynamic_round(&client, &state, &targets, Duration::ZERO).await;
        assert!(
            state
                .dynamic_snapshots
                .read()
                .await
                .iter()
                .all(|target| target.success)
        );
        assert_eq!(credit_requests.load(Ordering::SeqCst), 1);
        assert_eq!(probe_requests.load(Ordering::SeqCst), 2);
        assert_eq!(state.credits.read().await.last_fetch.unwrap().0, 0);
        assert!(state.credits.read().await.success);

        run_dynamic_round(&client, &state, &targets, Duration::ZERO).await;
        let original = state.dynamic_snapshots.read().await.clone();
        assert_eq!(probe_requests.load(Ordering::SeqCst), 4);
        assert!(!original[0].success);
        assert!(original[1].success);

        run_dynamic_round(&client, &state, &targets, Duration::ZERO).await;
        let last_credits = state.credits.read().await.last_fetch;
        assert_eq!(probe_requests.load(Ordering::SeqCst), 5);
        assert!(
            state
                .dynamic_snapshots
                .read()
                .await
                .iter()
                .all(|target| !target.success)
        );

        run_dynamic_round(&client, &state, &targets, Duration::ZERO).await;
        assert_eq!(credit_requests.load(Ordering::SeqCst), 4);
        assert_eq!(probe_requests.load(Ordering::SeqCst), 5);
        assert_eq!(state.credits.read().await.last_fetch, last_credits);
        assert!(!state.credits.read().await.success);
        for (current, old) in state.dynamic_snapshots.read().await.iter().zip(original) {
            assert!(!current.success);
            assert_eq!(current.last_fetch, old.last_fetch);
            assert_eq!(current.snapshot, old.snapshot);
        }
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

    async fn fetch_coverage_fixture(sse: &'static str) -> DynamicSnapshot {
        let app = Router::new()
            .route(
                "/api/v1/check",
                get(|| async { Json(serde_json::json!({"id": SIGNED_CONTEXT})) }),
            )
            .route(
                "/api/v1/probe/{context}",
                get(move |headers: HeaderMap| async move {
                    assert_authorized(&headers);
                    ([(reqwest::header::CONTENT_TYPE, "text/event-stream")], sse)
                }),
            );
        let server = serve(app).await;
        DynamicClient::fixture(&server.origin)
            .fetch("example.com")
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn http_accepts_zero_probe_coverage() {
        for (expected, sse) in [
            (
                0,
                concat!(
                    "event: started\ndata: {\"online_probes\":0}\n\n",
                    "event: done\ndata: {\"status\":\"done\",\"response_count\":0,\"online_probes\":0}\n\n",
                ),
            ),
            (
                5,
                concat!(
                    "event: started\ndata: {\"online_probes\":5}\n\n",
                    "event: done\ndata: {\"status\":\"done\",\"response_count\":0,\"online_probes\":5}\n\n",
                ),
            ),
        ] {
            let snapshot = fetch_coverage_fixture(sse).await;

            assert_eq!(snapshot.online_probes, expected);
            assert_eq!(snapshot.responded_probes, 0);
            assert!(snapshot.probes.is_empty());
        }
    }

    #[tokio::test]
    async fn http_accepts_partial_probe_coverage() {
        let snapshot = fetch_coverage_fixture(concat!(
            "event: started\ndata: {\"online_probes\":5}\n\n",
            "event: result\ndata: {\"probe_id\":\"7\",\"cached\":true,\"verdicts\":[\"tspu_block\"]}\n\n",
            "event: result\ndata: {\"probe_id\":\"9\",\"cached\":false,\"verdicts\":[\"ok\"]}\n\n",
            "event: done\ndata: {\"status\":\"done\",\"response_count\":2,\"online_probes\":5}\n\n",
        ))
        .await;

        assert_eq!(snapshot.online_probes, 5);
        assert_eq!(snapshot.responded_probes, 2);
        assert_eq!(snapshot.probes.len(), 2);
        assert_eq!(snapshot.probes[0].probe_id, "7");
        assert_eq!(snapshot.probes[0].cached, Some(true));
        assert_eq!(snapshot.probes[0].verdicts, ["tspu_block"]);
        assert_eq!(snapshot.probes[1].probe_id, "9");
        assert_eq!(snapshot.probes[1].cached, Some(false));
        assert_eq!(snapshot.probes[1].verdicts, ["ok"]);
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
