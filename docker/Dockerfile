# syntax=docker/dockerfile:1
FROM rust:1.91-slim-trixie AS builder

RUN rustup target add x86_64-unknown-freebsd && \
    rustup component add clippy && \
    apt-get update && \
    apt-get install -y --no-install-recommends \
        ca-certificates git clang-19 llvm-19 lld-19 make unzip wget \
        python3 python3-venv python3-pip && \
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
COPY payload/ ./payload/
COPY mcp/ ./mcp/

# Attach the pinned Rust SDK crates from PS5_PayloadSDK
RUN mkdir -p /src/payload/sdk && \
    cp -R /tree/rust/ps5-platform /tree/rust/ps5-sys /src/payload/sdk/

# 1. Shared Rust protocol tests & clippy
RUN cargo test --workspace && \
    cargo clippy --workspace --all-targets -- -D warnings

# 2. Cross-compile no_std Rust payload + C shim and link ps5-inputd.elf with prospero-clang
RUN set -eu; \
    mkdir -p /out/dist; \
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
    llvm-readelf -l /out/ps5-inputd.elf | grep LOAD

# 3. Test and build Python MCP wheel (Streamable HTTP + stdio)
RUN set -eu; \
    python3 -m venv /opt/venv; \
    /opt/venv/bin/pip install --no-cache-dir --upgrade pip build; \
    /opt/venv/bin/pip install --no-cache-dir -e "/src/mcp[dev]"; \
    /opt/venv/bin/pytest -v /src/mcp/tests; \
    /opt/venv/bin/python -m build --wheel --outdir /out/dist /src/mcp

FROM scratch AS out
COPY --from=builder /out/ps5-inputd.elf /ps5-inputd.elf
COPY --from=builder /out/dist /dist
