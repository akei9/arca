use std::ops::RangeInclusive;
use std::sync::LazyLock;

use rand::prelude::{IndexedRandom, SliceRandom};
use rand::Rng;
use zeroize::Zeroizing;

const UPPERCASE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const LOWERCASE: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const DIGITS: &[u8] = b"0123456789";
const SYMBOLS: &[u8] = b"!@#$%^&*()-_=+[]{}:;,.?";
const AMBIGUOUS: &[u8] = b"0O1lI";
const RANDOM_LENGTH: RangeInclusive<usize> = 8..=128;
const DEFAULT_WORD_COUNT: usize = 6;
const PASSPHRASE_WORD_COUNT: RangeInclusive<usize> = 4..=12;
const MAX_WORD_LENGTH: usize = 9;
const DEFAULT_PIN_LENGTH: usize = 6;
const PIN_LENGTH: RangeInclusive<usize> = 4..=24;

static PASSPHRASE_WORDS: LazyLock<Vec<&str>> = LazyLock::new(|| {
    include_str!("../wordlists/eff-long-2016.txt")
        .lines()
        .map(|line| line.split_once('\t').expect("EFF row has a word").1)
        .collect()
});

pub enum GeneratorConfig {
    Random(RandomGeneratorConfig),
    Passphrase { word_count: Option<usize> },
    Pin { length: Option<usize> },
}

pub struct RandomGeneratorConfig {
    pub length: usize,
    pub uppercase: bool,
    pub lowercase: bool,
    pub digits: bool,
    pub symbols: bool,
    pub exclude_ambiguous: bool,
}

impl Default for RandomGeneratorConfig {
    fn default() -> Self {
        Self {
            length: 24,
            uppercase: true,
            lowercase: true,
            digits: true,
            symbols: true,
            exclude_ambiguous: false,
        }
    }
}

pub struct GeneratedPassword {
    pub password: Zeroizing<String>,
    pub entropy_bits: f64,
}

#[derive(Debug, thiserror::Error)]
#[error("Invalid password generator options")]
pub struct InvalidGeneratorOptions;

/// Generates a fresh password with the min-entropy of its sampling distribution.
pub fn generate_password(
    config: &GeneratorConfig,
) -> Result<GeneratedPassword, InvalidGeneratorOptions> {
    let mut rng = rand::rng();
    match config {
        GeneratorConfig::Random(config) => generate_random_password(config, &mut rng),
        GeneratorConfig::Passphrase { word_count } => {
            generate_passphrase(word_count.unwrap_or(DEFAULT_WORD_COUNT), &mut rng)
        }
        GeneratorConfig::Pin { length } => {
            generate_pin(length.unwrap_or(DEFAULT_PIN_LENGTH), &mut rng)
        }
    }
}

fn generate_random_password(
    config: &RandomGeneratorConfig,
    rng: &mut impl Rng,
) -> Result<GeneratedPassword, InvalidGeneratorOptions> {
    let required_sets = [
        (config.uppercase, UPPERCASE),
        (config.lowercase, LOWERCASE),
        (config.digits, DIGITS),
        (config.symbols, SYMBOLS),
    ]
    .into_iter()
    .filter(|(enabled, _)| *enabled)
    .map(|(_, charset)| {
        charset
            .iter()
            .copied()
            .filter(|byte| !config.exclude_ambiguous || !AMBIGUOUS.contains(byte))
            .collect::<Vec<_>>()
    })
    .collect::<Vec<_>>();
    if required_sets.is_empty() {
        return Err(InvalidGeneratorOptions);
    }

    let full_charset: Vec<_> = required_sets.iter().flatten().copied().collect();
    let length = config
        .length
        .clamp(*RANDOM_LENGTH.start(), *RANDOM_LENGTH.end());
    let mut bytes = Zeroizing::new(Vec::with_capacity(length));
    for charset in &required_sets {
        bytes.push(*charset.choose(rng).expect("enabled charset is nonempty"));
    }
    bytes.extend(
        full_charset
            .choose_iter(rng)
            .expect("combined charset is nonempty")
            .take(length - required_sets.len())
            .copied(),
    );
    bytes.shuffle(rng);

    let mut password = Zeroizing::new(String::with_capacity(length));
    password.extend(bytes.iter().copied().map(char::from));
    Ok(GeneratedPassword {
        password,
        entropy_bits: random_min_entropy(length, &required_sets, full_charset.len()),
    })
}

