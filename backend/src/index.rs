//! Índice invertido com Tantivy (BM25), com analisador para português
//! (minúsculas + remoção de acentos + stemmer).

use anyhow::{Context, Result};
use std::path::Path;
use std::sync::{Arc, Mutex};

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::embed::Semantic;
use crate::parse::strip_bot_signature;
use crate::query::{self, ParsedQuery};
use crate::rank::HostRanks;
use crate::signals::{Signals, norm_query};
use crate::vocab::{Vocab, fold};
use tantivy::DocAddress;
use tantivy::collector::{Count, DocSetCollector, TopDocs};
use tantivy::query::{
    AllQuery, BooleanQuery, BoostQuery, FuzzyTermQuery, Occur, PhraseQuery, Query, QueryParser,
    RegexQuery, TermQuery, TermSetQuery,
};
use tantivy::schema::{
    FAST, Field, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing, TextOptions, Value,
};
use tantivy::snippet::SnippetGenerator;
use tantivy::tokenizer::{
    AsciiFoldingFilter, Language, LowerCaser, RemoveLongFilter, SimpleTokenizer, Stemmer,
    TextAnalyzer,
};
use tantivy::{Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term, doc};

const TOKENIZER: &str = "pt";

#[derive(Clone, Copy)]
pub struct Fields {
    pub url: Field,
    pub host: Field,
    pub title: Field,
    pub description: Field,
    pub body: Field,
    pub lang: Field,
    pub fetched_at: Field,
}

fn schema() -> (Schema, Fields) {
    let mut b = Schema::builder();
    let indexing = TextFieldIndexing::default()
        .set_tokenizer(TOKENIZER)
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let text_stored = TextOptions::default()
        .set_indexing_options(indexing.clone())
        .set_stored();
    // corpo armazenado (comprimido no docstore) para gerar snippets
    let text_stored_body = TextOptions::default()
        .set_indexing_options(indexing)
        .set_stored();

    let fields = Fields {
        url: b.add_text_field("url", STRING | STORED),
        host: b.add_text_field("host", STRING | STORED),
        title: b.add_text_field("title", text_stored.clone()),
        description: b.add_text_field("description", text_stored),
        body: b.add_text_field("body", text_stored_body),
        lang: b.add_text_field("lang", STRING | STORED),
        fetched_at: b.add_i64_field("fetched_at", FAST | STORED),
    };
    (b.build(), fields)
}

fn open_index(path: &Path) -> Result<(Index, Fields)> {
    std::fs::create_dir_all(path)?;
    let (schema, _) = schema();
    let dir = tantivy::directory::MmapDirectory::open(path)?;
    let index = Index::open_or_create(dir, schema).context("abrindo índice Tantivy")?;
    index.tokenizers().register(
        TOKENIZER,
        TextAnalyzer::builder(SimpleTokenizer::default())
            .filter(RemoveLongFilter::limit(40))
            .filter(LowerCaser)
            .filter(AsciiFoldingFilter)
            .filter(Stemmer::new(Language::Portuguese))
            .build(),
    );
    let s = index.schema();
    let f = |n: &str| {
        s.get_field(n)
            .with_context(|| format!("campo {n} ausente no índice"))
    };
    let fields = Fields {
        url: f("url")?,
        host: f("host")?,
        title: f("title")?,
        description: f("description")?,
        body: f("body")?,
        lang: f("lang")?,
        fetched_at: f("fetched_at")?,
    };
    Ok((index, fields))
}

pub struct IndexDoc<'a> {
    pub url: &'a str,
    pub host: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub body: &'a str,
    pub lang: &'a str,
    pub fetched_at: i64,
}

pub struct Indexer {
    writer: Mutex<IndexWriter>,
    fields: Fields,
}

impl Indexer {
    pub fn open(path: &Path) -> Result<Self> {
        let (index, fields) = open_index(path)?;
        let writer = index
            .writer(256 * 1024 * 1024)
            .context("criando IndexWriter")?;
        Ok(Self {
            writer: Mutex::new(writer),
            fields,
        })
    }

    /// Adiciona ou substitui o documento da URL.
    pub fn upsert(&self, d: &IndexDoc) -> Result<()> {
        let f = self.fields;
        let w = self.writer.lock().unwrap();
        w.delete_term(Term::from_field_text(f.url, d.url));
        w.add_document(doc!(
            f.url => d.url,
            f.host => d.host,
            f.title => d.title,
            f.description => d.description,
            f.body => d.body,
            f.lang => d.lang,
            f.fetched_at => d.fetched_at,
        ))?;
        Ok(())
    }

    /// Remove a URL do índice (ex: virou noindex, 404 ou duplicata).
    pub fn delete(&self, url: &str) {
        self.writer
            .lock()
            .unwrap()
            .delete_term(Term::from_field_text(self.fields.url, url));
    }

    /// Remove todas as páginas de um host.
    pub fn delete_host(&self, host: &str) {
        self.writer
            .lock()
            .unwrap()
            .delete_term(Term::from_field_text(self.fields.host, host));
    }

    pub fn commit(&self) -> Result<()> {
        self.writer.lock().unwrap().commit()?;
        Ok(())
    }
}

#[derive(Debug, serde::Serialize)]
pub struct Hit {
    pub url: String,
    pub host: String,
    pub title: String,
    /// HTML com os termos em <b>, já escapado
    pub snippet: String,
    pub score: f32,
    /// Score BM25 (ausente quando a página veio só da busca semântica)
    pub bm25: Option<f32>,
    /// Similaridade de cosseno (ausente quando não veio da semântica)
    pub semantic: Option<f32>,
    /// data de publicação (unix), quando a página informa
    pub published: Option<i64>,
    /// nota de qualidade da página (0 a 1), quando já calculada
    pub quality: Option<f32>,
    /// idioma da página (detectado pelo texto, ou a tag declarada)
    pub lang: Option<String>,
    /// nota do reranker (logit; maior = mais relevante), quando ele leu este resultado
    pub rerank: Option<f32>,
    pub host_rank: f32,
    pub click_boost: f32,
    /// Multiplicador de relevância textual (palavra exata, domínio, título)
    pub relevance: f32,
    /// fonte externa do resultado (ex.: "mojeek"); ausente = índice do Kobbo
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'static str>,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct SearchResults {
    pub query: String,
    pub total: usize,
    pub offset: usize,
    pub took_ms: u64,
    pub hits: Vec<Hit>,
    /// Se a busca semântica participou
    pub semantic: bool,
    /// Sugestão de grafia ("você quis dizer")
    pub did_you_mean: Option<String>,
    /// A busca original não teve resultado e estes são da versão corrigida
    pub corrected_from: Option<String>,
    /// O primeiro resultado tem todas as palavras exatamente como digitadas
    #[serde(skip)]
    top_is_exact: bool,
}

