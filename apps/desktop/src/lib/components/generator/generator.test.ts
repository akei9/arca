import { invoke } from '@tauri-apps/api/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { writeConfiguredClipboardText } from '../../clipboard';
import type { GeneratedPassword } from '../../ipc';
import { PasswordGenerator } from './generator.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('../../clipboard', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../clipboard')>()),
  writeConfiguredClipboardText: vi.fn(),
}));

const invokeCommand = vi.mocked(invoke);
const copySecret = vi.mocked(writeConfiguredClipboardText);

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

describe('desktop password generator', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    invokeCommand.mockResolvedValue({ password: 'synthetic fixture', entropyBits: 60 });
  });

  it('sends only the selected mode’s options through Tauri and retains each length', async () => {
    const generator = new PasswordGenerator();
    expect(generator.mode).toBe('random');
    expect(generator.length).toBe(24);

    generator.setLength(28);
    generator.setRandomOption('uppercase', false);
    generator.setRandomOption('digits', false);
    generator.setRandomOption('excludeAmbiguous', true);
    await generator.generate();
    expect(invokeCommand).toHaveBeenLastCalledWith('generate_password', {
      config: {
        mode: 'random', length: 28, uppercase: false, lowercase: true,
        digits: false, symbols: true, excludeAmbiguous: true,
      },
    });

    generator.setRandomOption('lowercase', false);
    generator.setRandomOption('symbols', false);
    expect(generator.canGenerate).toBe(false);
    expect(generator.result === null).toBe(true);
    await generator.generate();
    expect(invokeCommand).toHaveBeenCalledTimes(1);

    generator.selectMode('passphrase');
    expect(generator.canGenerate).toBe(true);
    expect(generator.length).toBe(6);
    generator.setLength(8);
    await generator.generate();
    expect(invokeCommand).toHaveBeenLastCalledWith('generate_password', {
      config: { mode: 'passphrase', wordCount: 8 },
    });

    generator.selectMode('pin');
    expect(generator.length).toBe(6);
    generator.setLength(12);
    await generator.generate();
    expect(invokeCommand).toHaveBeenLastCalledWith('generate_password', {
      config: { mode: 'pin', length: 12 },
    });

    generator.selectMode('random');
    expect(generator.length).toBe(28);
    expect(generator.canGenerate).toBe(false);
    generator.selectMode('passphrase');
    expect(generator.length).toBe(8);
    generator.selectMode('pin');
    expect(generator.length).toBe(12);
  });

  it('ignores a response for the previous mode while the new mode is generating', async () => {
    const generator = new PasswordGenerator();
    const previous = deferred<GeneratedPassword>();
    const current = deferred<GeneratedPassword>();
    invokeCommand.mockReturnValueOnce(previous.promise).mockReturnValueOnce(current.promise);

    const oldRequest = generator.generate();
    generator.selectMode('pin');
    const currentRequest = generator.generate();
    previous.resolve({ password: 'synthetic previous result', entropyBits: 100 });
    await oldRequest;

    expect(generator.busy).toBe(true);
    expect(generator.result === null).toBe(true);
    await generator.copy();
    expect(copySecret).not.toHaveBeenCalled();
    expect(generator.takeForEntry() === undefined).toBe(true);

    current.resolve({ password: '012345', entropyBits: 19.93 });
    await currentRequest;
    expect(generator.busy).toBe(false);
    expect(generator.result?.entropyBits).toBe(19.93);
  });

  it('clears a revealed result before regeneration and sends the current PIN to Copy and Use', async () => {
    const generator = new PasswordGenerator();
    const pin = '007319';
    generator.selectMode('passphrase');
    await generator.generate();
    expect(generator.isRevealed).toBe(false);
    generator.toggleReveal();
    expect(generator.isRevealed).toBe(true);

    generator.selectMode('pin');
    expect(generator.isRevealed).toBe(false);
    expect(generator.result === null).toBe(true);
    invokeCommand.mockResolvedValueOnce({ password: pin, entropyBits: 19.93 });
    await generator.generate();
    copySecret.mockResolvedValueOnce(true);
    await generator.copy();
    expect(generator.copied).toBe(true);
    expect(copySecret).toHaveBeenCalledTimes(1);
    expect(copySecret.mock.lastCall?.[0] === pin).toBe(true);
    expect(generator.takeForEntry() === pin).toBe(true);
    expect(generator.result === null).toBe(true);
    expect(generator.copied).toBe(false);
  });

  it('discards errors and Copy feedback after the applicable length changes', async () => {
    const generator = new PasswordGenerator();
    await generator.generate();
    const copy = deferred<boolean>();
    copySecret.mockReturnValueOnce(copy.promise);
    const copyRequest = generator.copy();
    generator.setLength(25);
    copy.resolve(true);
    await copyRequest;
    expect(generator.copied).toBe(false);

    const response = deferred<GeneratedPassword>();
    invokeCommand.mockReturnValueOnce(response.promise);
    const request = generator.generate();
    generator.setLength(26);
    response.reject(new Error('Old request failed'));
    await request;
    expect(generator.errorMessage).toBe('');
    expect(generator.busy).toBe(false);
    expect(generator.result === null).toBe(true);
  });
});
