-- Schema do Kobbo Search no ClickHouse (camada de análise).
-- O crawler cria tudo isto sozinho ao iniciar (CREATE ... IF NOT EXISTS); este arquivo
-- fica como referência. "kobbo_search" é trocado por CLICKHOUSE_DATABASE.
CREATE DATABASE IF NOT EXISTS kobbo_search;

-- Uma linha por URL buscada
CREATE TABLE IF NOT EXISTS kobbo_search.crawl_log
(
    ts           DateTime64(3, 'UTC'),
    url          String,
    host         LowCardinality(String),
    status       UInt16,
    depth        UInt8,
    bytes        UInt64,
    duration_ms  UInt32,
    content_type LowCardinality(String),
    lang         LowCardinality(String),
    out_links    UInt32,
    indexed      UInt8,
    error        String
)
ENGINE = MergeTree
PARTITION BY toYYYYMM(ts)
ORDER BY (host, ts)
TTL toDateTime(ts) + INTERVAL 180 DAY;

-- Grafo de links (base para PageRank em lote)
CREATE TABLE IF NOT EXISTS kobbo_search.links
(
    ts       DateTime64(3, 'UTC'),
    src_host LowCardinality(String),
    src_url  String,
    dst_host LowCardinality(String),
    dst_url  String
)
ENGINE = ReplacingMergeTree(ts)
ORDER BY (dst_host, dst_url, src_url);

-- Uma linha por busca feita no site/API (sem IP nem identificação do usuário)
CREATE TABLE IF NOT EXISTS kobbo_search.search_log
(
    ts        DateTime64(3, 'UTC'),
    query     String,
    norm      String,
    results   UInt64,
    took_ms   UInt32,
    page      UInt16,
    semantic  UInt8,
    corrected String
)
ENGINE = MergeTree
PARTITION BY toYYYYMM(ts)
ORDER BY (norm, ts)
TTL toDateTime(ts) + INTERVAL 365 DAY;

-- Cliques nos resultados
CREATE TABLE IF NOT EXISTS kobbo_search.click_log
(
    ts       DateTime64(3, 'UTC'),
    query    String,
    norm     String,
    url      String,
    host     LowCardinality(String),
    position UInt16
)
ENGINE = MergeTree
PARTITION BY toYYYYMM(ts)
ORDER BY (norm, url, ts)
TTL toDateTime(ts) + INTERVAL 365 DAY;

-- Exemplos:
-- Páginas por minuto:      SELECT toStartOfMinute(ts) m, count() FROM kobbo_search.crawl_log GROUP BY m ORDER BY m DESC LIMIT 30;
-- Hosts com mais erros:    SELECT host, countIf(error != '') e, count() t FROM kobbo_search.crawl_log GROUP BY host ORDER BY e DESC LIMIT 20;
-- Buscas sem resultado:    SELECT norm, count() c FROM kobbo_search.search_log WHERE results = 0 GROUP BY norm ORDER BY c DESC LIMIT 30;
-- Hosts mais referenciados: SELECT dst_host, uniqExact(src_host) refs FROM kobbo_search.links FINAL GROUP BY dst_host ORDER BY refs DESC LIMIT 50;
