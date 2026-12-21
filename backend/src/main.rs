mod accounts;
mod admin;
mod answer;
mod backup;
mod clickhouse;
mod commoncrawl;
mod config;
mod crawler;
mod embed;
mod entities;
mod eval;
mod index;
mod lang;
mod me_api;
mod mojeek;
mod monitor;
mod parse;
mod priority;
mod pubdate;
mod quality;
mod query;
mod rank;
mod ratelimit;
mod rerank;
mod robots;
mod s3;
mod server;
mod settings;
mod signals;
mod simhash;
mod sitemap;
mod store;
mod synonyms;
mod trap;
mod urlnorm;
mod userdata;
mod vectors;
mod vocab;
mod warc;

use anyhow::Result;
use clap::Parser;
use tracing::info;

/// Marca do serviço de importação, lida pelo `healthcheck` (sem HTTP para conferir).
const WORKER_MARK: &str = "/tmp/kobbo-search.worker";

use config::{Cli, Command};

/// Núcleos disponíveis para o processo (respeita o limite de CPU do container).
pub fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
}

/// Baixa a prioridade da thread atual (embeddings): cede a CPU para a busca e o crawler.
pub fn lower_priority() {
    #[cfg(target_os = "linux")]
    // SAFETY: setpriority na própria thread; só aumenta o "nice", o que não exige privilégio
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 10);
    }
}

/// Avisa no log quando o runtime fica travado (tarefas sem conseguir rodar por mais de 1 s).
pub fn spawn_stall_watch(name: &'static str) {
    tokio::spawn(async move {
        let tick = std::time::Duration::from_millis(250);
        let mut last_warn: Option<std::time::Instant> = None;
        loop {
            let t = std::time::Instant::now();
            tokio::time::sleep(tick).await;
            let lag = t.elapsed().saturating_sub(tick);
            if lag > std::time::Duration::from_secs(1)
                && last_warn.is_none_or(|w| w.elapsed() > std::time::Duration::from_secs(30))
            {
                tracing::warn!(
                    atraso_ms = lag.as_millis() as u64,
                    "{name}: execução travada"
                );
                last_warn = Some(std::time::Instant::now());
            }
        }
    });
}

fn main() -> Result<()> {
    // os embeddings (candle) usam o pool do rayon: um núcleo a menos que o total e prioridade
    // baixa, para não disputar CPU com a busca. Definido antes de qualquer thread existir.
    let embed_threads = cpu_count().saturating_sub(1).max(1);
    if std::env::var_os("RAYON_NUM_THREADS").is_none() {
        // SAFETY: ainda não há outras threads (o runtime é criado logo abaixo)
        unsafe { std::env::set_var("RAYON_NUM_THREADS", embed_threads.to_string()) };
    }
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(embed_threads)
        .thread_name(|i| format!("embed-{i}"))
        .start_handler(|_| lower_priority())
        .build_global();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main())
}

