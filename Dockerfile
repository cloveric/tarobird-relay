FROM rust:1.95-slim-bookworm AS builder
WORKDIR /build
COPY Cargo.lock Cargo.toml ./
COPY src/ src/
RUN cargo build --release --locked --jobs 2

FROM debian:bookworm-slim
COPY --from=builder /build/target/release/tarobird-relay /usr/local/bin/
COPY LICENSE /usr/share/doc/tarobird-relay/LICENSE
USER 65532:65532
WORKDIR /config
ENTRYPOINT ["/usr/local/bin/tarobird-relay"]
CMD ["--config", "/config/relay.json"]
