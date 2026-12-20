//! Sinônimos editados no admin: grupos de termos equivalentes ("celular, smartphone",
//! "cnh, carteira de motorista"). Valem nos dois sentidos, na busca por palavras.
//!
//! Ficam em `$DATA_DIR/synonyms.json` (entra no backup). A comparação ignora maiúsculas e
//! acentos; um termo pode ter várias palavras.

use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::RwLock;

use crate::vocab::fold;

/// Palavras por termo (expressões mais longas são raras e caras de casar).
const MAX_TERM_WORDS: usize = 4;
const MAX_GROUPS: usize = 2_000;
const MAX_PER_GROUP: usize = 12;

pub struct Synonyms {
    path: PathBuf,
    groups: RwLock<Vec<Vec<String>>>,
    /// termo dobrado -> grupo
    lookup: RwLock<HashMap<String, usize>>,
}

/// Pedaço da consulta: uma palavra solta ou um termo com sinônimos.
#[derive(Debug, PartialEq)]
pub enum Segment {
    Word(usize),
    /// palavras [start, end) da consulta, o termo como digitado e os equivalentes
    Synonym {
        start: usize,
        end: usize,
        typed: String,
        others: Vec<String>,
    },
}

fn norm_term(s: &str) -> String {
    fold(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Limpa os grupos: espaços, repetidos, termos vazios ou longos demais, grupos de um só.
pub fn normalize(groups: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let mut seen_terms = std::collections::HashSet::new();
    let mut out = vec![];
    for g in groups {
        let mut terms: Vec<String> = vec![];
        for t in g {
            let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
            let n = norm_term(&t);
            if t.is_empty()
                || t.len() > 60
                || n.split(' ').count() > MAX_TERM_WORDS
                || terms.iter().any(|x| norm_term(x) == n)
            {
                continue;
            }
            terms.push(t);
        }
        terms.truncate(MAX_PER_GROUP);
        // um termo só pode estar em um grupo (o primeiro onde aparece)
        terms.retain(|t| !seen_terms.contains(&norm_term(t)));
        if terms.len() >= 2 {
            for t in &terms {
                seen_terms.insert(norm_term(t));
            }
            out.push(terms);
        }
        if out.len() >= MAX_GROUPS {
            break;
        }
    }
    out
}

impl Synonyms {
    pub fn load(path: PathBuf) -> Self {
        let groups: Vec<Vec<String>> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let s = Self {
            path,
            groups: RwLock::new(vec![]),
            lookup: RwLock::new(HashMap::new()),
        };
        s.apply(normalize(groups));
        s
    }

    pub fn empty() -> Self {
        Self::load(PathBuf::new())
    }

    fn apply(&self, groups: Vec<Vec<String>>) {
        let mut lookup = HashMap::new();
        for (i, g) in groups.iter().enumerate() {
            for t in g {
                lookup.insert(norm_term(t), i);
            }
        }
        *self.lookup.write().unwrap() = lookup;
        *self.groups.write().unwrap() = groups;
    }

    pub fn groups(&self) -> Vec<Vec<String>> {
        self.groups.read().unwrap().clone()
    }

    pub fn is_empty(&self) -> bool {
        self.lookup.read().unwrap().is_empty()
    }

    /// Troca todos os grupos e grava (atômico). Devolve os grupos como ficaram.
    pub fn set(&self, groups: Vec<Vec<String>>) -> Result<Vec<Vec<String>>> {
        let groups = normalize(groups);
        if !self.path.as_os_str().is_empty() {
            let tmp = self.path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&groups)?)?;
            std::fs::rename(&tmp, &self.path)?;
        }
        self.apply(groups.clone());
        Ok(groups)
    }

    /// Divide as palavras da consulta: termos com sinônimos (o mais longo primeiro) e
    /// palavras soltas.
    pub fn plan(&self, words: &[String]) -> Vec<Segment> {
        let lookup = self.lookup.read().unwrap();
        let groups = self.groups.read().unwrap();
        let folded: Vec<String> = words.iter().map(|w| fold(w)).collect();
        let mut out = vec![];
        let mut i = 0;
        while i < words.len() {
            let mut matched = None;
            if !lookup.is_empty() {
                for len in (1..=MAX_TERM_WORDS.min(words.len() - i)).rev() {
                    let key = folded[i..i + len].join(" ");
                    if let Some(&g) = lookup.get(&key) {
                        matched = Some((len, g, key));
                        break;
                    }
                }
            }
            match matched {
                Some((len, g, key)) => {
                    let others = groups[g]
                        .iter()
                        .filter(|t| norm_term(t) != key)
                        .cloned()
                        .collect();
                    out.push(Segment::Synonym {
                        start: i,
                        end: i + len,
                        typed: words[i..i + len].join(" "),
                        others,
                    });
                    i += len;
                }
                None => {
                    out.push(Segment::Word(i));
                    i += 1;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn normalizes_groups() {
        let g = normalize(vec![
            vec!["Celular".into(), " smartphone ".into(), "celular".into()],
            vec!["só um".into()],
            vec!["smartphone".into(), "telefone".into(), "fone".into()],
        ]);
        assert_eq!(
            g,
            vec![
                vec!["Celular".to_string(), "smartphone".into()],
                vec!["telefone".into(), "fone".into()]
            ]
        );
    }

    #[test]
    fn plans_longest_match_ignoring_accents() {
        let s = Synonyms::empty();
        s.set(vec![
            vec!["cnh".into(), "carteira de motorista".into()],
            vec!["carteira".into(), "bolsa".into()],
        ])
        .unwrap();
        let p = s.plan(&w("renovar Carteira de Motorista"));
        assert_eq!(p[0], Segment::Word(0));
        assert_eq!(
            p[1],
            Segment::Synonym {
                start: 1,
                end: 4,
                typed: "Carteira de Motorista".into(),
                others: vec!["cnh".into()],
            }
        );
        let p = s.plan(&w("carteira couro"));
        assert!(
            matches!(&p[0], Segment::Synonym { others, .. } if others == &vec!["bolsa".to_string()])
        );
        assert_eq!(
            s.plan(&w("vinho tinto")),
            vec![Segment::Word(0), Segment::Word(1)]
        );
    }

    #[test]
    fn saves_and_loads() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("synonyms.json");
        let s = Synonyms::load(p.clone());
        s.set(vec![vec!["ônibus".into(), "busão".into()]]).unwrap();
        let s = Synonyms::load(p);
        assert_eq!(s.groups().len(), 1);
        assert!(matches!(&s.plan(&w("onibus"))[0], Segment::Synonym { .. }));
    }
}
