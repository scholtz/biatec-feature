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
export const guides: Record<string, { article: ArticleKey } & Omit<Page, 'component'>> = {
  '/docs': { article: 'docs.start', title: 'docs.start.title', description: 'docs.start.description' },
  ...(service.live && {
    '/docs/hosted': { article: 'docs.hosted', title: 'docs.hosted.title', description: 'docs.hosted.description' },
  }),
  '/docs/first-flag': { article: 'docs.flag', title: 'docs.flag.title', description: 'docs.flag.description' },
  '/docs/targeting': { article: 'docs.targeting', title: 'docs.targeting.title', description: 'docs.targeting.description' },
  '/docs/connect': { article: 'docs.connect', title: 'docs.connect.title', description: 'docs.connect.description' },
  '/docs/approvals': { article: 'docs.approvals', title: 'docs.approvals.title', description: 'docs.approvals.description' },
  '/docs/experiments': { article: 'docs.experiments', title: 'docs.experiments.title', description: 'docs.experiments.description' },
  '/docs/access': { article: 'docs.access', title: 'docs.access.title', description: 'docs.access.description' },
  '/docs/scim': { article: 'docs.scim', title: 'docs.scim.title', description: 'docs.scim.description' },
  '/docs/schedules': { article: 'docs.schedules', title: 'docs.schedules.title', description: 'docs.schedules.description' },
  '/docs/import': { article: 'docs.import', title: 'docs.import.title', description: 'docs.import.description' },
  '/docs/assistants': { article: 'docs.assistants', title: 'docs.assistants.title', description: 'docs.assistants.description' },
  '/docs/webhooks': { article: 'docs.webhooks', title: 'docs.webhooks.title', description: 'docs.webhooks.description' },
  '/docs/benchmarks': { article: 'docs.benchmarks', title: 'docs.benchmarks.title', description: 'docs.benchmarks.description' },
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
