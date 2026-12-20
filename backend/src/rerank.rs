//! Reranker: um cross-encoder lê a busca e cada um dos primeiros resultados juntos e dá uma
//! nota de relevância. Mais caro que BM25 e embeddings (uma passada do modelo por resultado),
//! por isso só reordena o topo e nunca espera: se outro reranqueamento está rodando, a busca
//! sai com a ordem normal.
//!
//! Modelo padrão: `cross-encoder/mmarco-mMiniLMv2-L12-H384-v1` (multilíngue, treinado no
//! mMARCO, que inclui português; mesmo tamanho do e5-small).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result};
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::xlm_roberta::{Config, XLMRobertaForSequenceClassification};
use tokenizers::{PaddingStrategy, Tokenizer, TruncationParams, TruncationStrategy};

/// Notas guardadas (busca + URL), para a página 2 e buscas repetidas não pagarem de novo.
const CACHE_MAX: usize = 20_000;

pub static RUNS: AtomicU64 = AtomicU64::new(0);
pub static SKIPPED_BUSY: AtomicU64 = AtomicU64::new(0);
pub static MS_TOTAL: AtomicU64 = AtomicU64::new(0);
pub static PAIRS_SCORED: AtomicU64 = AtomicU64::new(0);

pub struct Reranker {
    model: XLMRobertaForSequenceClassification,
    tokenizer: Tokenizer,
    device: Device,
    /// quantos resultados do topo reordenar
    pub top: usize,
    /// peso da ordem do modelo na fusão com a ordem original
    pub weight: f32,
    busy: Mutex<()>,
    cache: Mutex<HashMap<u64, f32>>,
    enabled: AtomicBool,
}

/// Baixa o que faltar do modelo: pesos em safetensors ou, se o repositório só tiver o formato
/// do PyTorch, `pytorch_model.bin` (lido sem executar nada do arquivo).
pub async fn ensure_model(dir: &Path, base_url: &str) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for f in ["config.json", "tokenizer.json"] {
        if !crate::embed::fetch_file(dir, base_url, f).await? {
            anyhow::bail!("{f} não existe em {base_url}");
        }
    }
    if dir.join("pytorch_model.bin").exists()
        || crate::embed::fetch_file(dir, base_url, "model.safetensors").await?
        || crate::embed::fetch_file(dir, base_url, "pytorch_model.bin").await?
    {
        return Ok(());
    }
    anyhow::bail!("sem pesos (model.safetensors ou pytorch_model.bin) em {base_url}")
}

fn pair_key(query: &str, url: &str) -> u64 {
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    h.update(query.as_bytes());
    h.update(&[0]);
    h.update(url.as_bytes());
    h.digest()
}

