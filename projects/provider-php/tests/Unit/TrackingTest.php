<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Unit;

use Biatec\Feature\BiatecFeatureProvider;
use Biatec\Feature\Options;
use Biatec\Feature\Tests\Support\FakeTransport;
use Biatec\Feature\Tracking\EventCollector;
use Biatec\Feature\Tracking\HttpEventCollector;
use DateTimeImmutable;
use OpenFeature\implementation\flags\EvaluationContext;

final class TrackingTest extends TestCase
{
    private function collector(): HttpEventCollector
    {
        return new HttpEventCollector('http://edge:8080', 'k', $this->edge, $this->clock, $this->logger);
    }

    /** @return list<array<string, mixed>> */
    private function sent(int $request = 0): array
    {
        return json_decode($this->edge->requests[$request]['body'], true, 32, JSON_THROW_ON_ERROR)['metrics'];
    }

    public function testEventsAreSentAtTheEndOfTheRequestAndExposuresNever(): void
    {
        $this->edge->will(FakeTransport::value(true, metadata: ['experiment' => 'e']), FakeTransport::response(202));
        $provider = $this->provider();
        $user = new EvaluationContext('user-1');
        $provider->resolveBooleanValue('flag', false, $user);
        $provider->track('purchase', $user, 49.9, ['currency' => 'EUR', 'at' => new DateTimeImmutable('2027-01-02T00:00:00Z')]);
        $provider->track('view', $user);
        $provider->track('nobody', new EvaluationContext());
        $provider->track('nothing');

        self::assertCount(1, $this->edge->requests);
        self::assertCount(1, $this->atExit);
        ($this->atExit[0])();

        self::assertCount(2, $this->edge->requests);
        self::assertSame('http://edge:8080/v1/events', $this->edge->requests[1]['url']);
        self::assertSame('Bearer server-key', $this->edge->requests[1]['headers']['Authorization']);
        self::assertSame(
            '{"exposures":[],"metrics":[{"name":"purchase","targetingKey":"user-1","value":49.9,"fields":{"currency":"EUR","at":"2027-01-02T00:00:00.000Z"}},{"name":"view","targetingKey":"user-1","value":1.0}]}',
            $this->edge->requests[1]['body'],
        );
    }

    public function testShutdownDeliversAndNothingIsTrackedAfter(): void
    {
        $this->edge->will(FakeTransport::response(202));
        $provider = $this->provider();
        $provider->track('purchase', new EvaluationContext('u'));
        $provider->shutdown();
        $provider->track('late', new EvaluationContext('u'));
        $provider->flush();

        self::assertCount(1, $this->edge->requests);
    }

    public function testEventsThatTheEdgeCannotTakeAreLeftOut(): void
    {
        $this->edge->will(FakeTransport::response(202));
        $collector = $this->collector();
        foreach ([['', 'u', 1.0], [str_repeat('n', 101), 'u', 1.0], ["a\0", 'u', 1.0], ['n', '', 1.0], ['n', 'u', INF], ['n', 'u', 2e15], ["\xff", 'u', 1.0]] as [$name, $key, $value]) {
            $collector->track($name, $key, $value, []);
        }
        $collector->flush(1000);

        self::assertSame([], $this->edge->requests);
    }

    public function testCustomFieldsBeyondTheLimitsAreLeftOutAndCounted(): void
    {
        $this->edge->will(FakeTransport::response(202));
        $collector = $this->collector();
        $beyond = [
            array_combine(array_map(static fn (int $i): string => "f{$i}", range(1, 21)), range(1, 21)),
            [str_repeat('n', 101) => 1],
            ['a' => [str_repeat('n', 101) => 1]],
            ['a' => [[[[[1]]]]]],
            ['a' => str_repeat('x', 2048)],
            ['a' => "nul\0"],
            ['a' => "\xff"],
            ["a\0" => 1],
            ['a' => NAN],
            ['a' => new self('x')],
        ];
        foreach ($beyond as $fields) {
            $collector->track('n', 'u', 1, $fields);
        }
        $collector->track('n', 'u', 1, ['ok' => [[[[1]]]], 'empty' => new \stdClass(), 'nothing' => null]);
        $collector->flush(1000);

        self::assertSame(count($beyond), $collector->droppedFields());
        $sent = $this->sent();
        self::assertCount(count($beyond) + 1, $sent);
        self::assertSame([], array_filter(array_slice($sent, 0, -1), static fn (array $m): bool => isset($m['fields'])));
        self::assertStringContainsString('"fields":{"ok":[[[[1]]]],"empty":{},"nothing":null}', $this->edge->requests[0]['body']);
    }

    public function testBatchesRetriesAndRefusals(): void
    {
        $collector = $this->collector();
        for ($i = 0; $i < 10_005; $i++) {
            $collector->track("m{$i}", 'u', 1, []);
        }
        self::assertSame(10_000, $collector->queued());

        foreach ([FakeTransport::down(), FakeTransport::response(429), FakeTransport::response(503)] as $answer) {
            $this->edge->will($answer);
            $collector->flush(1000);
            self::assertSame(10_000, $collector->queued());
        }
        $this->edge->requests = [];
        $this->edge->will(FakeTransport::response(400), FakeTransport::response(202));
        $collector->flush(1000);
        self::assertSame(0, $collector->queued());
        self::assertCount(10, $this->edge->requests);
        self::assertCount(1000, $this->sent());
        self::assertSame('m1000', $this->sent(1)[0]['name']);
    }

    public function testRequestsAreSmallAndTheTimeIsLimited(): void
    {
        $collector = $this->collector();
        $fields = ['a' => str_repeat('x', 2000)];
        for ($i = 0; $i < 300; $i++) {
            $collector->track('m', 'u', 1, $fields);
        }
        // Each request takes a second.
        $this->edge->will(function () {
            $this->clock->time += 1000;

            return FakeTransport::response(202);
        });
        $collector->flush(1500);

        self::assertCount(2, $this->edge->requests);
        self::assertLessThanOrEqual(200_100, strlen($this->edge->requests[0]['body']));
        self::assertSame([1500, 500], array_column($this->edge->requests, 'timeout'));
        self::assertGreaterThan(0, $collector->queued());
    }

    public function testTheCollectorCanBeReplacedAndMayFail(): void
    {
        $collector = new class () implements EventCollector {
            public function track(string $name, string $targetingKey, float $value, array $fields): void
            {
            }

            public function flush(int $timeout): void
            {
                throw new \RuntimeException('no');
            }
        };
        $provider = new BiatecFeatureProvider(new Options('http://e', 'k'), $this->edge, logger: $this->logger, events: $collector);
        $provider->flush();
        $provider->setLogger($this->logger);

        self::assertSame('warning', $this->logger->records[0][0]);
    }
}
