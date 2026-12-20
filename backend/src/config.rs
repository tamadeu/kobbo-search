use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "kobbo-search",
    version,
    about = "Kobbo Search — crawler e indexador"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Roda o crawler (fetch → WARC → índice)
    Crawl(CrawlConfig),
    /// Adiciona URLs semente na fronteira
    Seed {
        #[command(flatten)]
        storage: StorageConfig,
        /// URLs iniciais
        #[arg(required = true)]
        urls: Vec<String>,
    },
    /// Busca no índice local (para validar o ranking)
    Search {
        #[command(flatten)]
        storage: StorageConfig,
        /// Termos da busca
        query: String,
        #[arg(short, long, default_value_t = 10)]
        limit: usize,
    },
    /// Sobe só a API/página de busca (lendo o índice em DATA_DIR)
    Serve {
        #[command(flatten)]
        storage: StorageConfig,
        #[command(flatten)]
        entities: EntitiesConfig,
        #[command(flatten)]
        llm: LlmConfig,
        #[arg(long, env = "HTTP_ADDR", default_value = "0.0.0.0:8080")]
        addr: String,
    },
    /// Calcula o PageRank por host a partir da tabela `links` do ClickHouse
    Rank {
        #[command(flatten)]
        storage: StorageConfig,
        #[command(flatten)]
        clickhouse: ClickHouseConfig,
    },
    /// Faz um backup do DATA_DIR no S3 agora (com o crawler PARADO; com ele rodando, use o admin)
    Backup {
        #[command(flatten)]
        storage: StorageConfig,
        #[command(flatten)]
        s3: S3Config,
        #[command(flatten)]
        backup: BackupConfig,
    },
    /// Lista os backups no S3
    Backups {
        #[command(flatten)]
        s3: S3Config,
    },
    /// Restaura um backup do S3 no DATA_DIR (com o crawler PARADO)
    Restore {
        #[command(flatten)]
        storage: StorageConfig,
        #[command(flatten)]
        s3: S3Config,
        /// Nome do backup (ex: 20261217T013000Z) ou "latest"
        #[arg(default_value = "latest")]
        name: String,
        /// Move os dados atuais para pre-restore-* em vez de recusar
        #[arg(long)]
        force: bool,
    },
    /// Painel de entidades (Wikidata + Wikipedia): importar a base e testar o reconhecimento
    Entities {
        #[command(flatten)]
        storage: StorageConfig,
        #[command(flatten)]
        entities: EntitiesConfig,
        #[command(flatten)]
        s3: S3Config,
        #[command(subcommand)]
        cmd: EntitiesCmd,
    },
    /// Confere se a busca está respondendo (HEALTHCHECK do Docker; usa HTTP_ADDR)
    Healthcheck,
    /// Mostra contadores do estado do crawler
    Stats {
        #[command(flatten)]
        storage: StorageConfig,
    },
}

#[derive(Subcommand, Debug)]
pub enum EntitiesCmd {
    /// Importa o dump do Wikidata (URL ou arquivo .json/.json.gz) uma vez. Pode levar horas.
    Import {
        /// Padrão: ENTITIES_DUMP_URL
        source: Option<String>,
    },
    /// Serviço de importação, separado da busca: sem base, restaura do S3 ou importa;
    /// depois reimporta a cada ENTITIES_REFRESH_DAYS. Use como um app próprio no Dokploy
    /// com o mesmo volume, para os deploys da busca não interromperem a importação.
    Worker,
    /// Mostra a ficha que uma busca mostraria
    Lookup { query: String },
}

