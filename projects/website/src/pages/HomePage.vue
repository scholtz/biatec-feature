<script setup lang="ts">
import { ArrowRight, Bot, CalendarClock, FileCheck, FileUp, FolderTree, Gauge, Heart, IdCard, OctagonX, Pause, Play, PlugZap, ScrollText, ServerCog, ShieldCheck, UserCheck, UsersRound, Wallet, Webhook, Workflow } from '@lucide/vue';
import { onBeforeUnmount, onMounted, ref } from 'vue';
import benchmarks from '../benchmarks.json';
import ChangeStory from '../components/ChangeStory.vue';
import CopyBox from '../components/CopyBox.vue';
import OutageModel from '../components/OutageModel.vue';
import WavingFlag from '../components/WavingFlag.vue';
import { samples } from '../code';
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';
import { repository, service, sponsors } from '../site';
import { RichText } from '../text';

const { t, link, number } = useSite();
const icons = { projects: FolderTree, directory: UsersRound, approval: UserCheck, emergency: OctagonX, audit: ScrollText, api: Workflow };
// Our edge against the fastest of the others, in the best run of each.
const ours = benchmarks.servers.find((x) => x.server === 'Biatec Feature edge')!.best;
const next = Math.max(...benchmarks.servers.filter((x) => x.server !== 'Biatec Feature edge').map((x) => x.best));
const speed = t('home.included.speed.text')
  .replace('{requests}', number(ours))
  .replace('{factor}', number(ours / next, { maximumFractionDigits: 1 }));
const reasons = Object.entries({ cost: Wallet, lockin: PlugZap, outage: ShieldCheck, control: UserCheck, data: ServerCog, move: FileUp }).map(([id, icon]) => ({
  icon,
  title: t(`home.why.${id}.title` as TextKey),
  text: t(`home.why.${id}.text` as TextKey),
}));
const included = [
  // Claimed only as long as the results say so: below 25 % we call nothing faster (projects/benchmarks).
  ...(ours > next * 1.25 ? [{ icon: Gauge, title: t('home.included.speed.title'), text: speed, to: link('/docs/benchmarks') }] : []),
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

  <section class="wrap standard">
    <div>
      <h2>{{ t('home.standard.title') }}</h2>
      <p>{{ t('home.standard.text') }}</p>
    </div>
    <div class="marks">
      <a href="https://openfeature.dev"><img src="/brand/openfeature-horizontal-black.svg" alt="OpenFeature" width="235" height="40" /></a>
      <a href="https://www.cncf.io"><img src="/brand/cncf-color.svg" alt="Cloud Native Computing Foundation" width="210" height="40" /></a>
    </div>
  </section>

  <section class="wrap">
    <h2>{{ t('home.why.title') }}</h2>
    <p class="lead">{{ t('home.why.lead') }}</p>
    <dl class="cards">
      <div v-for="x in reasons" :key="x.title" class="reveal"><dt><span class="tile"><component :is="x.icon" :size="22" aria-hidden="true" /></span>{{ x.title }}</dt><dd>{{ x.text }}</dd></div>
    </dl>
  </section>

  <section class="wrap split">
    <div>
      <h2>{{ t('home.provider.title') }}</h2>
      <p>{{ t('home.provider.text') }}</p>
      <p>{{ t('home.provider.leave') }}</p>
      <p><a :href="link('/openfeature')">{{ t('home.provider.status') }}</a></p>
    </div>
    <CopyBox :text="samples.provider" />
  </section>

  <section class="wrap split agents">
    <div>
      <h2>{{ t('home.agents.title') }}</h2>
      <p>{{ t('home.agents.text') }}</p>
      <p>{{ t('home.agents.try') }}</p>
      <CopyBox :text="t('home.agents.example')" prose />
      <p><a :href="link('/docs/assistants')">{{ t('home.agents.link') }}</a></p>
    </div>
    <div class="connect">
      <p>Claude Code:</p>
      <CopyBox :text="samples.mcp" />
      <p><RichText :text="t('home.agents.replace')" /></p>
      <p><RichText :text="t('home.agents.file')" /></p>
      <CopyBox :text="samples.mcpfile" />
    </div>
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
      <div v-for="x in included" :key="x.title" class="reveal"><dt><span class="tile"><component :is="x.icon" :size="20" aria-hidden="true" /></span><a v-if="'to' in x" :href="x.to">{{ x.title }}</a><template v-else>{{ x.title }}</template></dt><dd>{{ x.text }}</dd></div>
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
.split > div:not(.copybox) { display: grid; gap: 16px; color: var(--muted); }
.split h2 { color: var(--ink); }
/* The whole command can be read without scrolling. */
.agents .connect :deep(pre) { white-space: pre-wrap; overflow-wrap: anywhere; }
section > .lead { margin-top: 14px; }
dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(300px, 100%), 1fr)); gap: 28px 44px; margin: 36px 0 0; }
dt { font-weight: 650; display: flex; align-items: center; gap: 10px; }
.tile { flex: none; display: grid; place-items: center; width: 40px; height: 40px; border-radius: 10px; background: linear-gradient(160deg, #f1f9de, #dff0b6); color: var(--green); box-shadow: inset 0 0 0 1px #7fb51c40; }
.cards { grid-template-columns: repeat(auto-fit, minmax(min(320px, 100%), 1fr)); gap: 20px; }
.cards > div { background: var(--surface); border: 1px solid var(--line); border-radius: 14px; padding: 24px; box-shadow: 0 1px 2px #1a240508, 0 12px 32px -20px #1a240533; }
.cards dt { font-size: 1.08rem; gap: 14px; }
.cards dd { margin-top: 14px; }
.standard { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 24px 56px; }
.standard > div:first-child { display: grid; gap: 12px; max-width: 54ch; color: var(--muted); }
.standard h2 { color: var(--ink); font-size: clamp(1.35rem, 2.4vw, 1.7rem); }
.marks { display: flex; flex-wrap: wrap; align-items: center; gap: 24px 40px; padding: 22px 30px; background: var(--surface); border: 1px solid var(--line); border-radius: 14px; }
.marks img { display: block; height: 34px; width: auto; max-width: 100%; }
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
  .split, .top, .standard { grid-template-columns: minmax(0, 1fr); }
  .flag { max-width: 300px; }
}
</style>
