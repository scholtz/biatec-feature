<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue';
import { useRouter } from 'vue-router';
import { flagPath, get, request } from '../api';
import type { Flag, FlagKind, FlagSummary, FlagType } from '../api';
import { attempt, can, state, submit } from '../state';
import ModalDialog from '../components/ModalDialog.vue';

const props = defineProps<{ project: string }>();
const router = useRouter();
const flags = ref<FlagSummary[] | null>(null);
const search = ref('');
const show = ref<'active' | 'stale' | 'archived'>('active');
const busy = ref('');
const dialog = ref<'create' | 'import' | null>(null);

const load = () => attempt(async () => (flags.value = await get<FlagSummary[]>(`/projects/${props.project}/flags`)));
onMounted(load);

/** Release flags are temporary. After 30 days without use they are clutter. */
function stale(flag: FlagSummary) {
  const last = new Date(flag.last_evaluated ?? flag.created_at).getTime();
  return !flag.archived && ['release', 'experiment'].includes(flag.kind) && Date.now() - last > 30 * 86_400_000;
}
const visible = computed(() => {
  const words = search.value.toLowerCase().split(/\s+/).filter(Boolean);
  return (flags.value ?? []).filter((f) => {
    const group = show.value === 'archived' ? f.archived : show.value === 'stale' ? stale(f) : !f.archived;
    const text = [f.key, f.description, f.owner, f.kind, ...f.tags].join(' ').toLowerCase();
    return group && words.every((w) => text.includes(w));
  });
});

async function toggle(flag: FlagSummary, environment: string, event: Event) {
  const element = event.target as HTMLInputElement;
  const enabled = element.checked;
  element.checked = !enabled;
  busy.value = flag.key + environment;
  await attempt(async () => {
    const { config, version } = (await get<Flag>(flagPath(props.project, flag.key))).environments[environment];
    const change = { kind: 'flag_config' as const, flag: flag.key, environment, config: { ...config, enabled }, version };
    await submit(props.project, change, `Turn ${flag.key} ${enabled ? 'on' : 'off'} in ${environment}`);
  });
  await load();
  busy.value = '';
}

const samples: Record<FlagType, string> = {
  boolean: '',
  string: '{\n  "control": "Buy",\n  "treatment": "Buy now"\n}',
  number: '{\n  "low": 10,\n  "high": 50\n}',
  object: '{\n  "default": { "limit": 10 }\n}',
};
const form = reactive({ key: '', type: 'boolean' as FlagType, kind: 'release' as FlagKind, description: '', owner: '', tags: '', variants: '', client_visible: false });

async function create() {
  const ok = await attempt(async () => {
    const variants = form.type === 'boolean' ? {} : JSON.parse(form.variants);
    const tags = form.tags.split(',').map((t) => t.trim()).filter(Boolean);
    await request('POST', `/projects/${props.project}/flags`, { ...form, variants, tags });
  }, 'Flag created. It is off everywhere.');
  if (ok) await router.push(`/projects/${props.project}/flags/${encodeURIComponent(form.key)}`);
}

const importing = reactive({ definition: '', environments: [] as string[] });
async function importFlags() {
  const ok = await attempt(
    () => request('POST', `/projects/${props.project}/import/flagd`, {
      environments: importing.environments,
      definition: JSON.parse(importing.definition),
    }),
    'Flags imported',
  );
  if (ok) {
    dialog.value = null;
    await load();
  }
}
</script>

