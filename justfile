# egoroff.spb.ru task runner
#
# Run Cargo from the workspace so it loads egoroff/.cargo/config.toml.

# Show available recipes
default:
    @just --list

# ===== Backend (Rust) =====

# Build the workspace (debug)
[group('backend')]
build:
    cd egoroff && cargo build --workspace

# Build the workspace (release)
[group('backend')]
build-release:
    cd egoroff && cargo build --workspace --release

# Run all tests
[group('backend')]
test:
    cd egoroff && cargo test --workspace --all-features

# Lint the workspace with pedantic clippy
[group('backend')]
clippy:
    cd egoroff && cargo clippy --workspace --all-targets --all-features -- -D warnings -W clippy::pedantic

# Format the Rust sources
[group('backend')]
fmt:
    cd egoroff && cargo fmt --all

# Check Rust formatting without editing files
[group('backend')]
fmt-check:
    cd egoroff && cargo fmt --all -- --check

# Remove build artifacts
[group('backend')]
clean:
    cd egoroff && cargo clean

# ===== Frontend (Vue + bun, in ./ui) =====

# Install frontend dependencies
[group('frontend')]
install:
    cd ui && bun install

# Production frontend build -> static/dist/
[group('frontend')]
ui-build:
    cd ui && bun run build

# ESLint check
[group('frontend')]
lint:
    cd ui && bun run lint

# UI test
[group('frontend')]
ui-test:
    cd ui && bun test --run

# ===== Apache documentation (XSLT) =====

# Compile Apache XSLT documentation into templates/apache/
[group('docs')]
apache:
    mkdir -p templates/apache
    jq -r '.[] | "\(.id) \(.stylesheet)"' apache/config.json | while read id xsl; do \
        xsltproc --novalid -o templates/apache/$id.html apache/$xsl.xsl apache/$id.xml; \
    done

# Clean generated Apache docs, then rebuild
[group('docs')]
apache-clean:
    rm -rf templates/apache
    just apache

# ===== Local server run =====

# Build UI + backend and run the local server.
# Usage:
#   just local           -> debug build (fast, incremental)
#   just local release   -> release (LTO) build
[group('local')]
local profile="debug":
    #!/usr/bin/env bash
    set -e
    if [[ "{{profile}}" = "release" ]]; then
      additional="--release"
    else
      additional=""
    fi
    base_path=./home
    [[ -d "$base_path" ]] && rm -r "$base_path" || true
    (
      cd ./ui/ || exit
      bun run build
    )
    mkdir "$base_path"
    locals=(static apache)
    for local in "${locals[@]}"; do
      cp -v -R "./$local/" "$base_path/$local/"
    done
    (
      cd ./egoroff/ || exit
      # Force `server` crate to re-run its rust-embed macros so freshly built
      # UI (static/dist) and apache templates get re-embedded into the binary.
      # Only `server` is cleaned — dependency cache (tokio, axum, ...) stays.
      cargo clean -p server
      cargo b --workspace $additional
      RUST_LOG="server=debug,axum=info,hyper=info,tower=info,axum_login=info" ./target/"{{profile}}"/egoroff server
    )

# ===== Docker (buildx multi-arch publish) =====

# Build + publish amd64/arm64 images and a multi-arch manifest via buildx.
# Usage: just docker [tag]   (or set TAG / CARGO_MIRROR env vars)
# Example: CARGO_MIRROR='sparse+https://mirrors.ustc.edu.cn/crates.io-index/' just docker
[group('docker')]
docker tag=env("TAG", "master") cargo_mirror=env("CARGO_MIRROR", ""):
    #!/usr/bin/env bash
    set -euo pipefail
    full_tag="registry.egoroff.spb.ru/egoroff/egoroff.spb.ru:{{tag}}"
    builder="egoroff-multiarch"
    mirror_args=()
    if [ -n "{{cargo_mirror}}" ]; then
      mirror_args=(--build-arg "CARGO_MIRROR={{cargo_mirror}}")
    fi

    if ! docker buildx inspect "${builder}" >/dev/null 2>&1; then
      # network=host: use host DNS (split-horizon). Bridge buildkit otherwise
      # resolves registry.egoroff.spb.ru via 8.8.8.8 to the public IP, which
      # returns 501 on blob uploads instead of reaching the local registry.
      docker buildx create --name "${builder}" --driver docker-container \
        --driver-opt network=host --use
    else
      docker buildx use "${builder}"
    fi

    # Per-arch images. --provenance=false keeps a plain image manifest (no attestation index).
    docker buildx build \
      --platform linux/amd64 \
      -t "${full_tag}-x64" \
      --provenance=false \
      "${mirror_args[@]}" \
      --push \
      .

    docker buildx build \
      --platform linux/arm64 \
      -t "${full_tag}-arm64" \
      --provenance=false \
      "${mirror_args[@]}" \
      --push \
      .
    # registry:3 + buildx imagetools often fails with HEAD 400 on an existing tag.
    # docker manifest list (Schema 2) is what this registry already accepts.
    docker manifest rm "${full_tag}" 2>/dev/null || true
    docker manifest create "${full_tag}" "${full_tag}-x64" "${full_tag}-arm64"
    docker manifest push --purge "${full_tag}"

    echo "Pushed multi-arch manifest: ${full_tag}"
    docker buildx imagetools inspect "${full_tag}"

# ===== Umbrella checks =====

# Run PR checks, generating embedded assets before compiling Rust
check: fmt-check lint ui-test ui-build apache clippy build test
