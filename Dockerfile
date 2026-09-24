FROM rust:1.98-bookworm AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --locked --release && cp /build/target/release/cheburcheck-exporter /build/cheburcheck-exporter
RUN mkdir -p /build/runtime-data /build/runtime-config

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:54df941ed0d06a1bd95ef5e0ce391fd8d9f94b64782dc9a60062727849ee3f97
COPY --from=builder /build/cheburcheck-exporter /usr/local/bin/cheburcheck-exporter
COPY --from=builder --chown=10001:10001 /build/runtime-data/ /var/lib/cheburcheck-exporter/
COPY --from=builder /build/runtime-config/ /etc/cheburcheck-exporter/
COPY LICENSE THIRD_PARTY_NOTICES.md /usr/share/doc/cheburcheck-exporter/
ENV CHEBURCHECK_EXPORTER_CONFIG=/etc/cheburcheck-exporter/config.yaml \
    DATABASE_CACHE_DIR=/var/lib/cheburcheck-exporter/current
USER 10001:10001
EXPOSE 10056
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 CMD ["/usr/local/bin/cheburcheck-exporter", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/cheburcheck-exporter"]
