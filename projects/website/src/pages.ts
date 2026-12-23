import type { Component } from 'vue';
import ComparePage from './pages/ComparePage.vue';
import DocsPage from './pages/DocsPage.vue';
import HomePage from './pages/HomePage.vue';
import NotFoundPage from './pages/NotFoundPage.vue';

export const site = 'https://features.biatec.io';
export const repository = 'https://github.com/scholtz/biatec-feature';

export const pages: Record<string, { title: string; description: string; component: Component }> = {
  '/': {
    title: 'Biatec Feature: open source feature flags for enterprises',
    description: 'Self-hosted feature flags and A/B tests for OpenFeature. Applications keep their flags when the management server is down. MIT licence, one edition, no limits.',
    component: HomePage,
  },
  '/docs': {
    title: 'Get started with Biatec Feature',
    description: 'Install Biatec Feature on Kubernetes with Helm, connect Active Directory, and evaluate the first flag with an OpenFeature provider.',
    component: DocsPage,
  },
  '/compare': {
    title: 'Biatec Feature and other feature flag platforms',
    description: 'What is included in the free edition, and when another product is the better choice.',
    component: ComparePage,
  },
  '/404': { title: 'Page not found', description: 'This page does not exist.', component: NotFoundPage },
};
