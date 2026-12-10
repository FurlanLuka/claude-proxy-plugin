//! Turning what someone typed into terms to look for: exact phrases, words without the question words
//! around them, light stemming, and typo correction against the map's own words.

use std::collections::HashMap;

/// Words that frame a question rather than say what it is about.
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "is", "are", "was", "were", "be", "do", "does", "did", "how", "what", "where", "when", "why",
    "which", "who", "can", "could", "should", "would", "i", "we", "you", "it", "its", "to", "of", "in", "on", "for",
    "with", "and", "or", "that", "this", "there", "about", "into", "from", "by", "as", "at", "me", "my", "our", "tell",
    "show", "find", "explain", "work", "works", "working", "happen", "happens",
];
/// Endings stripped from a word, longest first, so "resends" and "resending" look for "resend".
const ENDINGS: &[&str] = &["ies", "ing", "es", "ed", "s"];
/// Shorter words are left as typed: "uses" and "used" are not "use".
const MIN_STEM_INPUT: usize = 5;
const MIN_STEM: usize = 4;
/// Shorter words are too likely to be a real, rare word to correct.
const MIN_CORRECTED: usize = 4;
/// From this length a correction may be two edits away instead of one.
const TWO_EDITS_FROM: usize = 7;
/// The longest query read; a pasted page costs as much to match as it is long.
pub const MAX_QUERY_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    /// The word as typed (or as corrected).
    pub raw: String,
    /// What is looked for: the stem, or the phrase as typed.
    pub needle: String,
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    pub from: String,
    pub to: String,
}

/// The terms of `query`. Question words are dropped unless nothing else is left.
pub fn parse(query: &str) -> Vec<Term> {
    let query: String = query.chars().take(MAX_QUERY_CHARS).collect();
    let mut terms = Vec::new();
    let mut rest = String::new();

    for (i, part) in query.split('"').enumerate() {
        // Odd parts sit between quotes.
        if i % 2 == 1 {
            let phrase = part.trim().to_lowercase();

            if !phrase.is_empty() {
                terms.push(Term { raw: phrase.clone(), needle: phrase, exact: true });
            }
        } else {
            rest.push_str(part);
            rest.push(' ');
        }
    }

    let bits: Vec<String> = rest
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '?' | '!' | '(' | ')'))
        .map(|b| b.trim_matches(|c| matches!(c, '.' | '\'')).to_string())
        .filter(|b| !b.is_empty())
        .collect();
    // One letter matches nearly everything as a substring; it says nothing about what is wanted.
    let kept: Vec<&String> = bits.iter().filter(|b| !STOP_WORDS.contains(&b.as_str()) && b.chars().count() > 1).collect();
    let chosen: Vec<&String> = if kept.is_empty() && terms.is_empty() { bits.iter().collect() } else { kept };

    for bit in chosen {
        if !terms.iter().any(|t| t.raw == *bit) {
            terms.push(Term { raw: bit.clone(), needle: stem(bit), exact: false });
        }
    }

    terms
}

/// "resending" → "resend". Only plain words of five letters or more, and never below four.
pub fn stem(word: &str) -> String {
    if word.len() < MIN_STEM_INPUT || !word.chars().all(|c| c.is_ascii_lowercase()) {
        return word.to_string();
    }

    for ending in ENDINGS {
        let stripped = word.len() - ending.len();

        if word.ends_with(ending) && stripped >= MIN_STEM && !(*ending == "s" && word.ends_with("ss")) {
            return word[..stripped].to_string();
        }
    }

    word.to_string()
}

/// An identifier as the words it is made of, lowercase: `onboardingKey` → "onboarding key",
/// `src/b2b_access.ts` → "src b2b access ts".
pub fn words(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous: Option<char> = None;

    for c in text.chars() {
        if matches!(c, '_' | '-' | '.' | '/' | ':') {
            out.push(' ');
        } else {
            if c.is_ascii_uppercase() && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit()) {
                out.push(' ');
            }

            out.extend(c.to_lowercase());
        }

        previous = Some(c);
    }

    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether `a` is within `max` single-letter edits of `b`.
fn within_edits(a: &str, b: &str, max: usize) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());

    if a.len().abs_diff(b.len()) > max {
        return false;
    }

    let mut previous: Vec<usize> = (0..=b.len()).collect();

    for i in 1..=a.len() {
        let mut current = vec![i; b.len() + 1];
        let mut lowest = i;

        for j in 1..=b.len() {
            let substitution = previous[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            current[j] = (previous[j] + 1).min(current[j - 1] + 1).min(substitution);
            lowest = lowest.min(current[j]);
        }

        if lowest > max {
            return false;
        }

        previous = current;
    }

    previous[b.len()] <= max
}

