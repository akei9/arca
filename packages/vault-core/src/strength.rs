//! Estimates how hard a password of unknown origin is to guess.
//!
//! The generator knows the exact entropy of what it creates. This rating has only the text, so it
//! counts character classes and gives almost nothing for obvious patterns.
//!
//! The desktop entry form rates text while it is typed, with the same rules in
//! `apps/desktop/src/lib/strength.ts`. Both sides are tested against
//! `packages/vault-api/tests/fixtures/password_strength_cases.json`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const MIN_LENGTH: usize = 12;
/// Entropy of one random word from the generator's list of 7776.
const WORD_BITS: f64 = 12.925;
const MIN_RUN: usize = 4;
const SEQUENCES: [&str; 5] = [
    "abcdefghijklmnopqrstuvwxyz",
    "0123456789",
    "qwertyuiop",
    "asdfghjkl",
    "zxcvbnm",
];
const COMMON_WORDS: [&str; 9] = [
    "password", "admin", "qwerty", "welcome", "letmein", "secret", "login", "monkey", "dragon",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StrengthLevel {
    Weak,
    Fair,
    Strong,
    Excellent,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PasswordStrength {
    pub level: StrengthLevel,
    pub bits: u32,
}

/// Rates a password. Anything shorter than 12 characters is weak, whatever its characters are.
pub fn password_strength(password: &str) -> PasswordStrength {
    let bits = passphrase_bits(password)
        .unwrap_or_else(|| unpredictable_length(password) as f64 * character_pool(password).log2())
        .round() as u32;
    let level = match bits {
        _ if password.encode_utf16().count() < MIN_LENGTH => StrengthLevel::Weak,
        0..50 => StrengthLevel::Weak,
        50..80 => StrengthLevel::Fair,
        80..120 => StrengthLevel::Strong,
        _ => StrengthLevel::Excellent,
    };
    PasswordStrength { level, bits }
}

/// Three or more lowercase words count as words, not as letters.
fn passphrase_bits(password: &str) -> Option<f64> {
    let words: Vec<&str> = password.split(' ').collect();
    let is_word = |word: &&str| {
        !word.is_empty()
            && word
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
    };
    (words.len() >= 3 && words.iter().all(is_word)).then(|| {
        let distinct: HashSet<&str> = words.into_iter().collect();
        distinct
            .into_iter()
            .map(|word| (word.len() as f64 * 26_f64.log2()).min(WORD_BITS))
            .sum()
    })
}

/// How many characters each position could hold, judging by the classes in use.
fn character_pool(password: &str) -> f64 {
    let size_if = |size: u32, class: fn(char) -> bool| {
        if password.chars().any(class) {
            size
        } else {
            0
        }
    };
    let pool = size_if(26, |c| c.is_ascii_lowercase())
        + size_if(26, |c| c.is_ascii_uppercase())
        + size_if(10, |c| c.is_ascii_digit())
        + size_if(24, |c| !c.is_ascii_alphanumeric());
    f64::from(pool.max(1))
}

/// Counts a common word or a run such as `1234`, `dcba`, or `aaaa` as one character.
fn unpredictable_length(password: &str) -> usize {
    let lowercase = Zeroizing::new(password.to_lowercase());
    let mut rest = repeated_token(&lowercase);
    let mut length = 0;
    while let Some(first) = rest.chars().next() {
        let pattern = pattern_length(rest, first);
        length += if pattern.is_some() {
            1
        } else {
            first.len_utf16()
        };
        rest = &rest[pattern.unwrap_or(first.len_utf8())..];
    }
    length
}

/// The shortest text that gives `text` when repeated.
fn repeated_token(text: &str) -> &str {
    let size = (1..=text.len() / 2).find(|size| {
        text.len().is_multiple_of(*size)
            && text
                .as_bytes()
                .chunks(*size)
                .all(|token| token == &text.as_bytes()[..*size])
    });
    &text[..size.unwrap_or(text.len())]
}

/// The length in bytes of a pattern at the start of `text`.
fn pattern_length(text: &str, first: char) -> Option<usize> {
    if let Some(word) = COMMON_WORDS.iter().find(|word| text.starts_with(**word)) {
        return Some(word.len());
    }
    let same = text.chars().take_while(|next| *next == first).count();
    if same >= MIN_RUN {
        return Some(same * first.len_utf8());
    }
    SEQUENCES
        .iter()
        .filter_map(|sequence| {
            let start = sequence.find(first)?;
            let up = sequence[start..].bytes();
            let down = sequence[..=start].bytes().rev();
            Some(shared_prefix(up, text).max(shared_prefix(down, text)))
        })
        .max()
        .filter(|run| *run >= MIN_RUN)
}

fn shared_prefix(sequence: impl Iterator<Item = u8>, text: &str) -> usize {
    sequence
        .zip(text.bytes())
        .take_while(|(expected, actual)| expected == actual)
        .count()
}

#[cfg(test)]
mod tests {
    use super::{password_strength, StrengthLevel};
    use crate::generator::{generate_password, GeneratorConfig};
    use crate::RandomGeneratorConfig;

    #[test]
    fn passwords_from_the_default_generator_are_never_weak() {
        for config in [
            GeneratorConfig::Random(RandomGeneratorConfig::default()),
            GeneratorConfig::Passphrase { word_count: None },
        ] {
            for _ in 0..500 {
                let generated = generate_password(&config).expect("generate fixture password");
                let strength = password_strength(&generated.password);
                assert_ne!(strength.level, StrengthLevel::Weak);
                assert!(f64::from(strength.bits) <= generated.entropy_bits.ceil() + 1.0);
            }
        }
    }
}
