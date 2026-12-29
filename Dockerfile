# BillCraft — server with web interface, for a VPS.
#   docker compose up -d        then open http://<server>:8080
FROM lukemathwalker/cargo-chef:0.1.78-rust-1-bookworm AS chef
WORKDIR /src

FROM chef AS planner
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS build
# GCC 12 cannot compile the bundled ZXing rectangular QR detector.
RUN apt-get update \
 && apt-get install -y --no-install-recommends clang-16 cmake \
 && rm -rf /var/lib/apt/lists/*
ENV CC=clang-16 CXX=clang++-16
# Keep dependency compilation in a layer keyed by the Cargo recipe.
COPY --from=planner /src/recipe.json ./recipe.json
RUN cargo chef cook --locked --release --no-default-features --recipe-path recipe.json

COPY Cargo.toml Cargo.lock build.rs PLUGINS.md ./
COPY src ./src
COPY web ./web
COPY assets ./assets
ARG BILLCRAFT_RELEASE_TAG
RUN BILLCRAFT_RELEASE_TAG="$BILLCRAFT_RELEASE_TAG" cargo build --locked --release --no-default-features \
 && strip target/release/billcraft

FROM ghcr.io/sigstore/cosign/cosign:v3.1.6@sha256:7d08ec40d6f6fd9ced81a498c367ee6d4dd90d73218f58a791f78661bdbef769 AS cosign

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends chromium git ca-certificates fonts-liberation fonts-noto-color-emoji tini \
    xvfb x11vnc novnc poppler-utils tesseract-ocr tesseract-ocr-deu \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 1000 craft \
 && mkdir -p /data && chown craft:craft /data \
 && mkdir -p /tmp/.X11-unix && chmod 1777 /tmp/.X11-unix
COPY --from=build /src/target/release/billcraft /usr/local/bin/billcraft
COPY --from=cosign /ko-app/cosign /usr/local/bin/billcraft-cosign
COPY assets/licenses/cosign.txt /usr/local/share/licenses/cosign.txt
COPY assets/licenses/noto-sans.txt /usr/local/share/licenses/noto-sans.txt
RUN /usr/local/bin/billcraft-cosign version
ENV BC_DATA_DIR=/data \
    BC_HOST=0.0.0.0 \
    BC_PORT=8080 \
    CHROME_PATH=/usr/bin/chromium \
    BC_NO_SANDBOX=1 \
    BC_VNC=1
USER craft
VOLUME ["/data"]
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/billcraft", "serve"]
