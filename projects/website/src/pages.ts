import type { Component } from 'vue';
import type { ArticleKey, TextKey } from './i18n';
import ComparePage from './pages/ComparePage.vue';
import DocsPage from './pages/DocsPage.vue';
import HomePage from './pages/HomePage.vue';
import NotFoundPage from './pages/NotFoundPage.vue';
import LegalPage from './pages/LegalPage.vue';
import OpenFeaturePage from './pages/OpenFeaturePage.vue';
import { service } from './site';

interface Page {
  title: TextKey;
  description: TextKey;
  component: Component;
}

/** Guides in the order of the menu. */
export const guides: Record<string, { article: ArticleKey; prompt: TextKey } & Omit<Page, 'component'>> = {
  '/docs': { article: 'docs.start', prompt: 'docs.start.prompt', title: 'docs.start.title', description: 'docs.start.description' },
  ...(service.live && {
    '/docs/hosted': { article: 'docs.hosted', prompt: 'docs.hosted.prompt', title: 'docs.hosted.title', description: 'docs.hosted.description' },
  }),
  '/docs/assistants': { article: 'docs.assistants', prompt: 'docs.assistants.prompt', title: 'docs.assistants.title', description: 'docs.assistants.description' },
  '/docs/first-flag': { article: 'docs.flag', prompt: 'docs.flag.prompt', title: 'docs.flag.title', description: 'docs.flag.description' },
  '/docs/targeting': { article: 'docs.targeting', prompt: 'docs.targeting.prompt', title: 'docs.targeting.title', description: 'docs.targeting.description' },
  '/docs/connect': { article: 'docs.connect', prompt: 'docs.connect.prompt', title: 'docs.connect.title', description: 'docs.connect.description' },
  '/docs/approvals': { article: 'docs.approvals', prompt: 'docs.approvals.prompt', title: 'docs.approvals.title', description: 'docs.approvals.description' },
  '/docs/experiments': { article: 'docs.experiments', prompt: 'docs.experiments.prompt', title: 'docs.experiments.title', description: 'docs.experiments.description' },
  '/docs/access': { article: 'docs.access', prompt: 'docs.access.prompt', title: 'docs.access.title', description: 'docs.access.description' },
  '/docs/scim': { article: 'docs.scim', prompt: 'docs.scim.prompt', title: 'docs.scim.title', description: 'docs.scim.description' },
  '/docs/schedules': { article: 'docs.schedules', prompt: 'docs.schedules.prompt', title: 'docs.schedules.title', description: 'docs.schedules.description' },
  '/docs/import': { article: 'docs.import', prompt: 'docs.import.prompt', title: 'docs.import.title', description: 'docs.import.description' },
  '/docs/webhooks': { article: 'docs.webhooks', prompt: 'docs.webhooks.prompt', title: 'docs.webhooks.title', description: 'docs.webhooks.description' },
  '/docs/benchmarks': { article: 'docs.benchmarks', prompt: 'docs.benchmarks.prompt', title: 'docs.benchmarks.title', description: 'docs.benchmarks.description' },
};

export const pages: Record<string, Page> = {
  '/': { title: 'home.title', description: 'home.description', component: HomePage },
  ...Object.fromEntries(
    Object.entries(guides).map(([path, { title, description }]) => [path, { title, description, component: DocsPage }]),
  ),
  '/openfeature': { title: 'openfeature.title', description: 'openfeature.description', component: OpenFeaturePage },
  '/compare': { title: 'compare.title', description: 'compare.description', component: ComparePage },
  '/terms': { title: 'legal.terms', description: 'legal.terms', component: LegalPage },
  '/privacy': { title: 'legal.privacy', description: 'legal.privacy', component: LegalPage },
  '/404': { title: 'notFound.title', description: 'notFound.description', component: NotFoundPage },
};
