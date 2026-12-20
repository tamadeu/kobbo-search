//! Embeddings locais com o multilingual-e5-small (BERT, 384 dimensões) via Candle.
//!
//! - O modelo é baixado do Hugging Face na primeira execução para `$DATA_DIR/models/<nome>`
//!   (~470 MB). Dá para pré-colocar os arquivos lá e não baixar nada.
//! - e5 exige prefixos: "query: " para buscas e "passage: " para documentos.
//! - Saída: média dos tokens (respeitando a máscara) normalizada (cosseno = produto interno).

use anyhow::{Context, Result, bail};
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokenizers::{PaddingStrategy, Tokenizer, TruncationParams};
use tracing::info;

/// Modelo + índice vetorial prontos para a busca.
pub struct Semantic {
    pub embedder: Embedder,
    pub vectors: crate::vectors::VectorIndex,
    /// Similaridade mínima para um vizinho entrar nos resultados (bits de um f32;
    /// o admin muda sem redeploy)
    min_sim: std::sync::atomic::AtomicU32,
    /// Páginas "coringa": ficam perto de buscas sobre qualquer assunto (modelos de portal,
    /// telas de login, páginas só de menu). Não entram como resultado só da semântica.
    hubs: std::sync::RwLock<std::collections::HashSet<String>>,
}

/// Buscas de assuntos bem diferentes entre si. Uma página que aparece entre as vizinhas
/// de várias delas não é sobre nenhum desses assuntos: é coringa.
const HUB_PROBES: [&str; 48] = [
    "receita de bolo de chocolate",
    "resultado do jogo de futebol",
    "previsão do tempo para amanhã",
    "como trocar o pneu do carro",
    "história do império romano",
    "tutorial de programação em python",
    "sintomas de gripe e resfriado",
    "cotação do dólar hoje",
    "filmes em cartaz no cinema",
    "inscrição para concurso público",
    "vinho tinto seco",
    "apartamento para alugar",
    "curso de inglês online",
    "carro elétrico autonomia",
    "letra de música sertaneja",
    "como declarar imposto de renda",
    "praias do nordeste para viajar",
    "como plantar tomate em vaso",
    "ração para cachorro filhote",
    "vagas de emprego para motorista",
    "celular com câmera boa e barato",
    "pontos turísticos de curitiba",
    "exercícios para dor nas costas",
    "como fazer currículo",
    "jogos de videogame lançamentos",
    "aposentadoria pelo inss",
    "decoração de sala pequena",
    "dieta para emagrecer",
    "como abrir uma empresa mei",
    "série de ficção científica",
    "preço da gasolina",
    "como cuidar de orquídea",
    "maquiagem para iniciantes",
    "astronomia planetas do sistema solar",
    "receita de feijoada",
    "loja de roupas femininas",
    "seguro de carro mais barato",
    "como aprender violão",
    "notícias de economia",
    "festa de aniversário infantil",
    "manutenção de ar condicionado",
    "livros de romance mais vendidos",
    "vacina para gatos",
    "como investir em renda fixa",
    "academia musculação treino",
    "receita de pão caseiro",
    "eleições municipais",
    "reforma de banheiro",
];

/// Em quantas buscas de teste uma página precisa aparecer para ser coringa.
const HUB_MIN_PROBES: usize = 4;
const HUB_NEIGHBORS: usize = 50;
/// Com poucos vetores toda página é vizinha de tudo; abaixo disso não há coringas.
const HUB_MIN_VECTORS: usize = 5_000;

impl Semantic {
    pub fn new(embedder: Embedder, vectors: crate::vectors::VectorIndex, min_sim: f32) -> Self {
        Semantic {
            embedder,
            vectors,
            min_sim: std::sync::atomic::AtomicU32::new(min_sim.to_bits()),
            hubs: Default::default(),
        }
    }

    pub fn is_hub(&self, url: &str) -> bool {
        self.hubs.read().unwrap().contains(url)
    }

    pub fn hub_count(&self) -> usize {
        self.hubs.read().unwrap().len()
    }

