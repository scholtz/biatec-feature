<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Unit;

use Biatec\Feature\ProviderEvent;
use Biatec\Feature\ProviderException;
use Biatec\Feature\ProviderStatus;
use Biatec\Feature\Tests\Support\FakeTransport;
use OpenFeature\implementation\flags\Attributes;
use OpenFeature\implementation\flags\EvaluationContext;
use OpenFeature\interfaces\provider\ResolutionDetails;

final class OutageTest extends TestCase
{
    private static function code(ResolutionDetails $details): ?string
    {
        $code = $details->getError()?->getResolutionErrorCode()->getValue();

        return is_string($code) ? $code : null;
    }

    private static function user(string $id, array $more = []): EvaluationContext
    {
        return new EvaluationContext($id, new Attributes($more));
    }

    public function testTheCacheAnswersWithoutTheEdgeForItsTime(): void
    {
        $this->edge->will(FakeTransport::value('a'), FakeTransport::value('b'));
        $provider = $this->provider(['cacheTtl' => 1000]);
        $first = $provider->resolveStringValue('flag', 'x', self::user('u', ['b' => 2, 'a' => 1]));
        // The same context in another order.
        $second = $provider->resolveStringValue('flag', 'x', self::user('u', ['a' => 1, 'b' => 2]));

        self::assertSame(['STATIC', 'CACHED'], [$first->getReason(), $second->getReason()]);
        self::assertSame(['a', 'a', 'on'], [$first->getValue(), $second->getValue(), $second->getVariant()]);
        self::assertCount(1, $this->edge->requests);
        self::assertSame(1, reset($this->cache->ttls));

        // Another user is asked for, and so is the same one later.
        self::assertSame('b', $provider->resolveStringValue('flag', 'x', self::user('v'))->getValue());
        $this->clock->time += 1000;
        self::assertSame('STATIC', $provider->resolveStringValue('flag', 'x', self::user('u', ['a' => 1, 'b' => 2]))->getReason());
        self::assertCount(3, $this->edge->requests);
    }

    public function testErrorsAndDisabledFlagsAreAskedForAgain(): void
    {
        $this->edge->will(
            FakeTransport::response(200, ['key' => 'flag', 'reason' => 'DISABLED']),
            FakeTransport::response(404, ['errorCode' => 'FLAG_NOT_FOUND']),
        );
        $provider = $this->provider(['cacheTtl' => 1000]);

        self::assertSame('DISABLED', $provider->resolveStringValue('flag', 'x')->getReason());
        self::assertSame('FLAG_NOT_FOUND', self::code($provider->resolveStringValue('flag', 'x')));
        self::assertSame('FLAG_NOT_FOUND', self::code($provider->resolveStringValue('flag', 'x')));
        self::assertCount(3, $this->edge->requests);
    }

    public function testAContextThatIsTooLongOrTooDeepIsNotCached(): void
    {
        $this->edge->will(FakeTransport::value('a'));
        $provider = $this->provider(['cacheTtl' => 1000]);
        $deep = [];
        for ($i = 0; $i < 33; $i++) {
            $deep = [$deep];
        }
        foreach ([['long' => str_repeat('x', 5000)], ['deep' => $deep]] as $attributes) {
            $provider->resolveStringValue('flag', 'x', self::user('u', $attributes));
            $provider->resolveStringValue('flag', 'x', self::user('u', $attributes));
        }

        self::assertCount(4, $this->edge->requests);
        self::assertSame([], $this->cache->items);
    }

    public function testTheCopyLeavesTheCacheAfterThirtyDays(): void
    {
        $this->edge->will(FakeTransport::value('a'));
        $this->provider(['fallback' => true])->resolveStringValue('flag', 'x');

        $answers = array_filter($this->cache->items, static fn (string $value): bool => str_contains($value, 'answer'));
        self::assertSame(30 * 86_400, $this->cache->ttls[array_key_first($answers)]);
    }

