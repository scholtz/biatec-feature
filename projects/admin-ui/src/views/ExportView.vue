<script setup lang="ts">
import { onMounted, ref } from 'vue';
import WarehousePanel from '../components/WarehousePanel.vue';
import { attempt, getNew } from '../state';
import { t } from '../i18n';
import { WAREHOUSES, type Stored } from '../warehouses';

const stored = ref<Stored[]>([]);

const load = () =>
  attempt(async () => {
    stored.value = await getNew<Stored>('/warehouses');
  });
onMounted(load);
</script>

<template>
  <div><h1>{{ t('export.title') }}</h1><p class="muted">{{ t('export.hint') }}</p></div>
  <WarehousePanel
    v-for="warehouse in WAREHOUSES"
    :key="warehouse.kind"
    :warehouse="warehouse"
    :stored="stored.find((s) => s.kind === warehouse.kind)"
    @changed="load"
  />
</template>
