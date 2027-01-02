# Biatec Feature provider for PHP

The [OpenFeature](https://openfeature.dev) provider of [Biatec Feature](https://github.com/scholtz/biatec-feature)
for PHP. Flags are evaluated by the edge over [OFREP](https://github.com/open-feature/protocol), so
there is no state to keep in PHP's request model. With any PSR-16 cache (for example on Redis) it
also answers without a request for a while, and keeps answering when the edge cannot be reached.

PHP 8.2 or newer with `ext-curl` and `ext-json`, and `open-feature/sdk` 2.4 or newer.

## Install

```sh
composer require biatec/feature-provider
```

## Use

```php
use Biatec\Feature\BiatecFeatureProvider;
use Biatec\Feature\Options;
use OpenFeature\OpenFeatureAPI;
use OpenFeature\implementation\flags\Attributes;
use OpenFeature\implementation\flags\EvaluationContext;

$provider = new BiatecFeatureProvider(new Options(url: 'http://edge:8080', key: getenv('BIATEC_SDK_KEY')));
$api = OpenFeatureAPI::getInstance();
$api->setProvider($provider);

$client = $api->getClient();
$user = new EvaluationContext('user-123', new Attributes(['plan' => 'pro']));
$new = $client->getBooleanValue('new-checkout', false, $user);
```

Use a **server** SDK key. An evaluation never throws; it answers your default with an error code.

### Cache and fallback

```php
use Symfony\Component\Cache\Adapter\RedisAdapter;
use Symfony\Component\Cache\Psr16Cache;

$cache = new Psr16Cache(new RedisAdapter(RedisAdapter::createConnection('redis://redis:6379', ['timeout' => 1])));

$provider = new BiatecFeatureProvider(
    new Options(url: 'http://edge:8080', key: $key, cacheTtl: 5_000, fallback: true, maxAge: 86_400_000),
    cache: $cache,
);
```

Durations are milliseconds.

| Option | Default | Meaning |
|---|---|---|
| `url` | required | HTTP address of the edge |
| `key` | required | Server SDK key |
| `timeout` | 2000 | Longest time of one request to the edge |
| `cacheTtl` | 0 (off) | An answer for the same flag and context is used this long without asking; reason `CACHED` |
| `fallback` | off | When the edge cannot be reached, the last answer for the same flag and context is used; reason `CACHED` |
| `maxAge` | 30 days | Older answers are not used as fallback, and leave the cache |
| `backoff`, `maxBackoff` | 500, 30000 | No requests for this long after a failure, doubled each time; `Retry-After` is honoured |
| `closeTimeout` | 5000 | Longest time for the delivery of tracked events |
| `errorHooks` | off | Run `error` hooks for failed evaluations, see [below](#what-the-php-sdk-cannot-do) |

- The values in the cache are signed with the SDK key, which is in neither keys nor values. Who can
  write to Redis and has no key cannot change what flags answer.
- The evaluation cache does not see the flags, only answers: a change of a flag, also a rule that
  depends on the time, shows after `cacheTtl` at the latest. Errors, answers without a variant and
  `DISABLED` are not cached.
- A fallback exists only for a flag and a context that were evaluated before. A flag that is gone, or
  a key that the edge refuses, takes its copies out of use.
- With a cache, the processes of the application share that the edge is unreachable or asked them to
  wait, so that not every request pays the timeout.

### Tracking

The PHP SDK has no `track`, so the provider has it. Pass the context with the targeting key:

```php
$provider->track('purchase', $user, 49.9, ['currency' => 'EUR']);
```

Events are sent to the edge at the end of the request (`register_shutdown_function`). With PHP-FPM,
call `fastcgi_finish_request()` first so that the visitor does not wait. A worker that stays for many
requests (Swoole, RoadRunner, FrankenPHP worker, a queue consumer) calls `$provider->flush()` on its
own schedule, and `$provider->shutdown()` at the end. Custom fields can hold personal data; they are
not hashed. Fields beyond the limits of the edge are left out and the event is still sent.

### Exposure and usage

The provider sends no exposures: the edge records exposure and usage itself for each evaluation over
OFREP, so nothing is counted twice. An answer from the cache is not a request and not counted again
as usage. An experiment that starts while an answer is cached records that user after `cacheTtl`.

### Lifecycle

`initialize()` is optional. It checks that the edge answers and accepts the key, and throws when it
does not. The PHP SDK has no provider events, so the provider has them:

```php
use Biatec\Feature\ProviderEvent;

$provider->addHandler(ProviderEvent::Stale, fn ($event, array $details) => $log->warning($details['message']));
$provider->status(); // NOT_READY, READY, STALE or ERROR
```

There is no configuration change event and no stream: the provider learns about the edge when it asks.

### Hooks

`Biatec\Feature\Hook\LoggingHook` (Appendix A) takes a PSR-3 logger;
`Biatec\Feature\Hook\TelemetryHook` (Appendix D) takes a callable that gets the
`feature_flag.evaluation` event. Both are opt-in (`$client->addHooks(...)`).

### Your own parts

The constructor takes `Transport` (HTTP), a PSR-16 cache, `Clock`, a PSR-3 logger, `EventCollector`
and the function that registers work for the end of the request.

## What the PHP SDK cannot do

These are limits of `open-feature/sdk` 2.4.0; the conformance suite marks the scenarios as pending.

| Gap | What the provider does |
|---|---|
| No `initialize`, `shutdown`, provider events or status in the SDK | Methods of the provider |
| No tracking | `$provider->track()` |
| No domains and no transaction context | Nothing; `OpenFeatureAPIFactory` gives isolated instances |
| No `PROVIDER_FATAL` | Settings that can never work are refused by the constructor of `Options` |
| The client runs `after` hooks, not `error` hooks, for an error that a provider returns | By default the error is returned (reason `ERROR`) and `after` hooks get it; the hooks of this package handle it. With `errorHooks: true` the provider throws it inside the SDK, so that `error` hooks run; then the reason is `Error` (a constant of the SDK), the flag metadata is not in the details and the SDK logs the error |
| `finally` hooks get no evaluation details | Nothing |
| Evaluation details have setters, evaluation is not asynchronous | Nothing |

## Development

```sh
composer install
composer analyse
BIATEC_TEST_REDIS_URL=tcp://127.0.0.1:6379 composer test
(cd ../.. && node scripts/fetch-conformance.mjs) && composer conformance
bash e2e/run.sh   # against the real edge, needs Docker
```

Releases: [PUBLISHING.md](PUBLISHING.md).