async fn async_main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            // html5ever/selectors avisam de HTML malformado o tempo todo ("foster
            // parenting not implemented"); ficam calados mesmo com RUST_LOG definido.
            {
                let base = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into());
                let mut f = base.clone();
                for quiet in ["html5ever", "selectors"] {
                    if !base.contains(quiet) {
                        f.push_str(&format!(",{quiet}=off"));
                    }
                }
                tracing_subscriber::EnvFilter::new(f)
            },
        )
        .with_target(false)
        // logs no stderr: o stdout fica livre para a saída dos comandos (search, backups…)
        .with_writer(std::io::stderr)
        // sem códigos de cor quando a saída não é um terminal (logs do Docker)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();

    let cli = Cli::parse();
    info!(versao = env!("CARGO_PKG_VERSION"), "kobbo-search");
    if let Err(e) = run(cli).await {
        // garante que o motivo apareça no log do container
        tracing::error!("falha fatal: {e:#}");
        std::process::exit(1);
    }
    Ok(())
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Healthcheck => {
            // usado pelo HEALTHCHECK do Docker: o Swarm/Traefik só mandam tráfego quando responde
            // o serviço de importação não tem HTTP: vale estar vivo
            if let Some(pid) = std::fs::read_to_string(WORKER_MARK)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                if std::path::Path::new(&format!("/proc/{pid}")).exists() {
                    return Ok(());
                }
            }
            let addr = std::env::var("HTTP_ADDR").unwrap_or_default();
            if addr.trim().is_empty() {
                return Ok(());
            }
            let port = addr.rsplit(':').next().unwrap_or("8080");
            let r = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(4))
                .no_proxy()
                .build()?
                .get(format!("http://127.0.0.1:{port}/healthz"))
                .send()
                .await?;
            if !r.status().is_success() {
                anyhow::bail!("healthz respondeu HTTP {}", r.status());
            }
        }
        Command::Crawl(cfg) => {
            restore_on_start(&cfg).await?;
            let crawler = crawler::Crawler::new(cfg)?;
            let stopper = crawler.clone();
            tokio::spawn(async move {
                shutdown_signal().await;
                info!("sinal de parada recebido");
                stopper.request_stop();
            });
            crawler.run().await?;
        }
        Command::Seed { storage, urls } => {
            let store = store::Store::open(&storage.rocksdb_path())?;
            let mut added = 0;
            for raw in &urls {
                if let Some(u) = urlnorm::parse_and_normalize(raw) {
                    added += store.enqueue_if_new(&u, 0, priority::TOP)? as usize;
                }
            }
            println!("{added} de {} URLs adicionadas à fronteira", urls.len());
        }
        Command::Search {
            storage,
            query,
            limit,
        } => {
            // CLI: só BM25 + correção (a semântica roda dentro do `crawl`)
            let svc = open_search(&storage)?;
            let r = svc.search(&query, 0, limit)?;
            if let Some(d) = &r.did_you_mean {
                println!("Você quis dizer: {d}?");
            }
            println!(
                "{} de {} resultados em {} ms\n",
                r.hits.len(),
                r.total,
                r.took_ms
            );
            for (i, h) in r.hits.iter().enumerate() {
                let title = if h.title.is_empty() { &h.url } else { &h.title };
                println!(
                    "{:>2}. {title}  [score {:.2} | bm25 {:.2} | hostrank {:.2}]",
                    i + 1,
                    h.score,
                    h.bm25.unwrap_or(0.0),
                    h.host_rank
                );
                println!("    {}", h.url);
                let snippet = h.snippet.replace("<b>", "").replace("</b>", "");
                if !snippet.is_empty() {
                    println!("    {snippet}");
                }
                println!();
            }
        }
        Command::Serve {
            storage,
            entities,
            addr,
            llm,
        } => {
            let svc = std::sync::Arc::new(open_search(&storage)?);
            let answer = answer::AnswerService::new(llm);
            let ents = entities::Entities::open(&storage.data_dir, entities);
            ents.spawn_background();
            spawn_stall_watch("servidor HTTP");
            server::serve(
                &addr,
                storage.data_dir.clone(),
                svc,
                None,
                clickhouse::ClickHouse::disabled(),
                answer,
                ents,
            )
            .await?;
        }
        Command::Entities {
            storage,
            entities,
            s3,
            cmd,
        } => {
            let ents = if matches!(cmd, config::EntitiesCmd::Worker) {
                entities::Entities::open_for_worker(&storage.data_dir, entities)
            } else {
                entities::Entities::open(&storage.data_dir, entities)
            };
            let store = s3::client(&s3).unwrap_or(None);
            if !matches!(cmd, config::EntitiesCmd::Lookup { .. }) && store.is_some() {
                ents.set_store(store);
            }
            match cmd {
                config::EntitiesCmd::Worker => {
                    info!("serviço de importação de entidades");
                    let _ = std::fs::write(WORKER_MARK, std::process::id().to_string());
                    ents.run_worker().await?;
                }
                config::EntitiesCmd::Import { source } => {
                    let src = source.unwrap_or_else(|| ents.status().source.unwrap_or_default());
                    let src = if src.is_empty() {
                        "https://dumps.wikimedia.org/wikidatawiki/entities/latest-all.json.gz"
                            .to_owned()
                    } else {
                        src
                    };
                    let e2 = ents.clone();
                    let n = tokio::task::spawn_blocking(move || e2.import_now(&src)).await??;
                    println!("{n} entidades importadas.");
                }
                config::EntitiesCmd::Lookup { query } => {
                    let db = ents
                        .db()
                        .ok_or_else(|| anyhow::anyhow!("base de entidades ainda não importada"))?;
                    let Some(norm) = entities::entity_query(&query) else {
                        println!("(busca com operadores: sem ficha)");
                        return Ok(());
                    };
                    for c in db.candidates(&norm).iter().take(5) {
                        let e = db.get(&c.id);
                        println!(
                            "{:<10} {:?} {:>4} wikis  {}",
                            c.id,
                            c.kind,
                            c.sitelinks,
                            e.map(|e| format!("{} — {}", e.label, e.desc))
                                .unwrap_or_default()
                        );
                    }
                    match db.link(&norm, None) {
                        Some(l) => {
                            println!(
                                "\nFicha: {} ({}) — {}",
                                l.entity.label, l.entity.id, l.entity.desc
                            );
                            println!("  tipo: {}", l.entity.kind().as_str());
                            for row in entities::rows(&db, &l.entity, 8) {
                                let txt: Vec<String> =
                                    row.parts.iter().map(|p| p.text.clone()).collect();
                                println!("  {}: {}", row.label, txt.join(row.sep));
                            }
                            for r in db.related(&l.entity, 4) {
                                println!("  veja também: {} — {}", r.label, r.desc);
                            }
                        }
                        None => println!("\nSem ficha para essa busca."),
                    }
                }
            }
        }
        Command::Rank {
            storage,
            clickhouse,
        } => {
            let http = reqwest::Client::new();
            let n =
                rank::compute_from_clickhouse(&clickhouse, &http, &storage.hostrank_path()).await?;
            println!(
                "HostRank calculado para {n} hosts em {}",
                storage.hostrank_path().display()
            );
        }
        Command::Backup {
            storage,
            s3,
            backup,
        } => {
            let store = s3::client(&s3)?.ok_or_else(|| anyhow::anyhow!("S3 não configurado"))?;
            let src = std::sync::Arc::new(OfflineSnapshot {
                storage: storage.clone(),
            });
            let r = backup::create(src, &storage, &store, backup.backup_keep).await?;
            println!(
                "backup {} — {} arquivos, {} MB em {} s",
                r.name,
                r.files,
                r.bytes / 1_048_576,
                r.secs
            );
        }
        Command::Backups { s3 } => {
            let store = s3::client(&s3)?.ok_or_else(|| anyhow::anyhow!("S3 não configurado"))?;
            for (name, m) in backup::list_backups(&store).await?.iter().rev() {
                match m {
                    Some(m) => println!(
                        "{name}  {:>8} MB  {} arquivos  v{}",
                        m.total_bytes / 1_048_576,
                        m.files.len(),
                        m.version
                    ),
                    None => println!("{name}  (incompleto)"),
                }
            }
        }
        Command::Restore {
            storage,
            s3,
            name,
            force,
        } => {
            let store = s3::client(&s3)?.ok_or_else(|| anyhow::anyhow!("S3 não configurado"))?;
            let m = backup::restore(&storage, &store, &name, force).await?;
            println!(
                "restaurado {} ({} arquivos) em {}",
                m.name,
                m.files.len(),
                storage.data_dir.display()
            );
        }
        Command::Stats { storage } => {
            let store = store::Store::open(&storage.rocksdb_path())?;
            for (cf, n) in store.stats()? {
                println!("{cf:<10} ~{n}");
            }
            let c = store.frontier_counts()?;
            println!(
                "\nfronteira: {} URLs ({} prontas agora, {} agendadas)",
                c.total,
                c.ready,
                c.total - c.ready
            );
            println!("por faixa de prioridade (0 = mais alta): {:?}", c.buckets);
        }
    }
    Ok(())
}

