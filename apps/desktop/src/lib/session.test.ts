import { beforeEach, describe, expect, it, vi } from 'vitest';
import { isVaultLocked, lockVault } from './ipc';
import { syncNativeVaultLock } from './session';
import { uiState } from './stores/ui.svelte';
import { vaultState } from './stores/vault.svelte';

vi.mock('./ipc', () => ({ isVaultLocked: vi.fn(), lockVault: vi.fn() }));

describe('syncNativeVaultLock', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vaultState.locked = false;
    vaultState.sessionGeneration = 0;
    vaultState.vaultPath = 'fixture.arca';
    vaultState.entryDraft = { title: 'fixture' };
    vaultState.searchQuery = 'fixture';
    uiState.view = 'list';
  });

  it('clears the open view when Rust has locked the vault', async () => {
    vi.mocked(isVaultLocked).mockResolvedValue(true);
    await syncNativeVaultLock();

    expect(vaultState.locked).toBe(true);
    expect(vaultState.entryDraft).toBeNull();
    expect(vaultState.searchQuery).toBe('');
    expect(uiState.view).toBe('unlock');
    expect(lockVault).not.toHaveBeenCalled();
  });

  it('ignores a stale status response after another successful unlock', async () => {
    let respond!: (locked: boolean) => void;
    vi.mocked(isVaultLocked).mockReturnValue(new Promise((resolve) => { respond = resolve; }));
    const pending = syncNativeVaultLock();
    vaultState.sessionGeneration += 1;
    respond(true);
    await pending;

    expect(vaultState.locked).toBe(false);
    expect(uiState.view).toBe('list');
  });
});
