# syntax=docker/dockerfile:1
FROM rust:1.91-slim-trixie AS builder

RUN rustup target add x86_64-unknown-freebsd && \
    rustup component add clippy && \
    apt-get update && \
    apt-get install -y --no-install-recommends \
        ca-certificates clang-19 llvm-19 lld-19 make unzip wget && \
    rm -rf /var/lib/apt/lists/*

ENV PATH="/opt/sdk/bin:/usr/lib/llvm-19/bin:${PATH}"

WORKDIR /src

# Install pinned renan-marcel/PS5_PayloadSDK into /opt/sdk
COPY docker/sdk.ref /tmp/sdk.ref
COPY .cache/sdk.tar /tmp/sdk.tar
RUN set -eu; \
    SDK_REF="$(tr -d '\r\n' < /tmp/sdk.ref)"; \
    mkdir -p /tree; \
    tar -xf /tmp/sdk.tar -C /tree; \
    sed -i 's/\r$//' /tree/platform/tools/setup-sdk.sh /tree/host/bin/prospero-clang /tree/host/bin/prospero-clang++; \
    bash /tree/platform/tools/setup-sdk.sh /opt/sdk "$SDK_REF" /tmp/sdk-cache; \
    rm -rf /tmp/sdk.tar /tmp/sdk-cache

COPY Cargo.toml ./
COPY crates/ ./crates/
COPY mcp/ ./mcp/
COPY payload/ ./payload/

# Attach the pinned Rust SDK crates from PS5_PayloadSDK
RUN mkdir -p /src/payload/sdk && \
    cp -R /tree/rust/ps5-platform /tree/rust/ps5-sys /src/payload/sdk/

# 1. Host tests, clippy, and native Linux MCP binary
RUN cargo test --workspace && \
    cargo clippy --workspace --all-targets -- -D warnings && \
    cargo build --release -p ps5-input-mcp

# 2. Cross-compile no_std Rust payload + C shim and link ps5-inputd.elf with prospero-clang
RUN set -eu; \
    mkdir -p /out; \
    prospero-clang -std=gnu11 -Wall -Wextra -Werror -O2 \
        -c /src/payload/c_shim/sys_shim.c -o /tmp/sys_shim.o; \
    RUSTFLAGS="-D warnings -C relocation-model=pic -C force-unwind-tables=yes" \
        cargo build --manifest-path /src/payload/Cargo.toml \
            --release --target x86_64-unknown-freebsd; \
    prospero-clang -Wl,-u,main \
        /src/payload/target/x86_64-unknown-freebsd/release/libps5_inputd.a \
        /tmp/sys_shim.o \
        -lps5platform -lkernel_sys \
        -o /out/ps5-inputd.elf; \
    llvm-readelf -l /out/ps5-inputd.elf | grep LOAD; \
    cp /src/target/release/ps5-input-mcp /out/ps5-input-mcp-linux-x86_64

FROM scratch AS out
COPY --from=builder /out/ps5-inputd.elf /ps5-inputd.elf
COPY --from=builder /out/ps5-input-mcp-linux-x86_64 /ps5-input-mcp-linux-x86_64