/// Backup com o crawler parado: abre o banco e o índice direto do disco.
struct OfflineSnapshot {
    storage: config::StorageConfig,
}

impl backup::Snapshot for OfflineSnapshot {
    fn snapshot_into(&self, dir: &std::path::Path) -> Result<()> {
        let st = &self.storage;
        store::Store::open(&st.rocksdb_path())?.checkpoint(&dir.join("rocksdb"))?;
        if st.index_path().join("meta.json").exists() {
            backup::copy_tantivy(&st.index_path(), &dir.join("index-v2"))?;
        }
        let vec_dir = st.vectors_path();
        if vec_dir.join("index.usearch").exists() {
            std::fs::create_dir_all(dir.join("vectors"))?;
            for f in ["index.usearch", "urls.log"] {
                if vec_dir.join(f).exists() {
                    std::fs::copy(vec_dir.join(f), dir.join("vectors").join(f))?;
                }
            }
        }
        for f in [
            "vocab.tsv",
            "hostrank.tsv",
            "pubdates.tsv",
            "quality.tsv",
            "langs.tsv",
            "synonyms.json",
            settings::FILE,
        ] {
            if st.data_dir.join(f).exists() {
                std::fs::copy(st.data_dir.join(f), dir.join(f))?;
            }
        }
        Ok(())
    }
}

