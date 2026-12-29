import { untrack } from 'svelte';
import { filterAuditableEntries, joinFindings, scoreAudit, type AuditFinding } from '../audit';
import { auditVault, type AuditFindingDto, type EntryDto } from '../ipc';
import { vaultState } from './vault.svelte';

export interface AuditStateSnapshot {
  /** Findings are complete only when `ready`. Until then, an empty list says nothing. */
  status: 'pending' | 'ready' | 'failed';
  entryCount: number;
  findings: AuditFinding[];
  findingCount: number;
  flaggedEntryCount: number;
  healthyCount: number;
  score: string;
}

interface AuditResult {
  fingerprint: string;
  findings: AuditFindingDto[] | null;
}

let result = $state.raw<AuditResult | null>(null);
let activeRefresh = 0;

export function getAuditState(): AuditStateSnapshot {
  if (result?.fingerprint !== fingerprintEntries(vaultState.entries)) {
    return snapshot('pending', []);
  }

  return result.findings ? snapshot('ready', result.findings) : snapshot('failed', []);
}

/**
 * Audits the open vault, unless a complete audit of its current state exists.
 * An effect that calls this depends on the vault but not on the outcome, so a failure cannot loop.
 */
export async function refreshAuditState(): Promise<void> {
  const fingerprint = fingerprintEntries(vaultState.entries);

  if (vaultState.locked) {
    result = null;
    return;
  }

  const previous = untrack(() => result);
  if (previous?.findings && previous.fingerprint === fingerprint) {
    return;
  }

  const refreshId = ++activeRefresh;
  const findings = await auditVault().catch(() => null);

  if (refreshId === activeRefresh && !vaultState.locked) {
    result = { fingerprint, findings };
  }
}

function snapshot(status: AuditStateSnapshot['status'], dtos: AuditFindingDto[]): AuditStateSnapshot {
  const entries = filterAuditableEntries(vaultState.entries);
  const findings = joinFindings(dtos, entries);
  const flaggedEntryCount = new Set(findings.map((finding) => finding.entryId)).size;
  const healthyCount = Math.max(0, entries.length - flaggedEntryCount);

  return {
    status,
    entryCount: entries.length,
    findings,
    findingCount: findings.length,
    flaggedEntryCount,
    healthyCount,
    score: scoreAudit(entries.length, healthyCount),
  };
}

function fingerprintEntries(entries: EntryDto[]): string {
  return `${vaultState.vaultPath}::${entries
    .map((entry) => `${entry.id}:${entry.updatedAt}:${entry.revisionCount}`)
    .join('|')}`;
}
