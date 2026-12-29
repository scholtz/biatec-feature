<script setup lang="ts">
import { Flag as FlagIcon } from '@lucide/vue';
import { computed, onMounted, reactive, ref } from 'vue';
import { useRouter } from 'vue-router';
import { flagPath, get, request } from '../api';
import type { Flag, FlagKind, FlagSummary, FlagType } from '../api';
import { parseTags, plain } from '../format';
import { attempt, can, environmentsOf, notify, submit } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import { day, parseJson, t } from '../i18n';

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
  const words = plain(search.value).split(/\s+/).filter(Boolean);
  return (flags.value ?? []).filter((f) => {
    const group = show.value === 'archived' ? f.archived : show.value === 'stale' ? stale(f) : !f.archived;
    const text = plain([f.key, f.description, f.owner, f.kind, t(`kind.${f.kind}`), ...f.tags].join(' '));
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
    await submit(props.project, change, t(enabled ? 'proposal.turnOn' : 'proposal.turnOff', { flag: flag.key, environment }));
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
    const variants = form.type === 'boolean' ? {} : parseJson(form.variants);
    const tags = parseTags(form.tags);
    await request('POST', `/projects/${props.project}/flags`, { ...form, variants, tags });
  }, t('flags.created'));
  if (ok) await router.push(`/projects/${props.project}/flags/${encodeURIComponent(form.key)}`);
}

const importing = reactive({ definition: '', environments: [] as string[] });
async function importFlags() {
  let ignored: { flag: string; name: string }[] = [];
  const ok = await attempt(async () => {
    const result = await request<{ ignored_metadata?: typeof ignored }>('POST', `/projects/${props.project}/import/flagd`, {
      environments: importing.environments,
      definition: parseJson(importing.definition),
    });
    ignored = result.ignored_metadata ?? [];
  }, t('flags.imported'));
  if (ignored.length) {
    const first = ignored.slice(0, 5).map((i) => (i.flag === '*' ? i.name : `${i.flag}: ${i.name}`));
    const names = [...first, ...(ignored.length > 5 ? ['…'] : [])].map((n) => (n.length > 80 ? `${n.slice(0, 80)}…` : n)).join(', ');
    notify(t('flags.metadataIgnored', { names }), true);
  }
  if (ok) {
    dialog.value = null;
    await load();
  }
}
</script>

