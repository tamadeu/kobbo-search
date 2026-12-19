//! Simhash de 64 bits para detectar páginas quase iguais (mesmo conteúdo com
//! cabeçalho, data ou parâmetro diferente).
//!
//! Duas páginas com distância de Hamming ≤ 3 são consideradas duplicatas. Para achar
//! candidatas sem varrer tudo, o hash é dividido em 4 bandas de 16 bits: se diferem em
//! no máximo 3 bits, pelo menos uma banda é idêntica (princípio da casa dos pombos).

use xxhash_rust::xxh3::xxh3_64;

pub const MAX_DISTANCE: u32 = 3;
pub const BANDS: usize = 4;
const MIN_WORDS: usize = 30;

/// Calcula o simhash do texto. `None` se o texto for curto demais para comparar.
pub fn simhash(text: &str) -> Option<u64> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect();
    if words.len() < MIN_WORDS {
        return None;
    }
    // Peso por palavra (frequência). Palavras soltas toleram melhor pequenas edições
    // do que shingles, o que importa em páginas curtas.
    let mut acc = [0i32; 64];
    for w in &words {
        let h = xxh3_64(w.as_bytes());
        for (bit, a) in acc.iter_mut().enumerate() {
            *a += if h >> bit & 1 == 1 { 1 } else { -1 };
        }
    }
    let mut out = 0u64;
    for (bit, a) in acc.iter().enumerate() {
        if *a > 0 {
            out |= 1 << bit;
        }
    }
    Some(out)
}

pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Valor de 16 bits da banda `i`.
pub fn band(h: u64, i: usize) -> u16 {
    (h >> (i * 16)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(extra: &str) -> String {
        format!(
            "{extra} O vinho tinto português é produzido em várias regiões como Douro Alentejo e Dão \
             e combina com carnes vermelhas queijos curados e pratos de forno. A loja oferece \
             entrega para todo o Brasil com frete grátis acima de duzentos reais e parcelamento \
             em até dez vezes sem juros no cartão de crédito para clientes cadastrados no site."
        )
    }

    #[test]
    fn near_duplicates_are_close() {
        let a = simhash(&text("Atualizado em 10/12/2026")).unwrap();
        let b = simhash(&text("Atualizado em 11/12/2026")).unwrap();
        assert!(
            distance(a, b) <= MAX_DISTANCE,
            "distância {}",
            distance(a, b)
        );
    }

    #[test]
    fn different_texts_are_far() {
        let a = simhash(&text("")).unwrap();
        let b = simhash(
            "Rust é uma linguagem de programação de sistemas focada em segurança de memória \
             concorrência e desempenho sem coletor de lixo usando ownership e borrowing para \
             garantir em tempo de compilação que referências são sempre válidas e que não há \
             corridas de dados entre threads em programas concorrentes",
        )
        .unwrap();
        assert!(distance(a, b) > 10);
    }

    #[test]
    fn short_text_is_skipped() {
        assert!(simhash("pouco texto aqui").is_none());
    }
}
