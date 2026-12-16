mod admin;
mod clickhouse;
mod config;
mod crawler;
mod index;
mod parse;
mod rank;
mod robots;
mod server;
mod simhash;
mod sitemap;
mod store;
mod urlnorm;
mod warc;

use anyhow::Result;
use clap::Parser;
use tracing::info;

use config::{Cli, Command};

#[tokio::main]
async fn main() -> Result<()> {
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
        // sem códigos de cor quando a saída não é um terminal (logs do Docker)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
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
        Command::Crawl(cfg) => {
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
                    added += store.enqueue_if_new(&u, 0)? as usize;
                }
            }
            println!("{added} de {} URLs adicionadas à fronteira", urls.len());
        }
        Command::Search {
            storage,
            query,
            limit,
        } => {
            let svc = index::SearchService::open(
                &storage.index_path(),
                rank::HostRanks::load(storage.hostrank_path()),
            )?;
            let r = svc.search(&query, 0, limit)?;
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
                    h.bm25,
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
        Command::Serve { storage, addr } => {
            let svc = index::SearchService::open(
                &storage.index_path(),
                rank::HostRanks::load(storage.hostrank_path()),
            )?;
            server::serve(&addr, std::sync::Arc::new(svc), None).await?;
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
        Command::Stats { storage } => {
            let store = store::Store::open(&storage.rocksdb_path())?;
            for (cf, n) in store.stats()? {
                println!("{cf:<10} ~{n}");
            }
            let (total, ready) = store.frontier_counts()?;
            println!(
                "\nfronteira: {total} URLs ({ready} prontas agora, {} agendadas)",
                total - ready
            );
        }
    }
    Ok(())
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