/// Candidatos do BM25 e da semântica que entram na fusão.
const BM25_CANDIDATES: usize = 200;
/// Peso de um sinônimo em relação ao termo digitado.
const SYNONYM_WEIGHT: f32 = 0.85;
/// Com filtro de data, mais candidatos: muitos caem fora do período.
const BM25_CANDIDATES_DATED: usize = 1000;

/// Opções da busca além do texto.
#[derive(Clone, Copy, Debug, Default)]
pub struct SearchOpts {
    /// piso próprio para a semântica (o admin usa um mais baixo na avaliação)
    pub min_sim: Option<f32>,
    /// só páginas publicadas neste período
    pub when: Option<crate::pubdate::Recency>,
    /// uso interno: a busca original pedia notícia (os marcadores já saíram do texto)
    pub news: bool,
    /// ignora os sinônimos (comparação no admin)
    pub no_synonyms: bool,
    /// sem o reranker (comparação na avaliação)
    pub no_rerank: bool,
}
const SEMANTIC_CANDIDATES: usize = 100;
/// Reciprocal Rank Fusion
const RRF_K: f32 = 60.0;
const SEMANTIC_WEIGHT: f32 = 0.8;
/// Teto do bônus de HostRank para resultados que vieram só da semântica.
const SEMANTIC_ONLY_MAX_HOST_BOOST: f32 = 1.15;

/// Peso de cada palavra da busca conforme aparece na página (ver `Relevance`).
/// O stemmer junta grafias diferentes ("kobbo", "kobbe" e "kobbie" viram "kobb") e a
/// tolerância a erros aceita variações; a palavra exatamente como digitada vale mais.
const WORD_EXACT: f32 = 1.0;
/// Singular/plural da palavra ("vinho" ↔ "vinhos")
const WORD_INFLECTED: f32 = 0.9;
/// Só bateu pelo radical, prefixo ou erro de digitação
const WORD_LOOSE: f32 = 0.5;
/// Página que veio só da semântica (não tem as palavras, por definição)
const SEMANTIC_ONLY_RELEVANCE: f32 = 0.8;
/// Palavra da busca é o nome do domínio (busca pelo site: "kobbo" → kobbo.com.br)
const NAV_DOMAIN_BOOST: f32 = 1.8;
/// Palavra da busca é outro rótulo do host (subdomínio: "search" em search.kobbo.com.br)
const NAV_LABEL_BOOST: f32 = 1.3;
/// Página inicial do domínio buscado
const NAV_HOME_BOOST: f32 = 1.4;
/// Todas as palavras exatas no título
const TITLE_EXACT_BOOST: f32 = 1.2;
/// Quanto do corpo é lido para conferir a palavra exata
const EXACT_SCAN_CHARS: usize = 60_000;
/// Rótulos de domínio que não identificam o site
const GENERIC_LABELS: &[&str] = &[
    "www", "com", "br", "org", "net", "gov", "edu", "mil", "jus", "leg", "mp", "def", "art",
    "blog", "io", "co", "app", "dev", "info", "biz", "me", "tv", "us", "uk", "pt", "ai",
];

pub struct SearchService {
    index: Index,
    reader: IndexReader,
    fields: Fields,
    pub ranks: Arc<HostRanks>,
    pub semantic: Arc<OnceLock<Arc<Semantic>>>,
    pub vocab: Arc<Vocab>,
    pub signals: Arc<Signals>,
    pub dates: Arc<crate::pubdate::PubDates>,
    pub synonyms: Arc<crate::synonyms::Synonyms>,
    pub quality: Arc<crate::quality::QualityIndex>,
    pub langs: Arc<crate::lang::LangIndex>,
    pub reranker: Arc<OnceLock<Arc<crate::rerank::Reranker>>>,
}

struct Candidate {
    addr: DocAddress,
    bm25_rank: Option<usize>,
    bm25: Option<f32>,
    sem_rank: Option<usize>,
    sim: Option<f32>,
    /// trecho da página que a semântica achou mais perto da busca
    chunk: Option<usize>,
}

