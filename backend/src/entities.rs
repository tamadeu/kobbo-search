//! Painel de entidades: a ficha ao lado dos resultados ("Paraná" → estado, capital,
//! população…). Base aberta, montada uma vez e atualizada de tempos em tempos:
//!
//! - fatos do Wikidata (CC0), só das entidades com página na Wikipedia em português;
//! - o parágrafo de abertura da Wikipedia (CC BY-SA), buscado na hora e guardado em cache.
//!
//! O dump do Wikidata (~140 GB comprimido) é lido em fluxo, sem ser salvo em disco: a
//! conexão é retomada com `Range` se cair. Cada importação gera um RocksDB novo em
//! `entities/gen-<data>`; o arquivo `entities/CURRENT` aponta a geração em uso e a troca
//! é atômica (a busca continua usando a anterior até a nova terminar).

use anyhow::{Context, Result, bail};
use rocksdb::{ColumnFamilyDescriptor, DB, Direction, IteratorMode, Options, WriteBatch};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tracing::{info, warn};

use crate::config::EntitiesConfig;
use crate::store::now_ms;

const CF_ENT: &str = "ent";
const CF_NAMES: &str = "names";
const CF_LABELS: &str = "labels";
const CF_WIKI: &str = "wiki";
const CF_META: &str = "meta";
const CF_GROUPS: &str = "groups";
const ALL_CFS: [&str; 6] = [CF_ENT, CF_NAMES, CF_LABELS, CF_WIKI, CF_META, CF_GROUPS];

/// Resumos da Wikipedia valem 30 dias no cache.
const WIKI_TTL_MS: u64 = 30 * 24 * 3600 * 1000;

/// Fatos mostrados na ficha, na ordem de prioridade (rótulo em português).
pub const FACTS: &[(&str, &str)] = &[
    ("P36", "Capital"),
    ("P17", "País"),
    ("P131", "Localização"),
    ("P1082", "População"),
    ("P2046", "Área"),
    ("P2044", "Altitude"),
    ("P6", "Chefe de governo"),
    ("P35", "Chefe de Estado"),
    ("P37", "Idioma oficial"),
    ("P38", "Moeda"),
    ("P569", "Nascimento"),
    ("P19", "Local de nascimento"),
    ("P570", "Morte"),
    ("P20", "Local de morte"),
    ("P27", "Nacionalidade"),
    ("P106", "Ocupação"),
    ("P571", "Fundação"),
    ("P112", "Fundação por"),
    ("P159", "Sede"),
    ("P169", "Diretor executivo"),
    ("P452", "Setor"),
    ("P1128", "Funcionários"),
    ("P50", "Autoria"),
    ("P57", "Direção"),
    ("P86", "Composição"),
    ("P175", "Intérprete"),
    ("P577", "Lançamento"),
    ("P136", "Gênero"),
    ("P2043", "Comprimento"),
    ("P2048", "Altura"),
    ("P26", "Cônjuge"),
    ("P69", "Formação"),
    ("P166", "Prêmios"),
    ("P749", "Controladora"),
    ("P495", "País de origem"),
    ("P407", "Idioma"),
];
/// Até quantos valores de um mesmo fato guardar (ex: ocupações).
const MAX_VALUES: usize = 3;

// ---------------------------------------------------------------- modelo

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "k", rename_all = "lowercase")]
pub enum Val {
    /// Outra entidade (Q-id)
    Item {
        id: String,
    },
    /// Número com unidade (Q-id da unidade) e ano de referência (ex: censo)
    Qty {
        n: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        year: Option<i32>,
    },
    /// Data no formato do Wikidata (+AAAA-MM-DD) e precisão (9 ano, 10 mês, 11 dia)
    Time {
        t: String,
        p: u8,
    },
    Text {
        s: String,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Fact {
    pub p: String,
    pub v: Vec<Val>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Entity {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub desc: String,
    /// título da página na Wikipedia em português
    pub title: String,
    /// em quantas Wikipedias a entidade tem página (medida de popularidade)
    pub sitelinks: u32,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default)]
    pub facts: Vec<Fact>,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub coord: Option<(f64, f64)>,
    /// arquivo do Wikimedia Commons (imagem principal; usada na etapa 2)
    #[serde(default)]
    pub image: Option<String>,
}

/// Como o nome casou com a entidade: rótulo > título da Wikipedia > apelido.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameKind {
    Alias = 1,
    Title = 2,
    Label = 3,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: String,
    pub kind: NameKind,
    pub sitelinks: u32,
}

impl Candidate {
    fn score(&self) -> f64 {
        (self.sitelinks.max(1) as f64)
            * match self.kind {
                NameKind::Label => 3.0,
                NameKind::Title => 2.0,
                NameKind::Alias => 1.0,
            }
    }
}

