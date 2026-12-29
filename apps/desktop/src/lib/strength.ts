import type { PasswordStrength } from './ipc';

/**
 * Rates a password while it is typed, with the same rules as `vault-core/src/strength.rs`.
 * The tests on both sides share `password_strength_cases.json`.
 */
export function passwordStrength(password: string): PasswordStrength {
  const bits = Math.round(
    passphraseBits(password) ?? unpredictableLength(password) * Math.log2(characterPool(password)),
  );

  if (password.length < 12 || bits < 50) return { level: 'weak', bits };
  if (bits < 80) return { level: 'fair', bits };
  if (bits < 120) return { level: 'strong', bits };
  return { level: 'excellent', bits };
}

/** What the entropy bar shows. A weak password gets no number, because any number flatters it. */
export function strengthMeter({ level, bits }: PasswordStrength) {
  const filled = Math.round(bits / 8);

  return level === 'weak'
    ? { filled: Math.min(4, Math.max(1, filled)), bits: null, strength: level }
    : { filled: Math.min(16, filled), bits, strength: level };
}

const WORD_BITS = 12.925;
const MIN_RUN = 4;
const SEQUENCES = [
  'abcdefghijklmnopqrstuvwxyz',
  '0123456789',
  'qwertyuiop',
  'asdfghjkl',
  'zxcvbnm',
].flatMap((sequence) => [sequence, Array.from(sequence).reverse().join('')]);
const COMMON_WORDS = [
  'password', 'admin', 'qwerty', 'welcome', 'letmein', 'secret', 'login', 'monkey', 'dragon',
];

/** Three or more lowercase words count as words, not as letters. */
function passphraseBits(password: string): number | null {
  if (!/^[a-z-]+(?: [a-z-]+){2,}$/.test(password)) {
    return null;
  }

  return [...new Set(password.split(' '))].reduce(
    (bits, word) => bits + Math.min(word.length * Math.log2(26), WORD_BITS),
    0,
  );
}

function characterPool(password: string): number {
  const pool =
    (/[a-z]/.test(password) ? 26 : 0) +
    (/[A-Z]/.test(password) ? 26 : 0) +
    (/[0-9]/.test(password) ? 10 : 0) +
    (/[^a-zA-Z0-9]/.test(password) ? 24 : 0);

  return Math.max(1, pool);
}

/** Counts a common word or a run such as `1234`, `dcba`, or `aaaa` as one character. */
function unpredictableLength(password: string): number {
  let rest = repeatedToken(password.toLowerCase());
  let length = 0;

  while (rest) {
    rest = rest.slice(patternLength(rest) ?? 1);
    length += 1;
  }

  return length;
}

/** The shortest text that gives `text` when repeated. */
function repeatedToken(text: string): string {
  for (let size = 1; size <= text.length / 2; size += 1) {
    const token = text.slice(0, size);

    if (text.length % size === 0 && token.repeat(text.length / size) === text) {
      return token;
    }
  }

  return text;
}

/** The length of a pattern at the start of `text`. */
function patternLength(text: string): number | null {
  const word = COMMON_WORDS.find((candidate) => text.startsWith(candidate));

  if (word) {
    return word.length;
  }

  let run = 1;

  while (text[run] === text[0]) {
    run += 1;
  }

  for (const sequence of SEQUENCES) {
    const start = sequence.indexOf(text[0]);

    if (start !== -1) {
      run = Math.max(run, sharedPrefix(sequence.slice(start), text));
    }
  }

  return run >= MIN_RUN ? run : null;
}

function sharedPrefix(sequence: string, text: string): number {
  let length = 0;

  while (length < sequence.length && sequence[length] === text[length]) {
    length += 1;
  }

  return length;
}
