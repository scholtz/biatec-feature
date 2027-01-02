<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\E2e;

use Biatec\Feature\BiatecFeatureProvider;
use Biatec\Feature\Clock;
use Biatec\Feature\Http\CurlTransport;
use Biatec\Feature\Http\Response;
use Biatec\Feature\Http\Transport;
use Biatec\Feature\Options;
use Biatec\Feature\ProviderStatus;
use Biatec\Feature\SystemClock;
use Biatec\Feature\Tests\Support\ArrayCache;
use OpenFeature\implementation\flags\Attributes;
use OpenFeature\implementation\flags\EvaluationContext;
use OpenFeature\isolated\OpenFeatureAPIFactory;
use PHPUnit\Framework\TestCase;
use RuntimeException;

/** Against the real control plane and edge, started by e2e/run.sh. */
final class EdgeTest extends TestCase
{
    private string $cookie = '';

    private static function env(string $name): string
    {
        return (string) getenv($name);
    }

    /** A request of the control plane. */
    private function api(string $method, string $path, ?array $body = null): array
    {
        $headers = ['Content-Type: application/json', 'X-Biatec-Client: e2e'];
        if ($this->cookie !== '') {
            $headers[] = 'Cookie: ' . $this->cookie;
        }
        $handle = curl_init(self::env('BIATEC_TEST_GUI') . '/api/v1' . $path);
        curl_setopt_array($handle, [
            CURLOPT_CUSTOMREQUEST => $method,
            CURLOPT_HTTPHEADER => $headers,
            CURLOPT_RETURNTRANSFER => true,
            CURLOPT_TIMEOUT => 30,
            CURLOPT_HEADERFUNCTION => function ($handle, string $line): int {
                if (preg_match('/^set-cookie:\s*([^;]+)/i', $line, $found)) {
                    $this->cookie = $found[1];
                }

                return strlen($line);
            },
        ] + ($body === null ? [] : [CURLOPT_POSTFIELDS => json_encode($body)]));
        $text = (string) curl_exec($handle);
        $status = curl_getinfo($handle, CURLINFO_RESPONSE_CODE);
        if ($status >= 300 || $status === 0) {
            throw new RuntimeException("$method $path: $status $text");
        }

        return $text === '' ? [] : (array) json_decode($text, true);
    }

    private function until(string $what, callable $check, int $seconds = 60): mixed
    {
        $end = microtime(true) + $seconds;
        while (microtime(true) < $end) {
            $result = $check();
            if ($result) {
                return $result;
            }
            usleep(200_000);
        }
        self::fail("timeout: $what");
    }

    private function configure(string $project, string $flag, array $config): void
    {
        $path = "/projects/$project/flags/$flag";
        $version = $this->api('GET', $path)['environments']['development']['version'];
        $this->api('PUT', "$path/environments/development?version=$version", $config);
    }

