<script setup lang="ts">
import OutageModel from '../components/OutageModel.vue';
import { repository } from '../pages';

const code = `OpenFeature.setProvider(new OFREPProvider({
  baseUrl: 'http://biatec-feature-edge',
  headers: [['Authorization', \`Bearer \${key}\`]],
}));

// The rest of your code stays as it is.
await client.getBooleanValue('new-checkout', false, user);`;
const included = [
  ['Projects and environments', 'As many as you need. One edge installation serves all projects of an environment.'],
  ['Active Directory', 'Sign-in over LDAPS with nested groups, or Entra ID and other OpenID Connect providers.'],
  ['Four-eyes approval', 'Changes to protected environments wait for a second person. Editing a shared segment does not get around it.'],
  ['Emergency off', 'An approver switches a flag off at once, without waiting. The audit log records who did it.'],
  ['Audit log', 'Every change with its author and the state before and after.'],
  ['Everything in the API', 'The GUI uses the same public REST API that you get, described with OpenAPI.'],
];
</script>

<template>
  <div class="hero">
    <div class="wrap">
      <h1>Your feature flags stay on when the flag server goes down</h1>
      <p class="lead">Biatec Feature is an open source feature flag and A/B testing platform that you run yourself. Each environment holds its own copy of all flags.</p>
      <div class="actions"><a class="button" href="/docs">Get started</a><a class="button plain" :href="repository">View the source</a></div>
      <OutageModel />
    </div>
  </div>

  <section class="wrap split">
    <div>
      <h2>Move by changing the provider</h2>
      <p>If your code uses OpenFeature, only the provider configuration changes. Biatec Feature speaks OFREP and the flagd protocols, and it is tested with the unmodified providers from the OpenFeature project.</p>
      <p>Evaluating flags needs no SDK of ours, so leaving is just as easy.</p>
    </div>
    <pre><code>{{ code }}</code></pre>
  </section>

  <section class="wrap">
    <h2>One edition, with everything in it</h2>
    <p class="lead">No paid tier, no licence key, no limit on seats, projects or requests.</p>
    <dl>
      <div v-for="[title, text] in included" :key="title"><dt>{{ title }}</dt><dd>{{ text }}</dd></div>
    </dl>
  </section>

  <section class="wrap split">
    <div>
      <h2>A/B tests that you may check every day</h2>
      <p>Looking at a classic test again and again produces false winners. Biatec Feature decides with a sequential test, which stays valid however often you look.</p>
      <p>It also warns you when the groups do not have the expected size, because then the result cannot be trusted. User identifiers are hashed before they leave your environment.</p>
    </div>
    <figure>
      <table>
        <thead><tr><th>Variant</th><th>Users</th><th>Purchases</th><th>Conclusion</th></tr></thead>
        <tbody><tr><td>control</td><td>4,012</td><td>10.1%</td><td>–</td></tr><tr><td>short-form</td><td>3,988</td><td>13.2%</td><td><b>Better</b></td></tr></tbody>
      </table>
      <figcaption>Example data</figcaption>
    </figure>
  </section>

  <section class="last">
    <div class="wrap">
      <h2>Runs on your Kubernetes</h2>
      <p class="lead">Helm charts for the control plane and for the edges, at least two replicas of everything, and PostgreSQL as the only dependency. The services are written in Rust.</p>
      <a class="button" href="/docs">Install it</a>
    </div>
  </section>
</template>

<style scoped>
.hero { background: var(--deep); color: #fff; padding: clamp(40px, 7vw, 84px) 0 clamp(48px, 8vw, 96px); }
.hero h1 { max-width: 17ch; }
.hero .lead { color: #bfd3ca; margin: 22px 0 28px; }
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
.last { margin-top: clamp(52px, 8vw, 96px); background: #dcebe3; padding: clamp(44px, 7vw, 76px) 0; }
.last .lead { margin: 14px 0 26px; }
@media (max-width: 860px) { .split { grid-template-columns: minmax(0, 1fr); } }
</style>