    public function testNothingIsKeptWithoutTheOptions(): void
    {
        $this->edge->will(FakeTransport::value('a'), FakeTransport::down());
        $provider = $this->provider();
        $provider->resolveStringValue('flag', 'x');

        self::assertSame('GENERAL', self::code($provider->resolveStringValue('flag', 'x')));
        self::assertSame(['Ready', 'Stale'], $this->events);
        self::assertSame(ProviderStatus::Stale, $provider->status());
    }

    public function testTheCopyAnswersWhileTheEdgeIsGone(): void
    {
        $this->edge->will(FakeTransport::value('a', 'TARGETING_MATCH', 'v', ['revision' => 2]), FakeTransport::down());
        $this->provider(['fallback' => true])->resolveStringValue('flag', 'x');

        // Another process, which starts during the outage.
        $this->events = [];
        $provider = $this->provider(['fallback' => true]);
        $details = $provider->resolveStringValue('flag', 'x');

        self::assertSame(['a', 'CACHED', 'v', null], [$details->getValue(), $details->getReason(), $details->getVariant(), $details->getError()]);
        self::assertSame(['revision' => 2], $details->getMetadata());
        self::assertSame(['Ready', 'Stale'], $this->events);
        // A flag or a user that nothing is known about.
        self::assertSame('GENERAL', self::code($provider->resolveStringValue('other', 'x')));
        self::assertSame('GENERAL', self::code($provider->resolveStringValue('flag', 'x', self::user('u'))));
        self::assertSame(['Ready', 'Stale'], $this->events);
    }

    public function testRequestsPauseAfterAFailureAndGrow(): void
    {
        $this->edge->will(FakeTransport::down());
        $provider = $this->provider(['backoff' => 100, 'maxBackoff' => 300], cache: false);
        $sent = function () use ($provider): int {
            $provider->resolveStringValue('flag', 'x');

            return count($this->edge->requests);
        };

        foreach ([100, 200, 300, 300] as $attempt => $pause) {
            self::assertSame($attempt + 1, $sent());
            $this->clock->time += $pause - 1;
            self::assertSame($attempt + 1, $sent(), 'asked within the pause');
            $this->clock->time += 1;
        }
        $this->edge->will(FakeTransport::value('a'));
        self::assertSame('a', $provider->resolveStringValue('flag', 'x')->getValue());
        self::assertSame(['Error:GENERAL', 'Ready'], $this->events);
        // The pause starts again at the beginning.
        $this->edge->will(FakeTransport::down());
        $sent();
        $this->clock->time += 100;
        self::assertSame(7, $sent());
    }

    public function testRetryAfterIsHonouredByEveryProcess(): void
    {
        $this->edge->will(FakeTransport::response(429, ['errorDetails' => 'too many'], '60'), FakeTransport::value('a'));
        self::assertSame('GENERAL', self::code($this->provider()->resolveStringValue('flag', 'x')));

        $this->clock->time += 59_999;
        $other = $this->provider();
        self::assertSame('GENERAL', self::code($other->resolveStringValue('flag', 'x')));
        self::assertCount(1, $this->edge->requests);
        $this->clock->time += 1;
        self::assertSame('a', $other->resolveStringValue('flag', 'x')->getValue());
    }

    public function testRetryAfterAsADateOrNonsense(): void
    {
        $date = gmdate('D, d M Y H:i:s', intdiv($this->clock->time, 1000) + 30) . ' GMT';
        $this->edge->will(FakeTransport::response(503, '', $date), FakeTransport::response(503, '', 'soon'), FakeTransport::value('a'));
        $provider = $this->provider(cache: false);
        $provider->resolveStringValue('flag', 'x');
        $this->clock->time += 29_000;
        $provider->resolveStringValue('flag', 'x');
        self::assertCount(1, $this->edge->requests);
        $this->clock->time += 1000;
        $provider->resolveStringValue('flag', 'x');
        $this->clock->time += 1000;
        self::assertSame('a', $provider->resolveStringValue('flag', 'x')->getValue());
    }