/// Painel de entidades (coluna da direita): base do Wikidata e resumos da Wikipedia.
#[derive(Args, Debug, Clone)]
pub struct EntitiesConfig {
    /// Dump do Wikidata lido em fluxo (~140 GB comprimido; nada é salvo além da base filtrada)
    #[arg(
        long,
        env = "ENTITIES_DUMP_URL",
        default_value = "https://dumps.wikimedia.org/wikidatawiki/entities/latest-all.json.gz"
    )]
    pub dump_url: String,
    /// API do Wikidata, para nomes de entidades citadas que não têm ficha própria ("" = não busca)
    #[arg(
        long,
        env = "WIKIDATA_API",
        default_value = "https://www.wikidata.org/w/api.php"
    )]
    pub wikidata_api: String,
    /// API da Wikipedia em português, para o parágrafo de abertura
    #[arg(
        long,
        env = "WIKIPEDIA_API",
        default_value = "https://pt.wikipedia.org/w/api.php"
    )]
    pub wikipedia_api: String,
    /// API do Wikimedia Commons, para a imagem da ficha e o crédito ("" = sem imagens)
    #[arg(
        long,
        env = "COMMONS_API",
        default_value = "https://commons.wikimedia.org/w/api.php"
    )]
    pub commons_api: String,
    /// Reimporta a base a cada N dias (0 = só quando pedir no admin ou na CLI)
    #[arg(long, env = "ENTITIES_REFRESH_DAYS", default_value_t = 0.0)]
    pub refresh_days: f64,
    /// User-Agent nas chamadas à Wikimedia (a política deles pede um contato)
    #[arg(
        long = "entities-user-agent",
        id = "entities_user_agent",
        env = "ENTITIES_USER_AGENT",
        default_value = "KobboSearch/0.1 (+https://search.kobbo.com.br/bot)"
    )]
    pub user_agent: String,
}

#[derive(Args, Debug, Clone)]
pub struct StorageConfig {
    /// Diretório persistente (monte um volume aqui no Dokploy)
    #[arg(long, env = "DATA_DIR", default_value = "/data")]
    pub data_dir: PathBuf,
}

impl StorageConfig {
    pub fn rocksdb_path(&self) -> PathBuf {
        self.data_dir.join("rocksdb")
    }
    pub fn index_path(&self) -> PathBuf {
        // v2: corpo armazenado para snippets
        self.data_dir.join("index-v2")
    }
    pub fn vectors_path(&self) -> PathBuf {
        self.data_dir.join("vectors")
    }
    pub fn models_path(&self) -> PathBuf {
        self.data_dir.join("models")
    }
    pub fn vocab_path(&self) -> PathBuf {
        self.data_dir.join("vocab.tsv")
    }
    pub fn hostrank_path(&self) -> PathBuf {
        self.data_dir.join("hostrank.tsv")
    }
    pub fn pubdates_path(&self) -> PathBuf {
        self.data_dir.join("pubdates.tsv")
    }
    pub fn quality_path(&self) -> PathBuf {
        self.data_dir.join("quality.tsv")
    }
    pub fn langs_path(&self) -> PathBuf {
        self.data_dir.join("langs.tsv")
    }
    pub fn synonyms_path(&self) -> PathBuf {
        self.data_dir.join("synonyms.json")
    }
    pub fn warc_path(&self) -> PathBuf {
        self.data_dir.join("warc")
    }
}

#[derive(Args, Debug, Clone)]
pub struct CrawlConfig {
    #[command(flatten)]
    pub storage: StorageConfig,

    /// URLs semente separadas por vírgula (usadas só se a fronteira estiver vazia)
    #[arg(long, env = "SEEDS", value_delimiter = ',')]
    pub seeds: Vec<String>,

