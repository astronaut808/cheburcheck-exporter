FROM rust:1.100.1-bookworm@sha256:06c6f058ead65e977c85a8efe6896e543d0785db44c185831733b58ec74084cd AS builder
WORKDIR /build
ARG TARGETARCH
RUN apt-get update && \
    apt-get install -y --no-install-recommends musl-tools=1.2.3-1 && \
    rm -rf /var/lib/apt/lists/* && \
    rustup target add "$(uname -m)-unknown-linux-musl"
COPY Cargo.toml Cargo.lock config.example.yaml ./
COPY src ./src
COPY tests/fixtures/ ./tests/fixtures/
COPY --chmod=755 .github/scripts/arm64-musl-linker.py .github/scripts/check-static-pie.sh ./
COPY .github/scripts/collect-rust-licenses.py ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target,id=chebur-${TARGETARCH} \
    set -eu; \
    arch=$(uname -m); target="$arch-unknown-linux-musl"; \
    if [ "$arch" = aarch64 ]; then \
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=/build/arm64-musl-linker.py; \
    fi; \
    cargo test --locked --release --target "$target" --all-targets; \
    cargo build --locked --release --target "$target"; \
    cp "target/$target/release/cheburcheck-exporter" ./cheburcheck-exporter; \
    ./check-static-pie.sh ./cheburcheck-exporter "$arch"; \
    python3 collect-rust-licenses.py /build/rust-licenses "$target"
RUN mkdir -p /build/runtime-data /build/runtime-config

FROM scratch
COPY --from=builder /build/cheburcheck-exporter /usr/local/bin/cheburcheck-exporter
COPY --from=builder --chown=10001:10001 /build/runtime-data/ /var/lib/cheburcheck-exporter/
COPY --from=builder /build/runtime-config/ /etc/cheburcheck-exporter/
COPY LICENSE THIRD_PARTY_NOTICES.md MUSL-COPYRIGHT /usr/share/doc/cheburcheck-exporter/
COPY --from=builder /build/rust-licenses/ /usr/share/doc/cheburcheck-exporter/rust-licenses/
ENV CHEBURCHECK_EXPORTER_CONFIG=/etc/cheburcheck-exporter/config.yaml \
    DATABASE_CACHE_DIR=/var/lib/cheburcheck-exporter/current
USER 10001:10001
EXPOSE 10056
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 CMD ["/usr/local/bin/cheburcheck-exporter", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/cheburcheck-exporter"]
