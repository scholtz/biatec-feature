<script setup lang="ts">
const rows = [
  ['Projects', 'No limit', '1'],
  ['Environments', 'No limit', '2'],
  ['Single sign-on', 'LDAP and OpenID Connect', 'Enterprise edition'],
  ['Change requests', 'Included', 'Enterprise edition'],
  ['Edge component', 'Included', 'Open source Edge ends 31 December 2026'],
];
const others = [
  ['Choose LaunchDarkly', 'if you do not want to run servers. It is a hosted service. Biatec Feature has no hosted version.'],
  ['Choose GrowthBook', 'if your experiments should be analysed in your data warehouse. Biatec Feature only analyses events that are sent to it.'],
  ['Choose flagd alone', 'if flag files in Git are enough, and nobody needs a GUI, roles or approvals. Its definitions can be imported here later.'],
];
const missing = ['Importers for Unleash, LaunchDarkly and Flagsmith', 'Scheduled changes and automatic progressive rollout', 'Webhooks, a Terraform provider and SCIM', 'Automatic exposure tracking for in-process providers'];
</script>

<template>
  <div class="wrap page">
    <h1>How it compares</h1>
    <p class="lead">Unleash is the closest open source product. This table compares the free editions, as the Unleash documentation described them in December 2026.</p>
    <div class="scroll">
      <table>
        <thead><tr><th /><th>Biatec Feature</th><th>Unleash Open Source</th></tr></thead>
        <tbody><tr v-for="row in rows" :key="row[0]"><th>{{ row[0] }}</th><td>{{ row[1] }}</td><td>{{ row[2] }}</td></tr></tbody>
      </table>
    </div>
    <p class="source">Sources: <a href="https://docs.getunleash.io/support/oss-comparison">Unleash OSS comparison</a>, <a href="https://docs.getunleash.io/support/availability">Unleash availability</a></p>

    <h2>When another product fits better</h2>
    <dl><div v-for="[title, text] in others" :key="title"><dt>{{ title }}</dt><dd>{{ text }}</dd></div></dl>

    <h2>What Biatec Feature does not have yet</h2>
    <p>This is the first version. These parts are planned, not built:</p>
    <ul><li v-for="m in missing" :key="m">{{ m }}</li></ul>
  </div>
</template>

<style scoped>
.page { padding-block: 56px 88px; display: grid; gap: 20px; }
.page > * { min-width: 0; }
h1 { font-size: clamp(2.1rem, 4.5vw, 3rem); }
h2 { font-size: 1.6rem; margin-top: 36px; }
table { min-width: 580px; margin-top: 12px; }
thead th { border-bottom: 2px solid var(--ink); }
tbody th { font-weight: 500; color: var(--muted); }
td:nth-child(2) { font-weight: 600; }
.source { font-size: 0.92rem; color: var(--muted); }
dl { margin: 0; display: grid; gap: 16px; max-width: 70ch; }
dt { font-weight: 650; }
dd { margin: 0; color: var(--muted); }
ul { margin: 0; padding-left: 1.2em; }
</style>
