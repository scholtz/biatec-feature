<script setup lang="ts">
import { computed } from 'vue';
import { pages, repository } from './pages';

const props = defineProps<{ path: string }>();
const page = computed(() => pages[props.path].component);
const links = [['/docs', 'Get started'], ['/compare', 'Compare']];
</script>

<template>
  <header>
    <div class="wrap">
      <a href="/" class="brand"><img src="/icon.svg" alt="" width="30" height="30" />Biatec Feature</a>
      <nav aria-label="Main">
        <a v-for="[to, label] in links" :key="to" :href="to" :aria-current="path === to ? 'page' : undefined">{{ label }}</a>
        <a :href="repository">GitHub</a>
      </nav>
    </div>
  </header>
  <main><component :is="page" /></main>
  <footer>
    <div class="wrap">
      <span>Biatec Feature is free software under the MIT licence.</span>
      <span><a :href="`${repository}/blob/main/docs/SPECIFICATION.md`">Specification</a> <a :href="`${repository}/issues`">Report a problem</a></span>
    </div>
  </footer>
</template>

<style scoped>
header { background: var(--deep); color: #fff; }
header .wrap { display: flex; justify-content: space-between; align-items: center; gap: 12px 24px; padding-block: 18px; flex-wrap: wrap; }
.brand { display: flex; gap: 11px; align-items: center; font-weight: 650; color: #fff; text-decoration: none; }
nav { display: flex; gap: 24px; }
nav a { color: #c9dcd4; text-decoration: none; }
nav a:hover, nav a[aria-current] { color: #fff; text-decoration: underline; }
footer { border-top: 1px solid var(--line); color: var(--muted); font-size: 0.92rem; }
footer .wrap { padding-block: 30px; display: flex; flex-wrap: wrap; gap: 10px 30px; justify-content: space-between; }
footer a + a { margin-left: 20px; }
</style>
