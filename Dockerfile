# Multi-arch image: linux/amd64 + linux/arm64 via buildx (see docker.sh).
# UI and Rust compile on BUILDPLATFORM; final stage matches TARGETPLATFORM.

# build UI
FROM --platform=$BUILDPLATFORM oven/bun:1 AS node-build
WORKDIR /app
COPY ui/package.json .
COPY ui/public/ ./public/
RUN ls -lah ./public
RUN bun install
COPY ui/src/ ./src/
COPY static/img/ /static/img/
COPY static/map.json /static/
COPY static/robots.txt /static/
COPY ui/vite.config.ts ./
COPY ui/build.html ./
COPY ui/scripts/ ./scripts/
COPY ui/tsconfig.json ./
COPY ui/bun.lock ./
RUN bun run build

# Generate the documentation from the checked-in XML and XSL.
FROM --platform=$BUILDPLATFORM debian:bookworm-slim AS apache-build
RUN apt-get update && apt-get install -y --no-install-recommends jq xsltproc && \
    rm -rf /var/lib/apt/lists/*
COPY apache/ /apache/
RUN jq -er '.[] | "\(.id) \(.stylesheet)"' /apache/config.json > /tmp/apache-documents && \
    mkdir -p /templates/apache && \
    while read -r id xsl; do \
      xsltproc --nonet --novalid -o "/templates/apache/$id.html" "/apache/$xsl.xsl" "/apache/$id.xml" || exit 1; \
    done < /tmp/apache-documents

# --- amd64: native musl build on Alpine ---
FROM --platform=$BUILDPLATFORM rust:alpine AS rust-build-amd64
WORKDIR /egoroff
RUN apk add musl-dev lld openssl-dev ca-certificates curl && update-ca-certificates
COPY --from=node-build /static /static
COPY apache/ /apache/
COPY --from=apache-build /templates/apache/ /templates/apache/
COPY egoroff/.cargo/ ./.cargo/
COPY egoroff/kernel/ ./kernel/
COPY egoroff/server/ ./server/
COPY egoroff/egoroff/ ./egoroff/
COPY egoroff/Cargo.toml ./
COPY egoroff/Cargo.lock ./
ARG CARGO_MIRROR=
RUN rustup target add x86_64-unknown-linux-musl && \
    set -- && \
    if [ -n "$CARGO_MIRROR" ]; then \
      set -- --config "source.crates-io.replace-with='mirror'" \
             --config "source.mirror.registry='$CARGO_MIRROR'"; \
    fi && \
    # Force rust-embed/Askama to re-read freshly built UI (static/dist), same as
    # `just local`. Otherwise a cached server artifact can keep a stale frontend.
    cargo clean -p server && \
    cargo build -p egoroff --release --target x86_64-unknown-linux-musl --locked "$@" && \
    mkdir -p /out && \
    cp target/x86_64-unknown-linux-musl/release/egoroff /out/egoroff

# --- arm64: cross-compile with rust-musl-cross ---
FROM --platform=$BUILDPLATFORM ghcr.io/rust-cross/rust-musl-cross:aarch64-musl AS rust-build-arm64
RUN rustup toolchain uninstall stable-x86_64-unknown-linux-gnu && \
    rustup toolchain install stable-x86_64-unknown-linux-gnu && \
    rustup update stable && \
    rustup target add aarch64-unknown-linux-musl
WORKDIR /egoroff
COPY --from=node-build /static /static
COPY apache/ /apache/
COPY --from=apache-build /templates/apache/ /templates/apache/
COPY egoroff/.cargo/ ./.cargo/
COPY egoroff/kernel/ ./kernel/
COPY egoroff/server/ ./server/
COPY egoroff/egoroff/ ./egoroff/
COPY egoroff/Cargo.toml ./
COPY egoroff/Cargo.lock ./
ARG CARGO_MIRROR=
RUN set -- && \
    if [ -n "$CARGO_MIRROR" ]; then \
      set -- --config "source.crates-io.replace-with='mirror'" \
             --config "source.mirror.registry='$CARGO_MIRROR'"; \
    fi && \
    # Force rust-embed/Askama to re-read freshly built UI (static/dist), same as
    # `just local`. Otherwise a cached server artifact can keep a stale frontend.
    cargo clean -p server && \
    cargo build -p egoroff --release --target aarch64-unknown-linux-musl --locked "$@" && \
    mkdir -p /out && \
    cp target/aarch64-unknown-linux-musl/release/egoroff /out/egoroff

ARG TARGETARCH
FROM rust-build-${TARGETARCH} AS rust-build

FROM gcr.io/distroless/static-debian13:latest
ENV EGOROFF_HTTP_PORT=4200 \
    EGOROFF_HTTPS_PORT=4201 \
    EGOROFF_CERT_DIR=/data/certs \
    EGOROFF_DATA_DIR=/data/data \
    EGOROFF_HOME_DIR=/
COPY --from=rust-build /apache/config.json /apache/
COPY --from=node-build /static /static
COPY --from=rust-build /out/egoroff /usr/local/bin/egoroff
ENTRYPOINT [ "/usr/local/bin/egoroff" ]
CMD [ "server" ]
EXPOSE 4200
EXPOSE 4201