impl SearchService {
    pub fn open(
        path: &Path,
        ranks: Arc<HostRanks>,
        vocab: Arc<Vocab>,
        signals: Arc<Signals>,
        semantic: Arc<OnceLock<Arc<Semantic>>>,
    ) -> Result<Self> {
        let (index, fields) = open_index(path)?;
        // recarrega sozinho quando o crawler (mesmo ou outro processo) faz commit
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::OnCommitWithDelay)
            .try_into()?;
        Ok(Self {
            index,
            reader,
            fields,
            ranks,
            semantic,
            vocab,
            signals,
            dates: Arc::new(crate::pubdate::PubDates::empty()),
            synonyms: Arc::new(crate::synonyms::Synonyms::empty()),
            quality: Arc::new(crate::quality::QualityIndex::empty()),
            langs: Arc::new(crate::lang::LangIndex::empty()),
            reranker: Arc::new(OnceLock::new()),
        })
    }

    pub fn num_docs(&self) -> u64 {
        self.reader.searcher().num_docs()
    }

    pub fn semantic_ready(&self) -> bool {
        self.semantic.get().is_some()
    }

    /// Busca com correção: se nada for encontrado e houver grafia melhor, busca por ela.
    pub fn search(&self, raw: &str, offset: usize, limit: usize) -> Result<SearchResults> {
        self.search_with(raw, offset, limit, SearchOpts::default())
    }

    /// Similaridade mínima da semântica agora (`None` sem busca semântica carregada).
    /// Notas de qualidade das páginas (o crawler atualiza).
    pub fn with_quality(mut self, q: Arc<crate::quality::QualityIndex>) -> Self {
        self.quality = q;
        self
    }

    /// Reranker (carregado depois, em segundo plano).
    pub fn with_reranker(mut self, r: Arc<OnceLock<Arc<crate::rerank::Reranker>>>) -> Self {
        self.reranker = r;
        self
    }

    /// Idiomas detectados pelo texto (o crawler atualiza).
    pub fn with_langs(mut self, l: Arc<crate::lang::LangIndex>) -> Self {
        self.langs = l;
        self
    }

    /// Sinônimos editados no admin.
    pub fn with_synonyms(mut self, s: Arc<crate::synonyms::Synonyms>) -> Self {
        self.synonyms = s;
        self
    }

    /// Índice das datas de publicação (o crawler atualiza).
    pub fn with_dates(mut self, dates: Arc<crate::pubdate::PubDates>) -> Self {
        self.dates = dates;
        self
    }

    pub fn semantic_min_sim(&self) -> Option<f32> {
        self.semantic.get().map(|s| s.min_sim())
    }

    /// Como `search`, com um piso próprio para a semântica (o admin usa um piso mais baixo
    /// na avaliação, para ver resultados que ficariam logo abaixo do corte).
    pub fn search_with(
        &self,
        raw: &str,
        offset: usize,
        limit: usize,
        opts: SearchOpts,
    ) -> Result<SearchResults> {
        let started = std::time::Instant::now();
        // "notícias X": os marcadores só ligam o frescor, não são exigidos no texto
        let mut opts = opts;
        let stripped = if crate::pubdate::news_intent(&query::parse(raw).words) {
            opts.news = true;
            crate::pubdate::strip_news_markers(raw)
        } else {
            None
        };
        let raw = stripped.as_deref().unwrap_or(raw);
        let parsed = query::parse(raw);
        let correction = self.correction(raw, &parsed);
        let mut res = self.search_parsed(raw, &parsed, offset, limit, opts)?;
        if res.total == 0 {
            if let Some(c) = &correction {
                let p2 = query::parse(c);
                let mut r2 = self.search_parsed(c, &p2, offset, limit, opts)?;
                if r2.total > 0 {
                    r2.corrected_from = Some(raw.trim().to_owned());
                    r2.took_ms = started.elapsed().as_millis() as u64;
                    return Ok(r2);
                }
            }
        }
        // a palavra existe no índice e o melhor resultado a tem exatamente: não é erro
        res.did_you_mean = correction.filter(|_| !res.top_is_exact);
        res.took_ms = started.elapsed().as_millis() as u64;
        Ok(res)
    }

    fn correction(&self, raw: &str, parsed: &ParsedQuery) -> Option<String> {
        let mut changed = false;
        let fixed: Vec<String> = raw
            .split_whitespace()
            .map(|tok| {
                if parsed.words.iter().any(|w| w == tok) {
                    if let Some(c) = self.vocab.correct(tok) {
                        // diferença só de acento não muda o resultado (o índice ignora acentos)
                        if fold(&c) != fold(tok) {
                            changed = true;
                            return c;
                        }
                    }
                }
                tok.to_owned()
            })
            .collect();
        changed.then(|| fixed.join(" "))
    }

    fn search_parsed(
        &self,
        raw: &str,
        parsed: &ParsedQuery,
        offset: usize,
        limit: usize,
        opts: SearchOpts,
    ) -> Result<SearchResults> {
        let f = self.fields;
        let mut res = SearchResults {
            query: raw.trim().to_owned(),
            offset,
            ..Default::default()
        };
        if parsed.text.is_empty() && parsed.sites.is_empty() && parsed.langs.is_empty() {
            return Ok(res);
        }
        let searcher = self.reader.searcher();

        let mut qp = QueryParser::for_index(&self.index, vec![f.title, f.description, f.body]);
        qp.set_field_boost(f.title, 3.0);
        qp.set_field_boost(f.description, 1.5);
        qp.set_conjunction_by_default(); // todos os termos precisam aparecer

        // filtros de site/idioma valem para os dois lados
        let mut filters: Vec<(Occur, Box<dyn Query>)> = vec![];
        if !parsed.sites.is_empty() {
            let any_site: Vec<(Occur, Box<dyn Query>)> = parsed
                .sites
                .iter()
                .filter_map(|s| {
                    let re = format!("(.*\\.)?{}", regex_escape(s));
                    RegexQuery::from_pattern(&re, f.host)
                        .ok()
                        .map(|q| (Occur::Should, Box::new(q) as Box<dyn Query>))
                })
                .collect();
            filters.push((Occur::Must, Box::new(BooleanQuery::new(any_site))));
        }
        if !parsed.langs.is_empty() {
            let any_lang: Vec<(Occur, Box<dyn Query>)> = parsed
                .langs
                .iter()
                .filter_map(|l| {
                    let re = format!("{}.*", regex_escape(l));
                    RegexQuery::from_pattern(&re, f.lang)
                        .ok()
                        .map(|q| (Occur::Should, Box::new(q) as Box<dyn Query>))
                })
                .collect();
            filters.push((Occur::Must, Box::new(BooleanQuery::new(any_lang))));
        }

        // ---- BM25 ----
        // Com OR usa o parser do Tantivy; sem OR monta a consulta palavra por palavra,
        // aceitando também variações próximas (prefixo e erros de digitação).
        let text_q: Option<Box<dyn Query>> = if parsed.text.is_empty() {
            None
        } else if parsed.text.split(' ').any(|t| t == "OR") {
            Some(qp.parse_query_lenient(&parsed.text).0)
        } else {
            Some(self.tolerant_query(parsed, &qp, !opts.no_synonyms))
        };
        let mut bm25_clauses: Vec<(Occur, Box<dyn Query>)> =
            filters.iter().map(|(o, q)| (*o, q.box_clone())).collect();
        bm25_clauses.push((
            Occur::Must,
            match &text_q {
                Some(q) => q.box_clone(),
                None => Box::new(AllQuery),
            },
        ));
        let bm25_q = BooleanQuery::new(bm25_clauses);
        let (top, bm25_total) = searcher.search(
            &bm25_q,
            &(
                TopDocs::with_limit(
                    if opts.when.is_some() {
                        BM25_CANDIDATES_DATED
                    } else {
                        BM25_CANDIDATES
                    }
                    .max(offset + limit),
                )
                .order_by_score(),
                Count,
            ),
        )?;

        let mut cands: Vec<Candidate> = top
            .iter()
            .enumerate()
            .map(|(i, (score, addr))| Candidate {
                addr: *addr,
                bm25_rank: Some(i),
                bm25: Some(*score),
                sem_rank: None,
                chunk: None,
                sim: None,
            })
            .collect();

        // ---- semântica ----
        let mut sem_only = 0usize;
        if let (Some(sem), false) = (self.semantic.get(), parsed.semantic.is_empty()) {
            res.semantic = true;
            let floor = opts.min_sim.unwrap_or_else(|| sem.min_sim());
            let qv = sem.embedder.embed_query(&parsed.semantic)?;
            let near: Vec<(String, f32, usize)> = sem
                .vectors
                .search_chunks(&qv, SEMANTIC_CANDIDATES)?
                .into_iter()
                .filter(|(url, sim, _)| *sim >= floor && !sem.is_hub(url))
                .collect();
            if !near.is_empty() {
                // da URL para o documento, aplicando os mesmos filtros/frases/exclusões
                let terms: Vec<Term> = near
                    .iter()
                    .map(|(u, _, _)| Term::from_field_text(f.url, u))
                    .collect();
                let mut clauses: Vec<(Occur, Box<dyn Query>)> =
                    filters.iter().map(|(o, q)| (*o, q.box_clone())).collect();
                clauses.push((Occur::Must, Box::new(TermSetQuery::new(terms))));
                for p in &parsed.phrases {
                    clauses.push((Occur::Must, qp.parse_query_lenient(&format!("\"{p}\"")).0));
                }
                for x in &parsed.excluded {
                    let q = if x.contains(' ') {
                        format!("\"{x}\"")
                    } else {
                        x.clone()
                    };
                    clauses.push((Occur::MustNot, qp.parse_query_lenient(&q).0));
                }
                let allowed = searcher.search(&BooleanQuery::new(clauses), &DocSetCollector)?;
                let mut by_url: HashMap<String, DocAddress> = HashMap::new();
                for addr in allowed {
                    let d: TantivyDocument = searcher.doc(addr)?;
                    if let Some(u) = d.get_first(f.url).and_then(|v| v.as_str()) {
                        by_url.insert(u.to_owned(), addr);
                    }
                }
                let mut rank = 0;
                for (url, sim, chunk) in near {
                    let Some(addr) = by_url.get(&url).copied() else {
                        continue;
                    };
                    if let Some(c) = cands.iter_mut().find(|c| c.addr == addr) {
                        c.sem_rank = Some(rank);
                        c.sim = Some(sim);
                        c.chunk = Some(chunk);
                    } else {
                        sem_only += 1;
                        cands.push(Candidate {
                            addr,
                            bm25_rank: None,
                            bm25: None,
                            sem_rank: Some(rank),
                            sim: Some(sim),
                            chunk: Some(chunk),
                        });
                    }
                    rank += 1;
                }
            }
        }
        res.total = bm25_total + sem_only;

        // ---- fusão + sinais ----
        let now = chrono::Utc::now().timestamp();
        let cutoff = opts.when.map(|w| now - w.secs());
        let news = opts.news || crate::pubdate::news_intent(&parsed.words);
        let norm_q = norm_query(raw);
        // a busca já escolheu o idioma (lang: ou frase em outro idioma): ninguém perde nada
        let lang_neutral = !parsed.langs.is_empty() || crate::lang::query_is_foreign(&parsed.words);
        let get = |doc: &TantivyDocument, field: Field| {
            doc.get_first(field)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned()
        };
        let mut scored = Vec::with_capacity(cands.len());
        for c in cands {
            let doc: TantivyDocument = searcher.doc(c.addr)?;
            let url = get(&doc, f.url);
            let host = get(&doc, f.host);
            let (host_rank, mut host_boost) = self.ranks.boost(&host);
            // sem nenhuma palavra da busca, um site grande não pode subir só pelo tamanho
            if c.bm25_rank.is_none() {
                host_boost = host_boost.min(SEMANTIC_ONLY_MAX_HOST_BOOST);
            }
            let published = self.dates.get(&url);
            if let Some(cutoff) = cutoff {
                if published.is_none_or(|t| t < cutoff) {
                    continue;
                }
            }
            let page_quality = self.quality.get(&url);
            let quality_factor = crate::quality::rank_factor(page_quality);
            let page_lang = match self.langs.get(&url) {
                Some(l) => l.to_owned(),
                None => get(&doc, f.lang),
            };
            let lang_factor = crate::lang::rank_factor(Some(&page_lang), lang_neutral);
            let fresh = if news {
                crate::pubdate::freshness_boost(published, now)
            } else {
                1.0
            };
            let click_boost = self.signals.click_boost(&norm_q, &url);
            let relevance = if c.bm25_rank.is_some() {
                Relevance::of(&parsed.words, &doc, f, &url, &host)
            } else {
                Relevance {
                    factor: SEMANTIC_ONLY_RELEVANCE,
                    all_exact: false,
                }
            };
            let rrf = c
                .bm25_rank
                .map(|r| 1.0 / (RRF_K + r as f32 + 1.0))
                .unwrap_or(0.0)
                + c.sem_rank
                    .map(|r| SEMANTIC_WEIGHT / (RRF_K + r as f32 + 1.0))
                    .unwrap_or(0.0);
            let score = rrf
                * 1000.0
                * host_boost
                * click_boost
                * relevance.factor
                * fresh
                * quality_factor
                * lang_factor;
            scored.push((
                score,
                c,
                doc,
                url,
                host,
                host_rank,
                click_boost,
                relevance,
                (published, page_quality, page_lang),
            ));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        res.top_is_exact = scored.first().is_some_and(|s| s.7.all_exact);
        if cutoff.is_some() {
            // o total vira o que sobrou dentro do período (entre os candidatos vistos)
            res.total = scored.len();
        }

        let snippets = match &text_q {
            Some(q) => {
                let mut g = SnippetGenerator::create(&searcher, &**q, f.body)?;
                g.set_max_num_chars(220);
                Some(g)
            }
            None => None,
        };

        // ---- reranker: reordena o topo lendo a busca e cada página juntas ----
        let mut rerank_scores: HashMap<String, f32> = HashMap::new();
        if let Some(rr) = self
            .reranker
            .get()
            .filter(|r| r.enabled() && !opts.no_rerank && !parsed.words.is_empty())
        {
            let n = rr.top.min(scored.len());
            if offset < n && n >= 2 {
                let items: Vec<(String, String)> = scored[..n]
                    .iter()
                    .map(|s| {
                        let (c, doc, url) = (&s.1, &s.2, &s.3);
                        let passage = c
                            .bm25_rank
                            .is_none()
                            .then_some(c.chunk)
                            .flatten()
                            .and_then(|k| chunk_snippet(&get(doc, f.body), k, &parsed.words))
                            .map(|h| plain_text(&h))
                            .or_else(|| {
                                snippets
                                    .as_ref()
                                    .map(|g| g.snippet_from_doc(doc).fragment().to_owned())
                                    .filter(|s| !s.trim().is_empty())
                            })
                            .unwrap_or_else(|| get(doc, f.body).chars().take(400).collect());
                        let mut text = get(doc, f.title);
                        let desc = get(doc, f.description);
                        for part in [desc, passage] {
                            if !part.trim().is_empty() {
                                if !text.is_empty() {
                                    text.push_str(". ");
                                }
                                text.push_str(part.trim());
                            }
                        }
                        (url.clone(), text)
                    })
                    .collect();
                match rr.score(&parsed.words.join(" "), &items) {
                    Some(Ok(sc)) => {
                        let order = crate::rerank::fuse(&sc, rr.weight);
                        let mut head: Vec<_> = scored.drain(..n).map(Some).collect();
                        let reordered: Vec<_> =
                            order.iter().filter_map(|i| head[*i].take()).collect();
                        scored.splice(0..0, reordered);
                        for ((u, _), s) in items.into_iter().zip(sc) {
                            rerank_scores.insert(u, s);
                        }
                    }
                    Some(Err(e)) => tracing::warn!("reranker: {e:#}"),
                    // outro reranqueamento rodando: a busca não espera
                    None => {}
                }
            }
        }

        for (
            score,
            c,
            doc,
            url,
            host,
            host_rank,
            click_boost,
            relevance,
            (published, page_quality, page_lang),
        ) in scored.into_iter().skip(offset).take(limit)
        {
            // só da semântica: o trecho que aproximou a página da busca
            let chunk_snippet = (c.bm25_rank.is_none())
                .then_some(c.chunk)
                .flatten()
                .and_then(|n| chunk_snippet(&get(&doc, f.body), n, &parsed.words));
            let snippet = chunk_snippet
                .or_else(|| {
                    snippets
                        .as_ref()
                        .map(|g| g.snippet_from_doc(&doc))
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_html())
                })
                .unwrap_or_else(|| {
                    let d = get(&doc, f.description);
                    let src = if d.is_empty() { get(&doc, f.body) } else { d };
                    html_escape(&src.chars().take(220).collect::<String>())
                });
            let rerank = rerank_scores.get(&url).copied();
            res.hits.push(Hit {
                source: None,
                rerank,
                url,
                host,
                title: get(&doc, f.title),
                snippet,
                score,
                bm25: c.bm25,
                semantic: c.sim,
                host_rank,
                click_boost,
                relevance: relevance.factor,
                published,
                quality: page_quality,
                lang: (!page_lang.is_empty()).then_some(page_lang),
            });
        }
        Ok(res)
    }

    /// Cada palavra precisa aparecer, valendo também:
    /// - prefixo, na última palavra ("sunnylab" → "sunnylabs", "vinh" → "vinhos")
    /// - erro de digitação: 1 letra a partir de 5 letras, 2 a partir de 9
    /// O termo exato pontua pelo BM25; as variações somam um peso pequeno e constante,
    /// então páginas com a palavra exata continuam na frente.
    fn tolerant_query(
        &self,
        parsed: &ParsedQuery,
        qp: &QueryParser,
        synonyms: bool,
    ) -> Box<dyn Query> {
        let f = self.fields;
        let Some(mut analyzer) = self.index.tokenizers().get(TOKENIZER) else {
            return qp.parse_query_lenient(&parsed.text).0;
        };
        let fields = [(f.title, 3.0f32), (f.description, 1.5), (f.body, 1.0)];
        let mut tokens_of = |text: &str| -> Vec<String> {
            let mut toks = vec![];
            let mut ts = analyzer.token_stream(text);
            while ts.advance() {
                toks.push(ts.token().text.clone());
            }
            toks
        };
        let last = parsed.words.len().saturating_sub(1);
        // uma palavra digitada: exata, prefixo (última palavra) e erro de digitação
        let word_clauses = |toks: Vec<String>, wi: usize| -> Vec<(Occur, Box<dyn Query>)> {
            let mut out: Vec<(Occur, Box<dyn Query>)> = vec![];
            for tok in toks {
                let n = tok.chars().count();
                let mut alts: Vec<(Occur, Box<dyn Query>)> = vec![];
                for (field, boost) in fields {
                    let term = Term::from_field_text(field, &tok);
                    alts.push((
                        Occur::Should,
                        Box::new(BoostQuery::new(
                            Box::new(TermQuery::new(
                                term.clone(),
                                IndexRecordOption::WithFreqsAndPositions,
                            )),
                            boost,
                        )),
                    ));
                    if wi == last && n >= 4 {
                        alts.push((
                            Occur::Should,
                            Box::new(BoostQuery::new(
                                Box::new(FuzzyTermQuery::new_prefix(term.clone(), 0, false)),
                                0.4 * boost,
                            )),
                        ));
                    }
                    if n >= 5 {
                        let d = if n >= 9 { 2 } else { 1 };
                        alts.push((
                            Occur::Should,
                            Box::new(BoostQuery::new(
                                Box::new(FuzzyTermQuery::new(term, d, true)),
                                0.3 * boost,
                            )),
                        ));
                    }
                }
                out.push((
                    Occur::Must,
                    Box::new(BooleanQuery::new(alts)) as Box<dyn Query>,
                ));
            }
            out
        };
        // um sinônimo: termo exato ou expressão (frase), com peso um pouco menor
        let variant = |toks: Vec<String>| -> Option<Box<dyn Query>> {
            if toks.is_empty() {
                return None;
            }
            let mut alts: Vec<(Occur, Box<dyn Query>)> = vec![];
            for (field, boost) in fields {
                let q: Box<dyn Query> = if toks.len() == 1 {
                    Box::new(TermQuery::new(
                        Term::from_field_text(field, &toks[0]),
                        IndexRecordOption::WithFreqsAndPositions,
                    ))
                } else {
                    Box::new(PhraseQuery::new(
                        toks.iter()
                            .map(|t| Term::from_field_text(field, t))
                            .collect(),
                    ))
                };
                alts.push((
                    Occur::Should,
                    Box::new(BoostQuery::new(q, SYNONYM_WEIGHT * boost)),
                ));
            }
            Some(Box::new(BooleanQuery::new(alts)))
        };

        let plan = if synonyms {
            self.synonyms.plan(&parsed.words)
        } else {
            (0..parsed.words.len())
                .map(crate::synonyms::Segment::Word)
                .collect()
        };
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![];
        for seg in plan {
            match seg {
                crate::synonyms::Segment::Word(wi) => {
                    let toks = tokens_of(&parsed.words[wi]);
                    clauses.extend(word_clauses(toks, wi));
                }
                crate::synonyms::Segment::Synonym {
                    start, end, others, ..
                } => {
                    // como digitado: todas as palavras, como sempre
                    let mut typed: Vec<(Occur, Box<dyn Query>)> = vec![];
                    for wi in start..end {
                        let toks = tokens_of(&parsed.words[wi]);
                        typed.extend(word_clauses(toks, wi));
                    }
                    let mut any: Vec<(Occur, Box<dyn Query>)> = vec![];
                    if !typed.is_empty() {
                        any.push((Occur::Should, Box::new(BooleanQuery::new(typed))));
                    }
                    for o in others {
                        if let Some(q) = variant(tokens_of(&o)) {
                            any.push((Occur::Should, q));
                        }
                    }
                    if !any.is_empty() {
                        clauses.push((Occur::Must, Box::new(BooleanQuery::new(any))));
                    }
                }
            }
        }
        for p in &parsed.phrases {
            clauses.push((Occur::Must, qp.parse_query_lenient(&format!("\"{p}\"")).0));
        }
        for x in &parsed.excluded {
            let q = if x.contains(' ') {
                format!("\"{x}\"")
            } else {
                x.clone()
            };
            clauses.push((Occur::MustNot, qp.parse_query_lenient(&q).0));
        }
        if clauses.iter().all(|(o, _)| *o == Occur::MustNot) {
            // só exclusões: parte de todos os documentos
            clauses.push((Occur::Must, Box::new(AllQuery)));
        }
        Box::new(BooleanQuery::new(clauses))
    }

    /// Título e texto das URLs (para montar o contexto da resposta com IA).
    pub fn documents(
        &self,
        urls: &[String],
        max_chars: usize,
    ) -> Result<Vec<(String, String, String)>> {
        let f = self.fields;
        let searcher = self.reader.searcher();
        let mut out = vec![];
        for u in urls {
            let q = TermQuery::new(Term::from_field_text(f.url, u), IndexRecordOption::Basic);
            if let Some((_, addr)) = searcher
                .search(&q, &TopDocs::with_limit(1).order_by_score())?
                .first()
            {
                let d: TantivyDocument = searcher.doc(*addr)?;
                let s = |field| {
                    d.get_first(field)
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned()
                };
                let body: String = s(f.body).chars().take(max_chars).collect();
                out.push((u.clone(), s(f.title), body));
            }
        }
        Ok(out)
    }

    /// Percorre todos os documentos do índice (usado para popular vetores e vocabulário).
    pub fn for_each_doc(&self, mut cb: impl FnMut(&str, &str, &str, &str)) -> Result<usize> {
        let f = self.fields;
        let searcher = self.reader.searcher();
        let mut n = 0;
        for seg in searcher.segment_readers() {
            let store = seg.get_store_reader(64)?;
            for id in seg.doc_ids_alive() {
                let d: TantivyDocument = store.get(id)?;
                let s = |field| {
                    d.get_first(field)
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned()
                };
                cb(&s(f.url), &s(f.title), &s(f.description), &s(f.body));
                n += 1;
            }
        }
        Ok(n)
    }
}

