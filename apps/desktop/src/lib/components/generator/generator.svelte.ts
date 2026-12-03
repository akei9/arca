import { COPY_CONFIRMATION_MS, writeConfiguredClipboardText } from '../../clipboard';
import {
  generatePassword,
  type GeneratedPassword,
  type GeneratorConfigDto,
  type GeneratorMode,
} from '../../ipc';

export const GENERATOR_MODES: { value: GeneratorMode; label: string }[] = [
  { value: 'random', label: 'Random' },
  { value: 'passphrase', label: 'Memorable' },
  { value: 'pin', label: 'PIN' },
];

export const GENERATOR_LENGTHS = {
  random: { min: 8, max: 48, defaultValue: 24, unit: 'characters', label: 'Password length' },
  passphrase: { min: 4, max: 12, defaultValue: 6, unit: 'words', label: 'Word count' },
  pin: { min: 4, max: 24, defaultValue: 6, unit: 'digits', label: 'PIN length' },
} satisfies Record<GeneratorMode, {
  min: number;
  max: number;
  defaultValue: number;
  unit: string;
  label: string;
}>;

export class PasswordGenerator {
  #mode = $state<GeneratorMode>('random');
  #lengths = $state({
    random: GENERATOR_LENGTHS.random.defaultValue,
    passphrase: GENERATOR_LENGTHS.passphrase.defaultValue,
    pin: GENERATOR_LENGTHS.pin.defaultValue,
  });
  randomOptions = $state({
    uppercase: true,
    lowercase: true,
    digits: true,
    symbols: true,
    excludeAmbiguous: false,
  });

  result = $state.raw<GeneratedPassword | null>(null);
  isRevealed = $state(false);
  busy = $state(false);
  copied = $state(false);
  errorMessage = $state('');

  #generation = 0;
  #copyRequest = 0;
  #copyTimer: ReturnType<typeof setTimeout> | null = null;

  get mode(): GeneratorMode {
    return this.#mode;
  }

  get length(): number {
    return this.#lengths[this.#mode];
  }

  get canGenerate(): boolean {
    const { uppercase, lowercase, digits, symbols } = this.randomOptions;
    return this.#mode !== 'random' || uppercase || lowercase || digits || symbols;
  }

  selectMode(value: string) {
    const mode = GENERATOR_MODES.find((option) => option.value === value)?.value;
    if (!mode || mode === this.#mode) return;
    this.clear();
    this.#mode = mode;
  }

  setLength(length: number) {
    if (length === this.length) return;
    this.clear();
    this.#lengths[this.#mode] = length;
  }

  setRandomOption(option: keyof PasswordGenerator['randomOptions'], enabled: boolean) {
    this.clear();
    this.randomOptions[option] = enabled;
  }

  async generate() {
    if (this.busy || !this.canGenerate) return;

    this.clear();
    const generation = this.#generation;
    this.busy = true;

    try {
      const result = await generatePassword(this.#request());
      if (generation === this.#generation) this.result = result;
    } catch (error) {
      if (generation === this.#generation) this.errorMessage = generationErrorMessage(error);
    } finally {
      if (generation === this.#generation) this.busy = false;
    }
  }

  toggleReveal() {
    if (this.result?.password) this.isRevealed = !this.isRevealed;
  }

  async copy() {
    if (!this.result?.password) return;

    const generation = this.#generation;
    const request = ++this.#copyRequest;
    const copied = await writeConfiguredClipboardText(this.result.password);
    if (generation !== this.#generation || request !== this.#copyRequest) return;

    this.#clearCopyFeedback();
    this.copied = copied;
    if (copied) {
      this.#copyTimer = setTimeout(() => this.#clearCopyFeedback(), COPY_CONFIRMATION_MS);
    }
  }

  takeForEntry(): string | undefined {
    const password = this.result?.password;
    if (password) this.clear();
    return password;
  }

  clear() {
    this.#generation += 1;
    this.result = null;
    this.isRevealed = false;
    this.busy = false;
    this.errorMessage = '';
    this.#clearCopyFeedback();
  }

  #clearCopyFeedback() {
    if (this.#copyTimer !== null) clearTimeout(this.#copyTimer);
    this.#copyTimer = null;
    this.copied = false;
  }

  #request(): GeneratorConfigDto {
    switch (this.#mode) {
      case 'passphrase':
        return { mode: this.#mode, wordCount: this.length };
      case 'pin':
        return { mode: this.#mode, length: this.length };
      case 'random':
        return { mode: this.#mode, length: this.length, ...this.randomOptions };
    }
  }
}

function generationErrorMessage(error: unknown): string {
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String(error.message);
  }
  return 'Unable to generate password';
}
