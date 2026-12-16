# Kobbo Search

Search engine da Kobbo: crawler próprio + índice de busca, em Rust.

```
fronteira (RocksDB) → politeness por host → robots.txt → fetch
      → WARC (.warc.gz → RustFS/S3) → parse → índice (Tantivy/BM25)
      → logs e grafo de links (ClickHouse)
```

## Componentes

| Peça | Papel | Onde fica |
|---|---|---|
| **RocksDB** | Estado do crawler: URLs vistas, fronteira com agenda por host, metadados de página, cache de robots.txt | Embutido no processo, em `$DATA_DIR/rocksdb` |
| **Tantivy** | Índice invertido com BM25 e analisador para português (sem acento + stemmer) | `$DATA_DIR/index` |
| **WARC** | Resposta HTTP bruta, reprocessável. Rotaciona a cada `WARC_ROTATE_BYTES` e sobe para o bucket | `$DATA_DIR/warc` → `s3://kobbo-search-warc/warc/AAAA/MM/DD/` |
| **ClickHouse** | `crawl_log` (uma linha por URL) e `links` (grafo para PageRank). Opcional | Schema em [`sql/clickhouse.sql`](sql/clickhouse.sql) |

O RocksDB **não é um serviço separado**: é uma biblioteca. Basta um volume persistente em `/data`.

## Comandos

```bash
kobbo-search crawl                         # roda o crawler (padrão do container)
kobbo-search seed https://site.com.br/     # adiciona sementes na fronteira
kobbo-search search "vinho tinto" -l 20    # busca no índice local
kobbo-search stats                         # contadores aproximados do RocksDB
```

Todas as opções podem vir de variáveis de ambiente. Veja [`.env.example`](.env.example) ou `kobbo-search crawl --help`.

## Deploy no Dokploy

1. **Application** apontando para este repositório, build por `Dockerfile`.
2. **Volume**: monte um volume (ou bind mount) em **`/data`**. Sem isso, a fronteira e o índice somem a cada deploy.
3. **Environment**: copie o `.env.example` e preencha:
   - `S3_ACCESS_KEY` / `S3_SECRET_KEY`: crie no console do RustFS uma access key só para o crawler, com acesso apenas ao bucket `kobbo-search-warc`.
   - `S3_ENDPOINT` e `CLICKHOUSE_URL`: prefira o nome interno do serviço na rede do Swarm (ex: `http://armazenamento-clickhouse-5ibuz3:8123`). Assim o tráfego não passa pela internet.
4. **ClickHouse** (opcional): rode `sql/clickhouse.sql` uma vez.
5. Escale para **1 réplica**: o RocksDB e o índice aceitam um único processo escritor por volume.

O container trata `SIGTERM`: termina as requisições em andamento, fecha e envia o WARC, faz commit do índice e sai.

## Comportamento do crawler

- **Robots.txt** (RFC 9309): 2xx aplica as regras, 4xx libera tudo, 5xx/erro bloqueia por 1h. Respeita `Crawl-delay` (máx. 60s).
- **Politeness**: cada host tem uma agenda. Uma URL que ainda não pode ser buscada recebe um horário reservado e volta para a fronteira, sem consumir worker.
- **429/503**: respeita `Retry-After` (padrão 60s). Erro de conexão segura o host por 30s.
- **Meta robots** `noindex`/`nofollow`, `rel=nofollow` e `<link rel=canonical>` (mesmo host) são respeitados.
- **Normalização de URL**: remove fragmento, `utm_*`/`fbclid`/`gclid`, ordena a query e ignora binários (imagens, PDF, zip…).
- **Escopo**: `ALLOWED_HOST_SUFFIXES=.br` limita o crawl a hosts `.br`; `MAX_DEPTH` limita a distância das sementes.
- **Charset**: usa o cabeçalho, depois o `<meta charset>`, depois UTF-8 (sites em ISO-8859-1 funcionam).

## Desenvolvimento

```bash
cargo test
DATA_DIR=./data SEEDS=https://exemplo.com.br/ cargo run -- crawl
```

Compilar exige `clang`/`libclang` e `cmake` (por causa do RocksDB).

## Próximos passos

- API HTTP de busca (axum) lendo o índice com snippets
- PageRank em lote a partir da tabela `links` e uso no ranking
- Deduplicação de conteúdo quase igual (simhash)
- Sitemaps (`robots.txt` → `Sitemap:`) como fonte de URLs
- Recrawl periódico baseado na frequência de mudança da página