/// Relevância textual de uma página para as palavras da busca, conferida no texto
/// armazenado (sem stemmer), para separar a palavra exata das variações que o BM25
/// também aceita. Vale também para o índice que já existe, sem reindexar.
struct Relevance {
    factor: f32,
    all_exact: bool,
}

impl Relevance {
    fn of(words: &[String], doc: &TantivyDocument, f: Fields, url: &str, host: &str) -> Self {
        let words: Vec<String> = words
            .iter()
            .flat_map(|w| {
                fold(w)
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|t| t.chars().count() >= 2)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        if words.is_empty() {
            return Self {
                factor: 1.0,
                all_exact: false,
            };
        }
        let get = |field: Field| {
            doc.get_first(field)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
        };
        let title = fold(&strip_bot_signature(get(f.title)));
        let body_raw = get(f.body);
        let body_cut = match body_raw.char_indices().nth(EXACT_SCAN_CHARS) {
            Some((i, _)) => &body_raw[..i],
            None => body_raw,
        };
        // o texto indexado antes desta correção ainda pode ter o user agent do crawler
        let text = fold(&format!(
            "{title} {} {} {url}",
            strip_bot_signature(get(f.description)),
            strip_bot_signature(body_cut),
        ));

        let mut sum = 0.0;
        let mut all_exact = true;
        let mut title_exact = true;
        for w in &words {
            let weight = if has_word(&text, w) {
                WORD_EXACT
            } else if inflections(w).iter().any(|v| has_word(&text, v)) {
                WORD_INFLECTED
            } else {
                WORD_LOOSE
            };
            if weight < WORD_EXACT {
                all_exact = false;
            }
            if !has_word(&title, w) {
                title_exact = false;
            }
            sum += weight;
        }
        let mut factor = sum / words.len() as f32;
        if title_exact {
            factor *= TITLE_EXACT_BOOST;
        }
        let nav = nav_boost(&words, host, url);
        if nav > 1.0 {
            all_exact = true;
        }
        Self {
            factor: factor * nav,
            all_exact,
        }
    }
}

/// `w` aparece como palavra inteira em `hay` (os dois já em `fold`).
fn has_word(hay: &str, w: &str) -> bool {
    let mut from = 0;
    while let Some(p) = hay[from..].find(w) {
        let start = from + p;
        let end = start + w.len();
        let before = hay[..start].chars().next_back();
        let after = hay[end..].chars().next();
        if !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric) {
            return true;
        }
        from = start + w.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Singular e plural mais comuns em português.
fn inflections(w: &str) -> Vec<String> {
    let mut v = vec![format!("{w}s"), format!("{w}es")];
    if let Some(s) = w.strip_suffix("es").filter(|s| s.chars().count() >= 3) {
        v.push(s.to_owned());
    }
    if let Some(s) = w.strip_suffix('s').filter(|s| s.chars().count() >= 3) {
        v.push(s.to_owned());
    }
    v
}

/// Bônus quando a busca é pelo nome do site.
fn nav_boost(words: &[String], host: &str, url: &str) -> f32 {
    let labels: Vec<&str> = host
        .split('.')
        .filter(|l| !l.is_empty() && !GENERIC_LABELS.contains(l))
        .collect();
    let Some(&domain) = labels.last() else {
        return 1.0;
    };
    let joined: String = words.concat();
    let is = |l: &str| l.len() >= 3 && (words.iter().any(|w| w == l) || joined == l);
    let mut boost = if is(domain) {
        NAV_DOMAIN_BOOST
    } else if labels.iter().any(|l| is(l)) {
        NAV_LABEL_BOOST
    } else {
        return 1.0;
    };
    // página inicial do próprio domínio (sem subdomínio além de www)
    let path = url
        .split_once("://")
        .map_or(url, |(_, r)| r)
        .split_once('/')
        .map_or("", |(_, p)| p);
    if is(domain) && labels.len() == 1 && (path.is_empty() || path == "/") {
        boost *= NAV_HOME_BOOST;
    }
    boost
}

fn regex_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if c.is_alphanumeric() || c == '-' {
            o.push(c);
        } else {
            o.push('\\');
            o.push(c);
        }
    }
    o
}

