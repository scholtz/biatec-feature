<script setup lang="ts">
import CompareTable from '../components/CompareTable.vue';
import { checkGroups, free, freeRows, hosted, improvements, key, ofrepChecks, products } from '../comparison';
import type { Cell, Observation } from '../comparison';
import { useSite } from '../i18n';
import { service } from '../site';
import { planned, text } from '../status';
import { Article, RichText } from '../text';

const { t, article, number, language } = useSite();
const others = ['launchdarkly', 'growthbook', 'flipt', 'flagd'];
const all = Object.entries(products);
const names = all.map(([, product]) => product.name);
const date = new Date(Math.min(...all.map(([, p]) => Date.parse(p.date)))).toLocaleDateString(language, { dateStyle: 'long', timeZone: 'UTC' });

const seconds = (value: number) => number(value, { style: 'unit', unit: 'second', unitDisplay: 'short' });
const cell = ({ result, source, seconds: time }: Observation): Cell =>
  ({ mark: result as Cell['mark'], href: source, text: time === undefined ? undefined : seconds(time) });

const tested = [
  ...Object.entries(checkGroups).map(([group, ids]) => ({
    title: t(key('group', group)),
    rows: ids.map((id) => ({ name: t(key('check', id)), cells: all.map(([, p]) => cell(p.checks[id])) })),
  })),
  {
    title: t(key('group', 'install')),
    rows: [
      { name: t(key('check', 'containers')), cells: all.map(([, p]) => ({ text: number(p.download.containers) })) },
      { name: t(key('check', 'download')), cells: all.map(([, p]) => ({ text: number(p.download.megabytes, { style: 'unit', unit: 'megabyte' }) })) },
    ],
  },
];
const remote = all.filter(([, p]) => p.ofrep);
const ofrep = [{ rows: ofrepChecks.map((id) => ({ name: t(key('ofrep', id)), cells: remote.map(([, p]) => cell(p.ofrep![id])) })) }];
const editions = [{ rows: freeRows.map((id, i) => ({ name: t(key('free', id)), cells: all.map(([product]) => free[product][i]) })) }];
const services = [{ rows: hosted.map(({ name, provider, ofrep: protocol }) => ({ name, cells: [provider, protocol] })) }];

/** What we saw where an answer was different. */
const seen = all.map(([id, p]) => ({
  id, name: p.name, version: p.version, packages: Object.entries(p.packages).map(([name, version]) => `${name} ${version}`),
  rows: [
    ...Object.entries(p.checks).map(([check, x]) => ({ name: t(key('check', check)), ...x })),
    ...Object.entries(p.ofrep ?? {}).map(([check, x]) => ({ name: `OFREP: ${t(key('ofrep', check))}`, ...x })),
  ].filter((x) => x.result === 'differs'),
}));
</script>

<template>
  <div class="wrap page">
    <h1>{{ t('compare.heading') }}</h1>
    <p class="lead">{{ t('compare.lead') }}</p>

    <h2 id="tested">{{ t('compare.tested') }}</h2>
    <p><RichText :text="t('compare.testedText').replace('{date}', date)" /></p>
    <p><RichText :text="t('compare.settings')" /></p>
    <CompareTable :first="t('compare.checkColumn')" :columns="names" :groups="tested" />

    <h2 id="ofrep">{{ t('compare.ofrepHeading') }}</h2>
    <p><RichText :text="t('compare.ofrepText')" /></p>
    <CompareTable :first="t('compare.checkColumn')" :columns="remote.map(([, p]) => p.name)" :groups="ofrep" />

    <h2 id="observed">{{ t('compare.observed') }}</h2>
    <p><RichText :text="t('compare.observedText')" /></p>
    <div class="seen">
      <details v-for="p in seen" :key="p.id">
        <summary>{{ p.name }} {{ p.version }} <span>{{ number(p.rows.length) }}</span></summary>
        <p class="packages"><code v-for="name in p.packages" :key="name">{{ name }}</code></p>
        <dl><div v-for="row in p.rows" :key="row.name"><dt>{{ row.name }}</dt><dd><code>{{ row.observed }}</code></dd></div></dl>
      </details>
    </div>

    <!-- The guide has the same texts and tables. -->
    <h2 id="benchmarks">{{ t('docs.benchmarks.title') }}</h2>
    <Article :blocks="article('docs.benchmarks').slice(1)" sub />

    <h2 id="improve">{{ t('compare.improve') }}</h2>
    <p>{{ t('compare.improveText') }}</p>
    <ol class="improve"><li v-for="id in improvements" :key="id"><b>{{ t(key('improve', id, 'title')) }}</b> <RichText :text="t(key('improve', id, 'text'))" /></li></ol>
    <h3 v-if="planned.length > 0">{{ t('compare.missing') }}</h3>
    <ul v-if="planned.length > 0"><li v-for="row in planned" :key="row.id">{{ t(text(row, 'name')) }}</li></ul>
    <p><RichText :text="t('compare.status')" /></p>

    <h2 id="free">{{ t('compare.freeHeading') }}</h2>
    <p><RichText :text="t('compare.freeText')" /></p>
    <CompareTable :first="t('compare.featureColumn')" :columns="names" :groups="editions" />

    <h2 id="hosted">{{ t('compare.hostedHeading') }}</h2>
    <p><RichText :text="t('compare.hostedText')" /></p>
    <CompareTable :first="t('compare.productColumn')" :columns="[t('compare.hosted.provider'), 'OFREP']" :groups="services" />

    <h2 id="others">{{ t('compare.others') }}</h2>
    <dl class="others"><div v-for="id in others" :key="id"><dt>{{ t(key(id, 'title')) }}</dt><dd>{{ t(key(id, 'text')) }}<template v-if="id === 'launchdarkly' && !service.live"> {{ t('compare.notHosted') }}</template></dd></div></dl>
  </div>
</template>

<style scoped>
.page { padding-block: 56px 88px; display: grid; gap: 20px; }
.page > * { min-width: 0; }
.page > :is(p, ul), .page > :deep(ul), .improve { max-width: 70ch; }
h1 { font-size: clamp(2.1rem, 4.5vw, 3rem); }
h2 { font-size: 1.6rem; margin-top: 36px; scroll-margin-top: 24px; }
h3 { font-size: 1.15rem; margin: 12px 0 0; }
.others { margin: 0; display: grid; gap: 16px; max-width: 70ch; }
dt { font-weight: 650; }
dd { margin: 0; color: var(--muted); }
ul, .improve { margin: 0; padding-inline-start: 1.2em; }
.improve { display: grid; gap: 14px; }
.seen { display: grid; }
details { border-bottom: 1px solid var(--line); padding-block: 14px; }
summary { cursor: pointer; font-weight: 600; }
summary span { color: var(--muted); font-weight: 400; margin-inline-start: 8px; }
.packages { display: flex; flex-wrap: wrap; gap: 4px 16px; margin-block: 12px; color: var(--muted); font-size: 0.9rem; }
.seen dl { margin: 0; display: grid; gap: 10px; }
.seen dl > div { display: grid; grid-template-columns: minmax(180px, 1fr) 2fr; gap: 4px 20px; }
.seen dt { font-weight: 500; }
.seen code { overflow-wrap: anywhere; }
@media (max-width: 640px) { .seen dl > div { grid-template-columns: 1fr; } }
</style>