/// Resultado do reconhecimento: a entidade escolhida e outras que o nome também pode ser.
pub struct Linked {
    pub entity: Entity,
    pub others: Vec<(String, String, String)>, // (id, rótulo, descrição)
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Summary {
    pub extract: String,
    pub url: String,
}

/// Normalização dos nomes e das buscas: minúsculas, sem acento, só letras e dígitos.
pub fn norm_name(s: &str) -> String {
    let f = crate::vocab::fold(s);
    let mut out = String::with_capacity(f.len());
    for w in f
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Tira o que é pergunta e deixa o nome: "quem foi Santos Dumont?" → "santos dumont".
pub fn entity_query(q: &str) -> Option<String> {
    let t = q.trim();
    // operadores pedem a lista de resultados, não uma ficha
    if t.contains(':')
        || t.contains('"')
        || t.split_whitespace()
            .any(|w| w.starts_with('-') || w == "OR")
    {
        return None;
    }
    let mut n = norm_name(t);
    for p in [
        "o que e ",
        "o que sao ",
        "quem e ",
        "quem foi ",
        "quem sao ",
        "onde fica ",
        "onde e ",
        "qual e ",
        "sobre ",
    ] {
        if let Some(r) = n.strip_prefix(p) {
            n = r.to_owned();
            break;
        }
    }
    for p in ["o ", "a ", "os ", "as "] {
        if let Some(r) = n.strip_prefix(p) {
            n = r.to_owned();
            break;
        }
    }
    (n.chars().count() >= 2 && n.split(' ').count() <= 8).then_some(n)
}

/// Título sem o complemento entre parênteses: "Paraná (Argentina)" → "Paraná".
fn title_base(t: &str) -> &str {
    match t.rfind(" (") {
        Some(i) if t.ends_with(')') => &t[..i],
        _ => t,
    }
}

// ---------------------------------------------------------------- leitura do dump

#[derive(Deserialize, Default)]
struct LV {
    value: String,
}

#[derive(Deserialize, Default)]
struct Langs {
    pt: Option<LV>,
    #[serde(rename = "pt-br")]
    ptbr: Option<LV>,
    en: Option<LV>,
}

impl Langs {
    fn best(self) -> Option<String> {
        self.pt.or(self.ptbr).or(self.en).map(|l| l.value)
    }
    fn pt(self) -> Option<String> {
        self.pt.or(self.ptbr).map(|l| l.value)
    }
}

#[derive(Deserialize, Default)]
struct AliasLangs {
    pt: Option<Vec<LV>>,
    #[serde(rename = "pt-br")]
    ptbr: Option<Vec<LV>>,
}

#[derive(Deserialize)]
struct SiteLink {
    title: String,
}

#[derive(Deserialize)]
struct RawEntity<'a> {
    id: String,
    #[serde(default)]
    labels: Langs,
    #[serde(default)]
    descriptions: Langs,
    #[serde(default)]
    aliases: AliasLangs,
    #[serde(default)]
    sitelinks: HashMap<String, SiteLink>,
    #[serde(default, borrow)]
    claims: HashMap<String, &'a RawValue>,
}

#[derive(Deserialize)]
struct Stmt {
    mainsnak: Snak,
    #[serde(default)]
    rank: String,
    #[serde(default)]
    qualifiers: HashMap<String, Vec<Snak>>,
}

#[derive(Deserialize)]
struct Snak {
    #[serde(default)]
    datavalue: Option<DataValue>,
}

#[derive(Deserialize)]
struct DataValue {
    #[serde(rename = "type")]
    ty: String,
    value: serde_json::Value,
}

fn to_val(dv: &DataValue) -> Option<Val> {
    let v = &dv.value;
    match dv.ty.as_str() {
        "wikibase-entityid" => Some(Val::Item {
            id: v.get("id")?.as_str()?.to_owned(),
        }),
        "quantity" => {
            let n: f64 = v
                .get("amount")?
                .as_str()?
                .trim_start_matches('+')
                .parse()
                .ok()?;
            let unit = v
                .get("unit")
                .and_then(|u| u.as_str())
                .filter(|u| *u != "1")
                .and_then(|u| u.rsplit('/').next())
                .map(str::to_owned);
            Some(Val::Qty {
                n,
                unit,
                year: None,
            })
        }
        "time" => Some(Val::Time {
            t: v.get("time")?.as_str()?.to_owned(),
            p: v.get("precision")?.as_u64()? as u8,
        }),
        "string" => Some(Val::Text {
            s: v.as_str()?.to_owned(),
        }),
        "monolingualtext" => Some(Val::Text {
            s: v.get("text")?.as_str()?.to_owned(),
        }),
        "globecoordinate" => Some(Val::Text {
            s: format!(
                "{},{}",
                v.get("latitude")?.as_f64()?,
                v.get("longitude")?.as_f64()?
            ),
        }),
        _ => None,
    }
}

/// Ano de um valor de tempo do Wikidata ("+2022-01-01T00:00:00Z" → 2022).
fn year_of(t: &str) -> Option<i32> {
    let neg = t.starts_with('-');
    let digits: String = t
        .trim_start_matches(['+', '-'])
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let y: i32 = digits.parse().ok()?;
    Some(if neg { -y } else { y })
}

/// Escolhe os valores atuais de uma propriedade:
/// descarta os obsoletos, prefere os de rank "preferred", ignora os encerrados (P582)
/// quando há algum vigente e, para números com data (P585, ex: população), fica com o mais recente.
fn pick(stmts: Vec<Stmt>) -> Vec<Val> {
    let mut s: Vec<Stmt> = stmts
        .into_iter()
        .filter(|x| x.rank != "deprecated" && x.mainsnak.datavalue.is_some())
        .collect();
    if s.iter().any(|x| x.rank == "preferred") {
        s.retain(|x| x.rank == "preferred");
    }
    if s.iter().any(|x| !x.qualifiers.contains_key("P582")) {
        s.retain(|x| !x.qualifiers.contains_key("P582"));
    }
    let when = |x: &Stmt| -> Option<i32> {
        x.qualifiers
            .get("P585")?
            .iter()
            .find_map(|q| match q.datavalue.as_ref().and_then(to_val) {
                Some(Val::Time { t, .. }) => year_of(&t),
                _ => None,
            })
    };
    let mut vals: Vec<(Option<i32>, Val)> = s
        .iter()
        .filter_map(|x| {
            x.mainsnak
                .datavalue
                .as_ref()
                .and_then(to_val)
                .map(|v| (when(x), v))
        })
        .collect();
    if vals.len() > 1
        && vals.iter().all(|(_, v)| matches!(v, Val::Qty { .. }))
        && vals.iter().any(|(y, _)| y.is_some())
    {
        vals.sort_by_key(|(y, _)| std::cmp::Reverse(y.unwrap_or(i32::MIN)));
        vals.truncate(1);
    }
    let mut seen = HashSet::new();
    vals.into_iter()
        .filter(|(_, v)| seen.insert(serde_json::to_string(v).unwrap_or_default()))
        .take(MAX_VALUES)
        .map(|(y, v)| match v {
            Val::Qty { n, unit, .. } => Val::Qty { n, unit, year: y },
            v => v,
        })
        .collect()
}

fn claim(raw: &HashMap<String, &RawValue>, p: &str) -> Vec<Val> {
    raw.get(p)
        .and_then(|r| serde_json::from_str::<Vec<Stmt>>(r.get()).ok())
        .map(pick)
        .unwrap_or_default()
}

/// Uma linha do dump → entidade (só as que têm página na Wikipedia em português).
fn parse_line(line: &[u8]) -> Option<(Entity, Vec<String>, Vec<String>)> {
    let mut l = line;
    while let Some((&last, rest)) = l.split_last() {
        if matches!(last, b'\n' | b'\r' | b',' | b' ') {
            l = rest;
        } else {
            break;
        }
    }
    if l.first() != Some(&b'{') {
        return None;
    }
    let raw: RawEntity = serde_json::from_slice(l).ok()?;
    if !raw.id.starts_with('Q') {
        return None;
    }
    let title = raw.sitelinks.get("ptwiki")?.title.clone();
    let label = raw
        .labels
        .best()
        .unwrap_or_else(|| title_base(&title).to_owned());
    let aliases: Vec<String> = raw
        .aliases
        .pt
        .into_iter()
        .chain(raw.aliases.ptbr)
        .flatten()
        .map(|a| a.value)
        .collect();
    let types: Vec<String> = claim(&raw.claims, "P31")
        .into_iter()
        .filter_map(|v| match v {
            Val::Item { id } => Some(id),
            _ => None,
        })
        .collect();
    let mut facts = Vec::new();
    for (p, _) in FACTS {
        let v = claim(&raw.claims, p);
        if !v.is_empty() {
            facts.push(Fact {
                p: (*p).to_owned(),
                v,
            });
        }
    }
    let first_text = |p: &str| {
        claim(&raw.claims, p).into_iter().find_map(|v| match v {
            Val::Text { s } => Some(s),
            _ => None,
        })
    };
    let website =
        first_text("P856").filter(|u| u.starts_with("http://") || u.starts_with("https://"));
    let coord = first_text("P625").and_then(|s| {
        let (a, b) = s.split_once(',')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    let image = first_text("P18")
        .or_else(|| first_text("P41"))
        .or_else(|| first_text("P154"));

    let mut refs: Vec<String> = types.clone();
    for f in &facts {
        for v in &f.v {
            match v {
                Val::Item { id } => refs.push(id.clone()),
                Val::Qty { unit: Some(u), .. } => refs.push(u.clone()),
                _ => {}
            }
        }
    }
    let e = Entity {
        id: raw.id,
        label,
        desc: raw.descriptions.pt().unwrap_or_default(),
        title,
        sitelinks: raw.sitelinks.len() as u32,
        types,
        facts,
        website,
        coord,
        image,
    };
    Some((e, aliases, refs))
}

/// Leitor HTTP que retoma o download do ponto em que parou (`Range`) quando a conexão cai.
struct HttpReader {
    client: reqwest::blocking::Client,
    url: String,
    pos: u64,
    total: Option<u64>,
    resp: Option<reqwest::blocking::Response>,
    failures: u32,
    counter: Arc<AtomicU64>,
    total_out: Arc<AtomicU64>,
}

impl HttpReader {
    fn new(
        url: &str,
        ua: &str,
        counter: Arc<AtomicU64>,
        total_out: Arc<AtomicU64>,
    ) -> Result<Self> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(ua)
            .connect_timeout(Duration::from_secs(30))
            .timeout(None)
            .build()?;
        Ok(Self {
            client,
            url: url.to_owned(),
            pos: 0,
            total: None,
            resp: None,
            failures: 0,
            counter,
            total_out,
        })
    }

    fn connect(&mut self) -> std::io::Result<()> {
        let mut req = self.client.get(&self.url);
        if self.pos > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={}-", self.pos));
        }
        let resp = req.send().map_err(std::io::Error::other)?;
        let st = resp.status();
        if self.pos > 0 && st != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(std::io::Error::other(format!(
                "o servidor não retomou o download (HTTP {st})"
            )));
        }
        if !st.is_success() {
            return Err(std::io::Error::other(format!(
                "HTTP {st} ao baixar {}",
                self.url
            )));
        }
        if self.total.is_none() {
            self.total = resp.content_length().map(|l| l + self.pos);
            self.total_out
                .store(self.total.unwrap_or(0), Ordering::Relaxed);
        }
        self.resp = Some(resp);
        Ok(())
    }
}

impl Read for HttpReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.resp.is_none() {
                if let Err(e) = self.connect() {
                    self.failures += 1;
                    if self.failures > 30 {
                        return Err(e);
                    }
                    warn!(
                        "download do dump: {e}; tentando de novo ({}/30)",
                        self.failures
                    );
                    std::thread::sleep(Duration::from_secs((self.failures as u64 * 5).min(60)));
                    continue;
                }
            }
            match self.resp.as_mut().unwrap().read(buf) {
                Ok(0) => {
                    if self.total.is_some_and(|t| self.pos < t) {
                        warn!(
                            pos = self.pos,
                            "conexão do dump encerrada antes do fim; retomando"
                        );
                        self.resp = None;
                        continue;
                    }
                    return Ok(0);
                }
                Ok(n) => {
                    self.pos += n as u64;
                    self.failures = 0;
                    self.counter.store(self.pos, Ordering::Relaxed);
                    return Ok(n);
                }
                Err(e) => {
                    self.failures += 1;
                    if self.failures > 30 {
                        return Err(e);
                    }
                    warn!(pos = self.pos, "download do dump: {e}; retomando");
                    self.resp = None;
                    std::thread::sleep(Duration::from_secs((self.failures as u64 * 2).min(60)));
                }
            }
        }
    }
}

/// Conta os bytes lidos de um arquivo local (progresso).
struct CountingReader<R> {
    inner: R,
    counter: Arc<AtomicU64>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.counter.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

// ---------------------------------------------------------------- base

pub struct EntityDb {
    db: DB,
    pub generation: String,
}

fn open_db(path: &Path) -> Result<DB> {
    let mut opts = Options::default();
    opts.create_if_missing(true);
    opts.create_missing_column_families(true);
    opts.set_compression_type(rocksdb::DBCompressionType::Lz4);
    let cfs = ALL_CFS.map(|n| {
        let mut o = Options::default();
        o.set_compression_type(rocksdb::DBCompressionType::Lz4);
        ColumnFamilyDescriptor::new(n, o)
    });
    DB::open_cf_descriptors(&opts, path, cfs).with_context(|| format!("abrindo {}", path.display()))
}

fn name_key(norm: &str, id: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(norm.len() + id.len() + 1);
    k.extend_from_slice(norm.as_bytes());
    k.push(0);
    k.extend_from_slice(id.as_bytes());
    k
}

impl EntityDb {
    fn cf(&self, name: &str) -> &rocksdb::ColumnFamily {
        self.db.cf_handle(name).expect("column family")
    }

    pub fn get(&self, id: &str) -> Option<Entity> {
        let v = self.db.get_cf(self.cf(CF_ENT), id).ok()??;
        serde_json::from_slice(&v).ok()
    }

    /// Rótulo de qualquer entidade citada (das com ficha ou das buscadas na API).
    pub fn label(&self, id: &str) -> Option<String> {
        let v = self.db.get_cf(self.cf(CF_LABELS), id).ok()??;
        String::from_utf8(v).ok()
    }

    pub fn count(&self) -> u64 {
        self.meta("count").and_then(|s| s.parse().ok()).unwrap_or(0)
    }

    pub fn meta(&self, k: &str) -> Option<String> {
        let v = self.db.get_cf(self.cf(CF_META), k).ok()??;
        String::from_utf8(v).ok()
    }

    pub fn candidates(&self, norm: &str) -> Vec<Candidate> {
        let mut prefix = norm.as_bytes().to_vec();
        prefix.push(0);
        let mut best: HashMap<String, Candidate> = HashMap::new();
        let it = self.db.iterator_cf(
            self.cf(CF_NAMES),
            IteratorMode::From(&prefix, Direction::Forward),
        );
        for item in it.take(500) {
            let Ok((k, v)) = item else { break };
            if !k.starts_with(&prefix) {
                break;
            }
            if v.len() != 5 {
                continue;
            }
            let id = String::from_utf8_lossy(&k[prefix.len()..]).into_owned();
            let kind = match v[0] {
                3 => NameKind::Label,
                2 => NameKind::Title,
                _ => NameKind::Alias,
            };
            let sitelinks = u32::from_be_bytes([v[1], v[2], v[3], v[4]]);
            let c = Candidate {
                id: id.clone(),
                kind,
                sitelinks,
            };
            match best.get(&id) {
                Some(old) if old.kind >= kind => {}
                _ => {
                    best.insert(id, c);
                }
            }
        }
        let mut v: Vec<Candidate> = best.into_values().collect();
        v.sort_by(|a, b| {
            b.score()
                .total_cmp(&a.score())
                .then_with(|| a.id.cmp(&b.id))
        });
        v
    }

