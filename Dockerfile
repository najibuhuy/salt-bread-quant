# ---- build stage ----
FROM rust:1.95-slim AS builder
WORKDIR /app

# Cache dependencies: build with a dummy main first
COPY Cargo.toml Cargo.lock* ./
RUN mkdir src && echo "fn main() {}" > src/main.rs \
    && cargo build --release \
    && rm -rf src

COPY src ./src
# compiled in: the symbol lists for when their sources are down
COPY data ./data
RUN touch src/main.rs && cargo build --release

# ---- runtime stage ----
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -r -u 10001 appuser
COPY --from=builder /app/target/release/salt-bread-quant /usr/local/bin/salt-bread-quant
COPY licenses /usr/share/doc/salt-bread-quant/licenses
# the chart workspace, when there is no DATABASE_URL
RUN mkdir /data && chown appuser /data
ENV WORKSPACE_FILE=/data/workspace.json
VOLUME /data
USER appuser
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
    CMD curl -fsS http://localhost:8080/api/health || exit 1
CMD ["salt-bread-quant"]
