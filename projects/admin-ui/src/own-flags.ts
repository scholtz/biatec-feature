// Biatec Feature controls its own features with the regular OpenFeature SDK.
// The defaults here apply when no flags are available.
import { OFREPWebProvider } from '@openfeature/ofrep-web-provider';
import { OpenFeature, ProviderEvents } from '@openfeature/web-sdk';
import { reactive } from 'vue';

export const own = reactive({ experiments: true, customTargeting: true, announcement: '' });

function read() {
  const client = OpenFeature.getClient();
  own.experiments = client.getBooleanValue('experiments', true);
  own.customTargeting = client.getBooleanValue('custom-targeting', true);
  own.announcement = client.getStringValue('announcement', '');
}

export async function startOwnFlags() {
  const client = OpenFeature.getClient();
  client.addHandler(ProviderEvents.Ready, read);
  client.addHandler(ProviderEvents.ConfigurationChanged, read);
  await OpenFeature.setContext({ component: 'admin-ui' });
  OpenFeature.setProvider(
    new OFREPWebProvider({
      baseUrl: `${location.origin}/api/v1/self`,
      headers: [['X-Biatec-Client', 'admin-ui']],
      pollInterval: 60_000,
      cacheMode: 'disabled',
    }),
  );
}
