# syntax=docker/dockerfile:1.7
ARG RUST_IMAGE=rust:1.88-bookworm@sha256:af306cfa71d987911a781c37b59d7d67d934f49684058f96cf72079c3626bfe0
ARG RUNTIME_IMAGE=debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
ARG SUNRISE_PLUGIN_URL=https://github.com/darkliro/sunrise-sdk-bridge/releases/download/v0.9.1/sunrise-plugin-v0.9.1-x86_64-unknown-linux-gnu.tar.gz
ARG SUNRISE_PLUGIN_SHA256=d55ad37925fed61dee9871a32c9600c2aa24a5f9ded96fc97a508c5effb79347

FROM ${RUST_IMAGE} AS builder
ARG SUNRISE_PLUGIN_URL
ARG SUNRISE_PLUGIN_SHA256
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
WORKDIR /src
RUN curl -fsSL -o /tmp/sunrise-plugin.tar.gz "${SUNRISE_PLUGIN_URL}" \
    && echo "${SUNRISE_PLUGIN_SHA256}  /tmp/sunrise-plugin.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/sunrise-plugin.tar.gz -C /usr/local/bin sunrise-plugin \
    && chmod +x /usr/local/bin/sunrise-plugin \
    && rm -f /tmp/sunrise-plugin.tar.gz
COPY sunrise-server.toml /src/sunrise-server.toml
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/bundle/target \
    sunrise-plugin server-build /src/sunrise-server.toml --validate-only > /src/validate.json \
    && sunrise-plugin server-build /src/sunrise-server.toml --emit-project /src/bundle --no-compile > /src/emit.json \
    && cargo build --release --manifest-path /src/bundle/Cargo.toml --bin sunrise-server \
    && mkdir -p /dist/bin \
    && cp /src/bundle/target/release/sunrise-server /dist/bin/sunrise-server \
    && if [ -f /src/bundle/target/release/sunrise-panel ]; then cp /src/bundle/target/release/sunrise-panel /dist/bin/sunrise-panel; fi \
    && cp /src/bundle/manifest.sha256 /dist/manifest.sha256 \
    && if [ -n "$(find /dist -type f \( -iname '*.wasm' -o -name 'mod.wasm' \) -print -quit)" ]; then echo "forbidden WASM artifact detected" >&2; exit 5; fi
WORKDIR /dist
RUN sha256sum bin/* manifest.sha256 > SHA256SUMS

FROM ${RUNTIME_IMAGE} AS runtime
RUN groupadd --system --gid 10001 sunrise \
    && useradd --system --uid 10001 --gid sunrise --home-dir /data --shell /usr/sbin/nologin sunrise \
    && mkdir -p /data /opt/sunrise/resources \
    && chown -R sunrise:sunrise /data
COPY --from=builder /dist/ /opt/sunrise/
WORKDIR /opt/sunrise
RUN sha256sum -c SHA256SUMS
USER 10001:10001
WORKDIR /data
ENV SUNRISE_RESOURCES=/opt/sunrise/resources \
    SUNRISE_DATA=/data
VOLUME ["/data"]
EXPOSE 25565/tcp
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s \
    CMD ["/opt/sunrise/bin/sunrise-server", "--dir", "/data", "status", "--json"]
ENTRYPOINT ["/opt/sunrise/bin/sunrise-server", "--dir", "/data"]
CMD ["run"]
