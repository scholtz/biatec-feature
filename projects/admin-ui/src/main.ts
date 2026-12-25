import { createApp } from 'vue';
import App from './App.vue';
import { actIn, handleUnauthorized } from './api';
import { startLanguage } from './i18n';
import { router } from './router';
import { followProject, keepInvitation, loadShared, pendingInvitation, state } from './state';
import { startOwnFlags } from './own-flags';
import './styles.css';

handleUnauthorized(() => {
  state.me = null;
  actIn(undefined);
  const from = router.currentRoute.value;
  // Nothing is matched during the first navigation, its guard redirects.
  if (from.matched.length && !from.meta.public) void router.push({ path: '/login', query: { next: from.fullPath } });
});

router.beforeEach(async (to) => {
  if (to.path === '/invitation' && to.hash) {
    // The secret must not stay in the address, where it would get into the history.
    keepInvitation(to.hash.slice(1));
    return { path: '/invitation', replace: true };
  }
  if (to.meta.public || state.me) return true;
  try {
    await loadShared();
    if (typeof to.params.project === 'string') await followProject(to.params.project);
    void startOwnFlags();
    // After the sign-in.
    return pendingInvitation.value && to.path !== '/invitation' ? '/invitation' : true;
  } catch {
    // The next attempt starts from the beginning, also with the organization.
    state.me = null;
    actIn(undefined);
    return { path: '/login', query: to.fullPath === '/' ? {} : { next: to.fullPath } };
  }
});

await startLanguage();
createApp(App).use(router).mount('#app');
