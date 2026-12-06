//! Smart search: word matching that accepts word prefixes, small typos,
//! joined words ("megaman"), Roman numerals ("ff7", "final fantasy 10"),
//! initials ("smw") and common short names ("kh2").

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
        // "final fantasy 10" and "Final Fantasy X" have the same number key.
        let same_numbers = numeric_key(&title_words) == numeric_key(&self.words);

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
        } else if same_numbers {
            score += 0.55;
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
        let mut strong = 0;
        for q in &self.words {
            let best = title_words
                .iter()
                .map(|t| word_score(q, t))
                .fold(0.0_f32, f32::max);
            if best >= 0.85 {
                strong += 1;
            }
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
        // Typos alone are not enough: "mario kart" must not find "Marie ...
        // kara no Dengon". One word must match exactly or as a prefix.
        if self.words.len() > 1 && strong == 0 {
            return None;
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
    if let (Some(a), Some(b)) = (number_value(q), number_value(t)) {
        // "10" and "x": the same number, written two ways.
        return if a == b { 0.95 } else { 0.0 };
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

/// The value of a number word: digits, or a Roman numeral up to 30 in its
/// normal form ("x", "xiv"; not "iiii").
fn number_value(word: &str) -> Option<u32> {
    if !word.is_empty() && word.len() <= 4 && word.chars().all(|c| c.is_ascii_digit()) {
        return word.parse().ok();
    }
    roman_value(word)
}

fn roman_value(word: &str) -> Option<u32> {
    if word.is_empty() || word.len() > 6 || !word.chars().all(|c| matches!(c, 'i' | 'v' | 'x')) {
        return None;
    }
    let value = |c| match c {
        'i' => 1,
        'v' => 5,
        _ => 10,
    };
    let chars: Vec<u32> = word.chars().map(value).collect();
    let mut total = 0i32;
    for (i, v) in chars.iter().enumerate() {
        if chars.get(i + 1).is_some_and(|next| next > v) {
            total -= *v as i32;
        } else {
            total += *v as i32;
        }
    }
    let n = u32::try_from(total).ok().filter(|n| (1..=30).contains(n))?;
    // Only the normal form counts, so "vx" or "iiii" are not numbers.
    (to_roman(n) == word).then_some(n)
}

fn to_roman(mut n: u32) -> String {
    let mut out = String::new();
    for (value, text) in [(10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
        while n >= value {
            out.push_str(text);
            n -= value;
        }
    }
    out
}

/// The words with each number as digits, to compare titles that write
/// numbers in different ways.
fn numeric_key(words: &[String]) -> String {
    words
        .iter()
        .map(|w| match number_value(w) {
            Some(n) => n.to_string(),
            None => w.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Short names that players use, and the full name that the sites use.
/// Names marked `true` are expanded only with a number ("re4", not "re").
const SHORT_NAMES: &[(&str, &str, bool)] = &[
    ("ff", "final fantasy", false),
    ("kh", "kingdom hearts", false),
    ("mgs", "metal gear solid", false),
    ("gta", "grand theft auto", false),
    ("loz", "legend of zelda", false),
    ("dq", "dragon quest", false),
    ("smb", "super mario bros", false),
    ("smw", "super mario world", false),
    ("dkc", "donkey kong country", false),
    ("oot", "ocarina of time", false),
    ("sotn", "symphony of the night", false),
    ("botw", "breath of the wild", false),
    ("totk", "tears of the kingdom", false),
    ("ssb", "super smash bros", false),
    ("re", "resident evil", true),
    ("sf", "street fighter", true),
    ("mk", "mortal kombat", true),
];

/// Other ways to write a query, for sites whose own search matches only the
/// exact words. The first item is the query itself; at most three items.
pub fn query_variants(text: &str) -> Vec<String> {
    let lower = text.trim().to_lowercase();
    let mut expanded: Vec<String> = Vec::new();
    for word in lower.split_whitespace() {
        expanded.extend(expand_short_name(word));
    }
    let expanded_text = expanded.join(" ");
    // Numbers as Roman numerals: "final fantasy 10" gives "final fantasy x".
    let roman = expanded
        .iter()
        .map(|w| match w.parse::<u32>() {
            Ok(n) if (2..=30).contains(&n) => to_roman(n),
            _ => w.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    // Roman numerals as digits: "street fighter ii" gives "street fighter 2".
    // A single letter ("x", "v") is left: "Mega Man X" is a name.
    let digits = expanded
        .iter()
        .map(|w| match roman_value(w) {
            Some(n) if w.len() > 1 => n.to_string(),
            _ => w.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = vec![text.trim().to_string()];
    for v in [expanded_text, roman, digits] {
        if out.len() < 3 && !v.is_empty() && !out.iter().any(|o| o.to_lowercase() == v) {
            out.push(v);
        }
    }
    out
}

/// "ff7" gives "final fantasy 7"; "ffx" gives "final fantasy x".
fn expand_short_name(word: &str) -> Vec<String> {
    for (short, full, needs_number) in SHORT_NAMES {
        let Some(rest) = word.strip_prefix(short) else {
            continue;
        };
        let number = if rest.is_empty() {
            None
        } else if number_value(rest).is_some() {
            Some(rest)
        } else {
            continue;
        };
        if *needs_number && number.is_none() {
            continue;
        }
        let mut out: Vec<String> = full.split(' ').map(str::to_string).collect();
        out.extend(number.map(str::to_string));
        return out;
    }
    vec![word.to_string()]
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
        assert!(!matches(
            "mario kart",
            "Marie, Elie & Anis no Atelier: Soyokaze kara no Dengon"
        ));
    }

    #[test]
    fn numbers_match_roman_numerals() {
        assert!(matches("final fantasy 10", "Final Fantasy X"));
        assert!(matches("final fantasy x", "Final Fantasy X"));
        assert!(matches("ff10", "Final Fantasy X"));
        assert!(matches("street fighter 2", "Street Fighter II Turbo"));
        assert!(!matches("final fantasy 10", "Final Fantasy XII"));
        let q = Query::new("final fantasy 10");
        let x = q.score("Final Fantasy X").unwrap();
        assert!(x > q.score("Final Fantasy X-2").unwrap());
        assert!(x > q.score("Final Fantasy X | X-2 HD Remaster").unwrap());
        let q = Query::new("mega man 10");
        assert!(q.score("Mega Man 10").unwrap() > q.score("Mega Man X").unwrap());
    }

    #[test]
    fn makes_query_variants() {
        assert_eq!(
            query_variants("final fantasy 10"),
            vec!["final fantasy 10", "final fantasy x"]
        );
        assert_eq!(
            query_variants("ff7"),
            vec!["ff7", "final fantasy 7", "final fantasy vii"]
        );
        assert_eq!(
            query_variants("Street Fighter II"),
            vec!["Street Fighter II", "street fighter 2"]
        );
        assert_eq!(query_variants("mega man x"), vec!["mega man x"]);
        assert_eq!(query_variants("re4")[1], "resident evil 4");
        assert_eq!(query_variants("rez"), vec!["rez"]);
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
