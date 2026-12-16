# Kobbo Search

Search engine da Kobbo: crawler próprio + índice de busca, em Rust.

```
sementes + sitemaps
   → fronteira (RocksDB) → politeness por host → robots.txt → fetch
   → WARC (.warc.gz → RustFS/S3) → parse → simhash (dedupe) → índice (Tantivy/BM25)
   → logs e grafo de links (ClickHouse) → HostRank → reranking da busca
   → recrawl agendado conforme a página muda
```

## Componentes

| Peça | Papel | Onde fica |
|---|---|---|
| **RocksDB** | Estado do crawler: URLs vistas, fronteira com agenda por host, metadados de página, cache de robots.txt | Embutido no processo, em `$DATA_DIR/rocksdb` |
| **Tantivy** | Índice invertido com BM25 e analisador para português (sem acento + stemmer) | `$DATA_DIR/index` |
| **WARC** | Resposta HTTP bruta, reprocessável. Rotaciona a cada `WARC_ROTATE_BYTES` e sobe para o bucket | `$DATA_DIR/warc` → `s3://kobbo-search-warc/warc/AAAA/MM/DD/` |
| **ClickHouse** | `crawl_log` (uma linha por URL) e `links` (grafo para PageRank). Opcional | Schema em [`sql/clickhouse.sql`](sql/clickhouse.sql) |
| **HostRank** | PageRank por host calculado do grafo do ClickHouse | `$DATA_DIR/hostrank.tsv` |
| **API de busca** | Página de resultados e JSON | `HTTP_ADDR` (ex: `0.0.0.0:8080`) |

O RocksDB **não é um serviço separado**: é uma biblioteca. Basta um volume persistente em `/data`.

## Comandos

```bash
kobbo-search crawl                         # roda o crawler (padrão do container)
kobbo-search serve                         # só a API/página de busca
kobbo-search seed https://site.com.br/     # adiciona sementes na fronteira
kobbo-search search "vinho tinto" -l 20    # busca no índice local (mostra bm25 e hostrank)
kobbo-search rank                          # recalcula o HostRank agora
kobbo-search stats                         # contadores do RocksDB e da fronteira
```

Todas as opções podem vir de variáveis de ambiente. Veja [`.env.example`](.env.example) ou `kobbo-search crawl --help`.

## API de busca

Com `HTTP_ADDR=0.0.0.0:8080` o próprio container do crawler serve a busca (o índice é
recarregado sozinho a cada commit). Aponte um domínio para a porta 8080 no Dokploy.

- `GET /` página de busca e resultados (HTML do servidor, sem JS, modo escuro automático)
- `GET /api/search?q=vinho+tinto&page=1&limit=10` JSON com `total`, `took_ms` e `hits[]`
  (`url`, `host`, `title`, `snippet` em HTML com `<b>`, `score`, `bm25`, `host_rank`)
- `GET /healthz`

Ranking: BM25 (título ×3, descrição ×1,5, corpo) com todos os termos obrigatórios; os 200
melhores são reordenados por `bm25 × (1 + 0,3 × ln(1 + hostrank))`, onde hostrank é o
PageRank do host normalizado (média 1).

## Área admin

Em `/admin`, protegida pela variável `ADMIN_PASSWORD` (sem ela, a área fica desligada).
Use uma senha longa: o login fica no mesmo domínio público da busca.

- **Painel** ao vivo (atualiza a cada 5s): páginas buscadas, taxa, indexadas, documentos no
  índice, erros, requisições em andamento, fronteira (total e prontas), WARCs pendentes
- **Controles**: pausar/retomar o crawl (o estado sobrevive a restart), recalcular o HostRank,
  commit do índice
- **Sementes**: cole URLs, uma por linha
- **Remover URL** do índice
- **Hosts**: bloquear um domínio (e subdomínios). O crawler para de visitar e as páginas saem do
  índice na hora. Dá para liberar depois
- **Atividade**: últimas 300 URLs buscadas, com filtro de erros
- **Busca de depuração**: resultados com score, BM25 e HostRank lado a lado

