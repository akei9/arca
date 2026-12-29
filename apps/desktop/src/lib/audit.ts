import type { AuditFindingDto, AuditFindingKind, EntryDto } from './ipc';

export type AuditFinding = AuditFindingDto & { entry: EntryDto };

export interface AuditFindingCopy {
  label: string;
  action: string;
}

export const AUDIT_FINDING_COPY: Record<AuditFindingKind, AuditFindingCopy> = {
  weakPassword: {
    label: 'weak password',
    action: 'Generate a stronger replacement and update this entry.',
  },
  reusedPassword: {
    label: 'reused password',
    action: 'Use a unique password for this account.',
  },
  insecureUrl: {
    label: 'HTTP URL',
    action: 'Switch this entry to HTTPS when the service supports it.',
  },
  duplicateUrl: {
    label: 'duplicate URL',
    action: 'Confirm these entries are intentionally separate accounts.',
  },
  duplicateUsername: {
    label: 'duplicate username',
    action: 'Confirm this login is intentional for both entries.',
  },
  staleEntry: {
    label: 'stale entry',
    action: 'Review whether this credential still needs rotation.',
  },
  missingUrl: {
    label: 'missing URL',
    action: 'Add the service URL so search and audit context stay useful.',
  },
  missingCollection: {
    label: 'missing collection',
    action: 'Assign a collection so this entry has a clear home.',
  },
  untagged: {
    label: 'missing tags',
    action: 'Add tags to make this entry easier to find later.',
  },
};

/** Attaches entries to the findings Rust returned. Skips entries that are gone by now. */
export function joinFindings(findings: AuditFindingDto[], entries: EntryDto[]): AuditFinding[] {
  const entriesById = new Map(entries.map((entry) => [entry.id, entry] as const));

  return findings.flatMap((finding) => {
    const entry = entriesById.get(finding.entryId);
    return entry ? [{ ...finding, entry }] : [];
  });
}

/** Removes archived entries from audit scope. */
export function filterAuditableEntries<T extends EntryDto>(entries: T[]): T[] {
  return entries.filter((entry) => (entry.collection ?? '').trim().toLowerCase() !== 'archive');
}

/** Scores audit health as the rounded percentage of healthy entries. */
export function scoreAudit(entryCount: number, healthyEntryCount: number): string {
  if (entryCount === 0) {
    return '0';
  }

  return Math.round((Math.max(0, healthyEntryCount) / entryCount) * 100).toString();
}