    #[arg(
        long,
        env = "USER_AGENT",
        default_value = "KobboBot/0.1 (+https://search.kobbo.com.br/bot)"
    )]
    pub user_agent: String,

    /// Token usado para casar regras do robots.txt
    #[arg(long, env = "ROBOTS_AGENT", default_value = "KobboBot")]
    pub robots_agent: String,

    /// Requisições simultâneas no total
    #[arg(long, env = "MAX_CONCURRENCY", default_value_t = 64)]
    pub max_concurrency: usize,

    /// Intervalo mínimo entre requisições ao mesmo host (ms)
    #[arg(long, env = "PER_HOST_DELAY_MS", default_value_t = 2000)]
    pub per_host_delay_ms: u64,

    /// Profundidade máxima a partir das sementes
    #[arg(long, env = "MAX_DEPTH", default_value_t = 6)]
    pub max_depth: u8,

    /// Sufixos de host permitidos, ex: ".br,.com.br". Vazio = qualquer host
    #[arg(long, env = "ALLOWED_HOST_SUFFIXES", value_delimiter = ',')]
    pub allowed_host_suffixes: Vec<String>,

    /// Tamanho máximo do corpo baixado (bytes)
    #[arg(long, env = "MAX_BODY_BYTES", default_value_t = 5 * 1024 * 1024)]
    pub max_body_bytes: usize,

    /// Timeout por requisição (s)
    #[arg(long, env = "REQUEST_TIMEOUT_SECS", default_value_t = 20)]
    pub request_timeout_secs: u64,

    /// Tamanho em que o arquivo WARC é rotacionado e enviado ao S3 (bytes)
    #[arg(long, env = "WARC_ROTATE_BYTES", default_value_t = 256 * 1024 * 1024)]
    pub warc_rotate_bytes: u64,

    /// Commit do índice Tantivy a cada N segundos
    #[arg(long, env = "INDEX_COMMIT_SECS", default_value_t = 30)]
    pub index_commit_secs: u64,

    /// Se definido, sobe a API/página de busca no mesmo processo, ex: 0.0.0.0:8080
    #[arg(long, env = "HTTP_ADDR")]
    pub http_addr: Option<String>,

    /// Recalcula o PageRank por host a cada N segundos (requer ClickHouse; 0 = desliga)
    #[arg(long, env = "RANK_EVERY_SECS", default_value_t = 6 * 3600)]
    pub rank_every_secs: u64,

    /// Intervalo inicial de recrawl de uma página (dias; 0 = sem recrawl)
    #[arg(long, env = "RECRAWL_DAYS", default_value_t = 7.0)]
    pub recrawl_days: f64,
    #[arg(long, env = "RECRAWL_MIN_DAYS", default_value_t = 1.0)]
    pub recrawl_min_days: f64,
    #[arg(long, env = "RECRAWL_MAX_DAYS", default_value_t = 60.0)]
    pub recrawl_max_days: f64,

    /// Ler sitemaps declarados no robots.txt
    #[arg(long, env = "FOLLOW_SITEMAPS", default_value_t = true, action = clap::ArgAction::Set)]
    pub follow_sitemaps: bool,

    /// Máximo de URLs aceitas dos sitemaps de um host
    #[arg(long, env = "SITEMAP_MAX_URLS", default_value_t = 50_000)]
    pub sitemap_max_urls: usize,

    /// URLs que um site sem HostRank pode pôr na fila; sites com rank ganham mais (0 = sem limite)
    #[arg(long, env = "HOST_BUDGET", default_value_t = 20_000)]
    pub host_budget: u64,

    /// Variações de parâmetros (?…) do mesmo caminho num site (0 = sem limite)
    #[arg(long, env = "QUERY_VARIANTS_MAX", default_value_t = 100)]
    pub query_variants_max: u32,

    /// Subdomínios diferentes por domínio, contra DNS curinga (0 = sem limite)
    #[arg(long, env = "MAX_SUBDOMAINS", default_value_t = 300)]
    pub max_subdomains: u32,

    /// Sufixos aceitos na semente pelo Common Crawl
    #[arg(
        long,
        env = "COMMONCRAWL_SUFFIXES",
        value_delimiter = ',',
        default_value = ".br"
    )]
    pub commoncrawl_suffixes: Vec<String>,

    /// Para depois de N páginas (0 = sem limite)
    #[arg(long, env = "MAX_PAGES", default_value_t = 0)]
    pub max_pages: u64,

    #[command(flatten)]
    pub s3: S3Config,

    #[command(flatten)]
    pub semantic: SemanticConfig,

    #[command(flatten)]
    pub backup: BackupConfig,

    #[command(flatten)]
    pub llm: LlmConfig,

    #[command(flatten)]
    pub clickhouse: ClickHouseConfig,

    #[command(flatten)]
    pub entities: EntitiesConfig,
}

