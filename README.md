# Kobbo Search

Search engine da Kobbo: crawler próprio + índice de busca, em Rust.

| Pasta | O que é | Imagem |
|---|---|---|
| [`backend/`](backend) | Crawler, índice, APIs `/api/*` e área admin (`/admin`, React embutido no binário) | `ghcr.io/tamadeu/kobbo-search` |
| [`web/`](web) | Página pública da busca, em SvelteKit (renderiza no servidor, consome `/api`) | `ghcr.io/tamadeu/kobbo-search-web` |

Os dois ficam no **mesmo domínio**: o Traefik manda `/api` e `/admin` para o backend e todo o
resto para o frontend (ver [Deploy no Dokploy](#deploy-no-dokploy)). Assim não há CORS e os
cookies do admin continuam valendo.

```
sementes + sitemaps
   → fronteira (RocksDB) → politeness por host → robots.txt → fetch
   → WARC (.warc.gz → RustFS/S3) → parse → simhash (dedupe) → índice (Tantivy/BM25)
   → embeddings locais (e5) → índice vetorial HNSW
   → logs e grafo de links (ClickHouse) → HostRank → reranking da busca
   → recrawl agendado conforme a página muda

busca: operadores → BM25 tolerante (prefixo/erros) + semântica → fusão RRF
       → HostRank × cliques → snippets → "você quis dizer" → resposta com IA
```

## Componentes

| Peça | Papel | Onde fica |
|---|---|---|
| **RocksDB** | Estado do crawler: URLs vistas, fronteira com agenda por host, metadados de página, cache de robots.txt | Embutido no processo, em `$DATA_DIR/rocksdb` |
| **Tantivy** | Índice invertido com BM25 e analisador para português (sem acento + stemmer) | `$DATA_DIR/index` |
| **WARC** | Resposta HTTP bruta, reprocessável. Rotaciona a cada `WARC_ROTATE_BYTES` e sobe para o bucket | `$DATA_DIR/warc` → `s3://kobbo-search-warc/warc/AAAA/MM/DD/` |
| **ClickHouse** | `crawl_log` (uma linha por URL) e `links` (grafo para PageRank). Opcional | Schema em [`backend/sql/clickhouse.sql`](backend/sql/clickhouse.sql) |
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
kobbo-search backups                       # lista os backups no S3
kobbo-search restore latest --force        # restaura (com o crawler parado)
```

Todas as opções podem vir de variáveis de ambiente. Veja [`.env.example`](.env.example) ou `kobbo-search crawl --help`.

## Busca

- **Híbrida**: BM25 (Tantivy) e semântica (embeddings) são combinadas por *Reciprocal Rank
  Fusion*; depois entram HostRank e cliques. Uma página pode aparecer só pela semântica
  ("carro elétrico barato" acha "veículo EV de baixo custo").
- **Tolerante**: cada palavra também casa com variações próximas: prefixo na última palavra
  ("sunnylab" → "sunnylabs") e erro de digitação (1 letra a partir de 5 letras, 2 a partir
  de 9). O termo exato sempre pontua mais.
- **Operadores**: `"frase exata"`, `-excluir`, `OR`, `site:dominio.com.br` (com subdomínios),
  `lang:pt` / `idioma:en`.
- **Você quis dizer**: vocabulário das próprias páginas (`$DATA_DIR/vocab.tsv`). Sem
  resultado, busca automaticamente pela grafia corrigida.
- **Autocomplete**: buscas populares (ClickHouse) + a última palavra completada pelo
  vocabulário.

### Busca semântica

Modelo `intfloat/multilingual-e5-small` (384 dimensões, bom em português) rodando dentro do
próprio binário, em CPU, via [Candle](https://github.com/huggingface/candle). Na primeira
execução os arquivos (~470 MB) são baixados do Hugging Face para `$DATA_DIR/models/`; para
não baixar, coloque `config.json`, `tokenizer.json` e `model.safetensors` lá.

Toda página indexada entra numa fila persistente (RocksDB) e um worker gera os vetores em
lote, sem atrasar o crawl. Os vetores ficam num índice HNSW (USearch, quantizado em i8,
~400 B por página) em `$DATA_DIR/vectors/`. Na primeira vez, as páginas que já estavam no
índice são processadas sozinhas; o admin tem um botão para refazer tudo.

Em 2 núcleos, conte com algo como 5–20 páginas/s de embedding (depende do tamanho do texto;
`EMBED_MAX_TOKENS` controla). RAM: ~600 MB para o modelo.

### Resposta com IA

Com `LLM_API_URL` (qualquer API compatível com a da OpenAI: OpenAI, OpenRouter, Groq,
Ollama, vLLM…), a página de resultados mostra uma resposta curta com citações [n] para as 5
melhores páginas, em streaming. Gera sozinha em buscas que parecem pergunta ("como…",
"qual…", 5+ palavras, "?"); nas outras aparece um botão. Cache de 6h por busca,
`LLM_RATE_PER_HOUR` por IP e `LLM_MAX_CONCURRENT` gerações simultâneas.

### Buscas e cliques

Cada busca vai para `search_log` e cada clique (via `sendBeacon`, sem redirecionar o link)
para `click_log` no ClickHouse, sem IP nem identificação. A cada hora o crawler recalcula as
buscas populares (autocomplete) e os cliques por URL e por (busca, URL), que reforçam o
ranking. Relatórios em **/admin/searches**. As tabelas são criadas sozinhas ao iniciar.

## API de busca

Com `HTTP_ADDR=0.0.0.0:8080` o próprio container do crawler serve a busca (o índice é
recarregado sozinho a cada commit). Aponte um domínio para a porta 8080 no Dokploy.

- `GET /` só um aviso: a página de busca é o `web/`
- `GET /api/home` JSON da página inicial: `docs`, `top` (buscas em alta), `answer_enabled`
- `GET /api/search?q=vinho+tinto&page=1&limit=10&ia=1&e=Q123` JSON com `total`, `took_ms`,
  `semantic`, `did_you_mean`, `corrected_from`, `page`, `pages`, `related` (buscas para
  aprofundar), `entity` (ficha da entidade ou `null`), `answer` (`enabled`, `auto`) e `hits[]`
  (`url`, `host`, `title`, `snippet` em HTML com `<b>`, `score`, `bm25`, `semantic`,
  `host_rank`, `click_boost`)
- `GET /api/entity/summary?id=Q123` parágrafo da Wikipedia e crédito da imagem
- `GET /api/entity/image/Q123` imagem da ficha (Commons, em cache no disco)
- `GET /api/suggest?q=vinho+t` lista de sugestões
- `POST /api/click` `{"q","url","pos"}` registra clique
- `GET /api/answer?q=` resposta com IA em Server-Sent Events (`sources`, `delta`, `done`, `error`)
- `GET /healthz`

**Limite de uso por IP** (balde por minuto, resposta 429 com `Retry-After`):
`RATE_SEARCH_PER_MIN` (padrão 30, busca e resumo com IA), `RATE_SUGGEST_PER_MIN` (120) e
`RATE_OTHER_PER_MIN` (300, o resto de `/api`). `/admin` e `/healthz` ficam de fora; `0`
desliga. O IP é o último endereço do `X-Forwarded-For` (o que o Traefik viu), e IPv6 conta
por faixa /64. Atrás de outro proxy (Cloudflare), defina `RATE_IP_HEADER=cf-connecting-ip`.
O frontend repassa o IP do visitante, então o limite vale também para as páginas.

Ranking: BM25 (título ×3, descrição ×1,5, corpo) com todos os termos obrigatórios (200
candidatos) + até 100 vizinhos semânticos acima de `SEMANTIC_MIN_SIM` (padrão 0,85; o e5-small
põe quase tudo acima de 0,80), fundidos por RRF e
multiplicados por `1 + 0,3 × ln(1 + hostrank)`, pelo reforço de cliques e pela relevância
textual (`relevance`), conferida no texto armazenado, sem stemmer:

- cada palavra vale 1,0 se aparece exatamente como digitada, 0,9 no singular/plural e 0,5 se
  só bateu pelo radical, prefixo ou erro de digitação (o stemmer junta "kobbo", "kobbe" e
  "kobbie"); páginas só da semântica valem 0,8;
- todas as palavras no título: ×1,2;
- palavra igual ao nome do domínio (busca pelo site): ×1,8, e ×1,4 a mais na página inicial;
  igual a outro rótulo do host (subdomínio): ×1,3.

"Você quis dizer" não aparece quando o primeiro resultado tem a palavra exata. O crawler
tira do texto a assinatura do próprio user agent (páginas de erro costumam mostrá-la), ignora
`<nav>` e links "Pular para o conteúdo", e não indexa páginas de erro servidas com status 200.

## Área admin

Em `/admin`, com login pela Conta Kobbo (sem `KOBBO_CLIENT_SECRET` e `PUBLIC_URL`, a área fica desligada).
Só entra quem é admin na Conta Kobbo, com verificação em duas etapas ativa.

É um app React com [shadcn/ui](https://ui.shadcn.com) (Vite + Tailwind v4 + Radix + Recharts)
em `backend/admin-ui/`, compilado no Docker e **embutido no binário** (rust-embed): continua sendo um
único container. O app conversa com o servidor por APIs JSON em `/admin/api/*`.

- **Painel** ao vivo (5 s): documentos no índice, páginas buscadas, ritmo, erros, fronteira,
  requisições em andamento, WARCs pendentes; gráfico do ritmo do crawl; status da busca
  semântica (vetores, fila de embeddings, vocabulário)
- **Ações**: pausar/retomar (sobrevive a restart), recalcular HostRank, commit do índice,
  gerar embeddings de tudo, adicionar sementes, remover URL do índice
- **Atividade**: últimas 300 URLs buscadas, com filtro de erros
- **Buscas** (com ClickHouse): totais, gráfico diário de buscas e cliques, cliques por posição,
  mais buscadas com CTR, buscas sem resultado, últimas buscas (1/7/30/90 dias)
- **Depurar**: resultados com score, BM25, similaridade semântica, HostRank e cliques
- **Hosts**: bloquear/liberar domínios (e subdomínios), com remoção imediata do índice
- Tema claro/escuro/sistema e layout para celular (menu lateral vira gaveta)

Os controles do crawler só existem quando a API roda dentro do `crawl` (`HTTP_ADDR`). No
comando `serve` ficam o total do índice, Buscas e Depurar.

Login pela Conta Kobbo: entra só quem é **admin** na Conta Kobbo e passou pela verificação em
duas etapas (app autenticador ou chave de acesso). Não existe mais senha própria do admin.
Sessão em memória de 12 h (cookie `HttpOnly`, `SameSite=Strict`, `Secure` atrás de HTTPS): um
redeploy desloga, e quem perde o papel de admin sai em até 12 h. As páginas têm `noindex`.

## Conta Kobbo

O site, o app Android e o admin usam a Conta Kobbo (accounts.kobbo.com.br, OpenID Connect).

1. Registre os dois apps na Conta Kobbo (no container dela):

   ```bash
   kobbo-auth client create --id kobbo-search --name "Kobbo Search" \
     --redirect-uri https://search.kobbo.com.br/auth/callback \
     --redirect-uri https://search.kobbo.com.br/admin/auth/callback \
     --post-logout-uri https://search.kobbo.com.br/
   kobbo-auth client create --id kobbo-search-android --name "Kobbo Search (Android)" --public \
     --redirect-uri br.com.kobbo.search:/oauth2redirect
   ```

   O primeiro é confidencial: guarde o `client_secret` (aparece uma vez só).
2. **Backend**: `KOBBO_CLIENT_SECRET` e `PUBLIC_URL` (ver `.env.example`).
3. **Web**: o mesmo `KOBBO_CLIENT_SECRET` e um `SESSION_SECRET` novo (`openssl rand -base64 48`).
4. **Admins**: `kobbo-auth admin grant voce@kobbo.com.br` na Conta Kobbo, e verificação em duas
   etapas ativa nessa conta.

O que cada parte faz:

- **Admin** (`/admin/auth/login` → `/admin/auth/callback`): código de autorização com PKCE,
  escopo `roles`. O backend confere o ID token pelo JWKS (assinatura, emissor, app, nonce) e
  exige `roles: ["admin"]` e `amr` com `otp` ou `hwk`.
- **Site** (`/auth/login`, `/auth/callback`, `/auth/logout` no `web/`): sessão num cookie
  cifrado (AES-GCM) com os tokens; o access token não vai para o navegador. A renovação usa o
  refresh token rotativo, sem pedir duas vezes o mesmo (duas abas ao mesmo tempo).
- **App Android**: AppAuth com Custom Tab e PKCE, app público. Tokens no armazenamento privado,
  fora do backup do Android.
- **Histórico** (`/api/me/history`): com a conta, as buscas com resultado ficam no backend
  (RocksDB próprio em `$DATA_DIR/users`, chave = `sub` da conta, até 100 buscas), separado dos
  logs anônimos do ClickHouse. Ao entrar, as buscas que estavam só no aparelho vão para a conta.
  Entra no backup do S3. A API aceita access tokens dos apps em `KOBBO_API_AUDIENCES`.

### Desenvolvendo o admin

```bash
cd backend/admin-ui && npm install
KOBBO_URL=http://localhost:8080 npm run dev   # proxy de /admin/api para um crawl local
npm run build                                  # gera backend/admin-ui/dist, embutido no próximo cargo build
```

## Painel de entidades

A ficha ao lado dos resultados (no celular, acima deles) quando a busca é sobre uma
entidade conhecida: "Paraná", "quem foi Santos Dumont", "Curitiba".

- **Fatos:** Wikidata (CC0), só das entidades com página na Wikipedia em português.
- **Resumo:** parágrafo de abertura da Wikipedia (CC BY-SA), buscado quando a ficha aparece
  e guardado por 30 dias. A ficha sempre mostra o crédito e o link.
- **Imagem:** a principal do Wikimedia Commons (foto, bandeira ou logo), em 500 px (tamanho
  padrão da Wikimedia), sempre com autor e licença. O navegador busca a imagem no nosso
  servidor, que guarda uma cópia em `/data/entities/images`. Imagem sem licença conhecida
  não aparece.
- **Ficha por tipo:** pessoa (nascimento e morte com local, idade, ocupação, formação),
  lugar (capital, população, área, densidade), organização (fundação, sede, setor,
  funcionários) e obra (autoria, lançamento, gênero). O tipo é deduzido dos dados.
- **Veja também:** entidades do mesmo grupo, das mais conhecidas para as menos (outros
  estados do Brasil, aviadores brasileiros, empresas do mesmo setor, livros do mesmo autor).
  Bases importadas antes desta versão precisam ser reimportadas para ter essa seção.
- **Nome ambíguo:** escolhe a entidade mais conhecida (rótulo exato pesa mais que apelido) e
  lista as outras em "Também pode ser" (`?e=Q…` força uma delas).
- **Buscas com operadores** (`site:`, aspas, `-palavra`) não mostram ficha.

A base não vem pronta. O dump do Wikidata (~140 GB comprimido) é lido direto da internet,
sem ser salvo, e a importação leva horas. A base filtrada fica em `/data/entities` (alguns GB)
e a busca continua usando a anterior até a nova terminar.

**Importe pelo serviço separado, não pelo processo da busca.** Um deploy reinicia o processo e
a importação recomeça do zero (o dump é um gzip único: não dá para retomar do meio). O serviço
`entities worker` roda à parte, com o mesmo volume, e os deploys da busca não o interrompem:

1. No Dokploy, crie um app **kobbo-search-entities** com a mesma imagem
   (`ghcr.io/tamadeu/kobbo-search:latest`) e o mesmo registry do app da busca.
2. **Comando**: `entities worker` (Advanced → Command; o entrypoint já chama `kobbo-search`).
3. **Volume**: o mesmo volume do app da busca, montado em `/data`.
4. **Variáveis**: `DATA_DIR=/data`, as do S3 (`S3_ENDPOINT`, `S3_BUCKET`, `S3_ACCESS_KEY`,
   `S3_SECRET_KEY`), `ENTITIES_USER_AGENT` e `ENTITIES_REFRESH_DAYS=30`. Sem domínio, sem porta.
5. Não ligue deploy automático nele: ele não muda quando a busca muda.

O worker importa se não houver base, reimporta a cada `ENTITIES_REFRESH_DAYS` e, se reiniciar,
não duplica nada. A busca carrega a base nova sozinha em até 1 minuto, e o admin mostra o
progresso ("importando no worker"). Se o worker for interrompido no meio, o admin avisa.

**Cópia no S3.** Ao terminar, a importação envia a base para `entities/<geração>/` no bucket
(e `entities/LATEST`). Se o volume se perder ou num servidor novo, a busca e o worker
restauram de lá em minutos, sem reimportar.

```bash
kobbo-search entities worker                         # serviço de importação (Dokploy)
kobbo-search entities import ./amostra.json.gz       # importação única (arquivo ou URL)
kobbo-search entities lookup "quem foi santos dumont" # mostra a ficha que a busca mostraria
```

## Prioridade na fronteira do crawler

A fila do crawler tem 8 faixas (`backend/src/priority.rs`, `store.rs`). A faixa 0 é das URLs
que já têm horário reservado na agenda do site (cortesia entre requisições). As faixas 1 a 7
recebem as URLs descobertas, por uma nota feita na hora em que o link aparece:

- **Profundidade:** perto da semente vale mais.
- **Página de origem:** nota de qualidade e se está em português.
- **Site de destino:** domínio `.br`, HostRank; site ainda sem rank ganha um empurrão leve,
  para descobrir sites novos.
- **Formato da URL:** página inicial e URLs curtas e limpas sobem. Tag, categoria, autor,
  busca, feed, carrinho, paginação funda (`/page/40`), filtros e ordenação (`?cor=…&sort=…`)
  e muitos parâmetros descem.

Recrawls entram pela qualidade da página e pela frequência com que ela muda. Quando há fila,
cada faixa tem uma parte garantida de cada leva (35% para a faixa 1 … 3% para a 7). As baixas
andam devagar, mas não param; a sobra vai para as mais altas. A fila do formato antigo é
convertida uma vez, no primeiro start. O painel mostra a fila dividida em alta/média/baixa,
e `kobbo-search stats` mostra as 8 faixas.

## Mojeek como fonte externa

Com `MOJEEK_API_KEY` definida, a busca pode usar resultados do índice do Mojeek
(`backend/src/mojeek.rs`, documentação em https://docs.mojeek.com). Os resultados aparecem
marcados com **via Mojeek** no site e no app.

| Modo | O que faz |
|---|---|
| `fallback` (padrão) | completa a 1ª página quando o Kobbo traz menos de `MOJEEK_MIN_RESULTS` (5) resultados |
| `blend` | intercala Kobbo e Mojeek na 1ª página de toda busca |
| `only` | só Mojeek (para comparar; cada página gasta uma requisição) |
| `off` | desligado |

- **Modo:** muda em **Admin → Avaliação → Mojeek**, que também compara uma busca lado a lado
  (Kobbo × Mojeek). Fica salvo em `$DATA_DIR/mojeek.json`; `MOJEEK_MODE` define o inicial.
- **Orçamento:** `MOJEEK_MONTHLY_LIMIT` (1000) e `MOJEEK_DAILY_LIMIT` (padrão: o mensal
  ÷ 30). Passou do limite, ou o Mojeek respondeu "Daily Limit Reached", a busca segue só
  com o Kobbo até virar o dia.
- **Cache e índice:** cache de 1 hora (o permitido no plano inicial). Os resultados não
  entram no índice do Kobbo.
- **Falhas:** o Mojeek tem 3,5 s para responder; se não responder, a busca sai sem ele.
  Buscas com filtro de período também ficam só no Kobbo.
- `MOJEEK_LANG` (PT) e `MOJEEK_REGION` (BR) dão preferência a páginas em português e do Brasil.

## Semente pelo Common Crawl

**Admin → Painel → Semente pelo Common Crawl** lê o ranking de domínios do grafo de links
mais recente do Common Crawl (`backend/src/commoncrawl.rs`). O ranking é ordenado por
centralidade harmônica, então os domínios mais linkados vêm primeiro. O botão filtra os
domínios `.br` e põe a página inicial de cada um na fila.

- O arquivo tem vários GiB, mas é lido em fluxo e a leitura para no limite escolhido
  (padrão 200 mil domínios). Nada fica salvo além da fila.
- **Prioridade:** os 10 mil primeiros entram na faixa 2, até 60 mil na faixa 3, o resto na 4.
  Valem os limites por site; domínios já conhecidos e bloqueados ficam de fora.
- Pode rodar de novo quando sair um grafo novo: só os domínios novos entram.
- `COMMONCRAWL_SUFFIXES` (padrão `.br`) escolhe os sufixos aceitos.
- No campo do botão dá para passar a versão do grafo ou a URL de um espelho do arquivo depois
  do número (`200000 cc-main-2026-sep-oct-nov`).
- O andamento fica em `$DATA_DIR/commoncrawl.json` e aparece no painel.

## Recrawl condicional

O crawler guarda o `ETag` e o `Last-Modified` de cada página que respondeu 2xx. No recrawl,
manda `If-None-Match` / `If-Modified-Since`. Se o site responde **304**, nada é baixado,
analisado ou reindexado: a página continua no índice e o próximo recrawl é espaçado, como
quando o conteúdo vem igual.

Quando o site não dá suporte a isso e manda a página inteira, mas o texto é igual ao da
última visita, a página não volta para a fila de embeddings: os vetores de antes continuam
valendo. É a parte mais cara do recrawl.

O painel mostra quantos recrawls vieram sem mudança e quantos bytes foram poupados.
`/metrics`: `kobbo_not_modified_total`, `kobbo_bytes_saved_total`,
`kobbo_embed_skipped_unchanged_total`.

## Armadilhas e limite por site

Alguns sites geram URLs sem fim. Sem limite, um único site desses ocupa a fila inteira
(`backend/src/trap.rs`, contadores em `store.rs`, CF `budget` do RocksDB).

- **Armadilhas recusadas na hora:**
  - calendário que avança para o futuro (`/2031/05/`, `?month=2031-05`);
  - caminho que se repete (`/a/b/a/b`, `/cat/cat/cat`);
  - mais de 12 níveis de caminho;
  - mais de 6 parâmetros;
  - parâmetro com mais de 200 caracteres.
- **Orçamento por site:** `HOST_BUDGET` URLs na fila (padrão 20.000) para um site sem
  HostRank. Sites com rank ganham mais: ×(1 + 2·ln(1 + rank)), ~116 mil com rank 10.
- **Variações de parâmetros do mesmo caminho:** `QUERY_VARIANTS_MAX` (padrão 100). Pega
  filtros de loja e calendários por parâmetro.
- **Subdomínios por domínio:** `MAX_SUBDOMAINS` (padrão 300), contra DNS curinga. Um
  subdomínio que já entrou continua aceitando páginas.
- Sementes e URLs adicionadas pelo admin não passam pelos limites.
- As contagens começam quando esta versão sobe; o que já estava na fila fica.
- **Admin → Hosts:** mostra os limites, quantas URLs foram recusadas por motivo e a consulta
  de um site (URLs na fila × limite).
- `/metrics`: `kobbo_rejected_trap_total`, `kobbo_rejected_host_budget_total`,
  `kobbo_rejected_query_variants_total`, `kobbo_rejected_subdomains_total`.

## Qualidade da página

Cada página ganha uma nota de 0 a 1 ao ser indexada (`backend/src/quality.rs`), que multiplica
o score de 0,6× (nota 0) a 1,1× (nota 1). Descontos:

| Sinal | Desconto |
|---|---|
| Conteúdo muito curto (< 80 palavras) / curto (< 200) — não vale para a página inicial | 0,35 / 0,12 |
| Conteúdo principal < 15% do texto da página (quase só menu e rodapé) | 0,15 |
| 12+ anúncios e mais de 6 por 100 palavras | 0,3 |
| Repetição de palavra-chave (uma palavra > 15% do texto) | 0,45 |
| Vocabulário repetitivo (texto longo com < 20% de palavras distintas) | 0,2 |
| Sem título | 0,1 |

Calibrada nas páginas de teste do Readability: matérias de veículos reais ficam entre 0,88 e 1
(portais grandes têm muitos anúncios, mas também muito texto). As notas ficam em
`$DATA_DIR/quality.tsv` (entra no backup); na primeira execução, as páginas já indexadas ganham
uma nota provisória pelo texto guardado, e a completa vem quando o crawler volta a elas.
A nota aparece em Admin → Depurar; `/metrics` tem `kobbo_quality_low_pages`.

## Idioma da página

O idioma vem do próprio texto (`backend/src/lang.rs`, whatlang restrito aos 12 idiomas mais
comuns na web), não só da tag `<html lang>` — muitos temas declaram `en` mesmo com o site em
português. A tag declarada só desempata quando o texto é curto demais, e mantém a região quando
concorda (`pt-br` continua `pt-br`). Nas 43 páginas reais do corpus de teste, o acerto foi total,
inclusive nas que não declaram idioma.

- **Ranking:** página em outro idioma vale 0,8× numa busca em português. Quando a busca já está
  em outro idioma (palavras como *the*, *how*, *for*, *del*…) ou usa `lang:`, ninguém perde nada.
- **Filtro `lang:`** usa o idioma detectado nas páginas indexadas a partir desta versão.
- `$DATA_DIR/langs.tsv` (entra no backup); na primeira execução, as páginas já indexadas são
  detectadas pelo texto guardado. Admin → Depurar mostra o idioma; `/metrics` tem
  `kobbo_pages_lang_home` e `kobbo_pages_lang_other`.

## Reranker

Depois do BM25 + semântica, um cross-encoder lê a busca junto com cada um dos 10 primeiros
resultados (título, descrição e o trecho que casou) e dá uma nota de relevância
(`backend/src/rerank.rs`). A nova ordem funde a ordem original com a do modelo (RRF), para um
modelo errado não derrubar sozinho um resultado ótimo.

- **Modelo:** `unicamp-dl/mMiniLM-L6-v2-pt-v2` (6 camadas, treinado no MS MARCO traduzido
  para português, ~430 MB, baixado no primeiro start para `$DATA_DIR/models`). Esse
  repositório só tem `pytorch_model.bin`; ele é lido sem executar nada do arquivo.
- **Custo medido** (2 CPUs, sem concorrência): ~280 ms para 10 resultados; o de 12 camadas
  (`cross-encoder/mmarco-mMiniLMv2-L12-H384-v1`) custaria ~3×.
- **Nunca faz a busca esperar:** se já há um reranqueamento rodando, a busca sai com a ordem
  normal. Notas ficam em cache (busca + URL), então a página 2 e buscas repetidas não pagam de novo.
- **Admin → Avaliação:** card com tempo médio, buscas puladas, botão para ligar/desligar (grava
  em `settings.json`) e o NDCG@10 com e sem reranker a cada "Recalcular nota", que mostra se
  ele está ajudando. Admin → Depurar mostra a nota de cada resultado.
- `/metrics`: `kobbo_rerank_runs_total`, `kobbo_rerank_skipped_busy_total`, `kobbo_rerank_ms_total`.

| Variável | Padrão | |
|---|---|---|
| `RERANK` | `true` | liga o reranker |
| `RERANK_MODEL` | `unicamp-dl/mMiniLM-L6-v2-pt-v2` | qualquer XLM-RoBERTa de uma saída |
| `RERANK_MODEL_URL` | Hugging Face | espelho dos arquivos |
| `RERANK_TOP` | `10` | resultados reordenados |
| `RERANK_MAX_TOKENS` | `128` | tokens por par busca + página |
| `RERANK_WEIGHT` | `1.0` | peso do modelo na fusão (0 = só a ordem original) |

## Sinônimos

Em **Admin → Sinônimos** ficam grupos de termos equivalentes ("celular, smartphone",
"cnh, carteira de motorista"). Valem nos dois sentidos na busca por palavras: quem busca um acha
páginas que usam o outro; o termo digitado pesa um pouco mais (sinônimo 0,85). Expressões de até
4 palavras, sem diferença de acento ou maiúscula; um termo só pode estar em um grupo. A página
mostra as buscas sem resultado dos últimos 30 dias (onde costuma faltar um sinônimo) e testa uma
busca com e sem os sinônimos. Ficam em `$DATA_DIR/synonyms.json` (entra no backup) e valem na
hora, sem reiniciar.

## Data de publicação

O crawler lê a data de publicação de cada página: metadados de artigo
(`article:published_time`, `datePublished`…), JSON-LD, `<time datetime>` marcado como publicação
e, por último, a data no caminho da URL (`/2026/03/15/`). As datas ficam num índice lateral
(`$DATA_DIR/pubdates.tsv`, entra no backup), sem mexer no índice de busca; na primeira execução,
as páginas já indexadas ganham as datas que estão nas URLs.

- **Filtro de período:** `?when=d` (24 h), `s` (semana), `m` (mês), `a` (ano) na API e no site.
- **Frescor:** buscas de notícia ("notícias", "hoje", "ontem", "últimas", o ano corrente) dão
  até 1,6× às páginas recentes (metade em ~4 dias); "notícias", "hoje" etc. não precisam estar
  no texto.
- A data aparece no começo do trecho de cada resultado ("há 5 h", "10 de set. de 2025").

## Avaliação da busca

Em **Admin → Avaliação** você dá notas (Ruim, Parcial, Boa) aos resultados das buscas reais mais
feitas. As notas ficam no ClickHouse (`eval_judgments`) e alimentam:

- **NDCG@10**: o quanto a ordem atual põe os bons resultados no topo (1 = ideal). É calculada
  3 minutos depois de cada deploy e quando você pede, com histórico em `eval_runs` e a lista
  das piores buscas. A cobertura mostra quantos dos 10 primeiros resultados têm nota: abaixo de
  ~70% a nota é pouco confiável e vale avaliar mais.
- **Trechos**: a semântica lê a página inteira, não só o começo. O conteúdo principal é
  dividido em até `EMBED_MAX_CHUNKS` (padrão 4) trechos de ~1.200 caracteres, cortados em fim
  de frase e com um pouco de sobreposição; cada trecho tem seu vetor, com o título da página
  como contexto. A busca fica com o trecho mais próximo de cada página, e nos resultados que
  vieram só da semântica o snippet é esse trecho (a partir da frase com palavras da busca).
  Cada trecho custa um embedding: acompanhe `kobbo_embed_queue` e baixe o limite se a fila
  crescer. Páginas já indexadas ganham os trechos quando o crawler volta a elas.
- **Páginas coringa**: modelos de portal, telas de login e páginas só de menu ficam perto de
  buscas sobre qualquer assunto. A cada 6 h, 48 buscas de assuntos bem diferentes procuram as
  páginas que aparecem entre as vizinhas de 4 ou mais delas; essas não entram como resultado só
  da semântica (continuam aparecendo quando batem nas palavras). Resultados só da semântica
  também têm o bônus de HostRank limitado a 1,15×.
- **Calibração do `SEMANTIC_MIN_SIM`**: além dos 10 resultados de hoje, a tela mostra alguns que
  vêm só da semântica e ficariam logo abaixo do corte. Com 20+ notas nesses resultados, o admin
  recomenda o menor corte em que pelo menos 70% dos semânticos são bons, e o botão **Aplicar**
  muda o corte na hora. O valor fica em `$DATA_DIR/settings.json` (entra no backup) e vale mais
  que a variável `SEMANTIC_MIN_SIM` depois de reiniciar.

## Métricas e alertas

**Alertas embutidos**, sem Prometheus: a cada minuto o backend confere o serviço e avisa pelo
webhook em `ALERT_WEBHOOK_URL` quando um problema começa, quando continua (a cada
`ALERT_REPEAT_HOURS`) e quando resolve. Os ativos aparecem também no topo do painel do admin.

| Alerta | Quando |
|---|---|
| Crawler parado | sem buscar páginas há `ALERT_STALL_MINUTES` (15), sem estar pausado e com fila |
| Disco quase cheio | disco do `DATA_DIR` acima de `ALERT_DISK_PERCENT` (80%) |
| ClickHouse fora do ar | `SELECT 1` sem resposta |
| Backup falhou | o último backup terminou com erro |
| Busca lenta | p95 de `/api/search` acima de `ALERT_SEARCH_P95_MS` (2 s) em 5 min, com 20+ buscas |

Fora o do crawler, cada alerta só dispara depois de duas checagens seguidas. O formato da
mensagem segue o serviço: Discord, Slack, Telegram
(`https://api.telegram.org/bot<token>/sendMessage?chat_id=<id>`), ntfy (`https://ntfy.sh/<tópico>`)
ou JSON `{"text": ...}` genérico. Teste em Painel → Ações → **Enviar alerta de teste**.

**`GET /metrics`** no formato Prometheus: documentos no índice, disco, ClickHouse, páginas,
erros, fila, vetores, WARC pendente, último backup, requisições por status, recusas do limite
de uso e o histograma de tempo da busca (`kobbo_search_duration_seconds`). O Traefik só
publica `/api` e `/admin`, então `/metrics` fica na rede interna (`http://<backend>:8080/metrics`);
com `METRICS_TOKEN`, exige `Authorization: Bearer <token>`.

## Backup

Com o S3 (RustFS) configurado, o crawler faz backup do `/data` a cada `BACKUP_EVERY_HOURS`
(24 h; o primeiro 30 min depois de subir) e mantém os últimos `BACKUP_KEEP` (7). Também dá para
disparar pelo admin (Painel → Ações → Fazer backup agora), que mostra o status do último.

O que entra: checkpoint consistente do RocksDB, segmentos do Tantivy, índice vetorial,
vocabulário e HostRank — tudo em `s3://<bucket>/backups/<AAAAMMDDTHHMMSSZ>/`, com um
`manifest.json` gravado por último (backup sem manifest = incompleto, ignorado e limpo). Os
WARCs já ficam no bucket e não entram. O modelo de embeddings é baixado de novo se faltar.

Restaurar:

- **Volume perdido**: suba o serviço com `RESTORE_IF_EMPTY=true` e um volume vazio — ele
  restaura o último backup antes de abrir o banco.
- **Voltar a um backup específico**: `RESTORE_ON_START=20261217T013000Z` (ou `latest`) e
  redeploy. Os dados atuais vão para `/data/pre-restore-*` e um marcador impede repetir o
  restore nos próximos restarts; depois tire a variável.
- **Linha de comando** (com o crawler parado): `kobbo-search backups`,
  `kobbo-search restore [nome|latest] [--force]`, `kobbo-search backup`.

## CI e deploy por imagem

Um workflow por pasta, cada um só roda quando a sua pasta muda:

- `.github/workflows/web.yml` (`web/`): `svelte-check`, build e, na `main`, a imagem
  `ghcr.io/tamadeu/kobbo-search-web` e o webhook `DOKPLOY_WEB_WEBHOOK_URL`. Leva 1 a 2 minutos.
- `.github/workflows/backend.yml` (`backend/`): o descrito abaixo.

O do backend roda formatação, build do admin e `cargo test --release` em todo push e PR
(mudanças só em `.md` e `.env.example` não disparam). Na `main`, compila o binário ali mesmo,
com o cache do Rust (as dependências compiladas ficam guardadas entre execuções), e monta a imagem
com `Dockerfile.ci`, que só copia o binário pronto para um Debian trixie. Depois publica em
`ghcr.io/tamadeu/kobbo-search:latest` (e `:<sha>`) e chama o webhook do Dokploy. Trocar uma imagem
ou um texto leva poucos minutos; só mudanças em `Cargo.toml`/`Cargo.lock` recompilam as
dependências. O `Dockerfile` completo (compila tudo dentro do Docker) continua para builds sem o CI.

Para ligar no Dokploy (uma vez):

1. GitHub → Settings → Developer settings → Personal access token (classic) com
   `read:packages`.
2. Dokploy → Registry: adicione `ghcr.io` com seu usuário do GitHub e esse token.
3. Na aplicação: General → Provider **Docker**, imagem `ghcr.io/tamadeu/kobbo-search:latest`,
   registry o do passo 2. Volume, variáveis, domínio e Swarm Settings continuam iguais.
4. Deployments → copie a **Webhook URL** e salve no GitHub como secret
   `DOKPLOY_WEBHOOK_URL` (Settings → Secrets and variables → Actions).

Sem o secret, a imagem é publicada e o deploy fica manual (botão Deploy no Dokploy).

### Frontend (`web/`) no Dokploy

1. Nova **Application** → Provider **Docker**, imagem `ghcr.io/tamadeu/kobbo-search-web:latest`,
   mesmo registry do backend. Precisa estar na mesma rede do backend.
2. **Environment** (modelo em `web/.env.example`):
   - `BACKEND_URL=http://<nome interno do app do backend>:8080`
   - `ORIGIN=https://search.kobbo.com.br`
   - `ADDRESS_HEADER=X-Forwarded-For` e `XFF_DEPTH=1` (IP real do visitante, vindo do Traefik)
3. **Domínio**: `search.kobbo.com.br`, path `/`, porta **3000**.
4. No app do **backend**, troque o domínio atual por dois, no mesmo host e porta 8080: path
   **`/api`** e path **`/admin`**. O Traefik prefere a regra mais específica, então essas rotas
   vão para o backend e o resto para o frontend.
5. Deployments do app web → copie a Webhook URL e salve no GitHub como secret
   `DOKPLOY_WEB_WEBHOOK_URL`.

Sem roteamento por caminho (testes, um único domínio só para o frontend), `PROXY_BACKEND=true`
faz o próprio servidor do frontend repassar `/api` e `/admin` ao `BACKEND_URL`, inclusive o
streaming do resumo com IA.

## Deploy no Dokploy

**Healthcheck:** a imagem tem `HEALTHCHECK` (`kobbo-search healthcheck`, que chama `/healthz`
em `HTTP_ADDR`). O Swarm e o Traefik só mandam tráfego para o container novo quando ele
responde. Ao parar, o processo grava o índice e sai em menos de 10 s (o tempo que o Swarm
espera antes de matar); o último WARC é enviado na subida seguinte.

**Desempenho:** a página de busca roda num runtime próprio, separado do crawler. O trabalho
pesado de cada página roda fora das threads assíncronas, os embeddings rodam com prioridade
baixa, e depois de reiniciar o crawler sobe a concorrência aos poucos (máximo em 2 minutos).
Requisições acima de 2 s e travamentos acima de 1 s aparecem no log.


1. **Application** apontando para este repositório, build por `Dockerfile`.
2. **Volume**: monte um volume (ou bind mount) em **`/data`**. Sem isso, a fronteira e o índice somem a cada deploy.
3. **Environment**: copie o `.env.example` e preencha:
   - `S3_ACCESS_KEY` / `S3_SECRET_KEY`: crie no console do RustFS uma access key só para o crawler, com acesso apenas ao bucket `kobbo-search-warc`.
   - `S3_ENDPOINT` e `CLICKHOUSE_URL`: prefira o nome interno do serviço na rede do Swarm (ex: `http://armazenamento-clickhouse-5ibuz3:8123`). Assim o tráfego não passa pela internet.
4. **ClickHouse** (opcional): rode `sql/clickhouse.sql` uma vez.
5. **Domínio** (opcional): defina `HTTP_ADDR=0.0.0.0:8080` e aponte um domínio para a porta 8080. Para o admin, configure a Conta Kobbo (ver [Conta Kobbo](#conta-kobbo)).
6. Escale para **1 réplica**: o RocksDB e o índice aceitam um único processo escritor por volume.

O container trata `SIGTERM`: termina as requisições em andamento, fecha e envia o WARC, faz commit do índice e sai.

## Comportamento do crawler

**Conteúdo principal.** O texto indexado (busca, trechos, embeddings e detecção de duplicatas)
é só o conteúdo da página, sem menu, cabeçalho, rodapé, barras laterais, banners de cookie,
botões de compartilhar e listas de "leia também". A extração (`backend/src/parse.rs`) segue a
linha do Readability e do jusText: usa `<main>`/`<article>` quando a página declara, descarta
a moldura (por tag, `role` e nomes de classe) e fica com os blocos de texto corrido; se sobrar
quase nada (página só de links), vale o texto completo. Nas páginas de teste do Mozilla
Readability, a precisão foi de 60% para 94% com 97% do conteúdo mantido
(`RDB_DIR=<pasta> cargo test --release readability_corpus -- --ignored --nocapture`).
Páginas já indexadas mudam quando o crawler volta a elas.

O User-Agent aponta para **search.kobbo.com.br/bot**, página do `web/` que explica a donos de
site o que o KobboBot faz e como bloqueá-lo. Defina `BOT_CONTACT_EMAIL` no app web para mostrar
um contato. O `web/` também serve um `robots.txt` que tira as páginas de resultados do índice
de outros buscadores.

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
cd backend
cargo test
DATA_DIR=./data SEEDS=https://exemplo.com.br/ cargo run -- crawl

cd ../web
npm install
BACKEND_URL=http://127.0.0.1:8080 npm run dev   # /api e /admin vão para o backend local
```

Compilar o backend exige `clang`/`libclang`, `cmake` e `g++` (RocksDB e USearch). Sem
`backend/admin-ui/dist`, o `build.rs` cria uma página provisória para o admin; rode
`npm run build` em `backend/admin-ui/` para ter o app de verdade.

O frontend usa SvelteKit 3 (Svelte 5 com runes); o estilo em `web/src/app.css` é o mesmo da
página do backend.

## Próximos passos

- Sinônimos editáveis no admin (alimentados pelas buscas sem resultado)
- Renderização de páginas que só existem com JavaScript (fila com navegador headless)
- Busca de imagens e notícias (verticais)
- Separar crawler e API quando o volume crescer (índice replicado)
