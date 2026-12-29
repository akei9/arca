import { invoke } from '@tauri-apps/api/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { AuditFindingDto, AuditFindingKind, EntryDto } from '../ipc';
import { getAuditState, refreshAuditState } from './audit.svelte';
import { vaultState } from './vault.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const invokeCommand = vi.mocked(invoke);
let nextVault = 0;

function entry(id: string): EntryDto {
  return {
    id,
    title: id,
    username: '',
    collection: 'work',
    url: null,
    notes: null,
    tags: [],
    createdAt: '2026-06-22T12:00:00.000Z',
    updatedAt: '2026-06-22T12:00:00.000Z',
    revisionCount: 0,
  };
}

function finding(kind: AuditFindingKind, entryId: string): AuditFindingDto {
  return { key: `${kind}:${entryId}`, severity: 'high', kind, entryId, meta: 'loaded_secret' };
}

describe('desktop audit state', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vaultState.locked = false;
    vaultState.vaultPath = `/fixtures/${nextVault++}.arca`;
    vaultState.entries = [entry('first'), entry('second')];
  });

  it('asks Rust for findings and never reveals a password', async () => {
    invokeCommand.mockResolvedValue([
      finding('reusedPassword', 'first'),
      finding('weakPassword', 'first'),
    ]);
    expect(getAuditState().status).toBe('pending');

    await refreshAuditState();
    await refreshAuditState();

    expect(invokeCommand.mock.calls).toEqual([['audit_vault']]);
    expect(getAuditState()).toMatchObject({
      status: 'ready',
      findingCount: 2,
      flaggedEntryCount: 1,
      healthyCount: 1,
      score: '50',
    });
  });

  it('audits again after an entry changes', async () => {
    invokeCommand.mockResolvedValue([]);
    await refreshAuditState();
    vaultState.entries = [{ ...entry('first'), revisionCount: 1 }, entry('second')];

    expect(getAuditState().status).toBe('pending');
    await refreshAuditState();
    expect(getAuditState().status).toBe('ready');
    expect(invokeCommand).toHaveBeenCalledTimes(2);
  });

  it('reports a failed audit instead of a clean vault, and tries again on request', async () => {
    invokeCommand.mockRejectedValueOnce({ code: 'state_lock', message: 'unavailable' });
    await refreshAuditState();
    expect(getAuditState().status).toBe('failed');

    invokeCommand.mockResolvedValue([]);
    await refreshAuditState();
    expect(getAuditState().status).toBe('ready');
  });

  it('drops findings that arrive after the vault locks', async () => {
    let finish!: (findings: AuditFindingDto[]) => void;
    invokeCommand.mockReturnValue(new Promise((resolve) => { finish = resolve; }));
    const refresh = refreshAuditState();
    vaultState.locked = true;
    finish([finding('weakPassword', 'first')]);
    await refresh;

    expect(getAuditState()).toMatchObject({ status: 'pending', findings: [] });
  });
});