    /// Recalcula as páginas coringa (alguns segundos de CPU; rodar fora do runtime).
    pub fn refresh_hubs(&self) -> Result<usize> {
        if self.vectors.len() < HUB_MIN_VECTORS {
            self.hubs.write().unwrap().clear();
            return Ok(0);
        }
        let mut seen: std::collections::HashMap<String, usize> = Default::default();
        for p in HUB_PROBES {
            let v = self.embedder.embed_query(p)?;
            for (url, _) in self.vectors.search(&v, HUB_NEIGHBORS)? {
                *seen.entry(url).or_default() += 1;
            }
        }
        let hubs: std::collections::HashSet<String> = seen
            .into_iter()
            .filter(|(_, n)| *n >= HUB_MIN_PROBES)
            .map(|(u, _)| u)
            .collect();
        let n = hubs.len();
        *self.hubs.write().unwrap() = hubs;
        Ok(n)
    }

    pub fn min_sim(&self) -> f32 {
        f32::from_bits(self.min_sim.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn set_min_sim(&self, v: f32) {
        self.min_sim
            .store(v.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }
}

pub const MODEL_FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

pub struct Embedder {
    model: BertModel,
    tokenizer: Tokenizer,
    device: Device,
    pub dims: usize,
}

impl Embedder {
    pub fn load(dir: &Path, max_tokens: usize) -> Result<Self> {
        let device = Device::Cpu;
        let config: Config =
            serde_json::from_str(&std::fs::read_to_string(dir.join("config.json"))?)
                .context("lendo config.json do modelo")?;
        let dims = config.hidden_size;
        // nunca passar do número de posições que o modelo conhece
        let max_tokens = max_tokens.min(config.max_position_embeddings).max(8);

        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| anyhow::anyhow!("tokenizer.json: {e}"))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: max_tokens,
                ..Default::default()
            }))
            .map_err(|e| anyhow::anyhow!("truncation: {e}"))?;
        // mantém o token/ID de padding do próprio tokenizer (no XLM-R é <pad> = 1)
        let mut pad = tokenizer.get_padding().cloned().unwrap_or_default();
        pad.strategy = PaddingStrategy::BatchLongest;
        tokenizer.with_padding(Some(pad));

        // SAFETY: o arquivo é nosso e não muda enquanto o processo roda.
        let vb = unsafe {
            VarBuilder::from_mmaped_safetensors(
                &[dir.join("model.safetensors")],
                DType::F32,
                &device,
            )?
        };
        let model = BertModel::load(vb, &config).context("carregando pesos do modelo")?;
        Ok(Self {
            model,
            tokenizer,
            device,
            dims,
        })
    }

    /// Embeddings normalizados. Os textos já devem vir com o prefixo do e5.
    pub fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let enc = self
            .tokenizer
            .encode_batch(texts.to_vec(), true)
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

        let hidden = self
            .model
            .forward(&input_ids, &token_type_ids, Some(&mask))?; // [b, n, h]
        let mask_f = mask.to_dtype(DType::F32)?.unsqueeze(2)?; // [b, n, 1]
        let summed = hidden.broadcast_mul(&mask_f)?.sum(1)?; // [b, h]
        let counts = mask_f.sum(1)?.clamp(1e-9, f64::MAX)?; // [b, 1]
        let mean = summed.broadcast_div(&counts)?;
        let norm = mean.sqr()?.sum_keepdim(1)?.sqrt()?.clamp(1e-12, f64::MAX)?;
        let out = mean.broadcast_div(&norm)?;
        Ok(out.to_vec2::<f32>()?)
    }

    pub fn embed_query(&self, q: &str) -> Result<Vec<f32>> {
        Ok(self.embed(&[format!("query: {}", q.trim())])?.remove(0))
    }
}

/// Texto do documento para o embedding (o modelo corta em `max_tokens`).
/// Tamanho alvo de um trecho (≈ 300 tokens do e5, cabe com folga nos 512).
pub const CHUNK_CHARS: usize = 1200;
/// Sobreposição entre trechos vizinhos, para uma frase cortada não se perder.
const CHUNK_OVERLAP: usize = 150;
/// Separador dos trechos de uma página na fila de embeddings.
pub const CHUNK_SEP: char = '\u{1e}';