/// Snippet do trecho `n` (mesmos limites dos vetores), ~220 caracteres a partir de um começo
/// de frase, com as palavras da busca em <b>.
fn chunk_snippet(body: &str, n: usize, words: &[String]) -> Option<String> {
    let spans = crate::embed::chunk_spans(body, n + 1);
    let (a, b) = *spans.get(n)?;
    let text = body[a..b].trim();
    let wanted: Vec<String> = words
        .iter()
        .map(|w| crate::vocab::fold(w))
        .filter(|w| w.len() > 2)
        .collect();
    // começos de frase do trecho
    let mut starts = vec![0usize];
    for (i, c) in text.char_indices() {
        if matches!(c, '.' | '!' | '?') {
            starts.push(i + c.len_utf8());
        }
    }
    // a primeira frase com uma palavra da busca; senão, a primeira frase inteira do trecho
    // (os trechos depois do primeiro começam no meio de uma frase)
    let with_word = starts.iter().copied().find(|&st| {
        let end = text[st..]
            .find(['.', '!', '?'])
            .map(|e| st + e)
            .unwrap_or(text.len());
        text[st..end]
            .split(|c: char| !c.is_alphanumeric())
            .any(|t| wanted.iter().any(|w| *w == crate::vocab::fold(t)))
    });
    let start = with_word.unwrap_or(if n > 0 {
        starts.get(1).copied().filter(|i| *i < 200).unwrap_or(0)
    } else {
        0
    });
    let text = text[start..].trim_start();
    let mut cut: String = text.chars().take(220).collect();
    if cut.len() < text.len() {
        if let Some(i) = cut.rfind(' ') {
            cut.truncate(i);
        }
        cut.push('…');
    }
    if cut.trim().is_empty() {
        return None;
    }
    let mut out = String::with_capacity(cut.len() + 32);
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        let f = crate::vocab::fold(word);
        if wanted.iter().any(|w| *w == f) {
            out.push_str("<b>");
            out.push_str(&html_escape(word));
            out.push_str("</b>");
        } else {
            out.push_str(&html_escape(word));
        }
        word.clear();
    };
    for ch in cut.chars() {
        if ch.is_alphanumeric() {
            word.push(ch);
        } else {
            flush(&mut word, &mut out);
            out.push_str(&html_escape(&ch.to_string()));
        }
    }
    flush(&mut word, &mut out);
    Some(out)
}

