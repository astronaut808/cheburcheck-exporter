# cheburcheck-exporter

Small Rust Prometheus exporter for [Cheburcheck](https://github.com/LowderPlay/cheburcheck). It periodically checks configured targets and serves the latest in-memory snapshot at `/metrics`. `/health` returns HTTP 200 while the process is running. There is no database of historical results; Prometheus stores history.

## How it works

Static checks use Cheburcheck's original `querying::Checker` locally. Dynamic checks, when enabled, call the public Cheburcheck API and stream responses from distributed probes. Prometheus scrapes the current snapshot; a scrape never starts a check.

The dependency is pinned to Cheburcheck commit [`6bf1fb4db2470bd67b17461784105868e88b71c9`](https://github.com/LowderPlay/cheburcheck/tree/6bf1fb4db2470bd67b17461784105868e88b71c9) in `Cargo.toml` and `Cargo.lock`. The upstream license is BSD-3-Clause; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Static checks

Targets can be a domain, IPv4 address, IPv6 address, IPv4 subnet (`/8` or longer), IPv6 subnet (`/32` or longer), or ASN (`AS13335`), matching upstream `Target`. Targets are not ports or URLs. The default check interval is five minutes. The exporter downloads the same RKN, CDN and GeoIP sources as `querying`; it does not contact `cheburcheck.ru` for static checks.

Downloaded databases are cached in `/var/lib/cheburcheck-exporter` in the container. The Compose bind mount at `./data` preserves them across restarts. Databases refresh every six hours; failed refreshes retry after five minutes and retain the last valid in-memory data. Before the first successful cache load or download, target checks wait so missing databases cannot look like a clear verdict.

## Dynamic TSPU checks

Dynamic checks are **disabled by default**. Set `dynamic.enabled: true` to query `GET /api/v1/check?target=...`, then stream `GET /api/v1/probe/<context>` via SSE. The returned context is forwarded as an opaque path segment: both current signed contexts and legacy UUIDs are supported. The upstream server validates the signature; the exporter does not decode the token or expose it in metrics or request errors. Redirects are rejected. A validated `done` event completes the check even if the SSE connection stays open.

Results preserve each responding probe's original verdicts, including `tspu_block`, `cdn_block`, and future verdicts reported by upstream. `cdn_block` is the remote probe's classification; the local static CDN list match remains a separate metric. The exporter processes targets sequentially, spaces requests by at least 15 seconds and pauses 15 minutes after HTTP 429. The default interval is three hours, matching the upstream probe cache's default TTL; shorter intervals are rejected.

Dynamic probing supports domains and public IPv4/IPv6 targets only. Upstream rejects subnet and ASN probes, and IP probes may be unavailable if its traceroute feature is disabled. Static checks for these targets continue. **Do not use dynamic mode for bulk scanning.** Public API defaults are 30 static requests/min/IP and 5 probe requests/min/IP; the upstream operator may change these limits. Failed dynamic fetches set `cheburcheck_dynamic_check_success` to 0 and retain the last successful probe snapshot.

`cheburcheck_dynamic_last_fetch_timestamp_seconds` is when this exporter received the response. It is **not** the time a remote probe measured the target: upstream can return a cached response without a measurement timestamp.

## Configuration

Copy [config.example.yaml](config.example.yaml) to `config.yaml` and edit targets. `listen` defaults to `0.0.0.0:10056`; `static.interval` defaults to `5m`. Names must be unique, and configuration accepts 1–20 targets. To use a different file, set `CHEBURCHECK_EXPORTER_CONFIG` to its path.

```yaml
listen: "0.0.0.0:10056"
static:
  interval: "5m"
dynamic:
  enabled: false
  interval: "3h"
  base_url: "https://cheburcheck.ru"
targets:
  - name: "vps"
    target: "203.0.113.10"
  - name: "provider"
    target: "AS13335"
```

## Docker Compose

```sh
cp config.example.yaml config.yaml
docker compose up -d
curl -fsS http://localhost:10056/health
curl -fsS http://localhost:10056/metrics
```

The default Compose file pulls the public image from GHCR. To build the image locally instead, run `docker compose -f compose.build.yaml up -d --build`. Both files run one container and bind mount `./data` for downloaded databases. The image uses a pinned, minimal distroless runtime, runs as an unprivileged user and checks `/health` internally.

Set `CHEBURCHECK_EXPORTER_IMAGE` to select a specific image tag without editing Compose. For an image already built or loaded on this host, use `CHEBURCHECK_EXPORTER_IMAGE=cheburcheck-exporter:local docker compose up -d --pull never`. Omit `--pull never` when selecting a published GHCR tag.

## Development and CI

The project toolchain, CI, and Docker builder use Rust 1.99. Run the same checks locally with `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, and `cargo test --locked --all-targets`. The regression tests run against local HTTP fixtures, covering signed contexts, legacy UUIDs, `cdn_block` metrics, terminal SSE events, rejected redirects, rate limits, expired contexts, and redacted network errors. GitHub Actions runs these checks for pushes and pull requests to `master`, audits dependencies, scans source with Semgrep and Trivy, builds the Docker image, verifies its HTTP endpoints, and scans the image with Trivy. Security scans also run weekly. Dependabot opens weekly updates for Cargo, GitHub Actions and Docker dependencies. After a successful push to `master`, CI publishes `latest` and a commit SHA tag to GHCR.

Pushes to `test/dynamic-refresh` run the same checks and publish `testing` and a commit SHA tag after they pass. Only `master` publishes `latest`. To try the test build with the repository Compose file, run `CHEBURCHECK_EXPORTER_IMAGE=ghcr.io/astronaut808/cheburcheck-exporter:testing docker compose up -d cheburcheck-exporter`. For an existing Compose file with a hardcoded image, change only the exporter image tag to `testing`, then pull and recreate that service. Use the commit SHA tag to keep a specific tested build.

The local `config.yaml` is ignored by Git. Keep personal targets there; `config.example.yaml` contains documentation addresses only.

## Prometheus configuration

```yaml
scrape_configs:
  - job_name: cheburcheck
    static_configs:
      - targets: ["192.168.1.102:10056"]
```

## Metrics

- `cheburcheck_target_check_success` distinguishes failed local checks from a clear verdict. `cheburcheck_target_blocked`, RKN and CDN flags, counts and info metrics reflect the last successful `querying::Check`.
- `cheburcheck_target_info` includes the target type and available GeoIP country, ASN and organisation. Current resolved IPs, blocked subnets, CDN networks, PTR records and ASN prefixes use info metrics.
- `cheburcheck_database_update_success`, `cheburcheck_database_last_update_timestamp_seconds`, `cheburcheck_database_domains` and `cheburcheck_database_ipv4_addresses` describe the local source data. The last value is upstream's combined RKN/CDN IPv4 address count; upstream does not expose the number of network entries.
- `cheburcheck_dynamic_probe_verdict` exposes every verdict per probe; `cheburcheck_dynamic_verdict_count` sums probes by verdict. Per-probe hop, host result and DNS metrics are present when supplied by the API.

Metrics are rendered from the current snapshot. After a successful refresh, labels for old IPs, subnets and probes disappear. Error text and raw JSON are never metric labels.

## Limitations

Static `blocked` follows upstream list matching and does not itself detect TSPU. Dynamic probing relies on the public Cheburcheck infrastructure and may return `uncertain`, zero probes, rate limits or errors. The local checker samples subnets and limits ASN prefix resolution according to upstream behavior. `/health` indicates process liveness, not source freshness; use the database and check success metrics for that. This exporter performs no HTTP, ICMP or TCP availability checks of targets.

## Upstream Cheburcheck

The dynamic client was checked against upstream `website-v1.5.4` on 2026-10-24. The local `querying` library remains pinned to the commit above because its source has not changed in those upstream updates. [FAQ](https://cheburcheck.ru/kb/faq) explains static sources, and [dynamic probing](https://cheburcheck.ru/kb/probing) explains distributed measurements. A running public server can override the rate/cache defaults from upstream source.

## License

BSD-3-Clause. See [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