fn floor_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Trechos do corpo, em bytes: até `max`, cortados em fim de frase quando dá.
/// Determinístico: o snippet usa os mesmos limites que geraram os vetores.
pub fn chunk_spans(body: &str, max: usize) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let len = body.len();
    let mut start = 0usize;
    while start < len && out.len() < max.max(1) {
        let hard = floor_boundary(body, start + CHUNK_CHARS);
        let end = if hard >= len {
            len
        } else {
            // último fim de frase depois da metade do trecho; senão, último espaço
            let window = &body[start..hard];
            let min = CHUNK_CHARS / 2;
            let cut = window
                .char_indices()
                .filter(|(i, c)| *i >= min && matches!(c, '.' | '!' | '?' | '\n'))
                .map(|(i, c)| i + c.len_utf8())
                .last()
                .or_else(|| window.rfind(' ').filter(|i| *i >= min))
                .unwrap_or(window.len());
            start + cut
        };
        out.push((start, end));
        if end >= len {
            break;
        }
        // próximo começa um pouco antes, num espaço
        let back = floor_boundary(body, end.saturating_sub(CHUNK_OVERLAP).max(start + 1));
        let next = body[back..end]
            .find(' ')
            .map(|i| back + i + 1)
            .unwrap_or(end);
        start = next.max(start + 1);
        while start < len && !body.is_char_boundary(start) {
            start += 1;
        }
    }
    out
}

/// Textos para embedding: o primeiro trecho leva título e descrição; os outros, o título
/// (contexto do assunto). Uma página curta gera um trecho só.
pub fn passages(title: &str, description: &str, body: &str, max: usize) -> Vec<String> {
    let spans = chunk_spans(body, max);
    if spans.is_empty() {
        return vec![passage_text(title, description, "")];
    }
    spans
        .iter()
        .enumerate()
        .map(|(i, (a, b))| {
            let mut s = String::from("passage: ");
            let t = title.trim();
            if !t.is_empty() {
                s.push_str(t);
                s.push_str(". ");
            }
            if i == 0 && !description.trim().is_empty() {
                s.push_str(description.trim());
                s.push_str(". ");
            }
            s.push_str(body[*a..*b].trim());
            s
        })
        .collect()
}

/// Entrada da fila: os trechos juntos (o worker separa).
pub fn queue_text(title: &str, description: &str, body: &str, max: usize) -> String {
    passages(title, description, body, max).join(&CHUNK_SEP.to_string())
}

pub fn passage_text(title: &str, description: &str, body: &str) -> String {
    let mut s = String::from("passage: ");
    for part in [title, description] {
        if !part.is_empty() {
            s.push_str(part.trim());
            s.push_str(". ");
        }
    }
    s.extend(body.chars().take(1500));
    s
}

/// Garante os arquivos do modelo em `dir`, baixando de `base_url` o que faltar.
pub async fn ensure_model(dir: &Path, base_url: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    for f in MODEL_FILES {
        if !fetch_file(dir, base_url, f).await? {
            bail!("{f} não existe em {base_url}");
        }
    }
    Ok(dir.to_path_buf())
}

/// Baixa `name` de `base_url` para `dir`, se ainda não estiver lá. `false` quando o arquivo
/// não existe no servidor (404).
pub async fn fetch_file(dir: &Path, base_url: &str, name: &str) -> Result<bool> {
    let dest = dir.join(name);
    if dest.exists() {
        return Ok(true);
    }
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(1800))
        .build()?;
    let url = format!("{}/{name}", base_url.trim_end_matches('/'));
    info!(%url, "baixando arquivo de modelo");
    let mut resp = http.get(&url).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    if !resp.status().is_success() {
        bail!("baixando {url}: HTTP {}", resp.status());
    }
    let tmp = dir.join(format!("{name}.part"));
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut total = 0u64;
    while let Some(chunk) = resp.chunk().await? {
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
        total += chunk.len() as u64;
    }
    tokio::io::AsyncWriteExt::flush(&mut file).await?;
    drop(file);
    tokio::fs::rename(&tmp, &dest).await?;
    info!(arquivo = name, mb = total / 1_048_576, "baixado");
    Ok(true)
}

