//! Backup do `$DATA_DIR` no S3 (RustFS) e restauração.
//!
//! Layout no bucket:
//!   backups/<AAAAMMDDTHHMMSSZ>/rocksdb/...      checkpoint consistente do RocksDB
//!   backups/<nome>/index-v2/...                 segmentos do Tantivy (após commit)
//!   backups/<nome>/vectors/...                  índice HNSW + urls.log
//!   backups/<nome>/users/...                    histórico de quem entra com a Conta Kobbo
//!   backups/<nome>/vocab.tsv, hostrank.tsv, settings.json
//!   backups/<nome>/manifest.json                gravado por último: backup completo
//!
//! Um backup sem manifest está incompleto (interrompido) e é ignorado/limpo.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use tracing::{info, warn};

use crate::config::StorageConfig;
use crate::s3::{self, Store};

const PREFIX: &str = "backups";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    pub created_at: String,
    pub version: String,
    pub total_bytes: u64,
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupReport {
    pub name: String,
    pub files: usize,
    pub bytes: u64,
    pub secs: u64,
    pub removed_old: usize,
}

/// Fonte dos dados de um backup (implementado pelo crawler, que tem tudo aberto).
pub trait Snapshot {
    /// Escreve em `dir` uma cópia consistente de tudo, com os mesmos nomes do DATA_DIR.
    fn snapshot_into(&self, dir: &Path) -> Result<()>;
}

pub fn backup_name() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

/// Cria um backup completo e aplica a retenção (`keep` backups completos).
pub async fn create<S: Snapshot + Send + Sync + 'static>(
    src: std::sync::Arc<S>,
    storage: &StorageConfig,
    store: &Store,
    keep: usize,
) -> Result<BackupReport> {
    let started = Instant::now();
    let name = backup_name();
    // mesma partição do DATA_DIR: o checkpoint do RocksDB usa hardlinks (não ocupa espaço)
    let staging = storage.data_dir.join(format!("backup-tmp-{name}"));
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging)?;

    let result = async {
        let st = staging.clone();
        tokio::task::spawn_blocking(move || src.snapshot_into(&st)).await??;

        let files = walk(&staging)?;
        let mut manifest_files = Vec::with_capacity(files.len());
        let mut total = 0u64;
        for (rel, abs) in &files {
            let size = s3::upload_file(store, &format!("{PREFIX}/{name}/{rel}"), abs)
                .await
                .with_context(|| format!("enviando {rel}"))?;
            total += size;
            manifest_files.push(ManifestFile {
                path: rel.clone(),
                size,
            });
        }
        let manifest = Manifest {
            name: name.clone(),
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            version: env!("CARGO_PKG_VERSION").into(),
            total_bytes: total,
            files: manifest_files,
        };
        s3::put_bytes(
            store,
            &format!("{PREFIX}/{name}/manifest.json"),
            serde_json::to_vec_pretty(&manifest)?,
        )
        .await?;
        Ok::<_, anyhow::Error>((files.len(), total))
    }
    .await;
    let _ = std::fs::remove_dir_all(&staging);
    let (n, bytes) = result?;

    let removed_old = match prune(store, keep).await {
        Ok(r) => r,
        Err(e) => {
            warn!("retenção de backups: {e:#}");
            0
        }
    };
    let report = BackupReport {
        name,
        files: n,
        bytes,
        secs: started.elapsed().as_secs(),
        removed_old,
    };
    info!(
        nome = report.name,
        arquivos = n,
        mb = bytes / 1_048_576,
        segundos = report.secs,
        "backup concluído"
    );
    Ok(report)
}

/// (caminho relativo com "/", caminho absoluto) de todos os arquivos sob `dir`.
fn walk(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)? {
            let e = e?;
            let p = e.path();
            if e.file_type()?.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(dir)?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel, p));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Backups no bucket: nome → manifest (None = incompleto). Ordenado do mais antigo ao mais novo.
pub async fn list_backups(store: &Store) -> Result<BTreeMap<String, Option<Manifest>>> {
    let mut names: BTreeMap<String, bool> = BTreeMap::new();
    for o in s3::list(store, PREFIX).await? {
        let parts: Vec<&str> = o.location.as_ref().split('/').collect();
        if parts.len() >= 3 && parts[0] == PREFIX {
            let complete = parts[parts.len() - 1] == "manifest.json" && parts.len() == 3;
            *names.entry(parts[1].to_owned()).or_insert(false) |= complete;
        }
    }
    let mut out = BTreeMap::new();
    for (name, complete) in names {
        let m = if complete {
            let raw = s3::get_bytes(store, &format!("{PREFIX}/{name}/manifest.json")).await?;
            serde_json::from_slice(&raw).ok()
        } else {
            None
        };
        out.insert(name, m);
    }
    Ok(out)
}

/// Mantém os `keep` backups completos mais novos; apaga os mais antigos e os incompletos
/// que não são o mais recente (um backup em andamento ainda não tem manifest).
async fn prune(store: &Store, keep: usize) -> Result<usize> {
    let all = list_backups(store).await?;
    let newest = all.keys().next_back().cloned();
    let complete: Vec<&String> = all
        .iter()
        .filter(|(_, m)| m.is_some())
        .map(|(n, _)| n)
        .collect();
    let mut doomed: Vec<String> = complete
        .iter()
        .rev()
        .skip(keep.max(1))
        .map(|n| (*n).clone())
        .collect();
    doomed.extend(
        all.iter()
            .filter(|(n, m)| m.is_none() && Some(*n) != newest.as_ref())
            .map(|(n, _)| n.clone()),
    );
    for name in &doomed {
        let n = s3::delete_prefix(store, &format!("{PREFIX}/{name}/")).await?;
        info!(backup = name, objetos = n, "backup antigo removido");
    }
    Ok(doomed.len())
}