fn random_min_entropy(length: usize, required_sets: &[Vec<u8>], charset_size: usize) -> f64 {
    let set_count = required_sets.len();
    let draw_bits = required_sets
        .iter()
        .map(|charset| (charset.len() as f64).log2())
        .sum::<f64>()
        + (length - set_count) as f64 * (charset_size as f64).log2();
    // The shuffle gives the required draws uniformly chosen distinct positions.
    // The most probable output has near-equal counts of the disjoint character
    // sets, maximizing the number of placements that produce that output.
    let position_bits = (length - set_count + 1..=length)
        .map(|slots| (slots as f64).log2())
        .sum::<f64>();
    let count = length / set_count;
    let extra = length % set_count;
    let matching_position_bits = (set_count - extra) as f64 * (count as f64).log2()
        + extra as f64 * ((count + 1) as f64).log2();
    draw_bits + position_bits - matching_position_bits
}

fn generate_passphrase(
    word_count: usize,
    rng: &mut impl Rng,
) -> Result<GeneratedPassword, InvalidGeneratorOptions> {
    if !PASSPHRASE_WORD_COUNT.contains(&word_count) {
        return Err(InvalidGeneratorOptions);
    }

    let mut password = Zeroizing::new(String::with_capacity(
        word_count * (MAX_WORD_LENGTH + 1) - 1,
    ));
    for (index, word) in PASSPHRASE_WORDS
        .choose_iter(rng)
        .expect("EFF wordlist is nonempty")
        .take(word_count)
        .enumerate()
    {
        if index != 0 {
            password.push(' ');
        }
        password.push_str(word);
    }
    Ok(GeneratedPassword {
        password,
        entropy_bits: word_count as f64 * (PASSPHRASE_WORDS.len() as f64).log2(),
    })
}