<template>
  <div class="spread">
    <h1>Flags</h1>
    <div v-if="can('editor', project)" class="row">
      <button @click="dialog = 'import'">Import from flagd</button>
      <button class="primary" @click="dialog = 'create'">New flag</button>
    </div>
  </div>
  <div class="row filter">
    <input v-model="search" type="search" placeholder="Search key, description, owner or tag" aria-label="Search" />
    <select v-model="show" aria-label="Show"><option value="active">Active</option><option value="stale">Unused for 30 days</option><option value="archived">Archived</option></select>
  </div>
  <div class="panel scroll">
    <table v-if="visible.length">
      <thead>
        <tr><th>Flag</th><th>Type</th><th v-for="e in state.environments" :key="e.key">{{ e.name }}</th><th>Last evaluated</th></tr>
      </thead>
      <tbody>
        <tr v-for="flag in visible" :key="flag.key">
          <td class="name">
            <RouterLink :to="`/projects/${project}/flags/${encodeURIComponent(flag.key)}`" class="mono">{{ flag.key }}</RouterLink>
            <p v-if="flag.description" class="hint">{{ flag.description }}</p>
            <div v-if="flag.tags.length || stale(flag)" class="row tags"><span v-for="t in flag.tags" :key="t" class="tag">{{ t }}</span><span v-if="stale(flag)" class="tag warn">unused</span></div>
          </td>
          <td><span class="tag">{{ flag.kind }}</span> <span class="hint">{{ flag.type }}</span></td>
          <td v-for="e in state.environments" :key="e.key">
            <input type="checkbox" role="switch" class="switch" :checked="flag.environments[e.key]?.enabled ?? false" :aria-label="`${flag.key} in ${e.name}`" :disabled="flag.archived || busy === flag.key + e.key || !can('editor', project, e.key)" @change="toggle(flag, e.key, $event)" />
          </td>
          <td class="hint">{{ flag.last_evaluated ?? 'never' }}</td>
        </tr>
      </tbody>
    </table>
    <div v-else-if="flags" class="empty">
      <p>{{ flags.length ? 'No flag matches the filter.' : 'This project has no flags yet.' }}</p>
      <button v-if="!flags.length && can('editor', project)" class="primary" @click="dialog = 'create'">Create the first flag</button>
    </div>
    <p v-else class="empty">Loading…</p>
  </div>

  <ModalDialog v-if="dialog === 'create'" title="New flag" @close="dialog = null">
    <form class="stack" @submit.prevent="create">
      <label class="field">Key<input v-model.trim="form.key" class="mono" required autofocus pattern="[A-Za-z0-9][A-Za-z0-9_.:\-]*" placeholder="new-checkout" /><small>The name in your code. Cannot be changed.</small></label>
      <div class="grid-2">
        <label class="field">Value type
          <select v-model="form.type" @change="form.variants = samples[form.type]"><option value="boolean">On or off</option><option value="string">Text</option><option value="number">Number</option><option value="object">JSON object</option></select>
        </label>
        <label class="field">Purpose
          <select v-model="form.kind"><option value="release">Release, temporary</option><option value="experiment">Experiment, temporary</option><option value="ops">Operations, permanent</option><option value="permission">Permission, permanent</option></select>
        </label>
      </div>
      <label v-if="form.type !== 'boolean'" class="field">Variants as JSON<textarea v-model="form.variants" class="mono" rows="5" required /></label>
      <label class="field">Description<input v-model="form.description" /></label>
      <div class="grid-2">
        <label class="field">Owner<input v-model="form.owner" placeholder="team or person" /></label>
        <label class="field">Tags<input v-model="form.tags" placeholder="separated by commas" /></label>
      </div>
      <label class="check"><input v-model="form.client_visible" type="checkbox" /><span>Available in browsers and mobile apps<br /><span class="hint">Client keys can read the value.</span></span></label>
      <div class="row"><button class="primary">Create flag</button></div>
    </form>
  </ModalDialog>

  <ModalDialog v-if="dialog === 'import'" title="Import from flagd" @close="dialog = null">
    <form class="stack" @submit.prevent="importFlags">
      <label class="field">flagd definition<textarea v-model="importing.definition" class="mono" rows="10" required placeholder='{ "flags": { … } }' /></label>
      <fieldset>
        <legend>Copy state and targeting to</legend>
        <label v-for="e in state.environments" :key="e.key" class="check"><input v-model="importing.environments" type="checkbox" :value="e.key" /> {{ e.name }}</label>
      </fieldset>
      <p class="hint">In other environments the flags are created switched off.</p>
      <div class="row"><button class="primary">Import</button></div>
    </form>
  </ModalDialog>
</template>

<style scoped>
.filter input { flex: 1 1 260px; width: auto; }
.filter select { width: auto; }
.name { min-width: 220px; }
.tags { gap: 4px; margin-top: 4px; }
fieldset { border: 0; padding: 0; margin: 0; }
legend { font-weight: 550; font-size: 0.9rem; padding: 0; }
</style>