/// Pastas/arquivos do DATA_DIR que um restore substitui.
const RESTORED: [&str; 11] = [
    "rocksdb",
    crate::userdata::DIR,
    "index-v2",
    "vectors",
    "vocab.tsv",
    "hostrank.tsv",
    "pubdates.tsv",
    "quality.tsv",
    "langs.tsv",
    "synonyms.json",
    crate::settings::FILE,
];

pub fn has_data(storage: &StorageConfig) -> bool {
    storage.rocksdb_path().join("CURRENT").exists()
}

/// Restaura um backup (`which` = nome ou "latest") no DATA_DIR. Com dados existentes,
/// exige `force` e os move para `$DATA_DIR/pre-restore-<data>/`.
/// O crawler NÃO pode estar rodando com esse DATA_DIR.
pub async fn restore(
    storage: &StorageConfig,
    store: &Store,
    which: &str,
    force: bool,
) -> Result<Manifest> {
    let all = list_backups(store).await?;
    let manifest = if which == "latest" || which.is_empty() {
        all.values()
            .rev()
            .find_map(|m| m.clone())
            .context("nenhum backup completo no bucket")?
    } else {
        all.get(which)
            .cloned()
            .flatten()
            .with_context(|| format!("backup {which} não existe ou está incompleto"))?
    };

    let data = &storage.data_dir;
    std::fs::create_dir_all(data)?;
    if has_data(storage) {
        if !force {
            bail!(
                "{} já tem dados; use --force para movê-los para pre-restore-* antes de restaurar",
                data.display()
            );
        }
        let aside = data.join(format!("pre-restore-{}", backup_name()));
        std::fs::create_dir_all(&aside)?;
        for item in RESTORED {
            let p = data.join(item);
            if p.exists() {
                std::fs::rename(&p, aside.join(item))?;
            }
        }
        info!(pasta = %aside.display(), "dados atuais movidos antes do restore");
    }

    let started = Instant::now();
    let mut total = 0u64;
    for f in &manifest.files {
        anyhow::ensure!(
            !f.path.contains(".."),
            "caminho inválido no manifest: {}",
            f.path
        );
        let dest = data.join(&f.path);
        let got = s3::download_file(
            store,
            &format!("{PREFIX}/{}/{}", manifest.name, f.path),
            &dest,
        )
        .await?;
        anyhow::ensure!(
            got == f.size,
            "{}: baixados {got} bytes, esperados {}",
            f.path,
            f.size
        );
        total += got;
    }
    info!(
        backup = manifest.name,
        arquivos = manifest.files.len(),
        mb = total / 1_048_576,
        segundos = started.elapsed().as_secs(),
        "restore concluído"
    );
    Ok(manifest)
}

/// Copia o diretório do Tantivy de forma consistente: os arquivos citados pelo meta.json
/// lido antes da cópia precisam existir na cópia (um merge pode apagar segmentos durante).
pub fn copy_tantivy(src: &Path, dst: &Path) -> Result<()> {
    for attempt in 0..5 {
        if dst.exists() {
            std::fs::remove_dir_all(dst)?;
        }
        std::fs::create_dir_all(dst)?;
        let meta = std::fs::read_to_string(src.join("meta.json")).context("index sem meta.json")?;
        let segments: Vec<String> = serde_json::from_str::<serde_json::Value>(&meta)?["segments"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s["segment_id"].as_str().map(|id| id.replace('-', "")))
                    .collect()
            })
            .unwrap_or_default();
        let mut ok = true;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".lock") || !e.file_type()?.is_file() {
                continue;
            }
            let keep = name == "meta.json"
                || name == ".managed.json"
                || segments.iter().any(|s| name.starts_with(s.as_str()));
            if keep && std::fs::copy(e.path(), dst.join(&name)).is_err() {
                ok = false; // apagado durante a cópia
                break;
            }
        }
        std::fs::write(dst.join("meta.json"), &meta)?;
        let all_there = segments.iter().all(|s| {
            std::fs::read_dir(dst)
                .map(|d| {
                    d.flatten()
                        .any(|e| e.file_name().to_string_lossy().starts_with(s.as_str()))
                })
                .unwrap_or(false)
        });
        if ok && all_there {
            return Ok(());
        }
        warn!(
            tentativa = attempt + 1,
            "índice mudou durante a cópia; tentando de novo"
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    bail!("não foi possível copiar o índice de forma consistente")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_lists_relative_paths() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("rocksdb")).unwrap();
        std::fs::write(d.path().join("rocksdb/CURRENT"), "x").unwrap();
        std::fs::write(d.path().join("vocab.tsv"), "a\t1").unwrap();
        let w: Vec<String> = walk(d.path())
            .unwrap()
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert_eq!(w, vec!["rocksdb/CURRENT", "vocab.tsv"]);
    }

    #[test]
    fn tantivy_copy_is_searchable() {
        let src = tempfile::tempdir().unwrap();
        let ix = crate::index::Indexer::open(src.path()).unwrap();
        ix.upsert(&crate::index::IndexDoc {
            url: "https://a.com.br/",
            host: "a.com.br",
            title: "Backup de teste",
            description: "",
            body: "conteúdo copiado",
            lang: "",
            fetched_at: 0,
        })
        .unwrap();
        ix.commit().unwrap();
        let dst = tempfile::tempdir().unwrap();
        copy_tantivy(src.path(), &dst.path().join("idx")).unwrap();
        let ix2 = crate::index::Indexer::open(&dst.path().join("idx"));
        assert!(ix2.is_ok(), "cópia abre como índice");
    }
}
