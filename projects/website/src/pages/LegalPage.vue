<script setup lang="ts">
// Terms and privacy notice of the free service. Only English: a translation could
// say something else than the text that counts.
import { computed } from 'vue';
import { service } from '../site';
import { Article } from '../text';

const props = defineProps<{ path: string }>();
const operator = service.operator!;
const who = `${operator.name}, ${operator.address}`;

const terms = [
  '# Terms of use',
  '> These terms apply to the free service at app.features.biatec.io. The software itself has the [MIT licence](repo:LICENSE), also when you install it yourself.',
  '## {#service} The service',
  `${who} (“we”) runs Biatec Feature for everybody, free of charge. You may use it for private and commercial purposes.`,
  'Each organization has [limits](/docs/hosted). We can change them. If a change makes them lower, we announce it in the GUI at least 30 days before.',
  '## {#account} Your account',
  '- You sign in with GitHub. Keep that account safe, because it opens your organizations.',
  '- Administrators of an organization decide who is a member, and are responsible for what members do in it.',
  '- Keep SDK keys of servers and API tokens secret. Revoke a key when somebody else may know it.',
  '## {#rules} What is not allowed',
  '- attacks on the service or on others, and attempts to see data of other organizations. Please report a weakness that you find',
  '- going around the limits, for example with many accounts',
  '- unlawful content',
  '- secrets, passwords, or special categories of personal data (such as health data) in flags, targeting rules or evaluation contexts',
  'We can block an organization or an account that breaks these rules. If there is no urgent danger, we first write to you.',
  '## {#availability} No guarantee',
  'The service is free, so there is no guarantee that it is available, free of errors, or keeps your data. Set a sensible default value for each flag in your code: applications use it when the service cannot be reached. Do not use flags for the safety of people.',
  'As far as the law allows, we are not liable for damage from the use of the service. Liability for intent, gross negligence and harm to people, and your rights as a consumer, stay as they are.',
  '## {#end} End',
  'You can delete your organization at any time. We can end the service. Then we announce it in the GUI at least 90 days before, so that you can move to an installation of your own.',
  '## {#law} Changes and law',
  'We announce changes of these terms in the GUI at least 30 days before. If you do not agree, delete your organization before that day. The law of the country in which we have our seat applies. Consumers also keep the protection of the law of their own country.',
];
const privacy = [
  '# Privacy notice',
  '> This notice is for the free service at app.features.biatec.io. If somebody else runs Biatec Feature for you, ask them.',
  '## {#who} Who is responsible',
  `${who}. Contact: ${operator.contact}`,
  'For the data that your applications send to the service, you decide about purpose and means. You are the controller of it, and we process it for you.',
  '## {#account} Data of your account',
  '- From GitHub: the number of your account, your login name and your public name. We ask for no more, so we do not see your e-mail address or your repositories.',
  '- The time of your last sign-in, your roles, and a log of the changes that you make. Members of the same organization see them.',
  '- Technically necessary cookies: one keeps you signed in, one protects the sign-in. Your language is stored in your browser. There is no tracking and no advertising.',
  '- Servers can write the IP address of a request into a log, to find errors and attacks.',
  'We need this data to provide the service that you ask for (Article 6(1)(b) GDPR), and the logs to keep it secure (Article 6(1)(f) GDPR).',
  '## {#applications} Data of your applications',
  '- The evaluation context of a request is used to calculate the answer and is not stored.',
  '- We count how often each variant was served, without any person.',
  '- For experiments, we store the targeting key, the variant and the metrics that you send. Send a random identifier as the targeting key, not a name or an e-mail address.',
  '## {#time} How long',
  '- Data of experiments: 90 days. Counts of evaluations: 400 days.',
  '- An organization with everything in it, also its log: until an administrator deletes it. Then it is gone at once from the running system, events of its experiments within an hour, and from backups when they expire.',
  '- An account without an organization: 30 days after the last sign-in.',
  '## {#others} Who else receives data',
  'GitHub learns that you sign in here. The provider of our servers processes the data on our behalf. We do not sell data and do not give it to anybody else, unless the law requires it.',
  '## {#rights} Your rights',
  'You can ask us for access to your data, its correction, deletion, restriction or transfer, and you can object to its use. You can also complain to a data protection authority, for example in the country where you live.',
];
const blocks = computed(() => (props.path === '/terms' ? terms : privacy));
</script>

<template><article class="wrap page" lang="en" dir="ltr"><Article :blocks="blocks" /></article></template>

<style scoped>
.page { display: grid; gap: 16px; padding-block: 56px 88px; }
.page > :deep(:is(p, ul)) { max-width: 72ch; margin: 0; }
.page :deep(h2) { font-size: 1.5rem; margin-top: 26px; }
.page :deep(ul) { padding-inline-start: 1.4em; display: grid; gap: 8px; }
</style>
