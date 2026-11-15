FROM rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --locked --release && cp /build/target/release/cheburcheck-exporter /build/cheburcheck-exporter
RUN mkdir -p /build/runtime-data /build/runtime-config

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:cb87acc574abe719b6e5c547384defa2f7b1f24af9605d3f618cf852495d8be2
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
