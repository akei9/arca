import { describe, expect, it } from 'vitest';
import { filterAuditableEntries, joinFindings, scoreAudit } from './audit';
import type { AuditFindingDto, EntryDto } from './ipc';

const timestamp = '2026-06-22T12:00:00.000Z';

function entry(id: string, collection: string | null = 'work'): EntryDto {
  return {
    id,
    title: 'Entry',
    username: 'user',
    collection,
    url: 'https://example.test',
    notes: null,
    tags: ['work'],
    createdAt: timestamp,
    updatedAt: timestamp,
    revisionCount: 0,
  };
}

function weakPassword(entryId: string): AuditFindingDto {
  return {
    key: `weak-password:${entryId}`,
    severity: 'high',
    kind: 'weakPassword',
    entryId,
    meta: 'loaded_secret',
  };
}

describe('joinFindings', () => {
  it('attaches the matching entry and keeps the order Rust returned', () => {
    const findings = joinFindings(
      [weakPassword('second'), weakPassword('first')],
      [entry('first'), entry('second')],
    );

    expect(findings.map((finding) => finding.entry.id)).toEqual(['second', 'first']);
  });

  it('skips a finding whose entry is no longer in the list', () => {
    expect(joinFindings([weakPassword('deleted')], [entry('first')])).toEqual([]);
  });
});

describe('filterAuditableEntries', () => {
  it('excludes archived entries from audit scope', () => {
    const entries = [entry('active'), entry('no-collection', null), entry('archived', ' Archive ')];

    expect(filterAuditableEntries(entries).map(({ id }) => id)).toEqual(['active', 'no-collection']);
  });
});

describe('scoreAudit', () => {
  it('returns zero for empty vaults', () => {
    expect(scoreAudit(0, 0)).toBe('0');
  });

  it('scores the healthy entry ratio as a rounded percentage', () => {
    expect(scoreAudit(6, 1)).toBe('17');
    expect(scoreAudit(100, 82)).toBe('82');
  });
});