    /// Reconhece a entidade de uma busca já normalizada (ou a forçada por `?e=Q…`).
    pub fn link(&self, norm: &str, forced: Option<&str>) -> Option<Linked> {
        let cands = self.candidates(norm);
        let entity = match forced {
            Some(id) if cands.iter().any(|c| c.id == id) => self.get(id)?,
            _ => {
                let top = cands.first()?;
                // nome pouco conhecido casando só por apelido: melhor não arriscar
                let weak = top.kind == NameKind::Alias && top.sitelinks < 10;
                if top.sitelinks < 3 || weak {
                    return None;
                }
                self.get(&top.id)?
            }
        };
        let others = cands
            .iter()
            .filter(|c| c.id != entity.id && c.sitelinks >= 3)
            .take(3)
            .filter_map(|c| self.get(&c.id).map(|e| (e.id, e.label, e.desc)))
            .collect();
        Some(Linked { entity, others })
    }

    fn cached_summary(&self, title: &str) -> Option<(Summary, u64)> {
        let v = self.db.get_cf(self.cf(CF_WIKI), title).ok()??;
        let (s, ts): (Summary, u64) = serde_json::from_slice(&v).ok()?;
        Some((s, ts))
    }

    fn put_summary(&self, title: &str, s: &Summary) {
        if let Ok(v) = serde_json::to_vec(&(s, now_ms())) {
            let _ = self.db.put_cf(self.cf(CF_WIKI), title, v);
        }
    }
}

// ---------------------------------------------------------------- serviço

#[derive(Serialize, Clone, Debug, Default)]
pub struct EntitiesStatus {
    pub available: bool,
    pub count: u64,
    pub generation: Option<String>,
    pub imported_at: Option<u64>,
    pub source: Option<String>,
    pub running: bool,
    pub phase: String,
    pub bytes: u64,
    pub total_bytes: u64,
    pub lines: u64,
    pub kept: u64,
    pub started_at: Option<u64>,
    pub error: Option<String>,
    pub refresh_days: f64,
    /// a importação está rodando em outro processo (serviço `entities worker`)
    pub external: bool,
    /// cópia da base no S3 (geração), para restaurar sem reimportar
    pub s3_copy: Option<String>,
}

/// Progresso da importação em disco: outro processo (o admin da busca) lê para mostrar.
#[derive(Serialize, Deserialize, Default, Clone)]
struct ImportProgress {
    phase: String,
    started_at: Option<u64>,
    updated_at: u64,
    bytes: u64,
    total_bytes: u64,
    lines: u64,
    kept: u64,
    error: Option<String>,
    finished: bool,
}

const PROGRESS_FILE: &str = "IMPORT.json";
const S3_PREFIX: &str = "entities";

pub struct Entities {
    base: PathBuf,
    cfg: EntitiesConfig,
    cur: RwLock<Option<Arc<EntityDb>>>,
    running: AtomicBool,
    bytes: Arc<AtomicU64>,
    total_bytes: Arc<AtomicU64>,
    lines: AtomicU64,
    kept: AtomicU64,
    state: Mutex<(String, Option<u64>, Option<String>)>, // (fase, início, erro)
    http: reqwest::Client,
    wiki_sem: tokio::sync::Semaphore,
    s3: Mutex<Option<crate::s3::Store>>,
    s3_copy: Mutex<Option<String>>,
    /// processo só de importação: não mantém a base aberta (a busca abre)
    worker: AtomicBool,
    last_progress: Mutex<std::time::Instant>,
}

impl Entities {
    pub fn open(data_dir: &Path, cfg: EntitiesConfig) -> Arc<Self> {
        let me = Self::new(data_dir, cfg);
        if let Err(e) = me.reload() {
            warn!("painel de entidades: {e:#}");
        }
        me
    }

    /// Para o serviço de importação: nunca abre a base em uso (a busca a mantém aberta).
    pub fn open_for_worker(data_dir: &Path, cfg: EntitiesConfig) -> Arc<Self> {
        let me = Self::new(data_dir, cfg);
        me.worker.store(true, Ordering::SeqCst);
        me
    }

    fn new(data_dir: &Path, cfg: EntitiesConfig) -> Arc<Self> {
        let base = data_dir.join("entities");
        let me = Arc::new(Self {
            http: reqwest::Client::builder()
                .user_agent(cfg.user_agent.clone())
                .timeout(Duration::from_secs(8))
                .build()
                .unwrap_or_default(),
            base,
            cfg,
            cur: RwLock::new(None),
            running: AtomicBool::new(false),
            bytes: Arc::new(AtomicU64::new(0)),
            total_bytes: Arc::new(AtomicU64::new(0)),
            lines: AtomicU64::new(0),
            kept: AtomicU64::new(0),
            state: Mutex::new((String::new(), None, None)),
            wiki_sem: tokio::sync::Semaphore::new(4),
            s3: Mutex::new(None),
            s3_copy: Mutex::new(None),
            worker: AtomicBool::new(false),
            last_progress: Mutex::new(std::time::Instant::now()),
        });
        me
    }

    pub fn db(&self) -> Option<Arc<EntityDb>> {
        self.cur.read().unwrap().clone()
    }

