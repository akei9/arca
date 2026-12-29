<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import {
    getEntryPasswordStrength,
    revealEntryPassword,
    type EntryDto,
    type PasswordStrength,
  } from '../../ipc';
  import { COPY_CONFIRMATION_MS, writeConfiguredClipboardText } from '../../clipboard';
  import { isEditableTarget } from '../../keyboard';
  import { strengthMeter } from '../../strength';
  import { Icon } from '../icons';
  import { Entropy, IconButton } from '../primitives';

  interface Props {
    entry: EntryDto;
  }

  let {
    entry,
  }: Props = $props();

  type CopyKind = 'url' | 'username' | 'password';

  const passwordMask = '●●●●●●●●●●●●●●●●●●●●●●●●';
  const passwordRevealMs = 10_000;

  let copied = $state<CopyKind | null>(null);
  let passwordRevealed = $state(false);
  let revealedPassword = $state('');
  let passwordBusy = $state(false);
  let strength = $state<PasswordStrength | null>(null);
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  let revealTimer: ReturnType<typeof setTimeout> | null = null;

  const normalizedUrl = $derived(entry.url?.trim() || '');
  const url = $derived(normalizedUrl || 'not_set');
  const username = $derived(entry.username.trim() || 'not_set');
  const displayedPassword = $derived(passwordRevealed ? formatInlineSecret(revealedPassword) : passwordMask);

  onDestroy(() => {
    if (copyTimer) {
      clearTimeout(copyTimer);
    }

    clearRevealTimer();
  });

  onMount(() => {
    function handleKeydown(event: KeyboardEvent) {
      if (event.repeat || event.metaKey || event.ctrlKey || event.altKey || isEditableTarget(event.target)) {
        return;
      }

      if (event.key.toLowerCase() === 'u' && entry.username.trim()) {
        event.preventDefault();
        void copyValue('username', entry.username);
        return;
      }

      if (event.key.toLowerCase() === 'c') {
        event.preventDefault();
        void copyPassword();
        return;
      }

      if (event.key.toLowerCase() === 'r') {
        event.preventDefault();
        void togglePasswordReveal();
      }
    }

    window.addEventListener('keydown', handleKeydown);
    return () => window.removeEventListener('keydown', handleKeydown);
  });

  async function copyValue(kind: CopyKind, value: string) {
    if (!value) {
      return;
    }

    if (!(await writeConfiguredClipboardText(value))) {
      return;
    }

    copied = kind;

    if (copyTimer) {
      clearTimeout(copyTimer);
    }

    copyTimer = setTimeout(() => {
      copied = null;
      copyTimer = null;
    }, COPY_CONFIRMATION_MS);
  }

  async function copyPassword() {
    const password = await loadPassword();

    if (!password) {
      return;
    }

    await copyValue('password', password);
  }

  async function togglePasswordReveal() {
    if (passwordRevealed) {
      passwordRevealed = false;
      revealedPassword = '';
      clearRevealTimer();
      return;
    }

    const password = await loadPassword();

    if (!password) {
      return;
    }

    revealedPassword = password;
    passwordRevealed = true;
    schedulePasswordHide();
  }

  async function loadPassword(): Promise<string> {
    if (revealedPassword) {
      return revealedPassword;
    }

    if (passwordBusy) {
      return '';
    }

    passwordBusy = true;

    try {
      return await revealEntryPassword(entry.id);
    } catch {
      return '';
    } finally {
      passwordBusy = false;
    }
  }

  function schedulePasswordHide() {
    clearRevealTimer();

    revealTimer = setTimeout(() => {
      passwordRevealed = false;
      revealedPassword = '';
      revealTimer = null;
    }, passwordRevealMs);
  }

  function clearRevealTimer() {
    if (revealTimer) {
      clearTimeout(revealTimer);
      revealTimer = null;
    }
  }

  function formatInlineSecret(value: string): string {
    return Array.from(value)
      .map((character) => {
        switch (character) {
          case '\r':
            return '\\r';
          case '\n':
            return '\\n';
          case '\t':
            return '\\t';
          default:
            return /[\u0000-\u001F\u007F-\u009F]/.test(character)
              ? `\\u${character.charCodeAt(0).toString(16).padStart(4, '0')}`
              : character;
        }
      })
      .join('');
  }

  $effect(() => {
    entry.id;
    passwordRevealed = false;
    revealedPassword = '';
    copied = null;
    clearRevealTimer();
  });

  $effect(() => {
    let current = true;
    strength = null;
    getEntryPasswordStrength(entry.id).then(
      (rating) => {
        if (current) strength = rating;
      },
      () => {
        // The row stays empty. A made-up rating would be worse than none.
      },
    );
    return () => {
      current = false;
    };
  });
</script>

<div class="fields">
  <div class={normalizedUrl ? 'field' : 'field field--empty'}>
    <div class="field__k">url</div>
    <div class={normalizedUrl ? 'field__v field__v--url' : 'field__v'}>{url}</div>
    <div class="field__actions">
      <IconButton
        label={copied === 'url' ? 'URL copied' : `Copy ${entry.title} URL`}
        variant={copied === 'url' ? 'accent' : 'default'}
        disabled={!normalizedUrl}
        onclick={() => normalizedUrl && copyValue('url', normalizedUrl)}
      >
        {#if copied === 'url'}
          ✓
        {:else}
          <Icon name="copy" size={13} />
        {/if}
      </IconButton>
    </div>
  </div>

  <div class={entry.username.trim() ? 'field' : 'field field--empty'}>
    <div class="field__k">user</div>
    <div class="field__v">{username}</div>
    <div class="field__actions">
      <IconButton
        label={copied === 'username' ? 'Username copied' : `Copy ${entry.title} username`}
        variant={copied === 'username' ? 'accent' : 'default'}
        disabled={!entry.username.trim()}
        aria-keyshortcuts="U"
        onclick={() => copyValue('username', entry.username)}
      >
        {#if copied === 'username'}
          ✓
        {:else}
          <Icon name="copy" size={13} />
        {/if}
      </IconButton>
    </div>
  </div>

  <div class={passwordRevealed ? 'field field--focus field--secret-revealed' : 'field field--focus'}>
    <div class="field__k">password</div>
    <div class={passwordRevealed ? 'field__v field__v--secret' : 'field__v field__v--mask'}>{displayedPassword}</div>
    <div class="field__actions">
      <IconButton
        label={passwordRevealed ? `Hide ${entry.title} password` : `Reveal ${entry.title} password`}
        variant={passwordRevealed ? 'accent' : 'default'}
        disabled={passwordBusy}
        aria-keyshortcuts="R"
        onclick={togglePasswordReveal}
      >
        <Icon name="eye" size={13} />
      </IconButton>
      <IconButton
        variant={copied === 'password' ? 'accent' : 'default'}
        label={copied === 'password' ? 'Password copied' : `Copy ${entry.title} password`}
        disabled={passwordBusy}
        aria-keyshortcuts="C"
        onclick={copyPassword}
      >
        {#if copied === 'password'}
          ✓
        {:else}
          <Icon name="copy" size={13} />
        {/if}
      </IconButton>
    </div>
  </div>

  <div class="field">
    <div class="field__k">entropy</div>
    <div>
      {#if strength}
        <Entropy {...strengthMeter(strength)} />
      {/if}
    </div>
    <div></div>
  </div>
</div>