    public function testARefusedKeyUsesNothingOfBefore(): void
    {
        $options = ['fallback' => true, 'cacheTtl' => 60_000];
        $this->edge->will(FakeTransport::value('a'));
        $provider = $this->provider($options);
        $provider->resolveStringValue('flag', 'x');
        $this->clock->time += 1;

        // The key is revoked, which shows on the next request.
        $this->edge->will(FakeTransport::response(401));
        $details = $provider->resolveStringValue('other', 'x');
        self::assertSame(['x', 'FLAG_NOT_FOUND'], [$details->getValue(), self::code($details)]);
        self::assertSame(['Ready', 'Error:GENERAL'], $this->events);

        // Neither the cache nor, during an outage, the copy is used, also by another process.
        $this->edge->will(FakeTransport::down());
        $details = $this->provider($options)->resolveStringValue('flag', 'x');
        self::assertSame(['x', 'GENERAL'], [$details->getValue(), self::code($details)]);

        // The organization is unblocked.
        $this->clock->time += 1000;
        $this->edge->will(FakeTransport::value('b'));
        self::assertSame('b', $this->provider($options)->resolveStringValue('flag', 'x')->getValue());
    }

    public function testADeletedFlagDoesNotComeBack(): void
    {
        $options = ['fallback' => true];
        $this->edge->will(FakeTransport::value('a'), FakeTransport::response(404, ['errorCode' => 'FLAG_NOT_FOUND']), FakeTransport::down());
        $provider = $this->provider($options);
        $provider->resolveStringValue('flag', 'x');
        $provider->resolveStringValue('flag', 'x');

        self::assertSame('x', $provider->resolveStringValue('flag', 'x')->getValue());
    }

    public function testAnOldCopyIsNotUsed(): void
    {
        $this->edge->will(FakeTransport::value('a'), FakeTransport::down());
        $provider = $this->provider(['fallback' => true, 'maxAge' => 10_000, 'backoff' => 0]);
        $provider->resolveStringValue('flag', 'x');
        self::assertSame(10, reset($this->cache->ttls));

        $this->clock->time += 10_000;
        self::assertSame('a', $provider->resolveStringValue('flag', 'x')->getValue());
        $this->clock->time += 1;
        self::assertSame('x', $provider->resolveStringValue('flag', 'x')->getValue());
        // Nor one from the future.
        $this->clock->time -= 80_000;
        self::assertSame('x', $provider->resolveStringValue('flag', 'x')->getValue());
    }

    public function testAChangedValueOfTheCacheIsNotUsed(): void
    {
        $this->edge->will(FakeTransport::value('a'), FakeTransport::value('b'), FakeTransport::down());
        $provider = $this->provider(['fallback' => true]);
        $provider->resolveStringValue('one', 'x');
        $provider->resolveStringValue('two', 'x');
        $ids = array_keys(array_filter($this->cache->items, static fn (string $value): bool => str_contains($value, 'answer')));
        self::assertCount(2, $ids);

        // Changed without the key.
        $stored = json_decode($this->cache->items[$ids[0]], true);
        $stored['body'] = str_replace('STATIC', 'SPLIT', $stored['body']);
        self::assertNotSame(json_encode($stored), $this->cache->items[$ids[0]]);
        $this->cache->items[$ids[0]] = json_encode($stored);
        self::assertSame('x', $provider->resolveStringValue('one', 'x')->getValue());
        // Moved from another flag, and nonsense.
        foreach ([$this->cache->items[$ids[1]], 'nonsense', '{"version":1}', 17] as $value) {
            $this->cache->items[$ids[0]] = $value;
            self::assertSame('x', $provider->resolveStringValue('one', 'x')->getValue());
        }
        self::assertSame('b', $provider->resolveStringValue('two', 'x')->getValue());
        // Another key reads nothing of it.
        self::assertSame('x', $this->provider(['fallback' => true], key: 'other')->resolveStringValue('two', 'x')->getValue());
        self::assertStringNotContainsString('server-key', implode('', array_keys($this->cache->items)) . implode('', $this->cache->items));
    }

