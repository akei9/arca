<script lang="ts">
  import { onMount } from 'svelte';
  import { setTouchIdEnabled, type Settings } from '../../ipc';
  import {
    primaryModifierAriaKey,
    primaryModifierLabel,
    shortcutAriaLabel,
    shortcutLabel,
  } from '../../keyboard';
  import {
    RELEASE_AUTO_LOCK_OPTIONS,
    RELEASE_CLIPBOARD_CLEAR_OPTIONS,
    RELEASE_ENTRY_REVISION_OPTIONS,
    RELEASE_THEME_OPTIONS,
    SETTINGS_LIMITS,
  } from '../../settings';
  import { lockCurrentVault, syncNativeVaultLock } from '../../session';
  import { unavailableTouchId, watchTouchIdStatus } from '../../touch-id';
  import {
    loadRuntimeSettings,
    runtimeSettings,
    saveRuntimeSettings,
    themeForUi,
  } from '../../stores/settings.svelte';
  import { uiState, type ThemeName } from '../../stores/ui.svelte';
  import { vaultState } from '../../stores/vault.svelte';
  import { Button, Kbd, Segmented, Slider, Toggle } from '../primitives';

  let autoLockEnabled = $state(true);
  let autoLockMinutes = $state<number>(SETTINGS_LIMITS.autoLockTimeoutMinutes.defaultValue);
  let clipboardEnabled = $state(true);
  let clipboardSeconds = $state<number>(SETTINGS_LIMITS.clipboardClearSeconds.defaultValue);
  let entryRevisionLimit = $state<number>(SETTINGS_LIMITS.entryRevisionLimit.defaultValue);
  let fontSize = $state<number>(SETTINGS_LIMITS.fontSize.defaultValue);
  let busy = $state(false);
  let loaded = $state(false);
  let errorMessage = $state('');
  let touchId = $state(unavailableTouchId);
  let touchIdPending = $state(false);

  const autoLockValue = $derived(autoLockEnabled ? String(autoLockMinutes) : 'never');
  const clipboardValue = $derived(String(clipboardSeconds));
  const entryRevisionValue = $derived(String(entryRevisionLimit));
  const modLabel = $derived(primaryModifierLabel());
  const lockShortcut = $derived(shortcutLabel(modLabel, 'Shift', 'L'));
  const lockShortcutAria = $derived(shortcutAriaLabel(primaryModifierAriaKey(), 'Shift', 'L'));
  const shortcutGroups = $derived([
    {
      title: 'global',
      items: [
        { keys: [shortcutLabel(modLabel, '1-4')], label: 'switch tabs' },
        { keys: [shortcutLabel(modLabel, 'F')], label: 'focus search' },
        { keys: [lockShortcut], label: 'lock now' },
        { keys: ['N'], label: 'new entry' },
        { keys: ['G'], label: 'generator' },
        { keys: ['Esc'], label: 'back to vault' },
      ],
    },
    {
      title: 'lock screen',
      items: [
        { keys: [shortcutLabel(modLabel, 'O')], label: 'open vault' },
        { keys: [shortcutLabel(modLabel, 'N')], label: 'create new vault' },
        { keys: [shortcutLabel(modLabel, 'L')], label: 'path prompt' },
      ],
    },
    {
      title: 'vault and audit',
      items: [
        { keys: ['↑', '↓'], label: 'move active row' },
        { keys: ['Home', 'End'], label: 'jump list edges' },
        { keys: ['↵'], label: 'open active row' },
      ],
    },
    {
      title: 'entry detail',
      items: [
        { keys: ['E'], label: 'edit entry' },
        { keys: ['D'], label: 'delete entry' },
        { keys: ['U'], label: 'copy username' },
        { keys: ['C'], label: 'copy password' },
        { keys: ['R'], label: 'reveal password' },
      ],
    },
    {
      title: 'forms and generator',
      items: [
        { keys: [shortcutLabel(modLabel, '↵')], label: 'save entry' },
        { keys: ['R'], label: 'generate password' },
        { keys: ['V'], label: 'reveal generated password' },
        { keys: ['C'], label: 'copy generated password' },
        { keys: ['U'], label: 'use in new entry' },
      ],
    },
  ]);

  onMount(() => {
    if (runtimeSettings.loaded) {
      applySettings(runtimeSettings.current);
      loaded = true;
      return;
    }

    void loadSettings();
  });

  async function loadSettings() {
    busy = true;
    errorMessage = '';

    try {
      applySettings(await loadRuntimeSettings());
      loaded = true;
    } catch (error) {
      errorMessage = messageFromError(error);
    } finally {
      busy = false;
    }
  }

  async function setTheme(theme: string) {
    if (!loaded || busy) {
      return;
    }

    await saveSettings(theme as ThemeName);
  }

  async function setAutoLock(value: string) {
    if (!loaded || busy) {
      return;
    }

    if (value === 'never') {
      autoLockEnabled = false;
    } else {
      autoLockEnabled = true;
      autoLockMinutes = Number(value);
    }

    await saveSettings();
  }

  async function setClipboardEnabled(next: boolean) {
    if (!loaded || busy) {
      return;
    }

    clipboardEnabled = next;
    await saveSettings();
  }

  async function setClipboardDuration(value: string) {
    if (!loaded || busy || !clipboardEnabled) {
      return;
    }

    clipboardSeconds = Number(value);
    await saveSettings();
  }

  async function setEntryRevisionLimit(value: string) {
    if (!loaded || busy) {
      return;
    }

    entryRevisionLimit = Number(value);
    await saveSettings();
  }

  async function setFontSize(next: number) {
    if (!loaded || busy) {
      return;
    }

    fontSize = next;
    await saveSettings();
  }

  $effect(() => {
    if (!touchIdPending) return watchTouchIdStatus(null, (status) => { touchId = status; });
  });

  async function changeTouchId(enabled: boolean) {
    if (busy || touchIdPending) return;
    touchIdPending = true;
    errorMessage = '';
    try {
      await setTouchIdEnabled(enabled);
      await syncNativeVaultLock();
    } catch (error) {
      errorMessage = messageFromError(error);
      await syncNativeVaultLock();
    } finally {
      touchIdPending = false;
    }
  }

  async function lockNow(requirePassphrase = false) {
    if (busy) {
      return;
    }

    busy = true;
    errorMessage = '';

    try {
      await lockCurrentVault(requirePassphrase);
    } catch (error) {
      errorMessage = messageFromError(error);
    } finally {
      busy = false;
    }
  }

  async function saveSettings(theme = uiState.theme): Promise<boolean> {
    if (!loaded) {
      errorMessage = 'Settings must load before changes can be saved';
      return false;
    }

    busy = true;
    errorMessage = '';

    try {
      const nextAutoLock = autoLockEnabled ? Number(autoLockMinutes) : null;
      if (
        nextAutoLock !== null &&
        (!Number.isInteger(nextAutoLock) ||
          nextAutoLock < SETTINGS_LIMITS.autoLockTimeoutMinutes.min ||
          nextAutoLock > SETTINGS_LIMITS.autoLockTimeoutMinutes.max)
      ) {
        errorMessage = `Auto-lock timeout must be an integer between ${SETTINGS_LIMITS.autoLockTimeoutMinutes.min} and ${SETTINGS_LIMITS.autoLockTimeoutMinutes.max} minutes`;
        return false;
      }

      const nextClipboard = clipboardEnabled ? Number(clipboardSeconds) : null;
      if (
        nextClipboard !== null &&
        (!Number.isInteger(nextClipboard) ||
          nextClipboard < SETTINGS_LIMITS.clipboardClearSeconds.min ||
          nextClipboard > SETTINGS_LIMITS.clipboardClearSeconds.max ||
          nextClipboard % SETTINGS_LIMITS.clipboardClearSeconds.step !== 0)
      ) {
        errorMessage = `Clipboard clear timeout must be a multiple of ${SETTINGS_LIMITS.clipboardClearSeconds.step} between ${SETTINGS_LIMITS.clipboardClearSeconds.min} and ${SETTINGS_LIMITS.clipboardClearSeconds.max} seconds`;
        return false;
      }

      const nextFontSize = Number(fontSize);
      if (
        !Number.isInteger(nextFontSize) ||
        nextFontSize < SETTINGS_LIMITS.fontSize.min ||
        nextFontSize > SETTINGS_LIMITS.fontSize.max
      ) {
        errorMessage = `Font size must be an integer between ${SETTINGS_LIMITS.fontSize.min} and ${SETTINGS_LIMITS.fontSize.max}`;
        return false;
      }

      const nextEntryRevisionLimit = Number(entryRevisionLimit);
      if (
        !Number.isInteger(nextEntryRevisionLimit) ||
        nextEntryRevisionLimit < SETTINGS_LIMITS.entryRevisionLimit.min ||
        nextEntryRevisionLimit > SETTINGS_LIMITS.entryRevisionLimit.max
      ) {
        errorMessage = `Entry revision limit must be an integer between ${SETTINGS_LIMITS.entryRevisionLimit.min} and ${SETTINGS_LIMITS.entryRevisionLimit.max}`;
        return false;
      }

      await saveRuntimeSettings({
        autoLockTimeoutMinutes: nextAutoLock,
        clipboardClearSeconds: nextClipboard,
        entryRevisionLimit: nextEntryRevisionLimit,
        theme: themeForUi(theme),
        fontSize: nextFontSize,
      });
      return true;
    } catch (error) {
      errorMessage = messageFromError(error);
      return false;
    } finally {
      busy = false;
    }
  }

  function applySettings(settings: Settings) {
    autoLockEnabled = settings.autoLockTimeoutMinutes !== null && settings.autoLockTimeoutMinutes !== undefined;
    autoLockMinutes = normalizeInteger(
      settings.autoLockTimeoutMinutes ?? SETTINGS_LIMITS.autoLockTimeoutMinutes.defaultValue,
      SETTINGS_LIMITS.autoLockTimeoutMinutes.defaultValue,
      SETTINGS_LIMITS.autoLockTimeoutMinutes.min,
      SETTINGS_LIMITS.autoLockTimeoutMinutes.max,
      SETTINGS_LIMITS.autoLockTimeoutMinutes.step,
    );
    clipboardEnabled = settings.clipboardClearSeconds !== null && settings.clipboardClearSeconds !== undefined;
    clipboardSeconds = normalizeInteger(
      settings.clipboardClearSeconds ?? SETTINGS_LIMITS.clipboardClearSeconds.defaultValue,
      SETTINGS_LIMITS.clipboardClearSeconds.defaultValue,
      SETTINGS_LIMITS.clipboardClearSeconds.min,
      SETTINGS_LIMITS.clipboardClearSeconds.max,
      SETTINGS_LIMITS.clipboardClearSeconds.step,
    );
    entryRevisionLimit = normalizeInteger(
      settings.entryRevisionLimit,
      SETTINGS_LIMITS.entryRevisionLimit.defaultValue,
      SETTINGS_LIMITS.entryRevisionLimit.min,
      SETTINGS_LIMITS.entryRevisionLimit.max,
      SETTINGS_LIMITS.entryRevisionLimit.step,
    );
    fontSize = normalizeInteger(
      settings.fontSize,
      SETTINGS_LIMITS.fontSize.defaultValue,
      SETTINGS_LIMITS.fontSize.min,
      SETTINGS_LIMITS.fontSize.max,
      SETTINGS_LIMITS.fontSize.step,
    );
  }

  function normalizeInteger(value: unknown, fallback: number, min: number, max: number, multiple = 1): number {
    const next = Number(value);
    return Number.isInteger(next) && next >= min && next <= max && next % multiple === 0 ? next : fallback;
  }

  function messageFromError(error: unknown): string {
    if (typeof error === 'object' && error !== null && 'message' in error) {
      return String(error.message);
    }

    return 'Unable to update settings';
  }
