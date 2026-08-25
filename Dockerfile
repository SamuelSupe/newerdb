# syntax=docker/dockerfile:1.7

FROM rust:1.97.1-bookworm AS builder

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=secret,id=cargo-ca,target=/run/secrets/cargo-ca,required=false \
    if [ -r /run/secrets/cargo-ca ]; then \
        export CARGO_HTTP_CAINFO=/run/secrets/cargo-ca; \
    fi; \
    cargo build --locked --release -p newerdbd -p newerdb

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install --no-install-recommends --yes ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 newerdb \
    && useradd --system --uid 10001 --gid 10001 --home-dir /nonexistent --no-create-home newerdb

COPY --from=builder /src/target/release/newerdbd /usr/local/bin/newerdbd
COPY --from=builder /src/target/release/newerdb /usr/local/bin/newerdb

ENV TMPDIR=/tmp
WORKDIR /tmp
USER 10001:10001

EXPOSE 7432 7433

ENTRYPOINT ["/usr/local/bin/newerdbd"]
