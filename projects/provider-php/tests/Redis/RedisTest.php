<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Redis;

use Biatec\Feature\BiatecFeatureProvider;
use Biatec\Feature\Options;
use Biatec\Feature\Tests\Support\FakeClock;
use Biatec\Feature\Tests\Support\FakeTransport;
use Biatec\Feature\Tests\Support\MemoryLogger;
use PHPUnit\Framework\TestCase;
use Predis\Client;
use Symfony\Component\Cache\Adapter\RedisAdapter;
use Symfony\Component\Cache\Psr16Cache;

/** The cache and the fallback copy in a real Redis. Needs BIATEC_TEST_REDIS_URL. */
final class RedisTest extends TestCase
{
    private function url(): string
    {
        $url = getenv('BIATEC_TEST_REDIS_URL');
        if ($url === false || $url === '') {
            self::markTestSkipped('BIATEC_TEST_REDIS_URL is not set');
        }

        return $url;
    }

    private static function cache(string $url, string $namespace): Psr16Cache
    {
        return new Psr16Cache(new RedisAdapter(new Client($url, ['timeout' => 1, 'read_write_timeout' => 1]), $namespace));
    }

    private function provider(FakeTransport $edge, Psr16Cache $cache, FakeClock $clock, ?MemoryLogger $logger = null): BiatecFeatureProvider
    {
        return new BiatecFeatureProvider(
            new Options('http://edge', 'server-key', cacheTtl: 60_000, fallback: true, maxAge: 3_600_000),
            $edge,
            $cache,
            $clock,
            $logger,
        );
    }

    public function testProcessesShareTheCacheAndTheCopy(): void
    {
        $url = $this->url();
        $namespace = 'test' . bin2hex(random_bytes(6));
        $clock = new FakeClock((int) (microtime(true) * 1000));
        $edge = (new FakeTransport())->will(FakeTransport::value(['n' => 1.0]), FakeTransport::down());

        $first = $this->provider($edge, self::cache($url, $namespace), $clock)->resolveObjectValue('flag', []);
        self::assertSame(['STATIC', ['n' => 1.0]], [$first->getReason(), $first->getValue()]);
        // Another process with its own connection: from the cache, and in an outage from the copy.
        $second = $this->provider($edge, self::cache($url, $namespace), $clock)->resolveObjectValue('flag', []);
        self::assertSame(['CACHED', ['n' => 1.0]], [$second->getReason(), $second->getValue()]);
        self::assertCount(1, $edge->requests);
        $clock->time += 60_000;
        $third = $this->provider($edge, self::cache($url, $namespace), $clock)->resolveObjectValue('flag', []);
        self::assertSame(['CACHED', ['n' => 1.0]], [$third->getReason(), $third->getValue()]);
        self::assertCount(2, $edge->requests);

        // The keys expire with maxAge, and hold no SDK key.
        $client = new Client($url);
        $keys = $client->keys($namespace . '*');
        self::assertNotEmpty($keys);
        $answers = 0;
        foreach ($keys as $key) {
            $stored = (string) $client->get($key);
            self::assertStringNotContainsString('server-key', $key . $stored);
            if (str_contains($stored, 'answer')) {
                $answers++;
                self::assertEqualsWithDelta(3600, $client->ttl($key), 5);
            }
        }
        self::assertSame(1, $answers);
    }

    public function testAnUnreachableRedisDoesNotStopTheProvider(): void
    {
        $this->url();
        $logger = new MemoryLogger();
        $edge = (new FakeTransport())->will(FakeTransport::value('a'));
        // Nothing listens there.
        $cache = self::cache('tcp://127.0.0.1:1', 'gone');
        $details = $this->provider($edge, $cache, new FakeClock(), $logger)->resolveStringValue('flag', 'x');

        self::assertSame(['a', null], [$details->getValue(), $details->getError()]);
    }
}