#[derive(Args, Debug, Clone)]
pub struct S3Config {
    /// Endpoint S3 (RustFS). Vazio = WARCs ficam só no disco local
    #[arg(long, env = "S3_ENDPOINT")]
    pub s3_endpoint: Option<String>,
    #[arg(long, env = "S3_BUCKET", default_value = "kobbo-search-warc")]
    pub s3_bucket: String,
    #[arg(long, env = "S3_REGION", default_value = "us-east-1")]
    pub s3_region: String,
    #[arg(long, env = "S3_ACCESS_KEY", hide_env_values = true)]
    pub s3_access_key: Option<String>,
    #[arg(long, env = "S3_SECRET_KEY", hide_env_values = true)]
    pub s3_secret_key: Option<String>,
}

#[derive(Args, Debug, Clone)]
pub struct ClickHouseConfig {
    /// URL HTTP do ClickHouse, ex: http://clickhouse:8123. Vazio = sem logs
    #[arg(long, env = "CLICKHOUSE_URL")]
    pub clickhouse_url: Option<String>,
    #[arg(long, env = "CLICKHOUSE_USER", default_value = "default")]
    pub clickhouse_user: String,
    #[arg(
        long,
        env = "CLICKHOUSE_PASSWORD",
        hide_env_values = true,
        default_value = ""
    )]
    pub clickhouse_password: String,
    #[arg(long, env = "CLICKHOUSE_DATABASE", default_value = "kobbo_search")]
    pub clickhouse_database: String,
}

#[derive(Args, Debug, Clone)]
pub struct SemanticConfig {
    /// Busca semântica (embeddings locais). Desligue com SEMANTIC=false
    #[arg(long, env = "SEMANTIC", default_value_t = true, action = clap::ArgAction::Set)]
    pub semantic: bool,
    /// Modelo de embeddings (formato BERT/e5 do Hugging Face)
    #[arg(
        long,
        env = "EMBED_MODEL",
        default_value = "intfloat/multilingual-e5-small"
    )]
    pub embed_model: String,
    /// De onde baixar os arquivos do modelo (padrão: Hugging Face)
    #[arg(long, env = "EMBED_MODEL_URL")]
    pub embed_model_url: Option<String>,
    /// Tokens por documento no embedding (mais = mais lento)
    #[arg(long, env = "EMBED_MAX_TOKENS", default_value_t = 256)]
    pub embed_max_tokens: usize,
    /// Páginas por lote de embedding
    #[arg(long, env = "EMBED_BATCH", default_value_t = 8)]
    pub embed_batch: usize,
    /// Trechos por página com vetor próprio (a semântica lê a página inteira até este
    /// limite; cada trecho custa um embedding)
    #[arg(long, env = "EMBED_MAX_CHUNKS", default_value_t = 4)]
    pub embed_max_chunks: usize,
    /// Similaridade mínima (cosseno) para um resultado semântico entrar
    #[arg(long, env = "SEMANTIC_MIN_SIM", default_value_t = 0.85)]
    pub semantic_min_sim: f32,
    /// Reranker (cross-encoder) reordenando o topo. Desligue com RERANK=false
    #[arg(long, env = "RERANK", default_value_t = true, action = clap::ArgAction::Set)]
    pub rerank: bool,
    /// Modelo do reranker (XLM-RoBERTa com uma saída, formato Hugging Face)
    #[arg(
        long,
        env = "RERANK_MODEL",
        default_value = "unicamp-dl/mMiniLM-L6-v2-pt-v2"
    )]
    pub rerank_model: String,
    /// De onde baixar os arquivos do reranker (padrão: Hugging Face)
    #[arg(long, env = "RERANK_MODEL_URL")]
    pub rerank_model_url: Option<String>,
    /// Quantos resultados do topo o reranker reordena (cada um custa uma passada do modelo)
    #[arg(long, env = "RERANK_TOP", default_value_t = 10)]
    pub rerank_top: usize,
    /// Tokens por par busca + página no reranker
    #[arg(long, env = "RERANK_MAX_TOKENS", default_value_t = 128)]
    pub rerank_max_tokens: usize,
    /// Peso da ordem do reranker contra a ordem original (0 = desligado, 1 = igual)
    #[arg(long, env = "RERANK_WEIGHT", default_value_t = 1.0)]
    pub rerank_weight: f32,
}