impl Reranker {
    pub fn load(dir: &Path, max_tokens: usize, top: usize, weight: f32) -> Result<Self> {
        let device = Device::Cpu;
        let config: Config =
            serde_json::from_str(&std::fs::read_to_string(dir.join("config.json"))?)
                .context("lendo config.json do reranker")?;
        let max_tokens = max_tokens.min(config.max_position_embeddings - 2).max(16);
        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| anyhow::anyhow!("tokenizer.json: {e}"))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: max_tokens,
                // a busca é curta: corta sempre o texto da página
                strategy: TruncationStrategy::OnlySecond,
                ..Default::default()
            }))
            .map_err(|e| anyhow::anyhow!("truncation: {e}"))?;
        let mut pad = tokenizer.get_padding().cloned().unwrap_or_default();
        pad.strategy = PaddingStrategy::BatchLongest;
        pad.pad_id = config.pad_token_id;
        tokenizer.with_padding(Some(pad));
        let st = dir.join("model.safetensors");
        let vb = if st.exists() {
            // SAFETY: o arquivo é nosso e não muda enquanto o processo roda.
            unsafe { VarBuilder::from_mmaped_safetensors(&[st], DType::F32, &device)? }
        } else {
            VarBuilder::from_pth(dir.join("pytorch_model.bin"), DType::F32, &device)?
        };
        let model = XLMRobertaForSequenceClassification::new(1, &config, vb)
            .context("carregando pesos do reranker")?;
        Ok(Self {
            model,
            tokenizer,
            device,
            top,
            weight,
            busy: Mutex::new(()),
            cache: Mutex::new(HashMap::new()),
            enabled: AtomicBool::new(true),
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    /// Nota (logit) de cada texto para a busca, sem cache.
    pub fn score_raw(&self, query: &str, passages: &[String]) -> Result<Vec<f32>> {
        if passages.is_empty() {
            return Ok(vec![]);
        }
        let inputs: Vec<(String, String)> = passages
            .iter()
            .map(|p| (query.to_owned(), p.clone()))
            .collect();
        let enc = self
            .tokenizer
            .encode_batch(inputs, true)
            .map_err(|e| anyhow::anyhow!("tokenizando: {e}"))?;
        let ids: Vec<Tensor> = enc
            .iter()
            .map(|e| Tensor::new(e.get_ids(), &self.device))
            .collect::<candle_core::Result<_>>()?;
        let masks: Vec<Tensor> = enc
            .iter()
            .map(|e| Tensor::new(e.get_attention_mask(), &self.device))
            .collect::<candle_core::Result<_>>()?;
        let input_ids = Tensor::stack(&ids, 0)?;
        let mask = Tensor::stack(&masks, 0)?;
        let token_type_ids = input_ids.zeros_like()?;
        let logits = self.model.forward(&input_ids, &mask, &token_type_ids)?; // [b, 1]
        Ok(logits.squeeze(1)?.to_vec1::<f32>()?)
    }

    /// Notas para (url, texto) do topo. `None` quando outro reranqueamento está rodando:
    /// a busca não espera.
    pub fn score(&self, query: &str, items: &[(String, String)]) -> Option<Result<Vec<f32>>> {
        let q = query.trim().to_lowercase();
        let mut out = vec![f32::NAN; items.len()];
        let mut missing = vec![];
        {
            let cache = self.cache.lock().unwrap();
            for (i, (url, _)) in items.iter().enumerate() {
                match cache.get(&pair_key(&q, url)) {
                    Some(s) => out[i] = *s,
                    None => missing.push(i),
                }
            }
        }
        if missing.is_empty() {
            return Some(Ok(out));
        }
        let Ok(_guard) = self.busy.try_lock() else {
            SKIPPED_BUSY.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let t0 = std::time::Instant::now();
        let passages: Vec<String> = missing.iter().map(|i| items[*i].1.clone()).collect();
        let scores = match self.score_raw(query.trim(), &passages) {
            Ok(s) => s,
            Err(e) => return Some(Err(e)),
        };
        RUNS.fetch_add(1, Ordering::Relaxed);
        PAIRS_SCORED.fetch_add(missing.len() as u64, Ordering::Relaxed);
        MS_TOTAL.fetch_add(t0.elapsed().as_millis() as u64, Ordering::Relaxed);
        let mut cache = self.cache.lock().unwrap();
        if cache.len() + missing.len() > CACHE_MAX {
            cache.clear();
        }
        for (i, s) in missing.into_iter().zip(scores) {
            out[i] = s;
            cache.insert(pair_key(&q, &items[i].0), s);
        }
        Some(Ok(out))
    }
}

/// Nova ordem do topo: funde a ordem original com a do modelo (RRF), para um modelo ruim não
/// derrubar um resultado ótimo sozinho. Devolve os índices na ordem nova.
pub fn fuse(scores: &[f32], weight: f32) -> Vec<usize> {
    const K: f32 = 5.0;
    let n = scores.len();
    let mut by_model: Vec<usize> = (0..n).collect();
    by_model.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    let mut model_rank = vec![0usize; n];
    for (r, i) in by_model.into_iter().enumerate() {
        model_rank[i] = r;
    }
    let fused = |i: usize| 1.0 / (K + i as f32) + weight / (K + model_rank[i] as f32);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| fused(*b).total_cmp(&fused(*a)).then(a.cmp(b)));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuse_moves_but_respects_original() {
        // o modelo acha o 4º o melhor: sobe para 2º; o 1º, que o modelo põe em 2º, fica
        let order = fuse(&[0.1, 0.0, -1.0, 9.0], 1.5);
        assert_eq!(order, vec![0, 3, 1, 2]);
        // o modelo discorda do 1º (põe em último): ele cai
        let order = fuse(&[-5.0, 3.0, 2.0, 1.0], 1.0);
        assert_eq!(order[0], 1);
        // modelo concorda com a ordem: nada muda
        assert_eq!(fuse(&[3.0, 2.0, 1.0], 1.5), vec![0, 1, 2]);
        // peso zero: só a ordem original
        assert_eq!(fuse(&[0.0, 5.0, 9.0], 0.0), vec![0, 1, 2]);
    }

    /// Modelo minúsculo com pesos aleatórios (só para testar o caminho todo).
    pub fn write_tiny_model(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let tok = serde_json::json!({
            "version": "1.0", "truncation": null, "padding": null, "added_tokens": [],
            "normalizer": {"type": "Lowercase"}, "pre_tokenizer": {"type": "Whitespace"},
            "post_processor": {"type": "RobertaProcessing", "sep": ["</s>", 2], "cls": ["<s>", 0],
                "trim_offsets": true, "add_prefix_space": false},
            "decoder": null,
            "model": {"type": "WordLevel", "unk_token": "<unk>", "vocab": {
                "<s>": 0, "<pad>": 1, "</s>": 2, "<unk>": 3, "vinho": 4, "tinto": 5, "seco": 6,
                "rust": 7, "carro": 8, "motor": 9, ".": 10}}
        });
        std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();
        let cfg = serde_json::json!({
            "hidden_size": 32, "layer_norm_eps": 1e-5, "attention_probs_dropout_prob": 0.0,
            "hidden_dropout_prob": 0.0, "num_attention_heads": 2,
            "position_embedding_type": "absolute", "intermediate_size": 64,
            "hidden_act": "gelu", "num_hidden_layers": 2, "vocab_size": 11,
            "max_position_embeddings": 130, "type_vocab_size": 1, "pad_token_id": 1
        });
        std::fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
        let c: Config = serde_json::from_value(cfg).unwrap();
        let vm = candle_nn::VarMap::new();
        let vb = VarBuilder::from_varmap(&vm, DType::F32, &Device::Cpu);
        XLMRobertaForSequenceClassification::new(1, &c, vb).unwrap();
        vm.save(dir.join("model.safetensors")).unwrap();
    }

    #[test]
    fn scores_and_caches() {
        let dir = tempfile::tempdir().unwrap();
        write_tiny_model(dir.path());
        let r = Reranker::load(dir.path(), 32, 10, 1.0).unwrap();
        let items = vec![
            ("https://a/".to_owned(), "vinho tinto seco".to_owned()),
            ("https://b/".to_owned(), "carro motor rust . ".repeat(30)),
        ];
        let s = r.score("vinho tinto", &items).unwrap().unwrap();
        assert_eq!(s.len(), 2);
        assert!(s.iter().all(|x| x.is_finite()));
        let runs = RUNS.load(Ordering::Relaxed);
        // repetida: sai do cache, sem rodar o modelo
        let s2 = r.score("Vinho Tinto ", &items).unwrap().unwrap();
        assert_eq!(s, s2);
        assert_eq!(RUNS.load(Ordering::Relaxed), runs);
        // ocupado: não espera
        let _g = r.busy.lock().unwrap();
        assert!(r.score("rust", &items).is_none());
    }

    /// Para o teste de ponta a ponta: `RR_DIR=/tmp/rr cargo test write_tiny -- --ignored`
    #[test]
    #[ignore]
    fn write_tiny() {
        write_tiny_model(Path::new(&std::env::var("RR_DIR").unwrap()));
    }

    /// Custo real de CPU: modelo do mesmo tamanho do padrão (pesos aleatórios dão o mesmo
    /// tempo). `cargo test --release rerank_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn rerank_cost() {
        let cfg: Config = serde_json::from_value(serde_json::json!({
            "hidden_size": 384, "layer_norm_eps": 1e-5, "attention_probs_dropout_prob": 0.1,
            "hidden_dropout_prob": 0.1, "num_attention_heads": 12,
            "position_embedding_type": "absolute", "intermediate_size": 1536,
            "hidden_act": "gelu", "num_hidden_layers": 6, "vocab_size": 250002,
            "max_position_embeddings": 514, "type_vocab_size": 1, "pad_token_id": 1
        }))
        .unwrap();
        let vm = candle_nn::VarMap::new();
        let vb = VarBuilder::from_varmap(&vm, DType::F32, &Device::Cpu);
        let model = XLMRobertaForSequenceClassification::new(1, &cfg, vb).unwrap();
        for (batch, len) in [(10, 64), (10, 96), (10, 128), (8, 96), (1, 96)] {
            let v: Vec<u32> = (0..batch * len).map(|i| (i % 1000) as u32 + 5).collect();
            let ids = Tensor::from_vec(v, (batch, len), &Device::Cpu).unwrap();
            let mask = Tensor::ones((batch, len), DType::U32, &Device::Cpu).unwrap();
            let tt = ids.zeros_like().unwrap();
            let _ = model.forward(&ids, &mask, &tt).unwrap();
            let t = std::time::Instant::now();
            for _ in 0..3 {
                let _ = model.forward(&ids, &mask, &tt).unwrap();
            }
            println!(
                "COST lote={batch} tokens={len}: {} ms",
                t.elapsed().as_millis() / 3
            );
        }
    }
}
