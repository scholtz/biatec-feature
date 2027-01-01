export const site = 'https://feature.biatec.io';
export const sponsors = 'https://github.com/sponsors/scholtz';
export const repository = 'https://github.com/scholtz/biatec-feature';
/** Who publishes this website and runs the service, as in the Slovak company register. */
export const company = {
  name: 'Scholtz & Company, j.s.a.',
  address: 'Švabinského 21, 851 01 Bratislava - mestská časť Petržalka, Slovakia',
  register: 'Company number (IČO) 51 882 272, commercial register of the City Court Bratislava III, section Sja, file 54/B',
  contact: `${repository}/issues`,
};
/**
 * The service for everybody. Its guide, its prices and the terms say that it is open when it is `live`.
 * The documentation offers it in a banner on *Get started*.
 * Sign-up is opened in deploy/environments, in biatec-feature.yaml of each stage.
 */
export const service = { app: 'https://app.feature.biatec.io', live: false as boolean };
/** The stage website (stage.feature.biatec.io) leads to the stage service. Chosen in the browser, after the page is shown, so that the prerendered page and the first render are the same. */
export const stageApp = 'https://stage.app.feature.biatec.io';
export const stageSite = 'https://stage.feature.biatec.io';
export const onStage = () => location.hostname === 'stage.feature.biatec.io';
