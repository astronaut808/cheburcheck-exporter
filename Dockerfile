FROM rust:1.100.0-bookworm@sha256:ade39a710ef85f3506cffcfec3e8a24ba090badef1dff2fb798f71d878833fea AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY .github/scripts/collect-rust-licenses.py ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --locked --release && \
    cp /build/target/release/cheburcheck-exporter /build/cheburcheck-exporter && \
    python3 collect-rust-licenses.py /build/rust-licenses
RUN mkdir -p /build/runtime-data /build/runtime-config

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:cb87acc574abe719b6e5c547384defa2f7b1f24af9605d3f618cf852495d8be2 AS gcc-runtime

FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:a6d287ece9070d33e24682f426e24c95f3ee30ca5a5ffc0826d6be87aba0441b
# Rust links libgcc dynamically. Keep its Debian metadata and copyright in the image.
COPY --from=gcc-runtime /usr/lib/*-linux-gnu/libgcc_s.so.1 /usr/lib/
COPY --from=gcc-runtime /var/lib/dpkg/status.d/gcc-14-base /var/lib/dpkg/status.d/libgcc-s1 /var/lib/dpkg/status.d/
COPY --from=gcc-runtime /usr/share/doc/gcc-14-base/ /usr/share/doc/gcc-14-base/
COPY --from=builder /build/cheburcheck-exporter /usr/local/bin/cheburcheck-exporter
COPY --from=builder --chown=10001:10001 /build/runtime-data/ /var/lib/cheburcheck-exporter/
COPY --from=builder /build/runtime-config/ /etc/cheburcheck-exporter/
COPY LICENSE THIRD_PARTY_NOTICES.md /usr/share/doc/cheburcheck-exporter/
COPY --from=builder /build/rust-licenses/ /usr/share/doc/cheburcheck-exporter/rust-licenses/
ENV CHEBURCHECK_EXPORTER_CONFIG=/etc/cheburcheck-exporter/config.yaml \
    DATABASE_CACHE_DIR=/var/lib/cheburcheck-exporter/current
USER 10001:10001
EXPOSE 10056
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 CMD ["/usr/local/bin/cheburcheck-exporter", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/cheburcheck-exporter"]
