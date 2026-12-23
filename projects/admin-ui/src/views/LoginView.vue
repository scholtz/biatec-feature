<script setup lang="ts">
import { onMounted, ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { get, request } from '../api';

const route = useRoute();
const router = useRouter();
const methods = ref({ local: true, ldap: false, oidc: false });
const method = ref<'ldap' | 'local'>('local');
const username = ref('');
const password = ref('');
const busy = ref(false);
// The form must not change its account type while somebody types.
const loaded = ref(false);
const error = ref(route.query.error ? 'Your identity provider did not confirm the sign-in. Try again.' : '');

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
  <main>
    <form class="panel stack" @submit.prevent="login">
      <div class="row"><img src="/icon.svg" alt="" width="34" height="34" /><h1>Biatec Feature</h1></div>
      <p v-if="error" class="note bad" role="alert">{{ error }}</p>
      <template v-if="loaded">
      <a v-if="methods.oidc" class="button" href="/api/v1/auth/oidc/start">Continue with single sign-on</a>
      <hr v-if="methods.oidc" />
      <div v-if="methods.ldap" class="row" role="radiogroup" aria-label="Account">
        <label class="check"><input v-model="method" type="radio" value="ldap" /> Company account</label>
        <label class="check"><input v-model="method" type="radio" value="local" /> Local account</label>
      </div>
      <label class="field">User name<input v-model="username" name="username" autocomplete="username" required autofocus /></label>
      <label class="field">Password<input v-model="password" name="password" type="password" autocomplete="current-password" required /></label>
      <button class="primary" :disabled="busy">Sign in</button>
      </template>
    </form>
  </main>
</template>

<style scoped>
main { min-height: 100vh; display: grid; place-items: center; padding: 16px; background: var(--rail); }
form { padding: 30px; width: min(390px, 100%); }
form .button, form button { justify-content: center; padding: 10px; }
hr { border: 0; border-top: 1px solid var(--line); width: 100%; margin: 0; }
</style>