/// Texto puro de um trecho em HTML (sem <b> e entidades), para o reranker.
fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

pub fn html_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {

    #[test]
    fn chunk_snippet_starts_at_sentence_and_bolds_words() {
        let filler = "Texto de abertura sobre outro assunto qualquer da página. ".repeat(30);
        let body = format!(
            "{filler}O pão de queijo mineiro leva polvilho azedo e queijo canastra. Asse em forno quente."
        );
        let spans = crate::embed::chunk_spans(&body, 4);
        let last = spans.len() - 1;
        let s = super::chunk_snippet(&body, last, &["queijo".into(), "de".into()]).unwrap();
        assert!(s.contains("<b>queijo</b>"), "{s}");
        assert!(!s.contains("<b>de</b>"), "palavras curtas não: {s}");
        assert!(super::chunk_snippet(&body, 9, &[]).is_none());
        let first = super::chunk_snippet(&body, 0, &[]).unwrap();
        assert!(
            first.starts_with("Texto de abertura") && first.ends_with('…'),
            "{first}"
        );
    }

    use super::*;

    #[test]
    fn portuguese_stemming_and_accents() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::open(dir.path()).unwrap();
        ix.upsert(&IndexDoc {
            url: "https://vinhos.com.br/tintos",
            host: "vinhos.com.br",
            title: "Vinhos tintos portugueses",
            description: "Seleção de rótulos do Douro",
            body: "Os melhores vinhos para acompanhar refeições",
            lang: "pt-br",
            fetched_at: 0,
        })
        .unwrap();
        ix.commit().unwrap();
        drop(ix);

        // "vinho" (singular) acha "vinhos"; sem acento acha com acento.
        // Obs: o stemmer Snowball não junta "-ção" com "-ções".
        let svc = SearchService::open(
            dir.path(),
            HostRanks::load(dir.path().join("x.tsv")),
            Arc::new(Vocab::load(dir.path().join("v.tsv"))),
            Arc::new(Signals::default()),
            Arc::new(OnceLock::new()),
        )
        .unwrap();
        for q in ["vinho tinto", "selecao", "refeicoes", "rotulo"] {
            let r = svc.search(q, 0, 5).unwrap();
            assert_eq!(r.hits.len(), 1, "query {q}");
        }
        let r = svc.search("melhores vinhos", 0, 5).unwrap();
        assert!(
            r.hits[0].snippet.contains("<b>"),
            "snippet {}",
            r.hits[0].snippet
        );
        assert_eq!(svc.search("vinho inexistentexyz", 0, 5).unwrap().total, 0);
    }

    fn open_with(docs: &[(&str, &str, &str, &str)]) -> (tempfile::TempDir, SearchService) {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::open(dir.path()).unwrap();
        for (url, host, title, body) in docs {
            ix.upsert(&IndexDoc {
                url,
                host,
                title,
                description: "",
                body,
                lang: "",
                fetched_at: 0,
            })
            .unwrap();
        }
        ix.commit().unwrap();
        drop(ix);
        let svc = SearchService::open(
            dir.path(),
            HostRanks::load(dir.path().join("x.tsv")),
            Arc::new(Vocab::load(dir.path().join("v.tsv"))),
            Arc::new(Signals::default()),
            Arc::new(OnceLock::new()),
        )
        .unwrap();
        (dir, svc)
    }

    #[test]
    fn exact_word_and_domain_beat_stem_collisions() {
        // "kobbe" e "kobbie" têm o mesmo radical de "kobbo" no stemmer português;
        // a página de erro só tem "kobbo" dentro do user agent do crawler.
        let (_d, svc) = open_with(&[
            (
                "https://noticias.com.br/inglaterra",
                "noticias.com.br",
                "Inglaterra x Espanha: palpite",
                "Kobbie Mainoo deve começar no meio-campo. Kobbie Mainoo é titular.",
            ),
            (
                "https://podcast.com.br/erdsee",
                "podcast.com.br",
                "Podcast Erdsee",
                "Nach dem Sieg über Kobbe kehrt Ged zurück",
            ),
            (
                "https://saae.gov.br/erro",
                "saae.gov.br",
                "Portal",
                "Erro. HTTP user agent: KobboBot/0.1 (+https://kobbo.com.br/bot)",
            ),
            (
                "https://kobbo.com.br/funcionalidades",
                "kobbo.com.br",
                "Funcionalidades · Kobbo",
                "Conheça as funcionalidades da plataforma: hierarquia, planos, agentes, \
                 integrações, relatórios, permissões e muito mais para a sua empresa.",
            ),
            (
                "https://kobbo.com.br/",
                "kobbo.com.br",
                "Kobbo — monte sua empresa com agentes",
                "A plataforma para montar uma empresa inteira com agentes de IA.",
            ),
        ]);
        let r = svc.search("kobbo", 0, 10).unwrap();
        let urls: Vec<&str> = r.hits.iter().map(|h| h.url.as_str()).collect();
        assert_eq!(urls[0], "https://kobbo.com.br/", "ordem: {urls:?}");
        assert_eq!(
            urls[1], "https://kobbo.com.br/funcionalidades",
            "ordem: {urls:?}"
        );
        assert_eq!(r.did_you_mean, None);
    }

    #[test]
    fn word_helpers() {
        assert!(has_word("conheca a kobbo hoje", "kobbo"));
        assert!(!has_word("kobbobot e kobbie", "kobbo"));
        assert!(has_word("ação kobbo", "kobbo"));
        assert!(!has_word("nãokobbo", "kobbo"));
        assert!(inflections("vinho").contains(&"vinhos".to_owned()));
        assert!(inflections("vinhos").contains(&"vinho".to_owned()));
        let w = vec!["kobbo".to_owned()];
        assert!(nav_boost(&w, "kobbo.com.br", "https://kobbo.com.br/") > NAV_DOMAIN_BOOST);
        assert_eq!(
            nav_boost(&w, "kobbo.com.br", "https://kobbo.com.br/blog"),
            NAV_DOMAIN_BOOST
        );
        assert_eq!(
            nav_boost(&w, "search.kobbo.com.br", "https://search.kobbo.com.br/"),
            NAV_DOMAIN_BOOST
        );
        assert_eq!(nav_boost(&w, "outro.com.br", "https://outro.com.br/"), 1.0);
        let two = vec!["sunny".to_owned(), "labs".to_owned()];
        assert!(nav_boost(&two, "sunnylabs.com.br", "https://sunnylabs.com.br/") > 1.0);
    }

    #[test]
    fn tolerant_to_prefix_and_typos() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Indexer::open(dir.path()).unwrap();
        for (url, title, body) in [
            (
                "https://sunnylabs.com.br/",
                "Sunnylabs — Instruments for numerical thinking",
                "Sun language and studio",
            ),
            (
                "https://outro.com.br/",
                "Laboratório de ideias",
                "Nada a ver com o outro",
            ),
            (
                "https://vinhos.com.br/",
                "Harmonização de vinhos",
                "Guia completo de harmonização",
            ),
        ] {
            ix.upsert(&IndexDoc {
                url,
                host: "",
                title,
                description: "",
                body,
                lang: "",
                fetched_at: 0,
            })
            .unwrap();
        }
        ix.commit().unwrap();
        drop(ix);
        let svc = SearchService::open(
            dir.path(),
            HostRanks::load(dir.path().join("x.tsv")),
            Arc::new(Vocab::load(dir.path().join("v.tsv"))),
            Arc::new(Signals::default()),
            Arc::new(OnceLock::new()),
        )
        .unwrap();
        let first = |q: &str| {
            svc.search(q, 0, 3)
                .unwrap()
                .hits
                .first()
                .map(|h| h.url.clone())
        };
        // prefixo (última palavra) e erros de digitação
        assert_eq!(
            first("sunnylab").as_deref(),
            Some("https://sunnylabs.com.br/"),
            "prefixo"
        );
        assert_eq!(
            first("sunylabs").as_deref(),
            Some("https://sunnylabs.com.br/"),
            "1 letra a menos"
        );
        assert_eq!(
            first("sunnylabz").as_deref(),
            Some("https://sunnylabs.com.br/"),
            "troca de letra"
        );
        assert_eq!(
            first("harmonizacão vinho").as_deref(),
            Some("https://vinhos.com.br/")
        );
        // exato continua na frente e palavras curtas não viram qualquer coisa
        assert_eq!(svc.search("sunnylabs", 0, 3).unwrap().total, 1);
        assert_eq!(svc.search("sol", 0, 3).unwrap().total, 0);
        // exclusão continua valendo com a tolerância
        assert_eq!(svc.search("sunnylab -numerical", 0, 3).unwrap().total, 0);
    }
}