#[cfg(test)]
pub mod tests {
    #[test]
    fn chunks_cover_long_text_with_overlap_and_sentence_cuts() {
        let sent = "O vinho tinto seco combina com carnes vermelhas e queijos curados. ";
        let body = sent.repeat(80); // ~5.400 caracteres
        let spans = super::chunk_spans(&body, 4);
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[0].0, 0);
        for w in spans.windows(2) {
            assert!(w[1].0 < w[0].1, "vizinhos se sobrepõem: {w:?}");
        }
        for (a, b) in &spans {
            assert!(b - a <= super::CHUNK_CHARS);
            assert!(
                body[*a..*b].trim_end().ends_with('.'),
                "corta em fim de frase"
            );
        }
        let short = super::chunk_spans("Texto curto.", 4);
        assert_eq!(short, vec![(0, 12)]);
        let p = super::passages("Título", "Desc", &body, 2);
        assert_eq!(p.len(), 2);
        assert!(p[0].starts_with("passage: Título. Desc. O vinho"));
        assert!(p[1].starts_with("passage: Título. "));
        assert!(!p[1].contains("Desc."));
        // acentos e emoji no limite não quebram
        let acc = "ação ".repeat(600);
        assert!(!super::chunk_spans(&acc, 4).is_empty());
    }

    use super::*;

    /// Gera um BERT minúsculo com pesos aleatórios + tokenizer simples, só para testar a
    /// integração (o modelo real não pode ser baixado no ambiente de teste).
    pub fn tiny_model(dir: &Path) {
        let script = format!(
            r#"
import json, numpy as np
from safetensors.numpy import save_file
from tokenizers import Tokenizer, models, pre_tokenizers, normalizers
words = "[PAD] [UNK] [CLS] [SEP] vinho tinto branco rust linguagem programação queijo carro motor futebol bola gol".split()
vocab = {{w: i for i, w in enumerate(words)}}
tok = Tokenizer(models.WordLevel(vocab, unk_token="[UNK]"))
tok.normalizer = normalizers.Lowercase()
tok.pre_tokenizer = pre_tokenizers.Whitespace()
tok.save("{d}/tokenizer.json")
H, L, I, V = 32, 2, 64, len(words)
cfg = dict(vocab_size=V, hidden_size=H, num_hidden_layers=L, num_attention_heads=2, intermediate_size=I,
           hidden_act="gelu", hidden_dropout_prob=0.0, max_position_embeddings=64, type_vocab_size=2,
           initializer_range=0.02, layer_norm_eps=1e-12, pad_token_id=0, model_type="bert")
json.dump(cfg, open("{d}/config.json", "w"))
rng = np.random.default_rng(0); t = {{}}
r = lambda *s: (rng.standard_normal(s) * 0.2).astype(np.float32)
t["embeddings.word_embeddings.weight"] = r(V, H)
t["embeddings.position_embeddings.weight"] = r(64, H)
t["embeddings.token_type_embeddings.weight"] = r(2, H)
t["embeddings.LayerNorm.weight"] = np.ones(H, np.float32); t["embeddings.LayerNorm.bias"] = np.zeros(H, np.float32)
for l in range(L):
    p = f"encoder.layer.{{l}}."
    for n in ["attention.self.query", "attention.self.key", "attention.self.value", "attention.output.dense"]:
        t[p+n+".weight"] = r(H, H); t[p+n+".bias"] = np.zeros(H, np.float32)
    t[p+"intermediate.dense.weight"] = r(I, H); t[p+"intermediate.dense.bias"] = np.zeros(I, np.float32)
    t[p+"output.dense.weight"] = r(H, I); t[p+"output.dense.bias"] = np.zeros(H, np.float32)
    for n in ["attention.output.LayerNorm", "output.LayerNorm"]:
        t[p+n+".weight"] = np.ones(H, np.float32); t[p+n+".bias"] = np.zeros(H, np.float32)
save_file(t, "{d}/model.safetensors")
"#,
            d = dir.display()
        );
        let st = std::process::Command::new("python3")
            .arg("-c")
            .arg(script)
            .status()
            .unwrap();
        assert!(
            st.success(),
            "gerar modelo de teste (pip install safetensors numpy \"tokenizers<0.22\")"
        );
    }

    #[test]
    fn embeds_are_normalized_and_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        tiny_model(dir.path());
        // pede mais tokens do que o modelo suporta (64): deve limitar sozinho
        let e = Embedder::load(dir.path(), 512).unwrap();
        let long = "vinho tinto ".repeat(200);
        assert_eq!(e.embed(&[long]).unwrap()[0].len(), e.dims);
        let v = e
            .embed(&[
                "vinho tinto".into(),
                "rust linguagem de programação queijo".into(),
            ])
            .unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].len(), e.dims);
        for x in &v {
            let n: f32 = x.iter().map(|a| a * a).sum::<f32>().sqrt();
            assert!((n - 1.0).abs() < 1e-4, "norma {n}");
        }
        // padding não pode mudar o resultado de um texto curto
        let alone = e.embed(&["vinho tinto".into()]).unwrap();
        let diff: f32 = alone[0].iter().zip(&v[0]).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff < 1e-3, "padding alterou o embedding: {diff}");
    }
}
