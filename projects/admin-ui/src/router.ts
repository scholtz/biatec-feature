import { createRouter, createWebHistory } from 'vue-router';

export const router = createRouter({
  history: createWebHistory(),
  scrollBehavior: () => ({ top: 0 }),
  routes: [
    { path: '/login', component: () => import('./views/LoginView.vue'), meta: { public: true } },
    { path: '/', component: () => import('./views/ProjectsView.vue') },
    { path: '/environments', component: () => import('./views/EnvironmentsView.vue') },
    { path: '/organization', component: () => import('./views/OrganizationView.vue') },
    { path: '/invitation', component: () => import('./views/InvitationView.vue') },
    { path: '/access', component: () => import('./views/AccessView.vue') },
    { path: '/assistants', component: () => import('./views/AssistantsView.vue') },
    { path: '/tokens', component: () => import('./views/TokensView.vue') },
    { path: '/mail', component: () => import('./views/MailView.vue') },
    { path: '/webhooks', component: () => import('./views/WebhooksView.vue') },
    { path: '/usage', component: () => import('./views/UsageView.vue') },
    { path: '/audit', component: () => import('./views/AuditView.vue') },
    { path: '/billing', component: () => import('./views/BillingView.vue') },
    { path: '/billing/invoices/:id', props: true, component: () => import('./views/InvoiceView.vue') },
    {
      path: '/projects/:project',
      props: true,
      children: [
        { path: '', redirect: (to) => `/projects/${String(to.params.project)}/flags` },
        { path: 'flags', props: true, component: () => import('./views/FlagsView.vue') },
        { path: 'flags/:flag', props: true, component: () => import('./views/FlagView.vue') },
        { path: 'segments', props: true, component: () => import('./views/SegmentsView.vue') },
        { path: 'experiments', props: true, component: () => import('./views/ExperimentsView.vue') },
        { path: 'experiments/:experiment', props: true, component: () => import('./views/ExperimentView.vue') },
        { path: 'schedules', props: true, component: () => import('./views/SchedulesView.vue') },
        { path: 'change-requests', props: true, component: () => import('./views/ChangeRequestsView.vue') },
        { path: 'connect', props: true, component: () => import('./views/ConnectView.vue') },
        { path: 'audit', props: true, component: () => import('./views/AuditView.vue') },
      ],
    },
    { path: '/:rest(.*)*', component: () => import('./views/NotFoundView.vue') },
  ],
});