</script>

<section class="page settings-page" aria-labelledby="settings-title">
  <div class="page__head">
    <span class="page__hash mono">#</span>
    <h1 id="settings-title" class="page__title">settings<em>.</em></h1>
    <div class="page__meta mono">
      <span>vault · <b>{vaultState.vaultName || 'vault.local'}</b></span>
      <span>theme · <b>{uiState.theme}</b></span>
    </div>
  </div>

  <div class="settings">
    <div class="set-group">
      <div class="set-group__title">appearance</div>

      <div class="set-row">
        <div class="set-row__k">theme<small>paper is the default surface · ink for low light</small></div>
        <div class="set-row__v">
          <Segmented
            ariaLabel="Theme"
            value={uiState.theme}
            options={[...RELEASE_THEME_OPTIONS]}
            onselect={setTheme}
          />
        </div>
      </div>

      <div class="set-row">
        <div class="set-row__k">font size<small>applies across lists, detail, and settings surfaces</small></div>
        <div class="set-row__v set-row__v--wide">
          <Slider
            ariaLabel="Font size"
            value={fontSize}
            min={SETTINGS_LIMITS.fontSize.min}
            max={SETTINGS_LIMITS.fontSize.max}
            step={SETTINGS_LIMITS.fontSize.step}
            valueLabel={`${fontSize}px`}
            oninput={(next) => {
              fontSize = next;
            }}
            onchange={setFontSize}
          />
        </div>
      </div>

      <div class="set-row">
        <div class="set-row__k">password history<small>keep this many previous passwords per entry</small></div>
        <div class="set-row__v">
          <Segmented
            ariaLabel="Password history retention"
            value={entryRevisionValue}
            options={[...RELEASE_ENTRY_REVISION_OPTIONS]}
            onselect={setEntryRevisionLimit}
          />
        </div>
      </div>
    </div>

    <div class="set-group">
      <div class="set-group__title">security</div>

      {#if touchId.available || touchId.enrolled}
        <div class="set-row">
          <div class="set-row__k">
            Touch ID
            <small>
              {touchId.enrolled || touchId.canEnroll
                ? 'Use Touch ID for up to 8 hours after entering your master passphrase, or until you quit Arca.'
                : 'Unlock with your master passphrase again to enable Touch ID.'}
            </small>
          </div>
          <div class="set-row__v">
            <Toggle label="Touch ID for this vault" checked={touchId.enrolled}
              disabled={touchIdPending || busy || (!touchId.enrolled && !touchId.canEnroll)}
              ontoggle={changeTouchId} />
          </div>
        </div>
      {/if}

      <div class="set-row">
        <div class="set-row__k">auto-lock<small>seal the vault after inactivity</small></div>
        <div class="set-row__v">
          <Segmented
            ariaLabel="Auto-lock timeout"
            value={autoLockValue}
            options={[...RELEASE_AUTO_LOCK_OPTIONS]}
            onselect={setAutoLock}
          />
        </div>
      </div>

      <div class="set-row">
        <div class="set-row__k">clear clipboard<small>wipe copied secrets on the configured timer</small></div>
        <div class="set-row__v">
          <Toggle label="Clear clipboard automatically" checked={clipboardEnabled} ontoggle={setClipboardEnabled} />
          {#if clipboardEnabled}
            <Segmented
              ariaLabel="Clipboard clear timeout"
              value={clipboardValue}
              options={[...RELEASE_CLIPBOARD_CLEAR_OPTIONS]}
              onselect={setClipboardDuration}
            />
          {/if}
        </div>
      </div>

      <div class="set-row">
        <div class="set-row__k">lock now<small>seal the vault immediately</small></div>
        <div class="set-row__v">
          <Button variant="ghost" onclick={() => lockNow()} disabled={busy} aria-keyshortcuts={lockShortcutAria}>
            lock now
          </Button>
          {#if touchId.enrolled}
            <Button variant="ghost" onclick={() => lockNow(true)} disabled={busy || touchIdPending}>
              Require master passphrase
            </Button>
          {/if}
        </div>
      </div>
    </div>

    <div class="set-group">
      <div class="set-group__title">keyboard</div>

      <div class="shortcut-ref">
        {#each shortcutGroups as group}
          <section class="shortcut-ref__group" aria-label={`${group.title} shortcuts`}>
            <div class="shortcut-ref__title">{group.title}</div>
            <div class="shortcut-ref__items">
              {#each group.items as item}
                <div class="shortcut-ref__item">
                  <span>{item.label}</span>
                  <span class="shortcut-ref__keys">
                    {#each item.keys as key}
                      <Kbd value={key} />
                    {/each}
                  </span>
                </div>
              {/each}
            </div>
          </section>
        {/each}
      </div>
    </div>

    {#if errorMessage}
      <div class="settings-error mono error" role="alert">{errorMessage}</div>
    {/if}
  </div>
</section>
