# ---- build ----
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev cmake \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app

# cache de dependências (RocksDB e Tantivy demoram para compilar)
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src

COPY src ./src
RUN touch src/main.rs && cargo build --release

# ---- runtime ----
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -m kobbo && mkdir -p /data && chown kobbo /data
COPY --from=build /app/target/release/kobbo-search /usr/local/bin/kobbo-search
USER kobbo
ENV DATA_DIR=/data RUST_LOG=info
VOLUME ["/data"]
EXPOSE 8080
# tini repassa o SIGTERM do Docker: o crawler fecha o WARC, faz commit do índice e sai limpo
ENTRYPOINT ["/usr/bin/tini", "--", "kobbo-search"]
CMD ["crawl"]
