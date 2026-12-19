# ---- admin (React + Vite + shadcn/ui) ----
FROM node:22-bookworm-slim AS ui
WORKDIR /ui
COPY admin-ui/package.json admin-ui/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY admin-ui/ ./
RUN npm run build

# ---- build ----
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev cmake g++ \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app

# cache de dependências (RocksDB, Tantivy, Candle e USearch demoram para compilar)
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src

# tudo que o binário embute: schema do ClickHouse, admin compilado e o código
COPY build.rs ./
COPY sql ./sql
COPY static ./static
COPY --from=ui /ui/dist ./admin-ui/dist
COPY src ./src
RUN touch src/main.rs && cargo build --release

# ---- runtime ----
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini gosu libstdc++6 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -m kobbo && mkdir -p /data && chown kobbo /data \
    && gosu nobody true
COPY --from=build /app/target/release/kobbo-search /usr/local/bin/kobbo-search
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
ENV DATA_DIR=/data RUST_LOG=info
VOLUME ["/data"]
EXPOSE 8080
# o Swarm/Traefik só mandam tráfego quando a busca responde (sem HTTP_ADDR, sempre saudável)
HEALTHCHECK --interval=10s --timeout=5s --start-period=180s --retries=3 \
    CMD ["kobbo-search", "healthcheck"]
# entrypoint corrige o dono do volume e baixa para o usuário kobbo (uid 10001)
# tini repassa o SIGTERM do Docker: o crawler fecha o WARC, faz commit do índice e sai limpo
ENTRYPOINT ["/usr/bin/tini", "--", "docker-entrypoint.sh"]
CMD ["crawl"]