/// Replaces each term found nowhere with the most common word of the map a typo or two away from it
/// and starting with the same letter. `found` says whether a needle matches anything. `None` when
/// nothing needed correcting.
pub fn correct(terms: &[Term], vocabulary: &HashMap<String, u32>, found: impl Fn(&str) -> bool) -> Option<(Vec<Term>, Vec<Correction>)> {
    let mut corrections = Vec::new();
    let fixed: Vec<Term> = terms
        .iter()
        .map(|term| {
            let correctable = !term.exact && term.raw.len() >= MIN_CORRECTED && term.raw.chars().all(|c| c.is_ascii_lowercase());

            if !correctable || found(&term.needle) {
                return term.clone();
            }

            let max = if term.raw.len() >= TWO_EDITS_FROM { 2 } else { 1 };
            let first = term.raw.chars().next();
            let best = vocabulary
                .iter()
                .filter(|(word, _)| word.chars().next() == first && within_edits(&term.raw, word, max))
                .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)));

            match best {
                Some((word, _)) => {
                    corrections.push(Correction { from: term.raw.clone(), to: word.clone() });
                    Term { raw: word.clone(), needle: stem(word), exact: false }
                }
                None => term.clone(),
            }
        })
        .collect();

    (!corrections.is_empty()).then_some((fixed, corrections))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn needles(query: &str) -> Vec<String> {
        parse(query).into_iter().map(|t| t.needle).collect()
    }

    #[test]
    fn question_words_are_dropped() {
        assert_eq!(needles("how do admins resend invitations"), vec!["admin", "resend", "invitation"]);
    }

    #[test]
    fn single_letters_are_dropped_beside_real_words() {
        assert_eq!(needles("plan b pricing"), vec!["plan", "pricing"]);
        assert_eq!(needles("x"), vec!["x"]);
    }

    #[test]
    fn a_query_of_only_question_words_keeps_them() {
        assert_eq!(needles("how does it work"), vec!["how", "does", "it", "work"]);
    }

    #[test]
    fn word_forms_meet_at_one_stem() {
        assert_eq!(stem("resend"), "resend");
        assert_eq!(stem("resends"), "resend");
        assert_eq!(stem("resending"), "resend");
        assert_eq!(stem("resended"), "resend");
        assert_eq!(stem("class"), "class");
        assert_eq!(stem("uses"), "uses");
        assert_eq!(stem("onboardingKey"), "onboardingKey");
    }

    #[test]
    fn quoted_phrases_stay_exact() {
        let terms = parse(r#"the "Seat Claims" flow"#);

        assert_eq!(terms[0], Term { raw: "seat claims".into(), needle: "seat claims".into(), exact: true });
        assert_eq!(terms[1].needle, "flow");
        assert_eq!(terms.len(), 2);
    }

    #[test]
    fn identifiers_read_as_words() {
        assert_eq!(words("onboardingKey"), "onboarding key");
        assert_eq!(words("GET /:onboardingKey/resend"), "get onboarding key resend");
        assert_eq!(words("src/b2b_access.service.ts"), "src b2b access service ts");
    }

    #[test]
    fn edits_are_counted() {
        assert!(within_edits("invitaton", "invitation", 1));
        assert!(!within_edits("invtaton", "invitation", 1));
        assert!(within_edits("invtaton", "invitation", 2));
    }

    #[test]
    fn a_typo_is_corrected_to_the_most_common_near_word() {
        let vocabulary = HashMap::from([("invitation".to_string(), 30), ("invitations".to_string(), 5), ("onboarding".to_string(), 9)]);
        let known = |needle: &str| ["invitation", "onboarding"].iter().any(|w| w.contains(needle));

        let (fixed, corrections) = correct(&parse("invitaton onboarding"), &vocabulary, known).unwrap();

        assert_eq!(fixed[0].raw, "invitation");
        assert_eq!(corrections, vec![Correction { from: "invitaton".into(), to: "invitation".into() }]);
        assert_eq!(fixed[1].raw, "onboarding");
    }

    #[test]
    fn known_words_and_short_words_are_never_corrected() {
        let vocabulary = HashMap::from([("invitation".to_string(), 30)]);

        assert!(correct(&parse("invitation"), &vocabulary, |_| true).is_none());
        assert!(correct(&parse("inv"), &vocabulary, |_| false).is_none());
        assert!(correct(&parse("\"invitaton\""), &vocabulary, |_| false).is_none());
    }

    #[test]
    fn a_long_query_is_cut() {
        let long = "word ".repeat(100);

        assert!(parse(&long).len() == 1, "repeated words count once");
        assert!(parse(&"x".repeat(1_000))[0].raw.len() <= MAX_QUERY_CHARS);
    }
}