fn generate_pin(
    length: usize,
    rng: &mut impl Rng,
) -> Result<GeneratedPassword, InvalidGeneratorOptions> {
    if !PIN_LENGTH.contains(&length) {
        return Err(InvalidGeneratorOptions);
    }

    let mut password = Zeroizing::new(String::with_capacity(length));
    password.extend(
        DIGITS
            .choose_iter(rng)
            .expect("digit set is nonempty")
            .take(length)
            .copied()
            .map(char::from),
    );
    Ok(GeneratedPassword {
        password,
        entropy_bits: length as f64 * (DIGITS.len() as f64).log2(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use rand::{rngs::StdRng, SeedableRng};

    use super::{
        generate_password, generate_pin, GeneratorConfig, RandomGeneratorConfig, MAX_WORD_LENGTH,
        PASSPHRASE_WORDS,
    };

    #[test]
    fn random_preserves_lengths_and_enabled_characters() {
        for (requested, actual) in [(0, 8), (32, 32), (129, 128)] {
            let config = GeneratorConfig::Random(RandomGeneratorConfig {
                length: requested,
                exclude_ambiguous: true,
                ..RandomGeneratorConfig::default()
            });
            let generated = generate_password(&config).expect("generate random password");
            assert_eq!(generated.password.len(), actual);
            assert!(generated
                .password
                .bytes()
                .any(|byte| byte.is_ascii_uppercase()));
            assert!(generated
                .password
                .bytes()
                .any(|byte| byte.is_ascii_lowercase()));
            assert!(generated.password.bytes().any(|byte| byte.is_ascii_digit()));
            assert!(generated
                .password
                .bytes()
                .any(|byte| !byte.is_ascii_alphanumeric()));
            assert!(generated
                .password
                .bytes()
                .all(|byte| !super::AMBIGUOUS.contains(&byte)));
        }
    }

    #[test]
    fn random_generates_fresh_values() {
        let config = GeneratorConfig::Random(RandomGeneratorConfig::default());
        let generated: Vec<_> = (0..100)
            .map(|_| generate_password(&config).expect("generate random password"))
            .collect();
        let unique: HashSet<_> = generated
            .iter()
            .map(|result| result.password.as_str())
            .collect();
        assert_eq!(unique.len(), 100);
    }

    #[test]
    fn random_entropy_accounts_for_required_character_sets() {
        let digits_only = GeneratorConfig::Random(RandomGeneratorConfig {
            length: 8,
            uppercase: false,
            lowercase: false,
            symbols: false,
            ..RandomGeneratorConfig::default()
        });
        let result = generate_password(&digits_only).expect("generate digits");
        assert!((result.entropy_bits - 8.0 * 10.0_f64.log2()).abs() < 1e-10);

        let mixed_classes = GeneratorConfig::Random(RandomGeneratorConfig {
            length: 9,
            lowercase: false,
            symbols: false,
            ..RandomGeneratorConfig::default()
        });
        let result = generate_password(&mixed_classes).expect("generate mixed-class password");
        // The most probable output has five characters of one class and four of the other.
        let inverse_max_probability = 26.0 * 10.0 * 36.0_f64.powi(7) * (9.0 * 8.0) / (5.0 * 4.0);
        assert!((result.entropy_bits - inverse_max_probability.log2()).abs() < 1e-10);
    }

    #[test]
    fn passphrase_uses_the_bundled_wordlist_and_correct_entropy() {
        let words: HashSet<_> = PASSPHRASE_WORDS.iter().copied().collect();
        assert_eq!(PASSPHRASE_WORDS.len(), 7_776);
        assert_eq!(words.len(), 7_776);
        assert!(words.iter().all(|word| {
            !word.is_empty()
                && word.len() <= MAX_WORD_LENGTH
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
        }));

        for (requested, count) in [(None, 6), (Some(4), 4), (Some(12), 12)] {
            let generated = generate_password(&GeneratorConfig::Passphrase {
                word_count: requested,
            })
            .expect("generate passphrase");
            assert_eq!(generated.password.split(' ').count(), count);
            assert!(generated
                .password
                .split(' ')
                .all(|word| words.contains(word)));
            assert!((generated.entropy_bits - count as f64 * 7_776.0_f64.log2()).abs() < 1e-10);
        }
    }

    #[test]
    fn pin_preserves_leading_zeros_at_the_requested_length() {
        let mut rng = StdRng::seed_from_u64(42);
        let leading_zero = (0..256)
            .map(|_| generate_pin(6, &mut rng).expect("generate PIN"))
            .any(|generated| {
                assert_eq!(generated.password.len(), 6);
                assert!(generated
                    .password
                    .bytes()
                    .all(|digit| digit.is_ascii_digit()));
                assert!((generated.entropy_bits - 6.0 * 10.0_f64.log2()).abs() < 1e-10);
                generated.password.starts_with('0')
            });
        assert!(leading_zero);
    }

    #[test]
    fn generator_rejects_invalid_options() {
        for config in [
            GeneratorConfig::Random(RandomGeneratorConfig {
                uppercase: false,
                lowercase: false,
                digits: false,
                symbols: false,
                ..RandomGeneratorConfig::default()
            }),
            GeneratorConfig::Passphrase {
                word_count: Some(3),
            },
            GeneratorConfig::Passphrase {
                word_count: Some(13),
            },
            GeneratorConfig::Pin { length: Some(3) },
            GeneratorConfig::Pin { length: Some(25) },
        ] {
            assert!(generate_password(&config).is_err());
        }
    }
}
