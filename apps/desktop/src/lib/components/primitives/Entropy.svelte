<script lang="ts">
  interface Props {
    filled: number;
    segments?: number;
    /** `null` when a number would flatter a weak password. */
    bits: number | null;
    strength: string;
    class?: string;
    [key: string]: unknown;
  }

  let {
    filled,
    segments = 16,
    bits,
    strength,
    class: className = '',
    ...rest
  }: Props = $props();

  const classes = $derived(['entropy', className].filter(Boolean).join(' '));
  const segmentCount = $derived(Math.max(0, Math.floor(segments)));
  const filledCount = $derived(Math.max(0, Math.min(Math.floor(filled), segmentCount)));
  const segmentClasses = $derived(
    Array.from({ length: segmentCount }, (_, index) => {
      if (index >= filledCount) {
        return '';
      }

      if (index < 5) {
        return ' entropy__seg--w';
      }

      if (index < 10) {
        return ' entropy__seg--m';
      }

      return ' entropy__seg--s';
    }),
  );
</script>

<div {...rest} class={classes}>
  <div class="entropy__bar" aria-hidden="true">
    {#each segmentClasses as segmentClass}
      <div class={`entropy__seg${segmentClass}`}></div>
    {/each}
  </div>
  <span class="entropy__bits">{bits === null ? 'easy to guess' : `${bits} bits`}</span>
  <span class={strength === 'weak' ? 'entropy__cls entropy__cls--weak' : 'entropy__cls'}>{strength}</span>
</div>