/// RESTORE_ON_START / RESTORE_IF_EMPTY: restaura antes de abrir o banco.
async fn restore_on_start(cfg: &config::CrawlConfig) -> Result<()> {
    let b = &cfg.backup;
    let st = &cfg.storage;
    let wanted = b.restore_on_start.clone().filter(|s| !s.is_empty());
    let empty = !backup::has_data(st);
    if wanted.is_none() && !(b.restore_if_empty && empty) {
        return Ok(());
    }
    let Some(store) = s3::client(&cfg.s3)? else {
        tracing::warn!("restore pedido, mas o S3 não está configurado");
        return Ok(());
    };
    let which = wanted.clone().unwrap_or_else(|| "latest".into());
    // marcador: o mesmo RESTORE_ON_START não restaura de novo a cada restart
    let marker = st
        .data_dir
        .join(format!(".restored-{}", which.replace('/', "_")));
    if wanted.is_some() && marker.exists() {
        info!(
            backup = which,
            "restore já feito antes; ignorando RESTORE_ON_START"
        );
        return Ok(());
    }
    match backup::restore(st, &store, &which, true).await {
        Ok(m) => {
            if wanted.is_some() {
                let _ = std::fs::write(&marker, &m.name);
            }
            info!(backup = m.name, "dados restaurados antes de iniciar");
        }
        Err(e) if empty && wanted.is_none() => {
            info!("nenhum backup para restaurar no volume vazio: {e:#}")
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

fn open_search(storage: &config::StorageConfig) -> Result<index::SearchService> {
    index::SearchService::open(
        &storage.index_path(),
        rank::HostRanks::load(storage.hostrank_path()),
        std::sync::Arc::new(vocab::Vocab::load(storage.vocab_path())),
        std::sync::Arc::new(signals::Signals::default()),
        std::sync::Arc::new(std::sync::OnceLock::new()),
    )
    .map(|s| {
        s.with_dates(std::sync::Arc::new(pubdate::PubDates::load(
            storage.pubdates_path(),
        )))
        .with_synonyms(std::sync::Arc::new(synonyms::Synonyms::load(
            storage.synonyms_path(),
        )))
        .with_quality(std::sync::Arc::new(quality::QualityIndex::load(
            storage.quality_path(),
        )))
        .with_langs(std::sync::Arc::new(lang::LangIndex::load(
            storage.langs_path(),
        )))
    })
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
