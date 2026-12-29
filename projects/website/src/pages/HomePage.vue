<script setup lang="ts">
import { ArrowRight, Bot, CalendarClock, FileCheck, FileUp, FolderTree, Heart, IdCard, OctagonX, Pause, Play, ScrollText, UserCheck, UsersRound, Webhook, Workflow } from '@lucide/vue';
import { onBeforeUnmount, onMounted, ref } from 'vue';
import ChangeStory from '../components/ChangeStory.vue';
import OutageModel from '../components/OutageModel.vue';
import WavingFlag from '../components/WavingFlag.vue';
import { samples } from '../code';
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';
import { repository, service, sponsors } from '../site';

const { t, link, number } = useSite();
const icons = { projects: FolderTree, directory: UsersRound, approval: UserCheck, emergency: OctagonX, audit: ScrollText, api: Workflow };
const included = [
  ...Object.entries(icons).map(([id, icon]) => ({
    icon,
    title: t(`home.included.${id}.title` as TextKey),
    text: t(`home.included.${id}.text` as TextKey),
  })),
  { icon: IdCard, title: t('status.scim.name'), text: t('status.scim.note'), to: link('/docs/scim') },
  { icon: Bot, title: t('status.assistants.name'), text: t('status.assistants.note'), to: link('/docs/assistants') },
  { icon: Webhook, title: t('status.webhooks.name'), text: t('status.webhooks.note'), to: link('/docs/webhooks') },
  { icon: CalendarClock, title: t('status.schedule.name'), text: t('status.schedule.note'), to: link('/docs/schedules') },
  { icon: FileUp, title: t('status.importers.name'), text: t('status.importers.note'), to: link('/docs/import') },
  { icon: FileCheck, title: t('status.signed.name'), text: t('status.signed.note') },
];

// The hero moves until somebody stops it, and the choice stays. The setting of the
// system wins, also when it changes while the page is open.
const flying = ref(true);
const moving = ref(true);
const motion = ref(false);
let reduced: MediaQueryList | undefined;
const follow = () => (motion.value = !reduced!.matches);
onMounted(() => {
  reduced = matchMedia('(prefers-reduced-motion: reduce)');
  reduced.addEventListener('change', follow);
  follow();
  // Some browsers block the storage. The choice then lasts until the next page.
  try { moving.value = localStorage.getItem('motion') !== 'off'; } catch { /* moving */ }
});
onBeforeUnmount(() => reduced?.removeEventListener('change', follow));
function toggle() {
  moving.value = !moving.value;
  try { localStorage.setItem('motion', moving.value ? 'on' : 'off'); } catch { /* not kept */ }
}
const percent = (value: number) => number(value, { style: 'percent', minimumFractionDigits: 1 });
</script>

<template>
  <div class="hero" :class="{ calm: !moving }">
    <div class="wrap">
      <div class="top"><div>
      <h1>{{ t('home.hero') }}</h1>
      <p class="lead">{{ t('home.lead') }}<template v-if="service.live">{{ ' ' + t('home.leadHosted') }}</template></p>
      <div class="actions"><a class="button" :href="link('/docs')">{{ t('home.start') }}</a><a class="button plain" :href="sponsors"><Heart :size="17" aria-hidden="true" />{{ t('sponsor.button') }}</a><a v-if="service.live" class="button plain" :href="link('/docs/hosted')">{{ t('docs.hosted.title') }}</a><a class="button plain" :href="repository">{{ t('home.source') }}</a></div>
      </div>
      <div class="flag">
        <WavingFlag :flying="flying" :moving="motion && moving" />
        <button v-if="motion" type="button" :aria-label="t(moving ? 'home.motion.pause' : 'home.motion.play')" :title="t(moving ? 'home.motion.pause' : 'home.motion.play')" @click="toggle"><component :is="moving ? Pause : Play" :size="16" aria-hidden="true" /></button>
      </div></div>
      <div class="outage"><h2>{{ t('home.outage.title') }}</h2><p>{{ t('home.outage.text') }}</p></div>
      <OutageModel @edges="(count) => (flying = count > 0)" />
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
    <h2>{{ t('home.story.title') }}</h2>
    <p class="lead">{{ t('home.story.lead') }}</p>
    <ChangeStory />
  </section>

  <section class="wrap">
    <h2>{{ t('home.edition.title') }}</h2>
    <p class="lead">{{ t('home.edition.text') }}</p>
    <dl>
      <div v-for="x in included" :key="x.title" class="reveal"><dt><component :is="x.icon" :size="22" aria-hidden="true" /><a v-if="'to' in x" :href="x.to">{{ x.title }}</a><template v-else>{{ x.title }}</template></dt><dd>{{ x.text }}</dd></div>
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

  <section class="wrap tested">
    <div><h2>{{ t('home.compare.title') }}</h2><p>{{ t('home.compare.text') }}</p></div>
    <a class="button" :href="link('/compare')">{{ t('home.compare.link') }}<ArrowRight :size="18" aria-hidden="true" /></a>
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
.hero { background: radial-gradient(1100px 620px at 82% 4%, #35500f 0, transparent 70%), var(--deep); }
.top { display: grid; grid-template-columns: minmax(0, 1.45fr) minmax(0, 1fr); gap: 24px 56px; align-items: center; margin-bottom: 44px; }
.flag { position: relative; }
.flag button { position: absolute; inset: auto 0 0 auto; display: grid; place-items: center; width: 36px; height: 36px; border-radius: 50%; border: 1px solid var(--deep-line); background: #222e09; color: #cfdab8; cursor: pointer; }
.flag button:hover { color: #fff; border-color: #6d8040; }
.hero h1 { max-width: 17ch; }
.hero h1:is(:lang(ja), :lang(ko), :lang(zh)) { max-width: 15em; }
.hero .lead { color: #cfdab8; margin: 22px 0 28px; }
.outage { display: grid; gap: 10px; margin-bottom: 26px; color: #cfdab8; }
.outage h2 { color: #fff; }
.actions { display: flex; gap: 12px; flex-wrap: wrap; }
section.wrap { padding-block: clamp(52px, 8vw, 96px) 0; }
.split { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.15fr); gap: 32px 56px; align-items: center; }
.split > div { display: grid; gap: 16px; color: var(--muted); }
.split h2 { color: var(--ink); }
section > .lead { margin-top: 14px; }
dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(300px, 100%), 1fr)); gap: 28px 44px; margin: 36px 0 0; }
dt { font-weight: 650; display: flex; align-items: center; gap: 10px; }
dt svg { flex: none; color: var(--green); }
dd { margin: 8px 0 0; color: var(--muted); }
figure { margin: 0; background: var(--surface); border: 1px solid var(--line); border-radius: 12px; padding: 14px 22px; overflow-x: auto; }
figure tr:last-child td { border-bottom: 0; }
figure b { color: var(--green); }
figcaption { font-size: 0.85rem; color: var(--muted); border-top: 1px solid var(--line); padding-top: 10px; }
.tested { display: flex; flex-wrap: wrap; gap: 24px 48px; align-items: center; justify-content: space-between; }
.tested > div { display: grid; gap: 14px; color: var(--muted); max-width: 62ch; }
.tested h2 { color: var(--ink); }
.last { margin-top: clamp(52px, 8vw, 96px); background: #e8f2d2; padding: clamp(44px, 7vw, 76px) 0; }
.last .lead { margin: 14px 0 26px; }
@media (max-width: 860px) {
  .split, .top { grid-template-columns: minmax(0, 1fr); }
  .flag { max-width: 300px; }
}
</style>
