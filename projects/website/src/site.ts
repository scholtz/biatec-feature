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
 * The service for everybody. Its guide and the first step of *Get started* appear when it is `live`.
 * The address is also written in the texts of docs.start in every language.
 * Sign-up is opened in deploy/environments, in biatec-feature.yaml of each stage.
 */
export const service = { app: appAddress(), live: false as boolean };

/** The stage website (stage.feature.biatec.io) leads to the stage service, all others to the real one. */
function appAddress(): string {
  const stage = typeof location !== 'undefined' && location.hostname.startsWith('stage.');
  return stage ? 'https://stage.app.feature.biatec.io' : 'https://app.feature.biatec.io';
}
