<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { get, request } from '../api';
import type { Methods } from '../api';
import SponsorLink from '../components/SponsorLink.vue';
import LanguageSelect from '../components/LanguageSelect.vue';
import { Rich, t } from '../i18n';

const route = useRoute();
const router = useRouter();
const methods = ref<Methods>({
  local: true, ldap: false, oidc: false, github: false, sign_up: false, mail: false,
  links: { edge_url: null, terms_url: null, privacy_url: null },
});
/** Almost everybody of a public service comes with GitHub. */
const folded = computed(() => methods.value.github && methods.value.sign_up && !methods.value.ldap);
const method = ref<'ldap' | 'local'>('local');
const username = ref('');
const password = ref('');
const busy = ref(false);
// The form must not change its account type while somebody types.
const loaded = ref(false);
const error = ref(route.query.error ? t('signIn.oidcFailed') : '');

onMounted(async () => {
  try {
    methods.value = await get('/auth/methods');
    if (methods.value.ldap) method.value = 'ldap';
  } catch (e) {
    error.value = (e as Error).message;
  }
  loaded.value = true;
});

async function login() {
  busy.value = true;
  error.value = '';
  try {
    await request('POST', '/auth/login', { method: method.value, username: username.value, password: password.value });
    // Only addresses of this application, never another site.
    const next = String(route.query.next ?? '/');
    await router.push(/^\/(?![/\\])/.test(next) ? next : '/');
  } catch (e) {
    error.value = (e as Error).message;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <main class="full">
    <form class="panel stack" @submit.prevent="login">
      <h1><img src="/brand/feature-v2-color.svg" alt="Biatec Feature" width="241" height="56" /></h1>
      <p v-if="error" class="note bad" role="alert">{{ error }}</p>
      <template v-if="loaded">
      <a v-if="methods.oidc" class="button" href="/api/v1/auth/oidc/start">{{ t('signIn.oidc') }}</a>
      <a v-if="methods.github" class="button github" href="/api/v1/auth/github/start"><svg viewBox="0 0 16 16" width="17" height="17" aria-hidden="true"><path fill="currentColor" d="M8 0a8 8 0 0 0-2.53 15.59c.4.07.55-.17.55-.38v-1.49c-2.23.48-2.7-.95-2.7-.95-.36-.92-.89-1.17-.89-1.17-.73-.5.05-.49.05-.49.8.06 1.23.83 1.23.83.72 1.23 1.88.87 2.34.67.07-.52.28-.88.51-1.08-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82a7.6 7.6 0 0 1 4 0c1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48v2.2c0 .21.15.46.55.38A8 8 0 0 0 8 0z" /></svg>{{ t('signIn.github') }}</a>
      <p v-if="methods.sign_up && methods.links.terms_url && methods.links.privacy_url" class="hint">
        <Rich message="signIn.agree">
          <template #terms><a :href="methods.links.terms_url" target="_blank" rel="noopener">{{ t('signIn.terms') }}</a></template>
          <template #privacy><a :href="methods.links.privacy_url" target="_blank" rel="noopener">{{ t('signIn.privacy') }}</a></template>
        </Rich>
      </p>
      <component :is="folded ? 'details' : 'div'" class="password">
      <summary v-if="folded">{{ t('signIn.local') }}</summary>
      <hr v-else-if="methods.oidc || methods.github" />
      <div v-if="methods.ldap" class="row" role="radiogroup" :aria-label="t('signIn.account')">
        <label class="check"><input v-model="method" type="radio" value="ldap" /> {{ t('signIn.company') }}</label>
        <label class="check"><input v-model="method" type="radio" value="local" /> {{ t('signIn.local') }}</label>
      </div>
      <label class="field">{{ t('signIn.userName') }}<input v-model="username" name="username" autocomplete="username" required autofocus /></label>
      <label class="field">{{ t('signIn.password') }}<input v-model="password" name="password" type="password" autocomplete="current-password" required /></label>
      <button class="primary" :disabled="busy">{{ t('signIn.submit') }}</button>
      </component>
      </template>
      <LanguageSelect class="language" />
      <SponsorLink class="sponsor" />
    </form>
  </main>
</template>

<style scoped>
main.full { max-width: none; min-height: 100vh; display: grid; place-items: center; padding: 16px; background: radial-gradient(circle at 80% 10%, #41600e, transparent 55%), var(--rail); }
form { padding: 30px; width: min(390px, 100%); }
form .button, form button { justify-content: center; padding: 10px; }
.github { background: #1f2328; color: #fff; border-color: #1f2328; }
.password { display: grid; gap: 14px; }
details.password:not([open]) { gap: 0; }
summary { cursor: pointer; color: var(--muted); }
.language { width: auto; justify-self: center; color: var(--muted); }
.language :deep(select) { border-color: transparent; }
.sponsor { justify-items: center; text-align: center; color: var(--muted); }
hr { border: 0; border-top: 1px solid var(--line); width: 100%; margin: 0; }
</style>
