mod clickhouse;
mod config;
mod crawler;
mod index;
mod parse;
mod robots;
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
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,html5ever=off,selectors=off".into()),
        )
        .with_target(false)
        .init();

    match Cli::parse().command {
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
            let (total, hits) = index::search(&storage.index_path(), &query, limit)?;
            println!(
                "{} resultados mostrados ({total} documentos no índice)\n",
                hits.len()
            );
            for (i, h) in hits.iter().enumerate() {
                println!(
                    "{:>2}. {}  [{:.2}]",
                    i + 1,
                    if h.title.is_empty() { &h.url } else { &h.title },
                    h.score
                );
                println!("    {}", h.url);
                if !h.description.is_empty() {
                    println!(
                        "    {}",
                        h.description.chars().take(160).collect::<String>()
                    );
                }
                println!();
            }
        }
        Command::Stats { storage } => {
            let store = store::Store::open(&storage.rocksdb_path())?;
            for (cf, n) in store.stats()? {
                println!("{cf:<10} ~{n}");
            }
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