    public function testABrokenCacheDoesNotFailTheProvider(): void
    {
        $this->cache->broken = true;
        $this->edge->will(FakeTransport::value('a'), FakeTransport::response(404, ['errorCode' => 'FLAG_NOT_FOUND']), FakeTransport::down());
        $provider = $this->provider(['fallback' => true, 'cacheTtl' => 1000]);

        self::assertSame('a', $provider->resolveStringValue('flag', 'x')->getValue());
        self::assertSame('FLAG_NOT_FOUND', self::code($provider->resolveStringValue('flag', 'x')));
        self::assertSame('GENERAL', self::code($provider->resolveStringValue('flag', 'x')));
        self::assertSame('warning', $this->logger->records[0][0]);
    }

    public function testInitializeAsksTheEdgeAndReportsIt(): void
    {
        $this->edge->will(FakeTransport::response(202));
        $provider = $this->provider();
        $provider->initialize();

        self::assertSame(['Ready'], $this->events);
        self::assertSame(ProviderStatus::Ready, $provider->status());
        self::assertSame('http://edge:8080/v1/events', $this->edge->requests[0]['url']);
        self::assertSame('{"exposures":[],"metrics":[]}', $this->edge->requests[0]['body']);
    }

    public function testInitializeFails(): void
    {
        foreach ([FakeTransport::response(401), FakeTransport::down(), FakeTransport::response(500)] as $answer) {
            $this->events = [];
            $this->edge->will($answer);
            $provider = $this->provider(cache: false);
            try {
                $provider->initialize();
                self::fail('initialize returned');
            } catch (ProviderException $error) {
                self::assertSame('GENERAL', $error->getResolutionError()->getResolutionErrorCode()->getValue());
            }
            self::assertSame(['Error:GENERAL'], $this->events);
            self::assertSame(ProviderStatus::Error, $provider->status());
        }
    }

    public function testInitializeWithACopyReturnsStale(): void
    {
        $options = ['fallback' => true];
        $this->edge->will(FakeTransport::value('a'), FakeTransport::down());
        $this->provider($options)->resolveStringValue('flag', 'x');
        $this->events = [];
        $provider = $this->provider($options);
        $provider->initialize();

        self::assertSame(['Ready', 'Stale'], $this->events);
        self::assertSame(ProviderStatus::Stale, $provider->status());
    }

    public function testShutdownClosesAndInitializeOpensAgain(): void
    {
        $this->edge->will(FakeTransport::response(202), FakeTransport::value(true));
        $provider = $this->provider();
        $provider->initialize();
        $provider->shutdown();
        $provider->shutdown();

        self::assertSame(ProviderStatus::NotReady, $provider->status());
        $details = $provider->resolveBooleanValue('flag', false);
        self::assertSame(['PROVIDER_NOT_READY', 'ERROR'], [self::code($details), $details->getReason()]);
        self::assertCount(1, $this->edge->requests);

        $this->edge->will(FakeTransport::response(202), FakeTransport::value(true));
        $provider->initialize();
        self::assertTrue($provider->resolveBooleanValue('flag', false)->getValue());
    }

    public function testAHandlerIsToldTheStateAndMayFail(): void
    {
        $this->edge->will(FakeTransport::value('a'), FakeTransport::down());
        $provider = $this->provider();
        $provider->addHandler(ProviderEvent::Stale, static fn () => throw new \RuntimeException('no'));
        $provider->resolveStringValue('flag', 'x');
        $seen = [];
        $note = static function (ProviderEvent $event) use (&$seen): void {
            $seen[] = $event->name;
        };
        $provider->addHandler(ProviderEvent::Ready, $note);
        $provider->resolveStringValue('flag', 'x');
        $provider->addHandler(ProviderEvent::Stale, $note);

        self::assertSame(['Ready', 'Stale'], $seen);
        self::assertSame('warning', $this->logger->records[0][0]);
        $provider->addHandler(ProviderEvent::Error, $note);
        $gone = $this->provider(cache: false);
        $gone->resolveStringValue('flag', 'x');
        $gone->addHandler(ProviderEvent::Error, $note);
        self::assertSame(['Ready', 'Stale', 'Error'], $seen);
    }
}
