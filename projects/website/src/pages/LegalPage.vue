<script setup lang="ts">
// Terms and privacy notice. Only English: a translation could say something else
// than the text that counts.
import { computed } from 'vue';
import { company, service } from '../site';
import { Article } from '../text';

const props = defineProps<{ path: string }>();
const who = `${company.name}, ${company.address}. ${company.register}`;
const contact = `[GitHub issues](${company.contact})`;
const opening = service.live ? [] : ['The service is not open yet. What these texts say about it applies from the day it opens.'];
const version = 'Version of 31 December 2026.';

const terms = [
  '# Terms of use',
  '> Biatec Feature is free and open source. You decide whether it fits your purpose, and you use it at your own risk.',
  version,
  '## {#who} Who we are',
  `${who} (“we”). Contact: ${contact}. Issues are public, so send confidential matters by post.`,
  'These terms apply to this website and to the hosted service at app.feature.biatec.io (“the service”). By using them you accept these terms. If you use the service for a company, you confirm that you may act for it.',
  ...opening,
  '## {#software} The software',
  'Everybody may use, change and distribute the software under the [MIT licence](repo:LICENSE). For the software, that licence alone counts, and nothing on this page limits the rights that it gives you. Parts by other authors have licences of their own.',
  'As the licence says, the software is provided “as is”, without warranty of any kind, and its authors are not liable for it. If you install it, you run it: we have no access to it and no duties for it, such as updates, support or backups.',
  '## {#check} What you have to check',
  '- whether the software and the service fit your purpose, are secure enough for you, and meet the laws, standards and contracts that apply to you',
  '- each version, before you use it in production',
  '- that your application works when no flag can be read. Set a sensible default value for each flag in your code',
  'Do not use flags where a wrong or missing value can harm people, for example in medical devices, vehicles or the control of machines.',
  '## {#information} Information on this website',
  'The documentation, comparisons, benchmarks and plans are general information. We prepare them with care, but products change and mistakes happen, so we do not guarantee that they are correct, complete or up to date. Plans are not promises. Results of experiments are statistics, not advice. Names and trademarks of other products belong to their owners, who have no part in this project.',
  '## {#sponsors} Sponsorship',
  'A sponsorship through GitHub Sponsors is voluntary support of the development. It buys no licence, service, support or influence, and you get the same software without it. The payment follows the terms of GitHub.',
  '## {#service} The service',
  'We offer the service for private and commercial purposes. A number of API requests each month is free, and more are paid. Nobody has a right to an account. Your content stays yours, and you allow us to store and process it as far as the service needs it.',
  `Each organization has ${service.live ? '[limits](/docs/hosted#limits)' : 'limits'}, which we can change. If a change makes them lower, we announce it in the GUI at least 30 days before, unless the service is in danger.`,
  '- You sign in with GitHub. Keep that account safe, because it opens your organizations.',
  '- Administrators of an organization decide who is a member, and the organization is responsible for what its members do.',
  '- Keep SDK keys of servers and API tokens secret. Revoke a key when somebody else may know it.',
  '- Keep a copy of data that you need. The service is not a backup.',
  '## {#price} Prices and payment',
  `The free requests and the prices are those ${service.live ? 'on the [page of the hosted service](/docs/hosted#pricing) and ' : ''}in the GUI. A calendar month (UTC) is billed on its own, with those that were in force when it began, so a change applies from the next month. A request counts on the day on which it reaches our servers, which is normally within minutes. Our count of API requests decides, unless you show that it is wrong.`,
  '- Paid use is for businesses only: companies and people who act for their trade or profession, in the countries that the GUI offers. By entering billing details you confirm that you are one and accept these terms and the prices. A contract for paid use starts then, and requests from that day are billed.',
  '- We issue an invoice after the month, in electronic form, and you agree to receive it so: you find it on the Billing page of the GUI, and we can send it to your e-mail address. You pay it by bank transfer within the time that it names, with the reference that it names. We are not registered for VAT, so we do not add it.',
  '- Without billing details, evaluations are refused three full days after the free requests of a month are used up, until you enter the details or the month ends.',
  '- If an invoice is not paid in time, we can ask for the interest and costs that the law allows, and block the organization after we have warned you.',
  '- Tell us within 30 days of an invoice if you think that it is wrong. This does not take away rights that you have by law.',
  '- We announce a higher price or fewer free requests in the GUI at least 30 days before. If you do not agree, stop using the service or delete your organization before that day.',
  '- Invoices and the data that they need stay after you delete your organization, and what you used until then is still billed.',
  '## {#rules} What is not allowed in the service',
  '- attacks on the service or on others, and attempts to see data of other organizations. Please report a weakness that you find, without details in public',
  '- going around the limits, for example with many accounts',
  '- unlawful content, and content that violates rights of others',
  '- secrets, passwords, or special categories of personal data (such as health data) in flags, targeting rules or evaluation contexts',
  'We can block an organization or an account that breaks these rules. If there is no urgent danger, we first try to warn you. While an organization is blocked, its administrators cannot delete it themselves. We delete it when one of them asks us, or when we no longer need it to deal with the matter, unless the law requires us to keep it.',
  '## {#liability} No guarantee and limited liability',
  'As far as the law allows, we provide the website and the service “as is” and “as available”: without a guarantee that they are available, free of errors, secure or fit for a purpose, or that data is kept.',
  'As far as the law allows, we are not liable for any damage from the use of the website, the software or the service, or from the fact that they cannot be used. This includes lost profit, lost data, interrupted business, wrong flag values, decisions based on experiments, and claims of others.',
  'If you act as a business and we are liable all the same, our liability is limited to 100 euros in total, as far as the law allows. If somebody makes a claim against us because you broke these terms or the law with the service, you compensate us for the damage and the costs.',
  'We do not exclude liability where the law does not allow it, above all for intent, for gross negligence and for harm to life or health. The rights that the law gives consumers stay as they are.',
  '## {#processing} Personal data that we process for you',
  'If your applications send personal data to the service, you are its controller and we are your processor. This section is then our contract under Article 28 of the GDPR. The [privacy notice](/privacy#applications) says which data it is, for what, and how long we keep it. It is about the users of your applications.',
  '- We process the data only to provide the service, as you instruct us with your settings and requests, unless the law requires something else.',
  '- People with access to the data are bound to secrecy. We protect the data with encrypted connections between you and the service, separated organizations, roles and an audit log.',
  '- You allow us to use other processors, such as the provider of our servers, with the same duties. We announce a change in the GUI at least 30 days before, and you can object by deleting your organization.',
  '- We help you, as far as is reasonable for a service of this kind, to answer requests of the people concerned and to meet Articles 32 to 36 of the GDPR. We tell you without undue delay when we learn of a breach of your data.',
  '- Deleting your organization deletes the data, in the [time that the privacy notice names](/privacy#time). We give you the information that you need to show that these duties are met, and allow audits at your cost.',
  '- You make sure that you may send us the data.',
  '## {#end} End and changes',
  'You can delete your organization at any time, or ask us to do it if it is blocked. We can end the service. Then we announce it in the GUI at least 90 days before, so that you can move to an installation of your own.',
  'We can change these terms, for example when the service or the law changes. We announce a change that concerns the service in the GUI at least 30 days before. If you do not agree, delete your organization before that day.',
  '## {#law} Law and courts',
  'The law of the Slovak Republic applies, without its rules on the conflict of laws and without the UN Convention on Contracts for the International Sale of Goods. For businesses, the courts of the Slovak Republic at our registered seat are responsible.',
  'If you are a consumer who lives in another country, you also keep the protection of the mandatory law of that country, and you can go to the courts there. Consumers can also turn to a body for alternative dispute resolution, in Slovakia the [Slovak Trade Inspection](https://www.soi.sk).',
  'If a part of these terms is not valid, the other parts stay valid.',
];
const privacy = [
  '# Privacy notice',
  '> This notice is for this website and the hosted service at app.feature.biatec.io. If somebody else runs Biatec Feature for you, ask them.',
  version,
  '## {#who} Who is responsible',
  `${who}.`,
  `Contact: ${contact}. Issues are public, so do not write personal data there. Send requests about your data by post to the address above.`,
  ...opening,
  '## {#website} This website',
  '- There are no cookies, no tracking and no advertising. If you stop the animation on the start page, your browser remembers it.',
  '- Servers can write the IP address, the time and the address of a page into a log, to find errors and attacks (Article 6(1)(f) GDPR). We keep logs only as long as we need them for that.',
  '- Links to GitHub, also those for issues and sponsorships, lead to a service with its own privacy statement. If you sponsor us, GitHub shows us your profile and the amount.',
  '## {#account} Data of your account in the service',
  '- From GitHub: the number of your account, your login name and your public name. We ask for no more, so we do not see your e-mail address or your repositories.',
  '- The time of your last sign-in, your roles, and a log of the changes that you make. Members of the same organization see them.',
  '- We, who run the service, can see the members, roles, names of API tokens, open invitations and log of every organization, to help you, to keep the service secure and to bill it (Article 6(1)(f) GDPR). Who created or deleted an organization, and when, also stays in our own log for three years, to deal with abuse and disputes.',
  '- Technically necessary cookies: one keeps you signed in, one protects the sign-in. Your language is stored in your browser. There is no tracking and no advertising.',
  '- Feedback that you send to us from the service: your message, your name, your organization and the page you were on. We keep it for up to 400 days.',
  '- Logs of the servers, as for this website.',
  'We need this data to provide the service that you ask for (Article 6(1)(b) GDPR), and the logs to keep it secure (Article 6(1)(f) GDPR). Without it you cannot sign in. We make no automated decisions about you.',
  '## {#billing} Billing data',
  'If your company pays for the service, we store its name, address, registration and tax numbers, the e-mail address for invoices, who accepted the terms and when, the number of API requests, the invoices and their payment. We need this for the contract (Article 6(1)(b) GDPR) and to keep accounts and taxes as the law requires (Article 6(1)(c) GDPR).',
  'We keep invoices and what belongs to them as long as accounting and tax law requires, also after the organization is deleted. The details of a deleted organization without an invoice are removed once nothing is left to bill. The number of API requests of each day is kept for 400 days.',
  '## {#applications} Data of your applications',
  'For the data that your applications send to the service, you decide about purpose and means. You are the controller of it, and we [process it for you](/terms#processing).',
  '- The evaluation context of a request is used to calculate the answer and is not stored.',
  '- We count how often each variant was served, without any person.',
  '- If an administrator of your organization sets up data export, we send the data of experiments and the counts of evaluations to the data warehouse that they name, on their instruction.',
  '- For experiments, we store the targeting key, the variant and the metrics that you send, with their custom fields. Send a random identifier as the targeting key, not a name or an e-mail address, and no personal data in custom fields: they are stored as you send them.',
  '## {#time} How long',
  '- Data of experiments: 90 days. Counts of evaluations: 400 days.',
  '- An organization with everything in it, also its log: until an administrator deletes it, or we delete it because it is [blocked](/terms#rules). Then it is gone at once from the running system, except for [billing data](#billing), our [record of its creation and deletion](#account), which stays for three years, and the number of API requests of each project and day, which stays for 400 days, events of its experiments within an hour, and from backups when they expire.',
  '- An account without an organization: 30 days after the last sign-in. We keep a blocked account for as long as the block is needed to protect the service.',
  '## {#others} Who else receives data',
  'GitHub, a company in the USA, learns that you sign in with it. If you pay for the service, our bank and our accountant receive what they need. The provider of our servers processes the data on our behalf. We do not sell data and do not give it to anybody else, unless the law requires it.',
  '## {#rights} Your rights',
  'You can ask us for access to your data, its correction, deletion, restriction or transfer, and you can object to its use. You can also complain to a data protection authority, for example in the country where you live. In Slovakia it is the [Office for Personal Data Protection](https://dataprotection.gov.sk).',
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
