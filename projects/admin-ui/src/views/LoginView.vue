<script setup lang="ts">
import { onMounted, ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { get, request } from '../api';
import SponsorLink from '../components/SponsorLink.vue';
import LanguageSelect from '../components/LanguageSelect.vue';
import { t } from '../i18n';

const route = useRoute();
const router = useRouter();
const methods = ref({ local: true, ldap: false, oidc: false });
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
      <hr v-if="methods.oidc" />
      <div v-if="methods.ldap" class="row" role="radiogroup" :aria-label="t('signIn.account')">
        <label class="check"><input v-model="method" type="radio" value="ldap" /> {{ t('signIn.company') }}</label>
        <label class="check"><input v-model="method" type="radio" value="local" /> {{ t('signIn.local') }}</label>
      </div>
      <label class="field">{{ t('signIn.userName') }}<input v-model="username" name="username" autocomplete="username" required autofocus /></label>
      <label class="field">{{ t('signIn.password') }}<input v-model="password" name="password" type="password" autocomplete="current-password" required /></label>
      <button class="primary" :disabled="busy">{{ t('signIn.submit') }}</button>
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
.language { width: auto; justify-self: center; color: var(--muted); }
.language :deep(select) { border-color: transparent; }
.sponsor { justify-items: center; text-align: center; color: var(--muted); }
hr { border: 0; border-top: 1px solid var(--line); width: 100%; margin: 0; }
</style>
