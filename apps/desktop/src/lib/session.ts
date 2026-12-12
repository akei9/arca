import { isVaultLocked, lockVault, requireMasterPassphrase } from './ipc';
import { uiState } from './stores/ui.svelte';
import { clearEntryDraft, vaultState } from './stores/vault.svelte';

export const NATIVE_AUTO_LOCK_EVENT = 'desktop-vault-auto-locked';

export async function lockCurrentVault(requirePassphrase = false): Promise<void> {
  if (vaultState.locked) {
    return;
  }

  await (requirePassphrase ? requireMasterPassphrase() : lockVault());
  applyLockedVaultState();
}

export function applyLockedVaultState() {
  vaultState.sessionGeneration += 1;
  vaultState.locked = true;
  vaultState.entries = [];
  vaultState.selectedEntry = null;
  clearEntryDraft();
  vaultState.searchQuery = '';
  uiState.unlockSurface = vaultState.vaultPath ? 'sealed' : 'two-pane';
  uiState.sealedPromptOpen = false;
  uiState.view = 'unlock';
}

export async function syncNativeVaultLock(): Promise<void> {
  if (vaultState.locked) return;

  const generation = vaultState.sessionGeneration;
  try {
    const locked = await isVaultLocked();
    if (locked && generation === vaultState.sessionGeneration) {
      applyLockedVaultState();
    }
  } catch {
    // Rust still checks the deadline before each vault operation.
  }
}
