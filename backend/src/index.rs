//! Índice invertido com Tantivy (BM25), com analisador para português
//! (minúsculas + remoção de acentos + stemmer).

use anyhow::{Context, Result};
use std::path::Path;
use std::sync::{Arc, Mutex};

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::embed::Semantic;
use crate::query::{self, ParsedQuery};
use crate::rank::HostRanks;
use crate::signals::{Signals, norm_query};
use crate::vocab::{Vocab, fold};
use tantivy::DocAddress;
use tantivy::collector::{Count, DocSetCollector, TopDocs};
use tantivy::query::{
    AllQuery, BooleanQuery, BoostQuery, FuzzyTermQuery, Occur, Query, QueryParser, RegexQuery,
    TermQuery, TermSetQuery,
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
    pub host_rank: f32,
    pub click_boost: f32,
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
}

/// Candidatos do BM25 e da semântica que entram na fusão.
const BM25_CANDIDATES: usize = 200;
const SEMANTIC_CANDIDATES: usize = 100;
/// Reciprocal Rank Fusion
const RRF_K: f32 = 60.0;
const SEMANTIC_WEIGHT: f32 = 0.8;
/// Teto do bônus de HostRank para resultados que vieram só da semântica.
const SEMANTIC_ONLY_MAX_HOST_BOOST: f32 = 1.15;

pub struct SearchService {
    index: Index,
    reader: IndexReader,
    fields: Fields,
    ranks: Arc<HostRanks>,
    pub semantic: Arc<OnceLock<Arc<Semantic>>>,
    pub vocab: Arc<Vocab>,
    pub signals: Arc<Signals>,
}

struct Candidate {
    addr: DocAddress,
    bm25_rank: Option<usize>,
    bm25: Option<f32>,
    sem_rank: Option<usize>,
    sim: Option<f32>,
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
        self.search_with(raw, offset, limit, None)
    }

    /// Similaridade mínima da semântica agora (`None` sem busca semântica carregada).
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
        min_sim: Option<f32>,
    ) -> Result<SearchResults> {
        let started = std::time::Instant::now();
        let parsed = query::parse(raw);
        let correction = self.correction(raw, &parsed);
        let mut res = self.search_parsed(raw, &parsed, offset, limit, min_sim)?;
        if res.total == 0 {
            if let Some(c) = &correction {
                let p2 = query::parse(c);
                let mut r2 = self.search_parsed(c, &p2, offset, limit, min_sim)?;
                if r2.total > 0 {
                    r2.corrected_from = Some(raw.trim().to_owned());
                    r2.took_ms = started.elapsed().as_millis() as u64;
                    return Ok(r2);
                }
            }
        }
        res.did_you_mean = correction;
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
        min_sim: Option<f32>,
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
            Some(self.tolerant_query(parsed, &qp))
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
                TopDocs::with_limit(BM25_CANDIDATES.max(offset + limit)).order_by_score(),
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
                sim: None,
            })
            .collect();

        // ---- semântica ----
        let mut sem_only = 0usize;
        if let (Some(sem), false) = (self.semantic.get(), parsed.semantic.is_empty()) {
            res.semantic = true;
            let floor = min_sim.unwrap_or_else(|| sem.min_sim());
            let qv = sem.embedder.embed_query(&parsed.semantic)?;
            let near: Vec<(String, f32)> = sem
                .vectors
                .search(&qv, SEMANTIC_CANDIDATES)?
                .into_iter()
                .filter(|(url, sim)| *sim >= floor && !sem.is_hub(url))
                .collect();
            if !near.is_empty() {
                // da URL para o documento, aplicando os mesmos filtros/frases/exclusões
                let terms: Vec<Term> = near
                    .iter()
                    .map(|(u, _)| Term::from_field_text(f.url, u))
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
                for (url, sim) in near {
                    let Some(addr) = by_url.get(&url).copied() else {
                        continue;
                    };
                    if let Some(c) = cands.iter_mut().find(|c| c.addr == addr) {
                        c.sem_rank = Some(rank);
                        c.sim = Some(sim);
                    } else {
                        sem_only += 1;
                        cands.push(Candidate {
                            addr,
                            bm25_rank: None,
                            bm25: None,
                            sem_rank: Some(rank),
                            sim: Some(sim),
                        });
                    }
                    rank += 1;
                }
            }
        }
        res.total = bm25_total + sem_only;

        // ---- fusão + sinais ----
        let norm_q = norm_query(raw);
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
            let click_boost = self.signals.click_boost(&norm_q, &url);
            let rrf = c
                .bm25_rank
                .map(|r| 1.0 / (RRF_K + r as f32 + 1.0))
                .unwrap_or(0.0)
                + c.sem_rank
                    .map(|r| SEMANTIC_WEIGHT / (RRF_K + r as f32 + 1.0))
                    .unwrap_or(0.0);
            let score = rrf * 1000.0 * host_boost * click_boost;
            scored.push((score, c, doc, url, host, host_rank, click_boost));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));

        let snippets = match &text_q {
            Some(q) => {
                let mut g = SnippetGenerator::create(&searcher, &**q, f.body)?;
                g.set_max_num_chars(220);
                Some(g)
            }
            None => None,
        };
        for (score, c, doc, url, host, host_rank, click_boost) in
            scored.into_iter().skip(offset).take(limit)
        {
            let snippet = snippets
                .as_ref()
                .map(|g| g.snippet_from_doc(&doc))
                .filter(|s| !s.is_empty())
                .map(|s| s.to_html())
                .unwrap_or_else(|| {
                    let d = get(&doc, f.description);
                    let src = if d.is_empty() { get(&doc, f.body) } else { d };
                    html_escape(&src.chars().take(220).collect::<String>())
                });
            res.hits.push(Hit {
                url,
                host,
                title: get(&doc, f.title),
                snippet,
                score,
                bm25: c.bm25,
                semantic: c.sim,
                host_rank,
                click_boost,
            });
        }
        Ok(res)
    }

    /// Cada palavra precisa aparecer, valendo também:
    /// - prefixo, na última palavra ("sunnylab" → "sunnylabs", "vinh" → "vinhos")
    /// - erro de digitação: 1 letra a partir de 5 letras, 2 a partir de 9
    /// O termo exato pontua pelo BM25; as variações somam um peso pequeno e constante,
    /// então páginas com a palavra exata continuam na frente.
    fn tolerant_query(&self, parsed: &ParsedQuery, qp: &QueryParser) -> Box<dyn Query> {
        let f = self.fields;
        let Some(mut analyzer) = self.index.tokenizers().get(TOKENIZER) else {
            return qp.parse_query_lenient(&parsed.text).0;
        };
        let fields = [(f.title, 3.0f32), (f.description, 1.5), (f.body, 1.0)];
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![];
        let last = parsed.words.len().saturating_sub(1);
        for (wi, word) in parsed.words.iter().enumerate() {
            let mut toks = vec![];
            let mut ts = analyzer.token_stream(word);
            while ts.advance() {
                toks.push(ts.token().text.clone());
            }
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
                clauses.push((Occur::Must, Box::new(BooleanQuery::new(alts))));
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