    fn current_name(&self) -> Option<String> {
        std::fs::read_to_string(self.base.join("CURRENT"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains(".."))
    }

    /// Abre a geração apontada por CURRENT, se mudou (importada por este ou outro processo).
    pub fn reload(&self) -> Result<bool> {
        let Some(name) = self.current_name() else {
            return Ok(false);
        };
        if self.db().is_some_and(|d| d.generation == name) {
            return Ok(false);
        }
        let db = open_db(&self.base.join(&name))?;
        let edb = Arc::new(EntityDb {
            db,
            generation: name.clone(),
        });
        info!(geracao = %name, entidades = edb.count(), "painel de entidades carregado");
        *self.cur.write().unwrap() = Some(edb);
        Ok(true)
    }

    /// Recarrega quando outra importação (CLI) troca a geração; agenda a atualização periódica.
    pub fn spawn_background(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let m = me.clone();
                let _ = tokio::task::spawn_blocking(move || m.reload()).await;
            }
        });
        // a atualização periódica fica com o serviço `entities worker`: aqui, cada deploy
        // matava a importação no meio (ela leva horas)
    }

    /// Bucket S3 para a cópia da base. Sem base local, restaura de lá em segundo plano.
    pub fn set_store(self: &Arc<Self>, store: Option<crate::s3::Store>) {
        let Some(store) = store else { return };
        *self.s3.lock().unwrap() = Some(store);
        let me = self.clone();
        tokio::spawn(async move {
            me.refresh_s3_copy().await;
            if me.db().is_none() && !me.worker.load(Ordering::Relaxed) {
                match me.restore_from_s3().await {
                    Ok(true) => {}
                    Ok(false) => {}
                    Err(e) => warn!("restaurando entidades do S3: {e:#}"),
                }
            }
        });
    }

    fn store(&self) -> Option<crate::s3::Store> {
        self.s3.lock().unwrap().clone()
    }

    async fn refresh_s3_copy(&self) {
        let Some(store) = self.store() else { return };
        let latest = crate::s3::get_bytes(&store, &format!("{S3_PREFIX}/LATEST"))
            .await
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| s.starts_with("gen-") && !s.contains('/'));
        *self.s3_copy.lock().unwrap() = latest;
    }

    /// Envia a geração (já fechada) ao S3: arquivos primeiro, `LATEST` por último.
    async fn snapshot_to_s3(&self, generation: &str) -> Result<u64> {
        use object_store::ObjectStoreExt as _;
        let store = self.store().context("S3 não configurado")?;
        let dir = self.base.join(generation);
        let mut total = 0u64;
        for e in std::fs::read_dir(&dir)?.flatten() {
            if e.file_type().is_ok_and(|t| t.is_file()) {
                let name = e.file_name().to_string_lossy().into_owned();
                if name == "LOCK" || name.starts_with("LOG") {
                    continue;
                }
                total += crate::s3::upload_file(
                    &store,
                    &format!("{S3_PREFIX}/{generation}/{name}"),
                    &e.path(),
                )
                .await?;
            }
        }
        crate::s3::put_bytes(
            &store,
            &format!("{S3_PREFIX}/LATEST"),
            generation.as_bytes().to_vec(),
        )
        .await?;
        // cópias antigas
        for o in crate::s3::list(&store, S3_PREFIX).await.unwrap_or_default() {
            let key = o.location.to_string();
            let g = key.split('/').nth(1).unwrap_or_default();
            if g.starts_with("gen-") && g != generation {
                let _ = store.delete(&o.location).await;
            }
        }
        *self.s3_copy.lock().unwrap() = Some(generation.to_owned());
        info!(
            geracao = generation,
            bytes = total,
            "cópia das entidades no S3"
        );
        Ok(total)
    }

    /// Baixa a última cópia do S3 quando não há base local. `true` se restaurou.
    pub async fn restore_from_s3(&self) -> Result<bool> {
        let Some(store) = self.store() else {
            return Ok(false);
        };
        self.refresh_s3_copy().await;
        let Some(generation) = self.s3_copy.lock().unwrap().clone() else {
            return Ok(false);
        };
        if self.current_name().as_deref() == Some(generation.as_str())
            && self.base.join(&generation).exists()
        {
            return Ok(false);
        }
        info!(geracao = %generation, "restaurando entidades do S3");
        let part = self
            .base
            .join(format!("{generation}.part-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&part);
        std::fs::create_dir_all(&part)?;
        let prefix = format!("{S3_PREFIX}/{generation}/");
        let mut total = 0u64;
        for o in crate::s3::list(&store, &prefix).await? {
            let key = o.location.to_string();
            let name = key.rsplit('/').next().unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            total += crate::s3::download_file(&store, &key, &part.join(name)).await?;
        }
        let dest = self.base.join(&generation);
        if dest.exists() {
            // outro processo restaurou ao mesmo tempo
            let _ = std::fs::remove_dir_all(&part);
        } else {
            std::fs::rename(&part, &dest)?;
        }
        let tmp = self.base.join("CURRENT.tmp");
        std::fs::write(&tmp, &generation)?;
        std::fs::rename(&tmp, self.base.join("CURRENT"))?;
        if !self.worker.load(Ordering::Relaxed) {
            self.reload()?;
        }
        info!(geracao = %generation, bytes = total, "entidades restauradas do S3");
        Ok(true)
    }

    /// Serviço só de importação (`kobbo-search entities worker`), separado da busca para os
    /// deploys dela não interromperem a importação. Sem base, restaura do S3 ou importa;
    /// depois reimporta a cada ENTITIES_REFRESH_DAYS. Reiniciar o serviço não duplica nada.
    pub async fn run_worker(self: Arc<Self>) -> Result<()> {
        self.worker.store(true, Ordering::SeqCst);
        // a busca abre a base; este processo não a segura
        *self.cur.write().unwrap() = None;
        loop {
            let age_days = self.current_age_days();
            let due = match age_days {
                None => true,
                Some(d) => self.cfg.refresh_days > 0.0 && d > self.cfg.refresh_days,
            };
            if age_days.is_none() {
                match self.restore_from_s3().await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(e) => warn!("restaurando entidades do S3: {e:#}"),
                }
            }
            if due {
                if !self.running.swap(true, Ordering::SeqCst) {
                    let me = self.clone();
                    let src = self.cfg.dump_url.clone();
                    let r = tokio::task::spawn_blocking(move || me.import_now(&src)).await;
                    match r {
                        Ok(Ok(n)) => info!(entidades = n, "importação do worker concluída"),
                        Ok(Err(e)) => {
                            warn!("importação do worker falhou: {e:#}; nova tentativa em 1 h");
                        }
                        Err(e) => warn!("importação do worker: {e}"),
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    }

    /// Idade da geração em uso, pela data do arquivo CURRENT.
    fn current_age_days(&self) -> Option<f64> {
        let name = self.current_name()?;
        if !self.base.join(&name).exists() {
            return None;
        }
        let m = std::fs::metadata(self.base.join("CURRENT"))
            .ok()?
            .modified()
            .ok()?;
        Some(m.elapsed().unwrap_or_default().as_secs_f64() / 86_400.0)
    }

    fn write_progress(&self, finished: bool) {
        let st = self.state.lock().unwrap().clone();
        let p = ImportProgress {
            phase: st.0,
            started_at: st.1,
            updated_at: now_ms(),
            bytes: self.bytes.load(Ordering::Relaxed),
            total_bytes: self.total_bytes.load(Ordering::Relaxed),
            lines: self.lines.load(Ordering::Relaxed),
            kept: self.kept.load(Ordering::Relaxed),
            error: st.2,
            finished,
        };
        let _ = std::fs::create_dir_all(&self.base);
        let tmp = self.base.join("IMPORT.json.tmp");
        if std::fs::write(&tmp, serde_json::to_vec(&p).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(tmp, self.base.join(PROGRESS_FILE));
        }
    }

    /// Grava o progresso no máximo a cada 10 s.
    fn progress_tick(&self) {
        let mut last = self.last_progress.lock().unwrap();
        if last.elapsed() >= Duration::from_secs(10) {
            *last = std::time::Instant::now();
            drop(last);
            self.write_progress(false);
        }
    }

    fn read_progress(&self) -> Option<ImportProgress> {
        serde_json::from_slice(&std::fs::read(self.base.join(PROGRESS_FILE)).ok()?).ok()
    }

    pub fn status(&self) -> EntitiesStatus {
        let db = self.db();
        let running_here = self.running.load(Ordering::Relaxed);
        if !running_here {
            if let Some(p) = self.read_progress().filter(|p| !p.finished) {
                let fresh = now_ms().saturating_sub(p.updated_at) < 120_000;
                return EntitiesStatus {
                    available: db.is_some(),
                    count: db.as_ref().map(|d| d.count()).unwrap_or(0),
                    generation: db.as_ref().map(|d| d.generation.clone()),
                    imported_at: db
                        .as_ref()
                        .and_then(|d| d.meta("finished_at"))
                        .and_then(|s| s.parse().ok()),
                    source: db.as_ref().and_then(|d| d.meta("source")),
                    running: fresh,
                    phase: if fresh {
                        p.phase
                    } else {
                        "interrompida".into()
                    },
                    bytes: p.bytes,
                    total_bytes: p.total_bytes,
                    lines: p.lines,
                    kept: p.kept,
                    started_at: p.started_at,
                    error: if fresh {
                        p.error
                    } else {
                        Some(
                            "A importação parou no meio: o processo que importava reiniciou (deploy?). \
                             Rode o serviço `entities worker` separado da busca."
                                .into(),
                        )
                    },
                    refresh_days: self.cfg.refresh_days,
                    external: fresh,
                    s3_copy: self.s3_copy.lock().unwrap().clone(),
                };
            }
        }
        let st = self.state.lock().unwrap().clone();
        EntitiesStatus {
            available: db.is_some(),
            count: db.as_ref().map(|d| d.count()).unwrap_or(0),
            generation: db.as_ref().map(|d| d.generation.clone()),
            imported_at: db
                .as_ref()
                .and_then(|d| d.meta("finished_at"))
                .and_then(|s| s.parse().ok()),
            source: db.as_ref().and_then(|d| d.meta("source")),
            running: self.running.load(Ordering::Relaxed),
            phase: st.0,
            bytes: self.bytes.load(Ordering::Relaxed),
            total_bytes: self.total_bytes.load(Ordering::Relaxed),
            lines: self.lines.load(Ordering::Relaxed),
            kept: self.kept.load(Ordering::Relaxed),
            started_at: st.1,
            error: st.2,
            refresh_days: self.cfg.refresh_days,
            external: false,
            s3_copy: self.s3_copy.lock().unwrap().clone(),
        }
    }

    fn set_phase(&self, p: &str) {
        info!(fase = p, "importação de entidades");
        self.state.lock().unwrap().0 = p.to_owned();
        self.write_progress(false);
    }

    /// Começa uma importação em segundo plano. Retorna false se já houver uma rodando.
    pub fn spawn_import(self: Arc<Self>, source: Option<String>) -> bool {
        if self.running.swap(true, Ordering::SeqCst) {
            return false;
        }
        tokio::task::spawn_blocking(move || {
            let src = source.unwrap_or_else(|| self.cfg.dump_url.clone());
            if let Err(e) = self.import_now(&src) {
                warn!("importação de entidades falhou: {e:#}");
            }
        });
        true
    }

    /// Importa (bloqueante). Usado pela CLI e pela tarefa em segundo plano.
    pub fn import_now(&self, source: &str) -> Result<u64> {
        self.running.store(true, Ordering::SeqCst);
        {
            let mut s = self.state.lock().unwrap();
            *s = ("baixando e lendo o dump".into(), Some(now_ms()), None);
        }
        for c in [&self.lines, &self.kept] {
            c.store(0, Ordering::Relaxed);
        }
        self.bytes.store(0, Ordering::Relaxed);
        self.total_bytes.store(0, Ordering::Relaxed);
        let r = self.import_inner(source);
        {
            let mut s = self.state.lock().unwrap();
            match &r {
                Ok(_) => s.0 = "concluída".into(),
                Err(e) => {
                    s.0 = "falhou".into();
                    s.2 = Some(format!("{e:#}"));
                }
            }
        }
        self.write_progress(true);
        self.running.store(false, Ordering::SeqCst);
        r
    }

    fn import_inner(&self, source: &str) -> Result<u64> {
        std::fs::create_dir_all(&self.base)?;
        let generation = format!("gen-{}", chrono::Utc::now().format("%Y%m%dT%H%M%SZ"));
        let dir = self.base.join(&generation);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        let db = open_db(&dir)?;
        let edb = EntityDb {
            db,
            generation: generation.clone(),
        };

        let is_http = source.starts_with("http://") || source.starts_with("https://");
        let raw: Box<dyn Read + Send> = if is_http {
            Box::new(HttpReader::new(
                source,
                &self.cfg.user_agent,
                self.bytes.clone(),
                self.total_bytes.clone(),
            )?)
        } else {
            let f = std::fs::File::open(source).with_context(|| format!("abrindo {source}"))?;
            self.total_bytes.store(
                f.metadata().map(|m| m.len()).unwrap_or(0),
                Ordering::Relaxed,
            );
            Box::new(CountingReader {
                inner: f,
                counter: self.bytes.clone(),
            })
        };
        let raw = BufReader::with_capacity(1 << 20, raw);
        let gz = source.ends_with(".gz") || is_http;
        let mut lines: Box<dyn BufRead> = if gz {
            Box::new(BufReader::with_capacity(
                4 << 20,
                flate2::bufread::MultiGzDecoder::new(raw),
            ))
        } else {
            Box::new(raw)
        };

        let finder = memchr::memmem::Finder::new(b"\"ptwiki\"");
        let (ent, names, labels, groups) = (
            edb.cf(CF_ENT),
            edb.cf(CF_NAMES),
            edb.cf(CF_LABELS),
            edb.cf(CF_GROUPS),
        );
        let mut batch = WriteBatch::default();
        let mut kept_ids: HashSet<String> = HashSet::new();
        let mut refs: HashSet<String> = HashSet::new();
        let mut buf = Vec::with_capacity(1 << 20);
        let mut n_lines = 0u64;
        loop {
            buf.clear();
            if lines.read_until(b'\n', &mut buf)? == 0 {
                break;
            }
            n_lines += 1;
            if n_lines % 4096 == 0 {
                self.lines.store(n_lines, Ordering::Relaxed);
            }
            if finder.find(&buf).is_none() {
                continue;
            }
            let Some((e, aliases, r)) = parse_line(&buf) else {
                continue;
            };
            refs.extend(r);
            let sl = e.sitelinks.to_be_bytes();
            let mut add_name = |n: &str, kind: NameKind| {
                let norm = norm_name(n);
                if !norm.is_empty() && norm.len() < 200 {
                    batch.put_cf(
                        names,
                        name_key(&norm, &e.id),
                        [kind as u8, sl[0], sl[1], sl[2], sl[3]],
                    );
                }
            };
            // mesma chave grava por cima: do mais fraco para o mais forte
            for a in &aliases {
                add_name(a, NameKind::Alias);
            }
            add_name(title_base(&e.title), NameKind::Title);
            add_name(&e.label, NameKind::Label);
            batch.put_cf(labels, &e.id, e.label.as_bytes());
            if let Some(g) = e.group_key() {
                batch.put_cf(groups, group_entry(&g, e.sitelinks, &e.id), []);
            }
            batch.put_cf(ent, &e.id, serde_json::to_vec(&e)?);
            kept_ids.insert(e.id);
            if batch.len() >= 20_000 {
                edb.db.write(std::mem::take(&mut batch))?;
                self.progress_tick();
            }
            self.kept.store(kept_ids.len() as u64, Ordering::Relaxed);
        }
        edb.db.write(batch)?;
        self.lines.store(n_lines, Ordering::Relaxed);
        if kept_ids.is_empty() {
            drop(edb);
            let _ = std::fs::remove_dir_all(&dir);
            bail!("nenhuma entidade com página na Wikipedia em português encontrada em {source}");
        }

        // rótulos das entidades citadas que não têm ficha própria (tipos, unidades…)
        let missing: Vec<String> = refs.into_iter().filter(|r| !kept_ids.contains(r)).collect();
        self.set_phase(&format!("buscando {} nomes no Wikidata", missing.len()));
        if let Err(e) = self.fetch_labels(&edb, &missing) {
            warn!("nomes faltantes do Wikidata: {e:#} (a ficha mostra só os que já tem)");
        }

        self.set_phase("compactando a base");
        let count = kept_ids.len() as u64;
        for (k, v) in [
            ("count", count.to_string()),
            ("source", source.to_owned()),
            ("finished_at", now_ms().to_string()),
            ("lines", n_lines.to_string()),
        ] {
            edb.db.put_cf(edb.cf(CF_META), k, v)?;
        }
        for cf in [CF_ENT, CF_NAMES, CF_LABELS, CF_GROUPS] {
            edb.db
                .compact_range_cf(edb.cf(cf), None::<&[u8]>, None::<&[u8]>);
        }
        edb.db.flush()?;
        drop(edb);

        // cópia no S3 antes de ativar: se o volume se perder, volta sem reimportar
        if self.store().is_some() {
            self.set_phase("enviando cópia para o S3");
            let r = tokio::runtime::Handle::try_current()
                .map_err(anyhow::Error::from)
                .and_then(|h| h.block_on(self.snapshot_to_s3(&generation)));
            if let Err(e) = r {
                warn!("cópia das entidades no S3 falhou: {e:#} (a base local vale assim mesmo)");
            }
        }

        // troca atômica: escreve CURRENT e abre a nova geração
        let tmp = self.base.join("CURRENT.tmp");
        std::fs::write(&tmp, &generation)?;
        std::fs::rename(&tmp, self.base.join("CURRENT"))?;
        if !self.worker.load(Ordering::Relaxed) {
            self.reload()?;
        }
        self.cleanup_old(&generation);
        info!(entidades = count, linhas = n_lines, geracao = %generation, "importação de entidades concluída");
        Ok(count)
    }

    /// Apaga gerações antigas (depois de um tempo, para buscas em andamento terminarem).
    fn cleanup_old(&self, keep: &str) {
        let base = self.base.clone();
        let keep = keep.to_owned();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(120));
            if let Ok(rd) = std::fs::read_dir(&base) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.starts_with("gen-") && name != keep {
                        let _ = std::fs::remove_dir_all(e.path());
                    }
                }
            }
        });
    }

    fn fetch_labels(&self, edb: &EntityDb, ids: &[String]) -> Result<()> {
        if ids.is_empty() || self.cfg.wikidata_api.is_empty() {
            return Ok(());
        }
        let client = reqwest::blocking::Client::builder()
            .user_agent(self.cfg.user_agent.clone())
            .timeout(Duration::from_secs(30))
            .build()?;
        let cf = edb.cf(CF_LABELS);
        for chunk in ids.chunks(50) {
            let url = format!(
                "{}?action=wbgetentities&format=json&formatversion=2&props=labels&languages=pt|pt-br|en&ids={}",
                self.cfg.wikidata_api,
                chunk.join("|")
            );
            let mut tries = 0;
            let v: serde_json::Value = loop {
                match client
                    .get(&url)
                    .send()
                    .and_then(|r| r.error_for_status())
                    .and_then(|r| r.json())
                {
                    Ok(v) => break v,
                    Err(e) if tries < 3 => {
                        tries += 1;
                        warn!("wbgetentities: {e}; tentando de novo");
                        std::thread::sleep(Duration::from_secs(5 * tries));
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            let mut batch = WriteBatch::default();
            if let Some(ents) = v.get("entities").and_then(|e| e.as_object()) {
                for (id, e) in ents {
                    let l = e.get("labels");
                    let pick = ["pt", "pt-br", "en"]
                        .iter()
                        .find_map(|lang| l?.get(lang)?.get("value")?.as_str());
                    if let Some(label) = pick {
                        batch.put_cf(cf, id, label.as_bytes());
                    }
                }
            }
            edb.db.write(batch)?;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Parágrafo de abertura da Wikipedia (cache de 30 dias).
    pub async fn summary(&self, id: &str) -> Result<Option<Summary>> {
        let Some(db) = self.db() else { return Ok(None) };
        let Some(e) = db.get(id) else { return Ok(None) };
        if let Some((s, ts)) = db.cached_summary(&e.title) {
            if now_ms().saturating_sub(ts) < WIKI_TTL_MS {
                return Ok(Some(s).filter(|s| !s.extract.is_empty()));
            }
        }
        let _permit = self.wiki_sem.acquire().await?;
        let resp: serde_json::Value = self
            .http
            .get(&self.cfg.wikipedia_api)
            .query(&[
                ("action", "query"),
                ("format", "json"),
                ("formatversion", "2"),
                ("prop", "extracts"),
                ("exintro", "1"),
                ("explaintext", "1"),
                ("exsentences", "4"),
                ("redirects", "1"),
                ("titles", e.title.as_str()),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let extract = resp
            .pointer("/query/pages/0/extract")
            .and_then(|v| v.as_str())
            .map(clean_extract)
            .unwrap_or_default();
        let s = Summary {
            extract,
            url: self.wiki_url(&e.title),
        };
        db.put_summary(&e.title, &s);
        Ok(Some(s).filter(|s| !s.extract.is_empty()))
    }

    pub fn wiki_url(&self, title: &str) -> String {
        let base = self
            .cfg
            .wikipedia_api
            .trim_end_matches("/w/api.php")
            .trim_end_matches('/');
        let path: String = url::form_urlencoded::byte_serialize(title.replace(' ', "_").as_bytes())
            .collect::<String>()
            .replace("%2F", "/")
            .replace("%3A", ":");
        format!("{base}/wiki/{path}")
    }
}

/// Limpa o texto vindo da Wikipedia: parênteses vazios de pronúncia, espaços duplos e
/// tamanho máximo (corta numa frase).
fn clean_extract(s: &str) -> String {
    let mut t = s.replace("( )", "").replace("()", "").replace("  ", " ");
    t = t.lines().next().unwrap_or("").trim().to_owned();
    if t.chars().count() > 600 {
        let cut: String = t.chars().take(600).collect();
        t = match cut.rfind(". ") {
            Some(i) if i > 200 => cut[..=i].to_owned(),
            _ => format!("{}…", cut.trim_end()),
        };
    }
    t
}

// ---------------------------------------------------------------- imagem (Wikimedia Commons)

/// Crédito e endereço da imagem principal (miniatura de 500 px, tamanho padrão da Wikimedia).
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ImageInfo {
    pub thumb: String,
    pub page: String,
    pub author: String,
    pub license: String,
    #[serde(default)]
    pub license_url: Option<String>,
}

/// Largura pedida à Wikimedia: tamanhos fora da lista padrão são limitados por eles.
const THUMB_WIDTH: u32 = 500;
/// Tamanho máximo de uma miniatura aceita.
const MAX_IMAGE_BYTES: usize = 3 << 20;

/// Texto simples a partir do HTML do Commons (o campo Artist vem com links e spans).
pub fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.chars().count() > 80 {
        format!("{}…", out.chars().take(80).collect::<String>().trim_end())
    } else {
        out
    }
}

/// Nome estável do arquivo em cache para um arquivo do Commons.
fn image_cache_name(file: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in file.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}-{THUMB_WIDTH}")
}

impl Entities {
    fn images_dir(&self) -> PathBuf {
        self.base.join("images")
    }

    /// Autor, licença e miniatura da imagem (cache de 30 dias; "sem imagem" vale 1 dia).
    pub async fn image_info(&self, file: &str) -> Result<Option<ImageInfo>> {
        let Some(db) = self.db() else { return Ok(None) };
        let key = format!("img:{file}");
        if let Ok(Some(v)) = db.db.get_cf(db.cf(CF_WIKI), &key) {
            if let Ok((info, ts)) = serde_json::from_slice::<(Option<ImageInfo>, u64)>(&v) {
                let ttl = if info.is_some() {
                    WIKI_TTL_MS
                } else {
                    86_400_000
                };
                if now_ms().saturating_sub(ts) < ttl {
                    return Ok(info);
                }
            }
        }
        if self.cfg.commons_api.is_empty() {
            return Ok(None);
        }
        let _permit = self.wiki_sem.acquire().await?;
        let title = format!("File:{file}");
        let width = THUMB_WIDTH.to_string();
        let resp: serde_json::Value = self
            .http
            .get(&self.cfg.commons_api)
            .query(&[
                ("action", "query"),
                ("format", "json"),
                ("formatversion", "2"),
                ("prop", "imageinfo"),
                ("titles", title.as_str()),
                ("iiprop", "url|mime|extmetadata"),
                ("iiurlwidth", width.as_str()),
                (
                    "iiextmetadatafilter",
                    "Artist|Credit|LicenseShortName|LicenseUrl",
                ),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let ii = resp.pointer("/query/pages/0/imageinfo/0");
        let meta = |k: &str| {
            ii.and_then(|i| i.pointer(&format!("/extmetadata/{k}/value")))
                .and_then(|v| v.as_str())
                .map(strip_html)
                .filter(|s| !s.is_empty())
        };
        let info = (|| {
            let ii = ii?;
            let thumb = ii.get("thumburl")?.as_str()?.to_owned();
            let page = ii.get("descriptionurl")?.as_str()?.to_owned();
            // sem licença conhecida não dá para dar o crédito: melhor não mostrar
            let license = meta("LicenseShortName")?;
            let author = meta("Artist")
                .or_else(|| meta("Credit"))
                .unwrap_or_else(|| "autor desconhecido".into());
            let license_url = ii
                .pointer("/extmetadata/LicenseUrl/value")
                .and_then(|v| v.as_str())
                .filter(|u| u.starts_with("http"))
                .map(str::to_owned);
            Some(ImageInfo {
                thumb,
                page,
                author,
                license,
                license_url,
            })
        })();
        if let Ok(v) = serde_json::to_vec(&(&info, now_ms())) {
            let _ = db.db.put_cf(db.cf(CF_WIKI), &key, v);
        }
        Ok(info)
    }

    /// Imagem da entidade, servida pelo nosso servidor (o navegador não fala com a Wikimedia).
    /// Retorna (bytes, content-type). Fica em cache no disco, fora das gerações da base.
    pub async fn image_bytes(&self, id: &str) -> Result<Option<(Vec<u8>, String)>> {
        let Some(db) = self.db() else { return Ok(None) };
        let Some(file) = db.get(id).and_then(|e| e.image) else {
            return Ok(None);
        };
        let dir = self.images_dir();
        let name = image_cache_name(&file);
        let (path, ct_path) = (dir.join(&name), dir.join(format!("{name}.ct")));
        if let (Ok(b), Ok(ct)) = (
            tokio::fs::read(&path).await,
            tokio::fs::read_to_string(&ct_path).await,
        ) {
            return Ok(Some((b, ct)));
        }
        let Some(info) = self.image_info(&file).await? else {
            return Ok(None);
        };
        // só baixa do mesmo domínio da API configurada ou da Wikimedia
        let api_host = url::Url::parse(&self.cfg.commons_api)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned));
        let thumb = url::Url::parse(&info.thumb)?;
        let host = thumb.host_str().unwrap_or_default();
        if !(host.ends_with(".wikimedia.org") || Some(host) == api_host.as_deref()) {
            bail!("miniatura fora da Wikimedia: {host}");
        }
        let _permit = self.wiki_sem.acquire().await?;
        let resp = self.http.get(thumb).send().await?.error_for_status()?;
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        // SVG pode carregar script: só imagens rasterizadas
        if !matches!(
            ct.as_str(),
            "image/jpeg" | "image/png" | "image/webp" | "image/gif"
        ) {
            bail!("tipo de imagem não aceito: {ct}");
        }
        let bytes = resp.bytes().await?;
        if bytes.len() > MAX_IMAGE_BYTES {
            bail!("imagem grande demais ({} bytes)", bytes.len());
        }
        tokio::fs::create_dir_all(&dir).await?;
        let tmp = dir.join(format!("{name}.tmp"));
        tokio::fs::write(&tmp, &bytes).await?;
        tokio::fs::write(&ct_path, &ct).await?;
        tokio::fs::rename(&tmp, &path).await?;
        Ok(Some((bytes.to_vec(), ct)))
    }
}

// ---------------------------------------------------------------- tipos e modelos da ficha

/// Tipo da entidade, deduzido dos dados (o P31 do Wikidata é específico demais:
/// "unidade federativa do Brasil", "município do Brasil"…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Person,
    Work,
    Organization,
    Place,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Person => "pessoa",
            Kind::Work => "obra",
            Kind::Organization => "organização",
            Kind::Place => "lugar",
            Kind::Other => "outro",
        }
    }
}

/// Ordem dos fatos em cada tipo de ficha. "+" marca campos compostos.
const PERSON_ROWS: &[&str] = &[
    "+birth", "+death", "+age", "P27", "P106", "P69", "P26", "P166",
];
const PLACE_ROWS: &[&str] = &[
    "P36", "P17", "P131", "P1082", "P2046", "+density", "P2044", "P6", "P35", "P37", "P38", "P571",
];
const ORG_ROWS: &[&str] = &[
    "P571", "P112", "P159", "P169", "P749", "P452", "P1128", "P17",
];
const WORK_ROWS: &[&str] = &["P50", "P57", "P86", "P175", "P577", "P136", "P495", "P407"];

/// Uma linha da ficha: rótulo e partes (texto e, se houver, link para outra ficha).
pub struct Row {
    pub label: &'static str,
    pub parts: Vec<Shown>,
    /// separador entre as partes (", " para listas, " · " para data e local)
    pub sep: &'static str,
}

fn has(e: &Entity, p: &str) -> bool {
    e.facts.iter().any(|f| f.p == p)
}

pub fn fact<'a>(e: &'a Entity, p: &str) -> Option<&'a [Val]> {
    e.facts.iter().find(|f| f.p == p).map(|f| f.v.as_slice())
}