Os controles do crawler só existem quando a API roda dentro do `crawl` (`HTTP_ADDR`). No
comando `serve` ficam o total do índice e a busca de depuração.

Sessão em memória (cookie `HttpOnly`, `SameSite=Strict`, `Secure` atrás de HTTPS): um redeploy
desloga. A página tem `noindex`.

## Deploy no Dokploy

1. **Application** apontando para este repositório, build por `Dockerfile`.
2. **Volume**: monte um volume (ou bind mount) em **`/data`**. Sem isso, a fronteira e o índice somem a cada deploy.
3. **Environment**: copie o `.env.example` e preencha:
   - `S3_ACCESS_KEY` / `S3_SECRET_KEY`: crie no console do RustFS uma access key só para o crawler, com acesso apenas ao bucket `kobbo-search-warc`.
   - `S3_ENDPOINT` e `CLICKHOUSE_URL`: prefira o nome interno do serviço na rede do Swarm (ex: `http://armazenamento-clickhouse-5ibuz3:8123`). Assim o tráfego não passa pela internet.
4. **ClickHouse** (opcional): rode `sql/clickhouse.sql` uma vez.
5. **Domínio** (opcional): defina `HTTP_ADDR=0.0.0.0:8080` e aponte um domínio para a porta 8080. Para o admin, defina também `ADMIN_PASSWORD`.
6. Escale para **1 réplica**: o RocksDB e o índice aceitam um único processo escritor por volume.

O container trata `SIGTERM`: termina as requisições em andamento, fecha e envia o WARC, faz commit do índice e sai.

## Comportamento do crawler

- **Robots.txt** (RFC 9309): 2xx aplica as regras, 4xx libera tudo, 5xx/erro bloqueia por 1h. Respeita `Crawl-delay` (máx. 60s).
- **Politeness**: cada host tem uma agenda. Uma URL que ainda não pode ser buscada recebe um horário reservado e volta para a fronteira, sem consumir worker.
- **429/503**: respeita `Retry-After` (padrão 60s). Erro de conexão segura o host por 30s.
- **Meta robots** `noindex`/`nofollow`, `rel=nofollow` e `<link rel=canonical>` (mesmo host) são respeitados.
- **Normalização de URL**: remove fragmento, `utm_*`/`fbclid`/`gclid`, ordena a query e ignora binários (imagens, PDF, zip…).
- **Escopo**: `ALLOWED_HOST_SUFFIXES=.br` limita o crawl a hosts `.br`; `MAX_DEPTH` limita a distância das sementes.
- **Charset**: usa o cabeçalho, depois o `<meta charset>`, depois UTF-8 (sites em ISO-8859-1 funcionam).
- **Sitemaps**: os `Sitemap:` do robots.txt (inclusive `.xml.gz` e índices) entram na fronteira, só URLs do próprio host, até `SITEMAP_MAX_URLS` por host.
- **Quase-duplicatas**: simhash de 64 bits sobre as palavras do texto; distância ≤ 3 de outra página já indexada → não indexa. Busca rápida por 4 bandas de 16 bits no RocksDB.
- **Recrawl adaptativo**: cada página volta para a fronteira. Se mudou, o intervalo cai pela metade; se não, dobra (entre `RECRAWL_MIN_DAYS` e `RECRAWL_MAX_DAYS`, começando em `RECRAWL_DAYS`). 5xx tenta de novo; 404/410 sai. Páginas que viram `noindex`/duplicata saem do índice.
- **HostRank**: com ClickHouse, recalculado a cada `RANK_EVERY_SECS` (padrão 6h; primeira rodada após 10 min).

## Desenvolvimento

```bash
cargo test
DATA_DIR=./data SEEDS=https://exemplo.com.br/ cargo run -- crawl
```

Compilar exige `clang`/`libclang` e `cmake` (por causa do RocksDB).

## Próximos passos

- Sugestões de busca (autocomplete) a partir dos títulos e das buscas mais feitas
- Registrar as buscas e cliques no ClickHouse e usar CTR no ranking
- Renderização de páginas que só existem com JavaScript (fila separada com navegador headless)
- Separar crawler e API em serviços diferentes quando o volume crescer (índice replicado)