<template>
  <div class="spread">
    <h1>{{ t('flags.title') }}</h1>
    <div v-if="can('editor', project)" class="row">
      <button @click="dialog = 'import'">{{ t('flags.import') }}</button>
      <button class="primary" @click="dialog = 'create'">{{ t('flags.new') }}</button>
    </div>
  </div>
  <div class="row filter">
    <input v-model="search" type="search" :placeholder="t('flags.searchHint')" :aria-label="t('flags.search')" />
    <select v-model="show" :aria-label="t('flags.show')"><option value="active">{{ t('flags.active') }}</option><option value="stale">{{ t('flags.stale') }}</option><option value="archived">{{ t('flags.archived') }}</option></select>
  </div>
  <div class="panel scroll">
    <table v-if="visible.length">
      <thead>
        <tr><th>{{ t('common.flag') }}</th><th>{{ t('flags.type') }}</th><th v-for="e in environmentsOf(project)" :key="e.key">{{ e.name }}</th><th>{{ t('flags.lastEvaluated') }}</th></tr>
      </thead>
      <tbody>
        <tr v-for="flag in visible" :key="flag.key">
          <td class="name">
            <RouterLink :to="`/projects/${project}/flags/${encodeURIComponent(flag.key)}`" class="mono">{{ flag.key }}</RouterLink>
            <p v-if="flag.description" class="hint">{{ flag.description }}</p>
            <div v-if="flag.tags.length || stale(flag)" class="row tags"><span v-for="tag in flag.tags" :key="tag" class="tag">{{ tag }}</span><span v-if="stale(flag)" class="tag warn">{{ t('flags.unused') }}</span></div>
          </td>
          <td><span class="tag">{{ t(`kind.${flag.kind}`) }}</span> <span class="hint">{{ flag.type }}</span></td>
          <td v-for="e in environmentsOf(project)" :key="e.key">
            <input type="checkbox" role="switch" class="switch" :checked="flag.environments[e.key]?.enabled ?? false" :aria-label="t('requests.flagIn', { flag: flag.key, environment: e.name })" :disabled="flag.archived || busy === flag.key + e.key || !can('editor', project, e.key)" @change="toggle(flag, e.key, $event)" />
          </td>
          <td class="hint">{{ flag.last_evaluated ? day(flag.last_evaluated) : t('common.never') }}</td>
        </tr>
      </tbody>
    </table>
    <div v-else-if="flags" class="empty">
      <FlagIcon />
      <p>{{ flags.length ? t('flags.noMatch') : t('flags.empty') }}</p>
      <button v-if="!flags.length && can('editor', project)" class="primary" @click="dialog = 'create'">{{ t('flags.createFirst') }}</button>
    </div>
    <p v-else class="empty">{{ t('common.loading') }}</p>
  </div>

  <ModalDialog v-if="dialog === 'create'" :title="t('flags.new')" @close="dialog = null">
    <form class="stack" @submit.prevent="create">
      <label class="field">{{ t('common.key') }}<input v-model.trim="form.key" class="mono" required autofocus pattern="[A-Za-z0-9][A-Za-z0-9_.:\-]*" placeholder="new-checkout" /><small>{{ t('flags.keyHint') }}</small></label>
      <div class="grid-2">
        <label class="field">{{ t('flags.valueType') }}
          <select v-model="form.type" @change="form.variants = samples[form.type]"><option value="boolean">{{ t('flags.boolean') }}</option><option value="string">{{ t('flags.text') }}</option><option value="number">{{ t('flags.number') }}</option><option value="object">{{ t('flags.object') }}</option></select>
        </label>
        <label class="field">{{ t('flag.purpose') }}
          <select v-model="form.kind"><option value="release">{{ t('kindHelp.release') }}</option><option value="experiment">{{ t('kindHelp.experiment') }}</option><option value="ops">{{ t('kindHelp.ops') }}</option><option value="permission">{{ t('kindHelp.permission') }}</option></select>
        </label>
      </div>
      <label v-if="form.type !== 'boolean'" class="field">{{ t('flags.variantsJson') }}<textarea v-model="form.variants" class="mono" rows="5" required /></label>
      <label class="field">{{ t('common.description') }}<input v-model="form.description" /></label>
      <div class="grid-2">
        <label class="field">{{ t('flag.owner') }}<input v-model="form.owner" :placeholder="t('flags.ownerExample')" /></label>
        <label class="field">{{ t('flag.tags') }}<input v-model="form.tags" :placeholder="t('flags.tagsHint')" /></label>
      </div>
      <label class="check"><input v-model="form.client_visible" type="checkbox" /><span>{{ t('flag.clientVisible') }}<br /><span class="hint">{{ t('flags.clientHint') }}</span></span></label>
      <div class="row"><button class="primary">{{ t('flags.create') }}</button></div>
    </form>
  </ModalDialog>

  <ModalDialog v-if="dialog === 'import'" :title="t('flags.import')" @close="dialog = null">
    <form class="stack" @submit.prevent="importFlags">
      <label class="field">{{ t('flags.definition') }}<textarea v-model="importing.definition" class="mono" rows="10" required placeholder='{ "flags": { … } }' /></label>
      <fieldset>
        <legend>{{ t('flags.copyTo') }}</legend>
        <label v-for="e in environmentsOf(project)" :key="e.key" class="check"><input v-model="importing.environments" type="checkbox" :value="e.key" /> {{ e.name }}</label>
      </fieldset>
      <p class="hint">{{ t('flags.importHint') }}</p>
      <div class="row"><button class="primary">{{ t('flags.importButton') }}</button></div>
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