fn first_item(e: &Entity, p: &str) -> Option<String> {
    fact(e, p)?.iter().find_map(|v| match v {
        Val::Item { id } => Some(id.clone()),
        _ => None,
    })
}

fn first_qty(e: &Entity, p: &str) -> Option<f64> {
    fact(e, p)?.iter().find_map(|v| match v {
        Val::Qty { n, .. } => Some(*n),
        _ => None,
    })
}

/// Data completa (ano, mês, dia) de um fato de tempo com precisão de dia.
fn full_date(e: &Entity, p: &str) -> Option<(i32, u32, u32)> {
    fact(e, p)?.iter().find_map(|v| match v {
        Val::Time { t, p } if *p >= 11 => {
            let y = year_of(t)?;
            let mut it = t.trim_start_matches(['+', '-']).split(['-', 'T']).skip(1);
            Some((y, it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        }
        _ => None,
    })
}

fn years_between(a: (i32, u32, u32), b: (i32, u32, u32)) -> i32 {
    let mut y = b.0 - a.0;
    if (b.1, b.2) < (a.1, a.2) {
        y -= 1;
    }
    y
}

impl Entity {
    pub fn kind(&self) -> Kind {
        if self.types.iter().any(|t| t == "Q5") {
            Kind::Person
        } else if ["P50", "P57", "P86", "P175", "P577"]
            .iter()
            .any(|p| has(self, p))
        {
            Kind::Work
        } else if ["P112", "P159", "P169", "P452", "P1128", "P749"]
            .iter()
            .any(|p| has(self, p))
        {
            Kind::Organization
        } else if self.coord.is_some()
            || ["P1082", "P2046", "P36", "P131"]
                .iter()
                .any(|p| has(self, p))
        {
            Kind::Place
        } else {
            Kind::Other
        }
    }

    /// Grupo de entidades parecidas, para o "Veja também" (estados do Brasil,
    /// aviadores brasileiros, empresas do mesmo setor, livros do mesmo autor…).
    pub fn group_key(&self) -> Option<String> {
        let t = self.types.first();
        let k = match self.kind() {
            Kind::Person => format!(
                "p|{}|{}",
                first_item(self, "P106")?,
                first_item(self, "P27").unwrap_or_default()
            ),
            Kind::Place => format!(
                "l|{}|{}",
                t?,
                first_item(self, "P131").or_else(|| first_item(self, "P17"))?
            ),
            Kind::Organization => format!(
                "o|{}|{}",
                t?,
                first_item(self, "P452").or_else(|| first_item(self, "P17"))?
            ),
            Kind::Work => format!(
                "w|{}|{}",
                t?,
                ["P50", "P57", "P175", "P86", "P136"]
                    .iter()
                    .find_map(|p| first_item(self, p))?
            ),
            Kind::Other => format!("x|{}|{}", t?, first_item(self, "P17")?),
        };
        Some(k)
    }
}

fn label_of(p: &str) -> &'static str {
    FACTS
        .iter()
        .find(|(q, _)| *q == p)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

/// Linhas da ficha no modelo do tipo da entidade (no máximo `max`).
pub fn rows(db: &EntityDb, e: &Entity, max: usize) -> Vec<Row> {
    let today = {
        use chrono::Datelike;
        let d = chrono::Utc::now().date_naive();
        (d.year(), d.month(), d.day())
    };
    let template: Vec<&str> = match e.kind() {
        Kind::Person => PERSON_ROWS.to_vec(),
        Kind::Place => PLACE_ROWS.to_vec(),
        Kind::Organization => ORG_ROWS.to_vec(),
        Kind::Work => WORK_ROWS.to_vec(),
        Kind::Other => FACTS.iter().map(|(p, _)| *p).collect(),
    };
    let plain = |p: &str| -> Vec<Shown> {
        fact(e, p)
            .unwrap_or(&[])
            .iter()
            .filter_map(|v| format_val(db, v))
            .collect()
    };
    let birth = full_date(e, "P569");
    let death = full_date(e, "P570");
    let mut out = Vec::new();
    for key in template {
        if out.len() >= max {
            break;
        }
        let row = match key {
            "+birth" | "+death" => {
                let (date_p, place_p, label) = if key == "+birth" {
                    ("P569", "P19", "Nascimento")
                } else {
                    ("P570", "P20", "Morte")
                };
                let mut parts = plain(date_p);
                parts.truncate(1);
                if key == "+death" {
                    if let (Some(b), Some(d), Some(first)) = (birth, death, parts.first_mut()) {
                        first.text = format!("{} ({} anos)", first.text, years_between(b, d));
                    }
                }
                let mut place = plain(place_p);
                place.truncate(1);
                parts.extend(place);
                Row {
                    label,
                    parts,
                    sep: " · ",
                }
            }
            "+age" => {
                let (Some(b), None) = (birth, fact(e, "P570")) else {
                    continue;
                };
                let age = years_between(b, today);
                if !(0..=120).contains(&age) {
                    continue;
                }
                Row {
                    label: "Idade",
                    parts: vec![Shown {
                        text: format!("{age} anos"),
                        link: None,
                    }],
                    sep: "",
                }
            }
            "+density" => {
                let (Some(pop), Some(area)) = (first_qty(e, "P1082"), first_qty(e, "P2046")) else {
                    continue;
                };
                // a área só conta se estiver em km² (ou hectare, convertido)
                let km2 = match fact(e, "P2046").and_then(|v| v.first()) {
                    Some(Val::Qty { unit: Some(u), .. }) if u == "Q712226" => area,
                    Some(Val::Qty { unit: Some(u), .. }) if u == "Q35852" => area / 100.0,
                    _ => continue,
                };
                if km2 <= 0.0 {
                    continue;
                }
                Row {
                    label: "Densidade",
                    parts: vec![Shown {
                        text: format!("{} hab./km²", format_number(pop / km2)),
                        link: None,
                    }],
                    sep: "",
                }
            }
            p => Row {
                label: label_of(p),
                parts: plain(p),
                sep: ", ",
            },
        };
        if !row.parts.is_empty() && !row.label.is_empty() {
            out.push(row);
        }
    }
    out
}

impl EntityDb {
    /// Entidades do mesmo grupo, das mais conhecidas para as menos.
    pub fn related(&self, e: &Entity, n: usize) -> Vec<Entity> {
        let Some(g) = e.group_key() else {
            return vec![];
        };
        let Some(cf) = self.db.cf_handle(CF_GROUPS) else {
            return vec![];
        };
        let mut prefix = g.into_bytes();
        prefix.push(0);
        let mut out = Vec::new();
        let it = self
            .db
            .iterator_cf(cf, IteratorMode::From(&prefix, Direction::Forward));
        for item in it.take(n + 20) {
            let Ok((k, _)) = item else { break };
            if !k.starts_with(&prefix) || out.len() >= n {
                break;
            }
            let id = String::from_utf8_lossy(&k[prefix.len() + 4..]).into_owned();
            if id == e.id {
                continue;
            }
            if let Some(x) = self.get(&id) {
                out.push(x);
            }
        }
        out
    }
}

/// Chave do índice de grupos: grupo, 0, popularidade invertida (mais conhecidas primeiro), id.
fn group_entry(group: &str, sitelinks: u32, id: &str) -> Vec<u8> {
    let mut k = group.as_bytes().to_vec();
    k.push(0);
    k.extend_from_slice(&(u32::MAX - sitelinks).to_be_bytes());
    k.extend_from_slice(id.as_bytes());
    k
}

// ---------------------------------------------------------------- formatação

const MONTHS: [&str; 12] = [
    "janeiro",
    "fevereiro",
    "março",
    "abril",
    "maio",
    "junho",
    "julho",
    "agosto",
    "setembro",
    "outubro",
    "novembro",
    "dezembro",
];

/// Data do Wikidata por extenso em português, conforme a precisão.
pub fn format_time(t: &str, p: u8) -> Option<String> {
    let y = year_of(t)?;
    let rest = t.trim_start_matches(['+', '-']);
    let mut parts = rest.split(['-', 'T']);
    let _ = parts.next();
    let m: usize = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    let year = if y < 0 {
        format!("{} a.C.", -y)
    } else {
        y.to_string()
    };
    Some(match p {
        11 if (1..=12).contains(&m) && d > 0 => format!("{d} de {} de {year}", MONTHS[m - 1]),
        10 if (1..=12).contains(&m) => format!("{} de {year}", MONTHS[m - 1]),
        9 => year,
        8 => format!("década de {}", y - y.rem_euclid(10)),
        7 if y > 0 => format!("século {}", roman(((y - 1) / 100 + 1) as u32)),
        _ => return None,
    })
}

fn roman(mut n: u32) -> String {
    let table = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut s = String::new();
    for (v, r) in table {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

/// Número no padrão brasileiro (1.234.567 ou 199.298,5).
pub fn format_number(n: f64) -> String {
    let neg = n < 0.0;
    let n = n.abs();
    let int = n.trunc() as u64;
    let frac = n - n.trunc();
    let s = int.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    if frac >= 0.05 && int < 100_000 {
        out.push_str(&format!(",{}", ((frac * 10.0).round() as u64).min(9)));
    }
    if neg { format!("-{out}") } else { out }
}

/// Unidades conhecidas: Q-id → (símbolo, fator para converter).
fn unit_of(q: &str) -> Option<(&'static str, f64)> {
    Some(match q {
        "Q712226" => ("km²", 1.0),
        "Q35852" => ("km²", 0.01), // hectare
        "Q25343" => ("m²", 1.0),
        "Q11573" => ("m", 1.0),
        "Q828224" => ("km", 1.0),
        "Q174728" => ("cm", 1.0),
        "Q11570" => ("kg", 1.0),
        "Q199462" => ("R$", 1.0),
        "Q4917" => ("US$", 1.0),
        "Q4916" => ("€", 1.0),
        _ => return None,
    })
}

/// Valor pronto para exibir: texto e, se for outra entidade, o id para virar link.
pub struct Shown {
    pub text: String,
    pub link: Option<String>,
}

pub fn format_val(db: &EntityDb, v: &Val) -> Option<Shown> {
    Some(match v {
        Val::Item { id } => Shown {
            text: db.label(id)?,
            link: db.get(id).map(|_| id.clone()),
        },
        Val::Qty { n, unit, year } => {
            let txt = match unit.as_deref() {
                None => format_number(*n),
                Some(u) => {
                    let (sym, f) = unit_of(u)?;
                    if sym.ends_with('$') || sym == "€" {
                        format!("{sym} {}", format_number(n * f))
                    } else {
                        format!("{} {sym}", format_number(n * f))
                    }
                }
            };
            Shown {
                text: match year {
                    Some(y) => format!("{txt} ({y})"),
                    None => txt,
                },
                link: None,
            }
        }
        Val::Time { t, p } => Shown {
            text: format_time(t, *p)?,
            link: None,
        },
        Val::Text { s } => Shown {
            text: s.clone(),
            link: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(json: &str) -> Vec<u8> {
        format!("{json},\n").into_bytes()
    }

    const PR: &str = r#"{"type":"item","id":"Q15499","labels":{"pt":{"language":"pt","value":"Paraná"},"en":{"language":"en","value":"Paraná"}},"descriptions":{"pt":{"language":"pt","value":"unidade federativa do Brasil"}},"aliases":{"pt":[{"language":"pt","value":"PR"}]},"sitelinks":{"ptwiki":{"site":"ptwiki","title":"Paraná","badges":[]},"enwiki":{"site":"enwiki","title":"Paraná (state)","badges":[]}},"claims":{"P31":[{"mainsnak":{"snaktype":"value","property":"P31","datavalue":{"value":{"entity-type":"item","id":"Q485258"},"type":"wikibase-entityid"}},"rank":"normal"}],"P36":[{"mainsnak":{"snaktype":"value","property":"P36","datavalue":{"value":{"entity-type":"item","id":"Q4361"},"type":"wikibase-entityid"}},"rank":"normal"}],"P1082":[{"mainsnak":{"datavalue":{"value":{"amount":"+10444526","unit":"1"},"type":"quantity"}},"rank":"normal","qualifiers":{"P585":[{"datavalue":{"value":{"time":"+2010-00-00T00:00:00Z","precision":9},"type":"time"}}]}},{"mainsnak":{"datavalue":{"value":{"amount":"+11444380","unit":"1"},"type":"quantity"}},"rank":"normal","qualifiers":{"P585":[{"datavalue":{"value":{"time":"+2022-00-00T00:00:00Z","precision":9},"type":"time"}}]}}],"P2046":[{"mainsnak":{"datavalue":{"value":{"amount":"+199298","unit":"http://www.wikidata.org/entity/Q712226"},"type":"quantity"}},"rank":"normal"}],"P6":[{"mainsnak":{"datavalue":{"value":{"id":"Q1"},"type":"wikibase-entityid"}},"rank":"normal","qualifiers":{"P582":[{"datavalue":{"value":{"time":"+2018-00-00T00:00:00Z","precision":9},"type":"time"}}]}},{"mainsnak":{"datavalue":{"value":{"id":"Q2"},"type":"wikibase-entityid"}},"rank":"normal"}],"P571":[{"mainsnak":{"datavalue":{"value":{"time":"+1853-12-29T00:00:00Z","precision":11},"type":"time"}},"rank":"normal"}],"P856":[{"mainsnak":{"datavalue":{"value":"https://www.parana.pr.gov.br","type":"string"}},"rank":"normal"}],"P625":[{"mainsnak":{"datavalue":{"value":{"latitude":-24.6,"longitude":-51.4},"type":"globecoordinate"}},"rank":"normal"}]}}"#;

    #[test]
    fn parses_dump_line_and_picks_current_values() {
        let (e, aliases, refs) = parse_line(&line(PR)).expect("entidade");
        assert_eq!(e.id, "Q15499");
        assert_eq!(e.label, "Paraná");
        assert_eq!(e.title, "Paraná");
        assert_eq!(e.sitelinks, 2);
        assert_eq!(e.types, vec!["Q485258"]);
        assert_eq!(e.website.as_deref(), Some("https://www.parana.pr.gov.br"));
        assert_eq!(e.coord, Some((-24.6, -51.4)));
        let pop = e.facts.iter().find(|f| f.p == "P1082").unwrap();
        assert_eq!(
            pop.v,
            vec![Val::Qty {
                n: 11444380.0,
                unit: None,
                year: Some(2022)
            }]
        );
        // governador encerrado (P582) cede lugar ao atual
        let gov = e.facts.iter().find(|f| f.p == "P6").unwrap();
        assert_eq!(gov.v, vec![Val::Item { id: "Q2".into() }]);
        assert_eq!(aliases, vec!["PR"]);
        assert!(refs.contains(&"Q4361".to_string()) && refs.contains(&"Q712226".to_string()));
    }

    #[test]
    fn skips_entities_without_ptwiki() {
        let no_pt = r#"{"type":"item","id":"Q9","labels":{"en":{"language":"en","value":"X"}},"sitelinks":{"enwiki":{"site":"enwiki","title":"X"}},"claims":{}}"#;
        assert!(parse_line(&line(no_pt)).is_none());
        assert!(parse_line(b"[\n").is_none());
    }

    #[test]
    fn formats_values_in_portuguese() {
        assert_eq!(
            format_time("+1853-12-29T00:00:00Z", 11).unwrap(),
            "29 de dezembro de 1853"
        );
        assert_eq!(
            format_time("+1500-04-00T00:00:00Z", 10).unwrap(),
            "abril de 1500"
        );
        assert_eq!(format_time("-0044-03-15T00:00:00Z", 9).unwrap(), "44 a.C.");
        assert_eq!(
            format_time("+1801-00-00T00:00:00Z", 7).unwrap(),
            "século XIX"
        );
        assert_eq!(format_number(11444380.0), "11.444.380");
        assert_eq!(format_number(199298.0), "199.298");
        assert_eq!(format_number(1.5), "1,5");
    }

    #[test]
    fn strips_commons_html_and_names_cache() {
        assert_eq!(
            strip_html(
                r#"<a href="//commons.wikimedia.org/wiki/User:X" title="User:X">Fulano &amp; Cia</a>"#
            ),
            "Fulano & Cia"
        );
        assert_eq!(image_cache_name("A.jpg"), image_cache_name("A.jpg"));
        assert_ne!(image_cache_name("A.jpg"), image_cache_name("B.jpg"));
    }

    fn mk(id: &str, sitelinks: u32, types: &[&str], facts: Vec<(&str, Vec<Val>)>) -> Entity {
        Entity {
            id: id.into(),
            label: id.into(),
            desc: String::new(),
            title: id.into(),
            sitelinks,
            types: types.iter().map(|t| t.to_string()).collect(),
            facts: facts
                .into_iter()
                .map(|(p, v)| Fact { p: p.into(), v })
                .collect(),
            website: None,
            coord: None,
            image: None,
        }
    }
    fn item(id: &str) -> Val {
        Val::Item { id: id.into() }
    }
    fn day(t: &str) -> Val {
        Val::Time { t: t.into(), p: 11 }
    }

    #[test]
    fn kinds_templates_and_related() {
        let dir = tempfile::tempdir().unwrap();
        let db = EntityDb {
            db: open_db(dir.path()).unwrap(),
            generation: "t".into(),
        };
        let sd = mk(
            "Q47293",
            70,
            &["Q5"],
            vec![
                ("P569", vec![day("+1873-07-20T00:00:00Z")]),
                ("P19", vec![item("Q1797212")]),
                ("P570", vec![day("+1932-07-23T00:00:00Z")]),
                ("P106", vec![item("Q2095549")]),
                ("P27", vec![item("Q155")]),
            ],
        );
        let pr = mk(
            "Q15499",
            120,
            &["Q485258"],
            vec![
                ("P131", vec![item("Q190475")]),
                (
                    "P1082",
                    vec![Val::Qty {
                        n: 11444380.0,
                        unit: None,
                        year: Some(2022),
                    }],
                ),
                (
                    "P2046",
                    vec![Val::Qty {
                        n: 199298.0,
                        unit: Some("Q712226".into()),
                        year: None,
                    }],
                ),
            ],
        );
        let sc = mk(
            "Q41115",
            110,
            &["Q485258"],
            vec![("P131", vec![item("Q190475")])],
        );
        let rs = mk(
            "Q40030",
            115,
            &["Q485258"],
            vec![("P131", vec![item("Q190475")])],
        );
        let book = mk(
            "Q1",
            5,
            &["Q7725634"],
            vec![
                ("P50", vec![item("Q2")]),
                ("P577", vec![day("+1899-01-01T00:00:00Z")]),
            ],
        );
        let org = mk("Q3", 5, &["Q4830453"], vec![("P159", vec![item("Q4361")])]);
        assert_eq!(sd.kind(), Kind::Person);
        assert_eq!(pr.kind(), Kind::Place);
        assert_eq!(book.kind(), Kind::Work);
        assert_eq!(org.kind(), Kind::Organization);
        assert_eq!(sd.group_key().unwrap(), "p|Q2095549|Q155");
        assert_eq!(pr.group_key().unwrap(), "l|Q485258|Q190475");

        let (ent, lab, grp) = (db.cf(CF_ENT), db.cf(CF_LABELS), db.cf(CF_GROUPS));
        for e in [&sd, &pr, &sc, &rs] {
            db.db
                .put_cf(ent, &e.id, serde_json::to_vec(e).unwrap())
                .unwrap();
            db.db
                .put_cf(
                    grp,
                    group_entry(&e.group_key().unwrap(), e.sitelinks, &e.id),
                    [],
                )
                .unwrap();
        }
        db.db.put_cf(lab, "Q1797212", "Palmira").unwrap();

        // pessoa: data e local juntos, idade ao morrer, sem "Idade" (já morreu)
        let r = rows(&db, &sd, 8);
        let txt = |r: &Row| {
            r.parts
                .iter()
                .map(|p| p.text.clone())
                .collect::<Vec<_>>()
                .join(r.sep)
        };
        assert_eq!(r[0].label, "Nascimento");
        assert_eq!(txt(&r[0]), "20 de julho de 1873 · Palmira");
        assert_eq!(txt(&r[1]), "23 de julho de 1932 (59 anos)");
        assert!(r.iter().all(|x| x.label != "Idade"));
        // lugar: densidade calculada
        let r = rows(&db, &pr, 8);
        let dens = r
            .iter()
            .find(|x| x.label == "Densidade")
            .expect("densidade");
        assert_eq!(txt(dens), "57,4 hab./km²");
        // pessoa viva ganha idade
        let vivo = mk(
            "Q9",
            5,
            &["Q5"],
            vec![("P569", vec![day("+2000-01-01T00:00:00Z")])],
        );
        assert!(rows(&db, &vivo, 8).iter().any(|x| x.label == "Idade"));

        // veja também: mesmo grupo, mais conhecidas primeiro, sem a própria
        let rel: Vec<String> = db.related(&pr, 4).into_iter().map(|e| e.id).collect();
        assert_eq!(rel, vec!["Q40030", "Q41115"]);
        assert!(db.related(&sd, 4).is_empty());
    }

    #[test]
    fn query_normalization() {
        assert_eq!(
            entity_query("Quem foi Santos Dumont?").unwrap(),
            "santos dumont"
        );
        assert_eq!(entity_query("o que é o Paraná").unwrap(), "parana");
        assert!(entity_query("site:gov.br paraná").is_none());
        assert!(entity_query("\"paraná\"").is_none());
        assert_eq!(title_base("Paraná (Argentina)"), "Paraná");
    }

    #[test]
    fn imports_file_and_links_with_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        let state = PR.replace(
            r#""enwiki":{"site":"enwiki","title":"Paraná (state)","badges":[]}"#,
            &(0..40)
                .map(|i| format!(r#""w{i}wiki":{{"title":"x"}}"#))
                .collect::<Vec<_>>()
                .join(","),
        );
        let river = r#"{"type":"item","id":"Q127892","labels":{"pt":{"value":"rio Paraná"}},"descriptions":{"pt":{"value":"rio da América do Sul"}},"aliases":{"pt":[{"value":"Paraná"}]},"sitelinks":{"ptwiki":{"title":"Rio Paraná"},"a":{"title":"x"},"b":{"title":"x"},"c":{"title":"x"},"d":{"title":"x"},"e":{"title":"x"},"f":{"title":"x"},"g":{"title":"x"},"h":{"title":"x"},"i":{"title":"x"},"j":{"title":"x"},"k":{"title":"x"}},"claims":{}}"#;
        let curitiba = r#"{"type":"item","id":"Q4361","labels":{"pt":{"value":"Curitiba"}},"descriptions":{"pt":{"value":"capital do Paraná"}},"sitelinks":{"ptwiki":{"title":"Curitiba"},"a":{"title":"x"},"b":{"title":"x"}},"claims":{}}"#;
        let path = dir.path().join("dump.json");
        std::fs::write(&path, format!("[\n{state},\n{river},\n{curitiba}\n]\n")).unwrap();

        let cfg = EntitiesConfig {
            dump_url: String::new(),
            wikidata_api: String::new(),
            wikipedia_api: "https://pt.wikipedia.org/w/api.php".into(),
            commons_api: String::new(),
            refresh_days: 0.0,
            user_agent: "teste".into(),
        };
        let ents = Entities::open(dir.path(), cfg);
        assert_eq!(ents.import_now(path.to_str().unwrap()).unwrap(), 3);
        let db = ents.db().expect("geração carregada");

        let l = db.link("parana", None).expect("ficha");
        assert_eq!(l.entity.id, "Q15499");
        assert_eq!(l.others.len(), 1);
        assert_eq!(l.others[0].0, "Q127892");
        // forçando a outra opção
        assert_eq!(
            db.link("parana", Some("Q127892")).unwrap().entity.id,
            "Q127892"
        );
        assert_eq!(db.link("rio parana", None).unwrap().entity.id, "Q127892");
        // Curitiba tem só 3 Wikipedias: aparece, e vira link na ficha do estado
        let shown = format_val(&db, &Val::Item { id: "Q4361".into() }).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.link.as_deref()),
            ("Curitiba", Some("Q4361"))
        );
        assert!(db.link("nada disso", None).is_none());
        assert_eq!(
            ents.wiki_url("Paraná (Argentina)"),
            "https://pt.wikipedia.org/wiki/Paran%C3%A1_%28Argentina%29"
        );
    }
}
