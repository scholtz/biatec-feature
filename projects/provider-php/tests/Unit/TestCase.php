<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Unit;

use Biatec\Feature\BiatecFeatureProvider;
use Biatec\Feature\Options;
use Biatec\Feature\ProviderEvent;
use Biatec\Feature\Tests\Support\ArrayCache;
use Biatec\Feature\Tests\Support\FakeClock;
use Biatec\Feature\Tests\Support\FakeTransport;
use Biatec\Feature\Tests\Support\MemoryLogger;

abstract class TestCase extends \PHPUnit\Framework\TestCase
{
    protected FakeTransport $edge;
    protected FakeClock $clock;
    protected ArrayCache $cache;
    protected MemoryLogger $logger;
    /** @var list<string> */
    protected array $events = [];
    /** @var list<callable> */
    protected array $atExit = [];

    protected function setUp(): void
    {
        $this->edge = new FakeTransport();
        $this->clock = new FakeClock();
        $this->cache = new ArrayCache();
        $this->logger = new MemoryLogger();
        $this->events = [];
        $this->atExit = [];
    }

    /** @param array<string, mixed> $options */
    protected function provider(array $options = [], bool $cache = true, string $key = 'server-key'): BiatecFeatureProvider
    {
        $provider = new BiatecFeatureProvider(
            new Options(...(['url' => 'http://edge:8080/', 'key' => $key] + $options)),
            $this->edge,
            $cache ? $this->cache : null,
            $this->clock,
            $this->logger,
            atExit: function (callable $run): void {
                $this->atExit[] = $run;
            },
        );
        foreach (ProviderEvent::cases() as $event) {
            $provider->addHandler($event, function (ProviderEvent $happened, array $details): void {
                $this->events[] = $happened->name . ($details['errorCode'] === null ? '' : ':' . $details['errorCode']);
            });
        }

        return $provider;
    }
}
