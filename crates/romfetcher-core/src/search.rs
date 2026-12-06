//! Smart search: word matching that accepts word prefixes, small typos,
//! joined words ("megaman"), Roman numerals ("ff7") and initials ("smw").

use crate::naming::{match_key, words};

/// A prepared query, so that a large local index is scored quickly.
#[derive(Clone, Debug)]
pub struct Query {
    pub key: String,
    pub words: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Query {
        let words = split_digits(&words(text));
        Query {
            key: words.join(" "),
            words,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Score a title from 0 (no match) upward. `None` means no match.
    pub fn score(&self, title: &str) -> Option<f32> {
        if self.words.is_empty() {
            return None;
        }
        let title_words = split_digits(&words(title));
        if title_words.is_empty() {
            return None;
        }
        let title_key = title_words.join(" ");
        let joined: String = title_words.concat();

        let per_word = self.word_total(&title_words, &joined);
        let mut score = match per_word {
            Some(total) => total / self.words.len() as f32,
            // "mega man x" against "Megaman X": compare without spaces.
            None if self.words.len() > 1 && joined.contains(&self.words.concat()) => 0.8,
            None => return None,
        };
        let query_joined = self.words.concat();
        if title_key == self.key || joined == query_joined {
            score += 0.6;
        } else if title_key.starts_with(&self.key) || joined.starts_with(&query_joined) {
            score += 0.3;
        } else if title_key.contains(&self.key) {
            score += 0.15;
        }
        // Prefer short titles: "Super Mario World" over
        // "Super Mario World - Super Mario Advance 2".
        let extra = title_words.len().saturating_sub(self.words.len()) as f32;
        score -= (extra * 0.02).min(0.2);
        Some(score)
    }
}

impl Query {
    /// The sum of the best match for each query word, or `None` when one
    /// query word matches nothing.
    fn word_total(&self, title_words: &[String], joined: &str) -> Option<f32> {
        let mut total = 0.0;
        for q in &self.words {
            let best = title_words
                .iter()
                .map(|t| word_score(q, t))
                .fold(0.0_f32, f32::max);
            total += if best >= 0.85 {
                best
            } else if q.len() >= 4 && adjacent_join(title_words, q) {
                // "megaman" against "Mega Man".
                0.95
            } else if best > 0.0 {
                best
            } else if q.len() >= 4 && joined.contains(q.as_str()) {
                0.8
            } else {
                initials_score(q, title_words)?
            };
        }
        Some(total)
    }
}

/// True when two or three adjacent title words, joined, equal `q`.
fn adjacent_join(title_words: &[String], q: &str) -> bool {
    (2..=3).any(|n| title_words.windows(n).any(|w| w.concat() == q))
}

/// "ff7" becomes "ff 7" so that it matches "Final Fantasy VII" by initials.
fn split_digits(words: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for w in words {
        let split = w
            .char_indices()
            .find(|(i, c)| *i > 0 && c.is_ascii_digit())
            .map(|(i, _)| i)
            .filter(|i| {
                w[..*i].chars().all(|c| c.is_alphabetic())
                    && w[*i..].chars().all(|c| c.is_ascii_digit())
            });
        match split {
            Some(i) if i <= 4 => {
                out.push(w[..i].to_string());
                out.push(w[i..].to_string());
            }
            _ => out.push(w.clone()),
        }
    }
    out
}

fn word_score(q: &str, t: &str) -> f32 {
    if q == t {
        return 1.0;
    }
    if q.chars().all(|c| c.is_ascii_digit()) || t.chars().all(|c| c.is_ascii_digit()) {
        // Numbers match exactly or not at all: "2" must not match "20".
        return 0.0;
    }
    if q.len() >= 2 && t.starts_with(q) {
        return 0.85;
    }
    if q.len() >= 4 && t.len() >= 4 {
        let jw = strsim::jaro_winkler(q, t) as f32;
        let edits = strsim::damerau_levenshtein(q, t);
        let allowed = if q.len() >= 8 { 2 } else { 1 };
        if edits <= allowed && jw >= 0.85 {
            return 0.6 * jw;
        }
    }
    0.0
}

/// "smw" matches "Super Mario World"; "loz" matches "Legend of Zelda".
fn initials_score(q: &str, title_words: &[String]) -> Option<f32> {
    if q.len() < 2 || q.len() > 6 || !q.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let initials: String = title_words
        .iter()
        .filter_map(|w| w.chars().next())
        .collect();
    let significant: String = title_words
        .iter()
        .filter(|w| !matches!(w.as_str(), "of" | "the" | "and" | "a" | "to" | "in"))
        .filter_map(|w| w.chars().next())
        .collect();
    (initials.starts_with(q) || significant.starts_with(q)).then_some(0.75)
}

/// True when two titles are the same game for grouping.
pub fn same_title(a: &str, b: &str) -> bool {
    match_key(a) == match_key(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(q: &str, t: &str) -> bool {
        Query::new(q).score(t).is_some()
    }

    #[test]
    fn matches_words_in_any_order_and_prefixes() {
        assert!(matches(
            "zelda link",
            "Legend of Zelda, The - A Link to the Past"
        ));
        assert!(matches("mario wor", "Super Mario World"));
        assert!(!matches("mario kart", "Super Mario World"));
    }

    #[test]
    fn handles_typos_numerals_and_joined_words() {
        assert!(matches(
            "castlevania symphny",
            "Castlevania - Symphony of the Night"
        ));
        assert!(matches("final fantasy 7", "Final Fantasy VII"));
        assert!(matches("ff7", "Final Fantasy VII"));
        assert!(matches("megaman 2", "Mega Man 2"));
        assert!(matches("mega man x", "Megaman X"));
        let q = Query::new("megaman 2");
        assert!(q.score("Mega Man 2").unwrap() > q.score("Megaman Zero 2").unwrap());
        assert!(matches("pokemon", "Pokémon - Red Version"));
        assert!(!matches("mario 2", "Mario Kart 64"));
    }

    #[test]
    fn handles_initials() {
        assert!(matches("smw", "Super Mario World"));
        assert!(matches("loz", "Legend of Zelda, The"));
    }

    #[test]
    fn exact_title_scores_highest() {
        let q = Query::new("super mario world");
        let exact = q.score("Super Mario World").unwrap();
        let longer = q
            .score("Super Mario World - Super Mario Advance 2")
            .unwrap();
        assert!(exact > longer);
    }
}
