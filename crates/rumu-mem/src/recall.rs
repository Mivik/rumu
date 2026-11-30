//! Stateless BM25F prompt-recall ranking matching `rumu-cards/src/recall.rs`.
//!
//! `library.search` over WS uses explicit search (`recall = false`: keeps
//! 1-char terms and applies no relevance floor). This module applies `rumu`'s
//! `recall = true` BM25F floor over candidate cards from caller-specified decks.

use std::collections::{BTreeMap, BTreeSet};

const WEIGHTS: [f64; 4] = [3.0, 2.0, 1.5, 1.0];
const K1: f64 = 1.2;
const B: f64 = 0.75;
const FLOOR_MIN_CARDS: usize = 16;
const FLOOR: f64 = 0.7;

#[derive(Debug, Clone)]
pub struct RecallDoc<'a> {
    pub keywords: &'a [String],
    pub path: &'a str,
    pub description: &'a str,
    pub body: &'a str,
}

struct TokenizedDoc {
    fields: Vec<(BTreeMap<String, usize>, f64, f64)>,
}

impl TokenizedDoc {
    fn from_card(card: &RecallDoc<'_>) -> Self {
        let kw = card.keywords.join(" ");
        let raw_fields = [kw.as_str(), card.path, card.description, card.body];
        let fields = raw_fields
            .into_iter()
            .zip(WEIGHTS)
            .map(|(text, weight)| {
                let mut counts = BTreeMap::new();
                let mut len = 0usize;
                for (t, overlap) in scan(text, true) {
                    *counts.entry(t).or_default() += 1;
                    if !overlap {
                        len += 1;
                    }
                }
                (counts, len as f64, weight)
            })
            .collect();
        Self { fields }
    }

    fn terms(&self) -> BTreeSet<&str> {
        self.fields
            .iter()
            .flat_map(|(counts, ..)| counts.keys().map(String::as_str))
            .collect()
    }
}

/// Extract recall-eligible query terms (2+ chars; single-char queries drop).
pub fn recall_query_terms(query: &str) -> BTreeSet<String> {
    tokens(query)
        .into_iter()
        .filter(|t| t.chars().count() > 1)
        .collect()
}

/// Rank `candidates` against `query` using `rumu`'s `recall = true` BM25F
/// scoring and relevance floor.
pub fn rank_candidates(
    candidates: &[RecallDoc<'_>],
    corpus_size: usize,
    total_hits: usize,
    query: &str,
    limit: usize,
) -> Vec<(usize, f64)> {
    let query_terms = recall_query_terms(query);
    if query_terms.is_empty() || candidates.is_empty() || limit == 0 {
        return Vec::new();
    }

    let docs: Vec<TokenizedDoc> = candidates.iter().map(TokenizedDoc::from_card).collect();
    let n = corpus_size.max(docs.len()).max(total_hits);

    let mut df: BTreeMap<&str, usize> = BTreeMap::new();
    for doc in &docs {
        for t in doc.terms() {
            *df.entry(t).or_default() += 1;
        }
    }

    let df_scale = if total_hits > docs.len() && !docs.is_empty() {
        total_hits as f64 / docs.len() as f64
    } else {
        1.0
    };

    let effective_df = |t: &str| -> usize {
        let raw = df.get(t).copied().unwrap_or(0);
        if raw == 0 {
            0
        } else {
            ((raw as f64 * df_scale).ceil() as usize).min(n)
        }
    };

    let terms: Vec<&String> = query_terms
        .iter()
        .filter(|t| {
            let d = effective_df(t.as_str());
            d > 0 && (d < n || n == 1)
        })
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }

    let idf = |t: &str| {
        let d = effective_df(t) as f64;
        (1.0 + (n as f64 - d + 0.5) / (d + 0.5)).ln()
    };

    let floor = if n >= FLOOR_MIN_CARDS {
        FLOOR * (1.0 + (n as f64 - 1.0 + 0.5) / (1.0 + 0.5)).ln()
    } else {
        0.0
    };

    let avg: Vec<f64> = (0..WEIGHTS.len())
        .map(|f| (docs.iter().map(|d| d.fields[f].1).sum::<f64>() / docs.len() as f64).max(1.0))
        .collect();

    let mut hits: Vec<(usize, f64)> = docs
        .iter()
        .enumerate()
        .filter_map(|(i, doc)| {
            let score: f64 = terms
                .iter()
                .map(|t| {
                    let field_score: f64 = doc
                        .fields
                        .iter()
                        .zip(&avg)
                        .map(|((counts, len, weight), avg)| {
                            let tf = counts.get(t.as_str()).copied().unwrap_or(0) as f64;
                            if tf == 0.0 {
                                return 0.0;
                            }
                            let norm = K1 * (1.0 - B + B * len / avg);
                            weight * tf * (K1 + 1.0) / (tf + norm)
                        })
                        .sum();
                    idf(t) * field_score
                })
                .sum();
            (score >= floor && score > 0.0).then_some((i, score))
        })
        .collect();

    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    hits.truncate(limit);
    hits
}

