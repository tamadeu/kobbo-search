//! Ajustes feitos pelo admin que valem sem redeploy, em `$DATA_DIR/settings.json`.
//! Entra no backup junto com o resto do DATA_DIR. Valor ausente = vale a variável de ambiente.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_min_sim: Option<f32>,
    /// reranker ligado/desligado pelo admin
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerank: Option<bool>,
}

pub const FILE: &str = "settings.json";

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

pub fn load(data_dir: &Path) -> Settings {
    std::fs::read_to_string(path(data_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Grava de forma atômica (arquivo temporário + rename).
pub fn save(data_dir: &Path, s: &Settings) -> anyhow::Result<()> {
    let p = path(data_dir);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_missing_file() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load(d.path()), Settings::default());
        let s = Settings {
            semantic_min_sim: Some(0.83),
            rerank: Some(false),
        };
        save(d.path(), &s).unwrap();
        assert_eq!(load(d.path()), s);
    }
}