impl SemanticConfig {
    pub fn model_url(&self) -> String {
        self.embed_model_url
            .clone()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| format!("https://huggingface.co/{}/resolve/main", self.embed_model))
    }
    pub fn model_dir_name(&self) -> String {
        self.embed_model.replace('/', "__")
    }
    pub fn rerank_url(&self) -> String {
        self.rerank_model_url
            .clone()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| format!("https://huggingface.co/{}/resolve/main", self.rerank_model))
    }
    pub fn rerank_dir_name(&self) -> String {
        self.rerank_model.replace('/', "__")
    }
}

#[derive(Args, Debug, Clone)]
pub struct LlmConfig {
    /// API compatível com OpenAI, ex: https://api.openai.com/v1 (vazio = resposta com IA desligada)
    #[arg(long, env = "LLM_API_URL")]
    pub llm_api_url: Option<String>,
    #[arg(long, env = "LLM_API_KEY", hide_env_values = true)]
    pub llm_api_key: Option<String>,
    #[arg(long, env = "LLM_MODEL", default_value = "gpt-4o-mini")]
    pub llm_model: String,
    /// Limite de tokens da resposta. Modelos com raciocínio ("thinking") gastam parte
    /// disso pensando antes de escrever; com pouco, a resposta sai vazia.
    #[arg(long, env = "LLM_MAX_TOKENS", default_value_t = 2000)]
    pub llm_max_tokens: u32,
    /// Respostas geradas ao mesmo tempo
    #[arg(long, env = "LLM_MAX_CONCURRENT", default_value_t = 3)]
    pub llm_max_concurrent: usize,
    /// Respostas por IP por hora (as que vêm do cache não contam)
    #[arg(long, env = "LLM_RATE_PER_HOUR", default_value_t = 30)]
    pub llm_rate_per_hour: u32,
}

impl LlmConfig {
    pub fn enabled(&self) -> bool {
        self.llm_api_url.as_deref().is_some_and(|u| !u.is_empty())
    }
}

#[derive(Args, Debug, Clone)]
pub struct BackupConfig {
    /// Backup automático no S3 a cada N horas (0 = desliga). Requer S3_ENDPOINT
    #[arg(long, env = "BACKUP_EVERY_HOURS", default_value_t = 24)]
    pub backup_every_hours: u64,
    /// Quantos backups completos manter no bucket
    #[arg(long, env = "BACKUP_KEEP", default_value_t = 7)]
    pub backup_keep: usize,
    /// Restaura um backup ao iniciar ("latest" ou um nome). Roda uma vez por backup:
    /// os dados atuais vão para pre-restore-* e um marcador evita repetir no próximo start
    #[arg(long, env = "RESTORE_ON_START")]
    pub restore_on_start: Option<String>,
    /// Com o DATA_DIR vazio (volume novo), restaura o último backup automaticamente
    #[arg(long, env = "RESTORE_IF_EMPTY", default_value_t = false, action = clap::ArgAction::Set)]
    pub restore_if_empty: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// Pega opções com nomes repetidos entre configurações combinadas (flatten),
    /// que só quebram ao subir o binário.
    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
        for args in [
            vec!["kobbo-search", "crawl"],
            vec!["kobbo-search", "serve"],
            vec!["kobbo-search", "entities", "lookup", "x"],
            vec!["kobbo-search", "entities", "worker"],
        ] {
            Cli::try_parse_from(args.clone()).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        }
    }
}
