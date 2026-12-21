//! Dados de quem entra com a Conta Kobbo: por enquanto, o histórico de buscas.
//!
//! Fica num RocksDB próprio em `$DATA_DIR/users`, separado do índice e dos logs anônimos do
//! ClickHouse: a chave é o `sub` da Conta Kobbo e nada daqui alimenta o ranking. Entra no
//! backup junto com o resto (ver `snapshot_into` do crawler).

use anyhow::Result;
use rocksdb::{DB, Options};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// Buscas guardadas por pessoa (as mais antigas saem).
pub const MAX_HISTORY: usize = 100;
/// Tamanho máximo de uma busca guardada, em caracteres.
pub const MAX_QUERY_CHARS: usize = 300;
pub const DIR: &str = "users";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Recent {
    pub q: String,
    /// Unix em milissegundos
    pub t: i64,
}

pub struct UserData {
    db: DB,
    /// Serializa leitura-alteração-escrita do mesmo histórico.
    write: Mutex<()>,
}

static GLOBAL: OnceLock<Arc<UserData>> = OnceLock::new();

/// A instância aberta pelo servidor (o backup do crawler copia daqui).
pub fn global() -> Option<Arc<UserData>> {
    GLOBAL.get().cloned()
}

impl UserData {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>> {
        if let Some(g) = GLOBAL.get() {
            return Ok(g.clone());
        }
        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.set_keep_log_file_num(3);
        let db = DB::open(&opts, data_dir.join(DIR))?;
        let me = Arc::new(Self {
            db,
            write: Mutex::new(()),
        });
        Ok(GLOBAL.get_or_init(|| me).clone())
    }

    fn key(sub: &str) -> Vec<u8> {
        format!("history:{sub}").into_bytes()
    }

    pub fn history(&self, sub: &str) -> Result<Vec<Recent>> {
        Ok(match self.db.get(Self::key(sub))? {
            Some(v) => serde_json::from_slice(&v).unwrap_or_default(),
            None => Vec::new(),
        })
    }

    fn save(&self, sub: &str, list: &[Recent]) -> Result<()> {
        if list.is_empty() {
            self.db.delete(Self::key(sub))?;
        } else {
            self.db.put(Self::key(sub), serde_json::to_vec(list)?)?;
        }
        Ok(())
    }

    /// Junta buscas (de agora ou trazidas de um aparelho): a mais recente de cada busca fica,
    /// em ordem do mais novo para o mais velho.
    pub fn merge(&self, sub: &str, items: Vec<Recent>) -> Result<Vec<Recent>> {
        let _g = self.write.lock().unwrap();
        let list = merge_lists(self.history(sub)?, items);
        self.save(sub, &list)?;
        Ok(list)
    }

    pub fn remove(&self, sub: &str, q: &str) -> Result<Vec<Recent>> {
        let _g = self.write.lock().unwrap();
        let n = norm(q);
        let list: Vec<Recent> = self
            .history(sub)?
            .into_iter()
            .filter(|r| norm(&r.q) != n)
            .collect();
        self.save(sub, &list)?;
        Ok(list)
    }

    pub fn clear(&self, sub: &str) -> Result<()> {
        let _g = self.write.lock().unwrap();
        self.db.delete(Self::key(sub))?;
        Ok(())
    }

    /// Cópia consistente para o backup.
    pub fn checkpoint(&self, dest: &Path) -> Result<()> {
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        rocksdb::checkpoint::Checkpoint::new(&self.db)?.create_checkpoint(dest)?;
        Ok(())
    }
}

pub fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Limpa uma busca vinda do cliente; None se vazia.
pub fn clean(q: &str) -> Option<String> {
    let q = q.split_whitespace().collect::<Vec<_>>().join(" ");
    let q: String = q.chars().take(MAX_QUERY_CHARS).collect();
    (!q.is_empty()).then_some(q)
}

fn merge_lists(current: Vec<Recent>, incoming: Vec<Recent>) -> Vec<Recent> {
    let now = chrono::Utc::now().timestamp_millis();
    let mut all: Vec<Recent> = incoming
        .into_iter()
        .filter_map(|r| {
            Some(Recent {
                q: clean(&r.q)?,
                // datas no futuro (relógio errado do aparelho) viram "agora"
                t: r.t.clamp(0, now),
            })
        })
        .chain(current)
        .collect();
    all.sort_by(|a, b| b.t.cmp(&a.t));
    let mut seen = std::collections::HashSet::new();
    all.retain(|r| seen.insert(norm(&r.q)));
    all.truncate(MAX_HISTORY);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(q: &str, t: i64) -> Recent {
        Recent { q: q.into(), t }
    }

    #[test]
    fn merge_keeps_newest_and_dedupes() {
        let cur = vec![r("Clima SP", 300), r("receita bolo", 100)];
        let got = merge_lists(
            cur,
            vec![r("  clima   sp ", 400), r("", 500), r("rust", 200)],
        );
        assert_eq!(
            got,
            vec![r("clima sp", 400), r("rust", 200), r("receita bolo", 100)]
        );
    }

    #[test]
    fn merge_caps_size_and_future_dates() {
        let many: Vec<Recent> = (0..150).map(|i| r(&format!("q{i}"), i)).collect();
        let got = merge_lists(vec![], many);
        assert_eq!(got.len(), MAX_HISTORY);
        assert_eq!(got[0].q, "q149");
        let fut = merge_lists(vec![], vec![r("x", i64::MAX)]);
        assert!(fut[0].t <= chrono::Utc::now().timestamp_millis());
    }

    #[test]
    fn store_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = Options::default();
        opts.create_if_missing(true);
        let u = UserData {
            db: DB::open(&opts, dir.path().join(DIR)).unwrap(),
            write: Mutex::new(()),
        };
        u.merge("a", vec![r("um", 1), r("dois", 2)]).unwrap();
        u.merge("b", vec![r("outro", 1)]).unwrap();
        assert_eq!(u.history("a").unwrap().len(), 2);
        assert_eq!(u.remove("a", "DOIS").unwrap(), vec![r("um", 1)]);
        u.clear("a").unwrap();
        assert!(u.history("a").unwrap().is_empty());
        assert_eq!(u.history("b").unwrap(), vec![r("outro", 1)]);
        let cp = dir.path().join("cp");
        u.checkpoint(&cp).unwrap();
        assert!(cp.join("CURRENT").exists());
    }
}