pub fn tokens(text: &str) -> Vec<String> {
    scan(text, false).into_iter().map(|(t, _)| t).collect()
}

fn scan(text: &str, doc: bool) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut run: Vec<char> = Vec::new();
    for c in text.chars().map(fold_fullwidth) {
        if is_cjk(c) {
            flush_word(&mut word, &mut out);
            run.push(c);
        } else if c.is_alphanumeric() || c == '_' {
            flush(&mut run, &mut out, doc);
            word.extend(c.to_lowercase());
        } else {
            flush_word(&mut word, &mut out);
            flush(&mut run, &mut out, doc);
        }
    }
    flush_word(&mut word, &mut out);
    flush(&mut run, &mut out, doc);
    out
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{30FF}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{20000}'..='\u{2FFFF}'
    )
}

fn fold_fullwidth(c: char) -> char {
    match c {
        '\u{3000}' => ' ',
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

fn flush_word(word: &mut String, out: &mut Vec<(String, bool)>) {
    if word.chars().count() >= 2 {
        if word.contains('_') {
            out.extend(
                word.split('_')
                    .filter(|p| p.chars().count() >= 2)
                    .map(|p| (p.to_owned(), false)),
            );
        }
        out.push((std::mem::take(word), false));
    }
    word.clear();
}

fn flush(run: &mut Vec<char>, out: &mut Vec<(String, bool)>, doc: bool) {
    match run.len() {
        0 => {}
        1 => out.push((run[0].to_string(), false)),
        _ => {
            if doc {
                out.extend(run.iter().map(|&c| (c.to_string(), true)));
            }
            out.extend(run.windows(2).map(|p| (p.iter().collect(), false)));
        }
    }
    run.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_bigrams_and_single_char_drop() {
        assert!(recall_query_terms("a").is_empty());
        assert!(recall_query_terms("好").is_empty());
        let terms = recall_query_terms("测试检索");
        assert!(terms.contains("测试"));
        assert!(terms.contains("试检"));
        assert!(terms.contains("检索"));
    }

    #[test]
    fn relevance_floor_filters_weak_common_matches() {
        let kw_empty: Vec<String> = Vec::new();
        let kw_proxy = vec!["proxy".to_owned(), "outbound".to_owned()];

        let filler_body = "General architecture notes covering routine setup, build steps, \
            logging, permissions, and everyday maintenance tasks.";
        let mut docs: Vec<RecallDoc<'_>> = (0..10)
            .map(|_| RecallDoc {
                keywords: &kw_empty,
                path: "work/misc",
                description: "Miscellaneous notes",
                body: filler_body,
            })
            .collect();

        let noisy = rank_candidates(&docs, 90, 10, "something routine today", 5);
        assert!(
            noisy.is_empty(),
            "expected weak common-word query to be filtered, got {noisy:?}"
        );

        docs.push(RecallDoc {
            keywords: &kw_proxy,
            path: "ops/proxy-config",
            description: "HTTP proxy configuration",
            body: "Configure the system proxy and verify outbound connections.",
        });
        let hits = rank_candidates(&docs, 90, 11, "how to configure outbound proxy", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 10);
    }
}
