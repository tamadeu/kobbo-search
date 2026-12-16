# ---- build ----
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev cmake g++ \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app

# cache de dependências (RocksDB e Tantivy demoram para compilar)
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src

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
# entrypoint corrige o dono do volume e baixa para o usuário kobbo (uid 10001)
# tini repassa o SIGTERM do Docker: o crawler fecha o WARC, faz commit do índice e sai limpo
ENTRYPOINT ["/usr/bin/tini", "--", "docker-entrypoint.sh"]
CMD ["crawl"]
