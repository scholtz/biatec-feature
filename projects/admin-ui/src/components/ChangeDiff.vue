<script setup lang="ts">
import { computed } from 'vue';

const props = defineProps<{ before: unknown; after: unknown }>();

/** Line based difference (longest common subsequence) of formatted JSON. */
const lines = computed(() => {
  const text = (v: unknown) => (v == null ? [] : JSON.stringify(v, null, 2).split('\n'));
  const a = text(props.before);
  const b = text(props.after);
  if (a.length * b.length > 4_000_000) return b.map((line) => ({ sign: ' ', line }));
  const table = Array.from({ length: a.length + 1 }, () => new Uint32Array(b.length + 1));
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      table[i][j] = a[i] === b[j] ? table[i + 1][j + 1] + 1 : Math.max(table[i + 1][j], table[i][j + 1]);
    }
  }
  const out: { sign: string; line: string }[] = [];
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      out.push({ sign: ' ', line: a[i++] });
      j++;
    } else if (j >= b.length || (i < a.length && table[i + 1][j] >= table[i][j + 1])) {
      out.push({ sign: '-', line: a[i++] });
    } else out.push({ sign: '+', line: b[j++] });
  }
  return out;
});
</script>

<template>
  <pre><span v-for="(l, i) in lines" :key="i" :class="{ added: l.sign === '+', removed: l.sign === '-' }">{{ l.sign }} {{ l.line }}
</span></pre>
</template>

<style scoped>
pre { max-height: 420px; overflow: auto; }
span { display: block; white-space: pre; }
.added { background: var(--on-soft); color: var(--on); }
.removed { background: var(--bad-soft); color: var(--bad); }
</style>
