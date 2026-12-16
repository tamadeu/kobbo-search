//! Índice invertido com Tantivy (BM25), com analisador para português
//! (minúsculas + remoção de acentos + stemmer).

use anyhow::{Context, Result};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::rank::HostRanks;
use tantivy::collector::{Count, TopDocs};
use tantivy::query::QueryParser;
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
    pub bm25: f32,
    pub host_rank: f32,
}

#[derive(Debug, serde::Serialize)]
pub struct SearchResults {
    pub query: String,
    pub total: usize,
    pub offset: usize,
    pub took_ms: u64,
    pub hits: Vec<Hit>,
}

/// Quantos candidatos do BM25 entram no reranking.
const RERANK_CANDIDATES: usize = 200;

pub struct SearchService {
    index: Index,
    reader: IndexReader,
    fields: Fields,
    ranks: Arc<HostRanks>,
}

impl SearchService {
    pub fn open(path: &Path, ranks: Arc<HostRanks>) -> Result<Self> {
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
        })
    }

    pub fn num_docs(&self) -> u64 {
        self.reader.searcher().num_docs()
    }

    pub fn search(&self, query: &str, offset: usize, limit: usize) -> Result<SearchResults> {
        let started = std::time::Instant::now();
        let f = self.fields;
        let query_str = query.trim();
        let mut res = SearchResults {
            query: query_str.to_owned(),
            total: 0,
            offset,
            took_ms: 0,
            hits: vec![],
        };
        if query_str.is_empty() {
            return Ok(res);
        }
        let searcher = self.reader.searcher();

        let mut qp = QueryParser::for_index(&self.index, vec![f.title, f.description, f.body]);
        qp.set_field_boost(f.title, 3.0);
        qp.set_field_boost(f.description, 1.5);
        qp.set_conjunction_by_default(); // todos os termos precisam aparecer
        let (q, _errors) = qp.parse_query_lenient(query_str);

        let want = (offset + limit).max(RERANK_CANDIDATES);
        let (top, total) =
            searcher.search(&q, &(TopDocs::with_limit(want).order_by_score(), Count))?;
        res.total = total;

        let mut snippets = SnippetGenerator::create(&searcher, &*q, f.body)?;
        snippets.set_max_num_chars(220);
        let get = |doc: &TantivyDocument, field: Field| {
            doc.get_first(field)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned()
        };

        // rerank com HostRank, depois pagina
        let mut scored: Vec<(f32, f32, f32, tantivy::DocAddress, String)> =
            Vec::with_capacity(top.len());
        for (bm25, addr) in top {
            let doc: TantivyDocument = searcher.doc(addr)?;
            let host = get(&doc, f.host);
            let (norm, boost) = self.ranks.boost(&host);
            scored.push((bm25 * boost, bm25, norm, addr, host));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));

        for (score, bm25, host_rank, addr, host) in scored.into_iter().skip(offset).take(limit) {
            let doc: TantivyDocument = searcher.doc(addr)?;
            let snippet = snippets.snippet_from_doc(&doc);
            let snippet = if snippet.is_empty() {
                html_escape(
                    &get(&doc, f.description)
                        .chars()
                        .take(220)
                        .collect::<String>(),
                )
            } else {
                snippet.to_html()
            };
            res.hits.push(Hit {
                url: get(&doc, f.url),
                host,
                title: get(&doc, f.title),
                snippet,
                score,
                bm25,
                host_rank,
            });
        }
        res.took_ms = started.elapsed().as_millis() as u64;
        Ok(res)
    }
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
        let svc =
            SearchService::open(dir.path(), HostRanks::load(dir.path().join("x.tsv"))).unwrap();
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
}
