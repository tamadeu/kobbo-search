//! Índice invertido com Tantivy (BM25), com analisador para português
//! (minúsculas + remoção de acentos + stemmer).

use anyhow::{Context, Result};
use std::path::Path;
use std::sync::Mutex;
use tantivy::collector::TopDocs;
use tantivy::query::QueryParser;
use tantivy::schema::{
    FAST, Field, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing, TextOptions, Value,
};
use tantivy::tokenizer::{
    AsciiFoldingFilter, Language, LowerCaser, RemoveLongFilter, SimpleTokenizer, Stemmer,
    TextAnalyzer,
};
use tantivy::{Index, IndexWriter, ReloadPolicy, TantivyDocument, Term, doc};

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
    let text_only = TextOptions::default().set_indexing_options(indexing);

    let fields = Fields {
        url: b.add_text_field("url", STRING | STORED),
        host: b.add_text_field("host", STRING | STORED),
        title: b.add_text_field("title", text_stored.clone()),
        description: b.add_text_field("description", text_stored),
        body: b.add_text_field("body", text_only),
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

    pub fn commit(&self) -> Result<()> {
        self.writer.lock().unwrap().commit()?;
        Ok(())
    }
}

pub struct Hit {
    pub score: f32,
    pub url: String,
    pub title: String,
    pub description: String,
}

pub fn search(path: &Path, query: &str, limit: usize) -> Result<(usize, Vec<Hit>)> {
    let (index, f) = open_index(path)?;
    let reader = index
        .reader_builder()
        .reload_policy(ReloadPolicy::Manual)
        .try_into()?;
    let searcher = reader.searcher();

    let mut qp = QueryParser::for_index(&index, vec![f.title, f.description, f.body]);
    qp.set_field_boost(f.title, 3.0);
    qp.set_field_boost(f.description, 1.5);
    let (q, _errors) = qp.parse_query_lenient(query);

    let top = searcher.search(&q, &TopDocs::with_limit(limit).order_by_score())?;
    let total = searcher.num_docs() as usize;
    let get = |doc: &TantivyDocument, field: Field| {
        doc.get_first(field)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let hits = top
        .into_iter()
        .map(|(score, addr)| {
            let doc: TantivyDocument = searcher.doc(addr)?;
            Ok(Hit {
                score,
                url: get(&doc, f.url),
                title: get(&doc, f.title),
                description: get(&doc, f.description),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((total, hits))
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
        for q in ["vinho tinto", "selecao", "refeicoes", "rotulo"] {
            let (_, hits) = search(dir.path(), q, 5).unwrap();
            assert_eq!(hits.len(), 1, "query {q}");
        }
    }
}