    public function testFlagsExperimentsUsageAndOutage(): void
    {
        if (self::env('BIATEC_TEST_GUI') === '') {
            self::markTestSkipped('run e2e/run.sh');
        }
        $this->api('POST', '/auth/login', ['username' => 'admin', 'password' => self::env('BIATEC_TEST_PASSWORD'), 'method' => 'local']);
        $project = 'php' . bin2hex(random_bytes(4));
        $this->api('POST', '/projects', ['key' => $project, 'name' => $project]);
        $this->api('POST', "/projects/$project/flags", ['key' => 'button', 'type' => 'boolean']);
        $this->configure($project, 'button', [
            'enabled' => true,
            'fallthrough' => ['split' => [['variant' => 'on', 'weight' => 50_000], ['variant' => 'off', 'weight' => 50_000]]],
        ]);
        $this->api('POST', "/projects/$project/flags", ['key' => 'plain', 'type' => 'boolean']);
        $key = $this->api('POST', "/projects/$project/sdk-keys", ['environment' => 'development', 'kind' => 'server', 'name' => 'e2e'])['key'];
        $this->api('POST', "/projects/$project/experiments", [
            'key' => 'button', 'name' => 'Button', 'environment' => 'development', 'flag' => 'button', 'control_variant' => 'off',
            'metrics' => [['event' => 'click', 'kind' => 'conversion']],
        ]);
        $this->api('POST', "/projects/$project/experiments/button/start");

        $cache = new ArrayCache();
        $options = new Options(self::env('BIATEC_TEST_OFREP'), $key, cacheTtl: 600_000, fallback: true, backoff: 0, maxBackoff: 0);
        $provider = new BiatecFeatureProvider($options, cache: $cache);
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($provider);
        $client = $api->getClient();

        $this->until('the experiment is at the edge', function () use ($options): bool {
            $probe = new BiatecFeatureProvider($options);

            return ($probe->resolveBooleanValue('button', false, new EvaluationContext('probe'))->getMetadata()['experiment'] ?? null) === 'button';
        });
        $provider->initialize();

        $clicks = ['on' => 0, 'off' => 0];
        for ($i = 0; $i < 100; $i++) {
            $person = new EvaluationContext("person-$i@example.com", new Attributes(['plan' => 'pro']));
            $first = $client->getBooleanDetails('button', false, $person);
            self::assertNull($first->getError());
            self::assertSame('SPLIT', $first->getReason());
            $second = $client->getBooleanDetails('button', false, $person);
            self::assertSame(['CACHED', $first->getValue()], [$second->getReason(), $second->getValue()]);
            if ($i % 10 < ($first->getValue() ? 6 : 2)) {
                $provider->track('click', $person, fields: ['page' => 'home']);
                $clicks[$first->getValue() ? 'on' : 'off']++;
            }
        }
        $provider->flush();

        // 100 people and the probe, each counted once: the edge records the exposure, the provider does not.
        $results = $this->until('results', function () use ($project, $clicks): array|false {
            $result = $this->api('GET', "/projects/$project/experiments/button/results");
            foreach ($result['metrics'][0]['variants'] ?? [] as $variant) {
                if ((int) round($variant['mean'] * ($result['units'][$variant['variant']] ?? 0)) !== $clicks[$variant['variant']]) {
                    return false;
                }
            }

            return array_sum($result['units'] ?? []) >= 101 ? $result : false;
        });
        self::assertSame(101, array_sum($results['units']));
        self::assertSame(0, $results['excluded_units']);

        // Reasons and errors of the real edge.
        $off = $client->getBooleanDetails('plain', true);
        self::assertSame([true, 'DISABLED', null], [$off->getValue(), $off->getReason(), $off->getError()]);
        $this->configure($project, 'plain', ['enabled' => true, 'fallthrough' => ['variant' => 'on']]);
        $this->until('the change is at the edge', static fn (): bool => $client->getBooleanValue('plain', false, new EvaluationContext('x' . microtime(true))));
        self::assertSame('STATIC', $client->getBooleanDetails('plain', false)->getReason());
        self::assertSame('FLAG_NOT_FOUND', $client->getBooleanDetails('missing', false)->getError()?->getResolutionErrorCode()->getValue());
        self::assertSame('TYPE_MISMATCH', $client->getStringDetails('plain', 'x')->getError()?->getResolutionErrorCode()->getValue());

        // The edge cannot be reached: a new process answers with what the edge said before.
        $down = new class () implements Transport {
            public function post(string $url, array $headers, string $body, int $timeout): Response
            {
                // Nothing listens there.
                return (new CurlTransport())->post('http://127.0.0.1:1', $headers, $body, $timeout);
            }
        };
        $offline = new BiatecFeatureProvider($options, $down, $cache, new class () implements Clock {
            // After the time of the evaluation cache.
            public function now(): int
            {
                return (new SystemClock())->now() + 3_600_000;
            }
        });
        $person = new EvaluationContext('person-1@example.com', new Attributes(['plan' => 'pro']));
        $copy = $offline->resolveBooleanValue('button', false, $person);
        self::assertSame(['CACHED', null], [$copy->getReason(), $copy->getError()]);
        self::assertSame(ProviderStatus::Stale, $offline->status());

        // A key that is not valid.
        $refused = new BiatecFeatureProvider(new Options(self::env('BIATEC_TEST_OFREP'), 'not-a-key'));
        self::assertSame('FLAG_NOT_FOUND', $refused->resolveBooleanValue('plain', false)->getError()?->getResolutionErrorCode()->getValue());
    }
}
