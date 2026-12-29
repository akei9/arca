import { describe, expect, it } from 'vitest';
import { passwordStrengthCasesFixture } from './generated/vault-api-contract-fixtures';
import { passwordStrength, strengthMeter } from './strength';

describe('passwordStrength', () => {
  it('agrees with the Rust rating', () => {
    for (const { password, strength } of passwordStrengthCasesFixture) {
      expect(passwordStrength(password)).toEqual(strength);
    }
  });
});

describe('strengthMeter', () => {
  it('shows a number only when the rating is not weak', () => {
    expect(strengthMeter({ level: 'weak', bits: 71 })).toEqual({ filled: 4, bits: null, strength: 'weak' });
    expect(strengthMeter({ level: 'weak', bits: 0 })).toEqual({ filled: 1, bits: null, strength: 'weak' });
    expect(strengthMeter({ level: 'fair', bits: 78 })).toEqual({ filled: 10, bits: 78, strength: 'fair' });
    expect(strengthMeter({ level: 'excellent', bits: 154 })).toEqual({ filled: 16, bits: 154, strength: 'excellent' });
  });
});
