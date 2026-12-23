<script setup lang="ts">
import OutageModel from '../components/OutageModel.vue';
import { samples } from '../code';
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';
import { repository } from '../site';

const { t, link, number } = useSite();
const included = ['projects', 'directory', 'approval', 'emergency', 'audit', 'api'].map((id) => ({
  title: t(`home.included.${id}.title` as TextKey),
  text: t(`home.included.${id}.text` as TextKey),
}));
const percent = (value: number) => number(value, { style: 'percent', minimumFractionDigits: 1 });
</script>

<template>
  <div class="hero">
    <div class="wrap">
      <h1>{{ t('home.hero') }}</h1>
      <p class="lead">{{ t('home.lead') }}</p>
      <div class="actions"><a class="button" :href="link('/docs')">{{ t('home.start') }}</a><a class="button plain" :href="repository">{{ t('home.source') }}</a></div>
      <OutageModel />
    </div>
  </div>

  <section class="wrap split">
    <div>
      <h2>{{ t('home.provider.title') }}</h2>
      <p>{{ t('home.provider.text') }}</p>
      <p>{{ t('home.provider.leave') }}</p>
      <p><a :href="link('/openfeature')">{{ t('home.provider.status') }}</a></p>
    </div>
    <pre><code>{{ samples.provider }}</code></pre>
  </section>

  <section class="wrap">
    <h2>{{ t('home.edition.title') }}</h2>
    <p class="lead">{{ t('home.edition.text') }}</p>
    <dl>
      <div v-for="x in included" :key="x.title"><dt>{{ x.title }}</dt><dd>{{ x.text }}</dd></div>
    </dl>
  </section>

  <section class="wrap split">
    <div>
      <h2>{{ t('home.tests.title') }}</h2>
      <p>{{ t('home.tests.sequential') }}</p>
      <p>{{ t('home.tests.trust') }}</p>
    </div>
    <figure>
      <table>
        <thead><tr><th>{{ t('home.tests.variant') }}</th><th>{{ t('home.tests.users') }}</th><th>{{ t('home.tests.purchases') }}</th><th>{{ t('home.tests.conclusion') }}</th></tr></thead>
        <tbody><tr><td>control</td><td>{{ number(4012) }}</td><td>{{ percent(0.101) }}</td><td>–</td></tr><tr><td>short-form</td><td>{{ number(3988) }}</td><td>{{ percent(0.132) }}</td><td><b>{{ t('home.tests.better') }}</b></td></tr></tbody>
      </table>
      <figcaption>{{ t('home.tests.example') }}</figcaption>
    </figure>
  </section>

  <section class="last">
    <div class="wrap">
      <h2>{{ t('home.kubernetes.title') }}</h2>
      <p class="lead">{{ t('home.kubernetes.text') }}</p>
      <a class="button" :href="`${link('/docs')}#install`">{{ t('home.kubernetes.install') }}</a>
    </div>
  </section>
</template>

<style scoped>
.hero { background: var(--deep); color: #fff; padding: clamp(40px, 7vw, 84px) 0 clamp(48px, 8vw, 96px); }
.hero h1 { max-width: 17ch; }
.hero h1:is(:lang(ja), :lang(ko), :lang(zh)) { max-width: 15em; }
.hero .lead { color: #cfdab8; margin: 22px 0 28px; }
.actions { display: flex; gap: 12px; flex-wrap: wrap; margin-bottom: 52px; }
section.wrap { padding-block: clamp(52px, 8vw, 96px) 0; }
.split { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.15fr); gap: 32px 56px; align-items: center; }
.split > div { display: grid; gap: 16px; color: var(--muted); }
.split h2 { color: var(--ink); }
section > .lead { margin-top: 14px; }
dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(300px, 100%), 1fr)); gap: 28px 44px; margin: 36px 0 0; }
dt { font-weight: 650; border-top: 2px solid var(--ink); padding-top: 12px; }
dd { margin: 6px 0 0; color: var(--muted); }
figure { margin: 0; background: var(--surface); border: 1px solid var(--line); border-radius: 12px; padding: 14px 22px; overflow-x: auto; }
figure tr:last-child td { border-bottom: 0; }
figure b { color: var(--green); }
figcaption { font-size: 0.85rem; color: var(--muted); border-top: 1px solid var(--line); padding-top: 10px; }
.last { margin-top: clamp(52px, 8vw, 96px); background: #e8f2d2; padding: clamp(44px, 7vw, 76px) 0; }
.last .lead { margin: 14px 0 26px; }
@media (max-width: 860px) { .split { grid-template-columns: minmax(0, 1fr); } }
</style>
