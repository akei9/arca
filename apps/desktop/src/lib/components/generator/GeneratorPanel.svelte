<script lang="ts">
  import { onMount } from 'svelte';
  import { isEditableTarget } from '../../keyboard';
  import { uiState } from '../../stores/ui.svelte';
  import { clearEntryDraft, setEntryDraft, vaultState } from '../../stores/vault.svelte';
  import { Icon } from '../icons';
  import { Button, Entropy, IconButton, Segmented, Slider, Toggle } from '../primitives';
  import { GENERATOR_LENGTHS, GENERATOR_MODES, PasswordGenerator } from './generator.svelte';

  const generator = new PasswordGenerator();
  const lengthSettings = $derived(GENERATOR_LENGTHS[generator.mode]);
  const entropyBits = $derived(generator.result ? Math.round(generator.result.entropyBits) : 0);
  const strengthLabel = $derived(generator.result ? strengthFromEntropy(entropyBits) : 'pending');
  const entropyFilled = $derived(generator.result ? Math.max(1, Math.min(16, Math.round(entropyBits / 8))) : 0);
  const metaEntropy = $derived(generator.result ? `${entropyBits} bits` : 'pending');

  const passwordMask = '•'.repeat(24);
  const randomControls = [
    { key: 'uppercase', title: 'uppercase', hint: 'A–Z', label: 'Uppercase letters' },
    { key: 'lowercase', title: 'lowercase', hint: 'a–z', label: 'Lowercase letters' },
    { key: 'digits', title: 'numbers', hint: '0–9', label: 'Numbers' },
    { key: 'symbols', title: 'symbols', hint: '! @ # $ % ^ & * ( ) - _ = + [ ] { } : ; , . ?', label: 'Symbols' },
    { key: 'excludeAmbiguous', title: 'exclude ambiguous', hint: 'e.g. 0 O 1 l I', label: 'Exclude ambiguous characters' },
  ] as const;

  onMount(() => {
    function handleKeydown(event: KeyboardEvent) {
      if (event.repeat || event.metaKey || event.ctrlKey || event.altKey || isEditableTarget(event.target)) {
        return;
      }

      const key = event.key.toLowerCase();

      if (key === 'r' && !generator.busy && generator.canGenerate) {
        event.preventDefault();
        void generator.generate();
        return;
      }

      if (key === 'v') {
        event.preventDefault();
        generator.toggleReveal();
        return;
      }

      if (key === 'c') {
        event.preventDefault();
        void generator.copy();
        return;
      }

      if (key === 'u') {
        event.preventDefault();
        useInNewEntry();
      }
    }

    window.addEventListener('keydown', handleKeydown);

    return () => {
      window.removeEventListener('keydown', handleKeydown);
      generator.clear();
    };
  });

  function useInNewEntry() {
    const password = generator.takeForEntry();
    if (!password) return;

    setEntryDraft({ password });
    vaultState.selectedEntry = null;
    uiState.view = 'edit';
  }

  function openBlankEntry() {
    clearEntryDraft();
    vaultState.selectedEntry = null;
    uiState.view = 'edit';
  }

  function renderParts(value: string) {
    return Array.from(value).map((character) => ({
      character,
      tone: /\d/.test(character) ? 'c-num' : /[^a-zA-Z0-9]/.test(character) ? 'c-sym' : '',
    }));
  }

  function strengthFromEntropy(entropy: number): string {
    if (entropy >= 120) {
      return 'excellent';
    }

    if (entropy >= 80) {
      return 'strong';
    }

    if (entropy >= 50) {
      return 'fair';
    }

    return 'weak';
  }
</script>

<section class="page generator-page" aria-labelledby="generator-title">
  <div class="page__head">
    <span class="page__hash mono">#</span>
    <h1 id="generator-title" class="page__title">generate<em>.</em></h1>
    <div class="page__meta mono">
      <span>vault · <b>{vaultState.vaultName || 'vault.local'}</b></span>
      <span>entropy · <b>{metaEntropy}</b></span>
    </div>
  </div>

  <div class="gen">
    <div class="gen__output">
      <div class="gen__mode">
        <span id="generator-type-label" class="gen__mode-label">password type</span>
        <Segmented
          aria-labelledby="generator-type-label"
          value={generator.mode}
          options={GENERATOR_MODES}
          onselect={(mode) => generator.selectMode(mode)}
        />
      </div>

      <div class="gen__pw" class:gen__pw--passphrase={generator.mode === 'passphrase'} aria-live="polite">
        {#if generator.result}
          {#if generator.isRevealed}
            {#each renderParts(generator.result.password) as part}
              <span class={part.tone}>{part.character}</span>
            {/each}
          {:else}
            {passwordMask}
          {/if}
        {:else}
          <span class="gen__pw-placeholder">press generate to mint a fresh password.</span>
        {/if}
      </div>

      <div class="gen__pw-foot">
        <Entropy filled={entropyFilled} bits={entropyBits} strength={strengthLabel} />
        <span class="status__spacer"></span>
        <Button
          variant="ghost"
          size="sm"
          onclick={() => generator.generate()}
          disabled={generator.busy || !generator.canGenerate}
          aria-keyshortcuts="R"
        >
          <Icon name="refresh" size={12} />
          {generator.busy ? 'generating' : generator.result ? 'regenerate' : 'generate'}
        </Button>
        <IconButton
          label={generator.isRevealed ? 'Hide generated password' : 'Reveal generated password'}
          onclick={() => generator.toggleReveal()}
          disabled={!generator.result?.password}
          aria-keyshortcuts="V"
        >
          <Icon name="eye" size={13} />
        </IconButton>
        <Button
          variant={generator.copied ? 'vault' : 'primary'}
          size="sm"
          onclick={() => generator.copy()}
          disabled={!generator.result?.password}
          aria-keyshortcuts="C"
        >
          {#if generator.copied}
            copied
          {:else}
            <Icon name="copy" size={12} />
            copy
          {/if}
        </Button>
      </div>

      {#if generator.errorMessage}
        <div class="generator-error mono error" role="alert">{generator.errorMessage}</div>
      {/if}
    </div>

    <div class="gen__controls">
      <div class="gen__ctrl">
        <div class="gen__ctrl-k">length<small>{lengthSettings.unit}</small></div>
        <Slider
          value={generator.length}
          min={lengthSettings.min}
          max={lengthSettings.max}
          step={1}
          ariaLabel={lengthSettings.label}
          oninput={(length) => generator.setLength(length)}
        />
      </div>

      {#if generator.mode === 'random'}
        {#each randomControls as control (control.key)}
          <div class="gen__ctrl">
            <div class="gen__ctrl-k" class:gen__ctrl-k--wide={control.key === 'symbols'}>
              {control.title}<small>{control.hint}</small>
            </div>
            <Toggle
              label={control.label}
              checked={generator.randomOptions[control.key]}
              variant={control.key === 'excludeAmbiguous' ? 'vault' : 'default'}
              ontoggle={(enabled) => generator.setRandomOption(control.key, enabled)}
            />
          </div>
        {/each}
      {/if}
    </div>

    <div class="gen__actions">
      <Button variant="primary" onclick={useInNewEntry} disabled={!generator.result?.password} aria-keyshortcuts="U">
        <Icon name="plus" size={11} sw={2} />
        use in new entry
      </Button>
      <Button variant="bare" onclick={openBlankEntry}>blank entry</Button>
    </div>
  </div>
</section>
