<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { getNew, attempt, environmentsOf, permits, can } from '../state';
import type { GitSource } from '../api';
import GitPanel from '../components/GitPanel.vue';
import { t } from '../i18n';

const props = defineProps<{ project: string }>();
const sources = ref<GitSource[] | null>(null);
const load = async () => {
  sources.value = await getNew<GitSource>(`/projects/${props.project}/git-sources`);
};
onMounted(() => attempt(load));
/** Where the person may change flags. */
const environments = computed(() => environmentsOf(props.project).filter((e) => can('editor', props.project, e.key)));
const source = (environment: string) => sources.value?.find((s) => s.environment === environment);
</script>

<template>
  <div><h1>{{ t('git.title') }}</h1><p class="muted">{{ t('git.subtitle') }}</p></div>
  <template v-if="sources">
    <GitPanel
      v-for="e in environments"
      :key="`${project}/${e.key}`"
      :project="project"
      :environment="e"
      :source="source(e.key)"
      :manages="permits('project_manage', project)"
      :reload="load"
    />
  </template>
</template>
