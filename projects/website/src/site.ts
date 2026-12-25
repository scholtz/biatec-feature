export const site = 'https://feature.biatec.io';
export const sponsors = 'https://github.com/sponsors/scholtz';
/**
 * The service for everybody. The pages about it appear when `operator` says who is
 * responsible for it, because the terms and the privacy notice have to name them.
 * Sign-up is opened in deploy/environments, in biatec-feature.yaml of each stage.
 */
export const service = {
  app: 'https://app.features.biatec.io',
  operator: null as { name: string; address: string; contact: string } | null,
};
export const repository = 'https://github.com/scholtz/biatec-feature';
