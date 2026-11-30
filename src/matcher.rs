//! Fuzzy matching of a query against names: nucleo's scorer (what Helix
//! uses), plus a bonus when the query starts the name or one of its words, so
//! "saf" puts Safari above "System Information" ("S…a…f").
//!
//! Both sides are NFC: macOS gives Hangul file names decomposed (NFD), and a
//! composed query would never match them.
//!
//! Hangul is matched letter by letter, in the order it is typed (2-set):
//! 계산기 is ㄱㅖㅅㅏㄴㄱㅣ. The field holds half-typed syllables while you
//! type (곗, 계사, 계산ㄱ on the way to 계산기), and each is a prefix of that,
//! so the list doesn't blink empty mid-word. Initials (ㅋㅋㅇㅌ for 카카오톡)
//! match too, as a fuzzy subsequence.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use unicode_normalization::UnicodeNormalization as _;

pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

const INITIALS: [&str; 19] =
    ["ㄱ", "ㄲ", "ㄴ", "ㄷ", "ㄸ", "ㄹ", "ㅁ", "ㅂ", "ㅃ", "ㅅ", "ㅆ", "ㅇ", "ㅈ", "ㅉ", "ㅊ", "ㅋ", "ㅌ", "ㅍ", "ㅎ"];
// Compound vowels as the two keys that type them.
const VOWELS: [&str; 21] = [
    "ㅏ", "ㅐ", "ㅑ", "ㅒ", "ㅓ", "ㅔ", "ㅕ", "ㅖ", "ㅗ", "ㅗㅏ", "ㅗㅐ", "ㅗㅣ", "ㅛ", "ㅜ", "ㅜㅓ", "ㅜㅔ", "ㅜㅣ",
    "ㅠ", "ㅡ", "ㅡㅣ", "ㅣ",
];
// Double final consonants as the two keys that type them (ㄲ ㅆ are one key).
const FINALS: [&str; 28] = [
    "", "ㄱ", "ㄲ", "ㄱㅅ", "ㄴ", "ㄴㅈ", "ㄴㅎ", "ㄷ", "ㄹ", "ㄹㄱ", "ㄹㅁ", "ㄹㅂ", "ㄹㅅ", "ㄹㅌ", "ㄹㅍ", "ㄹㅎ",
    "ㅁ", "ㅂ", "ㅂㅅ", "ㅅ", "ㅆ", "ㅇ", "ㅈ", "ㅊ", "ㅋ", "ㅌ", "ㅍ", "ㅎ",
];

/// Spell Hangul syllables (and compound jamo typed alone) as the keys that
/// type them; lowercase everything else. Takes NFC text.
pub fn keys(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        let u = c as u32;
        if (0xAC00..=0xD7A3).contains(&u) {
            let i = u - 0xAC00;
            out.push_str(INITIALS[(i / 588) as usize]);
            out.push_str(VOWELS[((i % 588) / 28) as usize]);
            out.push_str(FINALS[(i % 28) as usize]);
        } else if let Some(split) = split_compat_jamo(c) {
            out.push_str(split);
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// A compound letter typed on its own (ㄺ, ㅘ) as its keys.
fn split_compat_jamo(c: char) -> Option<&'static str> {
    Some(match c {
        'ㄳ' => "ㄱㅅ",
        'ㄵ' => "ㄴㅈ",
        'ㄶ' => "ㄴㅎ",
        'ㄺ' => "ㄹㄱ",
        'ㄻ' => "ㄹㅁ",
        'ㄼ' => "ㄹㅂ",
        'ㄽ' => "ㄹㅅ",
        'ㄾ' => "ㄹㅌ",
        'ㄿ' => "ㄹㅍ",
        'ㅀ' => "ㄹㅎ",
        'ㅄ' => "ㅂㅅ",
        'ㅘ' => "ㅗㅏ",
        'ㅙ' => "ㅗㅐ",
        'ㅚ' => "ㅗㅣ",
        'ㅝ' => "ㅜㅓ",
        'ㅞ' => "ㅜㅔ",
        'ㅟ' => "ㅜㅣ",
        'ㅢ' => "ㅡㅣ",
        _ => return None,
    })
}

pub struct Query {
    text: String,
    pattern: Pattern,
    matcher: Matcher,
    buf: Vec<char>,
}

const PREFIX_BONUS: u32 = 200;
const WORD_PREFIX_BONUS: u32 = 100;

impl Query {
    pub fn new(query: &str) -> Self {
        let text = keys(&nfc(query.trim()));
        Self {
            pattern: Pattern::parse(&text, CaseMatching::Ignore, Normalization::Smart),
            text,
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The score of `name` (NFC), or None when it doesn't match.
    pub fn score(&mut self, name: &str) -> Option<u32> {
        if self.text.is_empty() {
            return None;
        }
        let lower = keys(name);
        let base = self.pattern.score(Utf32Str::new(&lower, &mut self.buf), &mut self.matcher)?;
        let bonus = if lower.starts_with(&self.text) {
            PREFIX_BONUS
        } else if lower
            .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '.')
            .any(|word| word.starts_with(&self.text))
        {
            WORD_PREFIX_BONUS
        } else {
            0
        };
        Some(base + bonus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_beats_scattered_match() {
        let mut q = Query::new("saf");
        let safari = q.score("Safari").unwrap();
        let sysinfo = q.score("System Information").unwrap_or(0);
        assert!(safari > sysinfo, "{safari} vs {sysinfo}");
    }

    #[test]
    fn word_prefix_bonus() {
        let mut q = Query::new("code");
        let vscode = q.score("Visual Studio Code").unwrap();
        let xcode = q.score("Xcode").unwrap();
        assert!(vscode > xcode, "{vscode} vs {xcode}");
    }

    #[test]
    fn hangul_nfd_name_matches_nfc_query() {
        let nfd: String = "카카오톡".nfd().collect();
        let mut q = Query::new("카카오");
        assert!(q.score(&nfc(&nfd)).is_some());
    }

    #[test]
    fn hangul_partial_syllable_while_composing() {
        // While typing 카카오, the field holds "카카" and then "카카ㅇ" before
        // "카카오" composes; the first must already match.
        let mut q = Query::new("카카");
        assert!(q.score("카카오톡").is_some());
    }

    #[test]
    fn hangul_intermediate_states_of_2set_typing() {
        // What the field holds, keystroke by keystroke, typing 계산기 (2-set):
        // ㄱ 계 곗 계사 계산 계산ㄱ 계산기. Every state must keep 계산기 listed.
        for typed in ["ㄱ", "계", "곗", "계사", "계산", "계산ㄱ", "계산기"] {
            assert!(Query::new(typed).score("계산기").is_some(), "{typed}");
        }
        // Compound vowels compose in two steps: 고 then 과 (typing 과일).
        for typed in ["고", "과", "광", "과이", "과일"] {
            assert!(Query::new(typed).score("과일").is_some(), "{typed}");
        }
        // A double final consonant: 닭 is typed 다 닥 닭.
        for typed in ["다", "닥", "닭"] {
            assert!(Query::new(typed).score("닭갈비").is_some(), "{typed}");
        }
    }

    #[test]
    fn hangul_initials_and_ranking() {
        assert!(Query::new("ㅋㅋㅇㅌ").score("카카오톡").is_some());
        let mut q = Query::new("계산");
        assert!(q.score("계산기").unwrap() > q.score("게임 센터").unwrap_or(0));
    }

    #[test]
    fn no_match_and_empty() {
        assert!(Query::new("zzzq").score("Safari").is_none());
        assert!(Query::new("  ").score("Safari").is_none());
    }
}
