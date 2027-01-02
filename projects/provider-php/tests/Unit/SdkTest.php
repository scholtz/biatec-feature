<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Unit;

use Biatec\Feature\Hook\LoggingHook;
use Biatec\Feature\Hook\TelemetryHook;
use Biatec\Feature\Tests\Support\FakeTransport;
use Biatec\Feature\Tests\Support\MemoryLogger;
use OpenFeature\implementation\flags\Attributes;
use OpenFeature\implementation\flags\EvaluationContext;
use OpenFeature\implementation\multiprovider\MultiProvider;
use OpenFeature\implementation\provider\ResolutionDetailsBuilder;
use OpenFeature\implementation\provider\ResolutionError;
use OpenFeature\interfaces\hooks\Hook;
use OpenFeature\interfaces\hooks\HookContext;
use OpenFeature\interfaces\hooks\HookHints;
use OpenFeature\interfaces\provider\ErrorCode;
use OpenFeature\interfaces\provider\ResolutionDetails;
use OpenFeature\isolated\OpenFeatureAPIFactory;
use Throwable;

/** The provider through the SDK, and what the SDK of PHP lacks. */
final class SdkTest extends TestCase
{
    /** @var list<string> */
    private array $stages = [];

    private function recorder(): Hook
    {
        return new class ($this->stages) implements Hook {
            /** @param list<string> $stages */
            public function __construct(private array &$stages)
            {
            }

            public function before(HookContext $context, HookHints $hints): ?\OpenFeature\interfaces\flags\EvaluationContext
            {
                $this->stages[] = 'before';

                return null;
            }

            public function after(HookContext $context, ResolutionDetails $details, HookHints $hints): void
            {
                $this->stages[] = 'after';
            }

            public function error(HookContext $context, Throwable $error, HookHints $hints): void
            {
                $this->stages[] = 'error';
            }

            public function finally(HookContext $context, HookHints $hints): void
            {
                $this->stages[] = 'finally';
            }

            public function supportsFlagValueType(string $flagValueType): bool
            {
                return true;
            }
        };
    }

    public function testEveryTypeThroughTheClient(): void
    {
        $this->edge->will(
            FakeTransport::value(true),
            FakeTransport::value('s'),
            FakeTransport::value(10.0),
            FakeTransport::value(10),
            FakeTransport::value(['a' => 1]),
        );
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($this->provider());
        $client = $api->getClient();

        self::assertTrue($client->getBooleanValue('f', false));
        self::assertSame('s', $client->getStringValue('f', 'x'));
        self::assertSame(10, $client->getIntegerValue('f', 1));
        self::assertSame(10.0, $client->getFloatValue('f', 1.0));
        self::assertSame(['a' => 1], $client->getObjectValue('f', []));
    }

    public function testTheContextOfAllLevelsReachesTheEdge(): void
    {
        $this->edge->will(FakeTransport::value(true));
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($this->provider());
        $api->setEvaluationContext(new EvaluationContext('user', new Attributes(['api' => 1, 'shared' => 'api'])));
        $client = $api->getClient();
        $client->setEvaluationContext(new EvaluationContext(null, new Attributes(['client' => 2, 'shared' => 'client'])));
        $client->getBooleanValue('f', false, new EvaluationContext(null, new Attributes(['shared' => 'call'])));

        $sent = json_decode($this->edge->requests[0]['body'], true)['context'];
        self::assertEquals(['api' => 1, 'client' => 2, 'shared' => 'call', 'targetingKey' => 'user'], $sent);
    }

    public function testAnErrorRunsTheErrorHooksThroughTheClient(): void
    {
        $this->edge->will(FakeTransport::response(404, ['errorCode' => 'FLAG_NOT_FOUND']));
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($this->provider(['errorHooks' => true]));
        $client = $api->getClient();
        $client->addHooks($this->recorder());
        $details = $client->getStringDetails('f', 'x');

        self::assertSame(['before', 'error', 'finally'], $this->stages);
        self::assertSame('x', $details->getValue());
        self::assertSame('FLAG_NOT_FOUND', $details->getError()?->getResolutionErrorCode()->getValue());
        // A fault of the SDK 2.4.0: its reason of an error is `Error`, not `ERROR`.
        self::assertSame('Error', $details->getReason());
    }

    public function testByDefaultAnErrorIsReturnedAsTheProviderGivesIt(): void
    {
        $this->edge->will(FakeTransport::response(404, ['errorCode' => 'FLAG_NOT_FOUND']));
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($this->provider());
        $client = $api->getClient();
        $client->addHooks($this->recorder());
        $details = $client->getStringDetails('f', 'x');

        self::assertSame(['before', 'after', 'finally'], $this->stages);
        self::assertSame(['x', 'ERROR'], [$details->getValue(), $details->getReason()]);
        self::assertSame('FLAG_NOT_FOUND', $details->getError()?->getResolutionErrorCode()->getValue());
    }

    /** The gap that the option `errorHooks` closes: without it a returned error runs `after`. */
    public function testTheSdkRunsNoErrorHookForAReturnedError(): void
    {
        $provider = new class () extends \OpenFeature\implementation\provider\NoOpProvider {
            public function resolveStringValue(string $flagKey, string $defaultValue, ?\OpenFeature\interfaces\flags\EvaluationContext $context = null): ResolutionDetails
            {
                return (new ResolutionDetailsBuilder())->withValue($defaultValue)
                    ->withError(new ResolutionError(ErrorCode::GENERAL(), 'no'))->build();
            }
        };
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($provider);
        $client = $api->getClient();
        $client->addHooks($this->recorder());
        $client->getStringValue('f', 'x');

        self::assertSame(['before', 'after', 'finally'], $this->stages);
    }

    /** What the SDK does not have, so that the README and the matrix are right about it. */
    public function testTheGapsOfTheSdk(): void
    {
        $api = OpenFeatureAPIFactory::createAPI();
        foreach (['track', 'setTransactionContextPropagator', 'addHandler', 'shutdown', 'getProviderStatus'] as $method) {
            self::assertFalse(method_exists($api, $method), $method);
            self::assertFalse(method_exists($api->getClient(), $method), $method);
        }
        foreach (['PROVIDER_FATAL'] as $code) {
            self::assertFalse(ErrorCode::isValid($code), $code);
        }
    }

    public function testInsideTheMultiProvider(): void
    {
        $this->edge->will(FakeTransport::value('a'));
        $multi = new MultiProvider([['name' => 'biatec', 'provider' => $this->provider()]]);
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($multi);

        self::assertSame('a', $api->getClient()->getStringValue('f', 'x'));
    }

    public function testTheLoggingHook(): void
    {
        $this->edge->will(FakeTransport::value('a'), FakeTransport::response(404, ['errorCode' => 'FLAG_NOT_FOUND', 'errorDetails' => 'none']));
        $log = new MemoryLogger();
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($this->provider());
        $client = $api->getClient('shop');
        $client->addHooks(new LoggingHook($log));
        $client->getStringValue('f', 'x', new EvaluationContext('secret'));
        $client->getStringValue('g', 'x');
        $client->addHooks(new LoggingHook($log, true));
        $client->getStringValue('g', 'x', new EvaluationContext('secret'));

        $records = array_map(static fn (array $r): array => [$r[0], json_decode($r[1], true)], $log->records);
        self::assertSame(['debug', 'debug', 'debug', 'error'], array_column(array_slice($records, 0, 4), 0));
        self::assertSame(
            ['stage' => 'after', 'domain' => 'shop', 'provider_name' => 'Biatec Feature', 'flag_key' => 'f', 'default_value' => 'x', 'reason' => 'STATIC', 'variant' => 'on', 'value' => 'a'],
            $records[1][1],
        );
        self::assertSame(['FLAG_NOT_FOUND', 'none'], [$records[3][1]['error_code'], $records[3][1]['error_message']]);
        self::assertStringNotContainsString('secret', $log->records[0][1] . $log->records[1][1]);
        self::assertStringContainsString('"targetingKey":"secret"', implode('', array_column($log->records, 1)));
        // A context that cannot be written changes nothing.
        $client->getStringValue('g', 'x', new EvaluationContext(null, new Attributes(['bad' => NAN])));
    }

    public function testTheTelemetryHook(): void
    {
        $this->edge->will(
            FakeTransport::value('a', metadata: ['flagSetId' => 'shop', 'version' => '3']),
            FakeTransport::response(404, ['errorCode' => 'FLAG_NOT_FOUND', 'errorDetails' => 'none']),
        );
        $events = [];
        $emit = static function (string $name, array $attributes) use (&$events): void {
            $events[] = [$name, $attributes];
        };
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($this->provider());
        $client = $api->getClient();
        $client->addHooks(new TelemetryHook($emit));
        $client->getStringValue('f', 'x', new EvaluationContext('u'));
        $client->getStringValue('g', 'x');

        self::assertCount(2, $events);
        self::assertSame(TelemetryHook::EVENT, $events[0][0]);
        self::assertEquals([
            'feature_flag.key' => 'f', 'feature_flag.provider.name' => 'Biatec Feature', 'feature_flag.context.id' => 'u',
            'feature_flag.set.id' => 'shop', 'feature_flag.version' => '3', 'feature_flag.result.reason' => 'static',
            'feature_flag.result.variant' => 'on', 'feature_flag.result.value' => 'a',
        ], $events[0][1]);
        self::assertEquals([
            'feature_flag.key' => 'g', 'feature_flag.provider.name' => 'Biatec Feature', 'feature_flag.result.reason' => 'error',
            'feature_flag.result.value' => 'x', 'error.type' => 'flag_not_found', 'error.message' => 'none',
        ], $events[1][1]);

        $events = [];
        $client->setHooks([new TelemetryHook($emit, excludeValue: true, excludeContextId: true)]);
        $client->getStringValue('g', 'x', new EvaluationContext('u'));
        self::assertArrayNotHasKey('feature_flag.result.value', $events[0][1]);
        self::assertArrayNotHasKey('feature_flag.context.id', $events[0][1]);
        // A sink that fails changes nothing.
        $client->setHooks([new TelemetryHook(static fn () => throw new \RuntimeException('no'))]);
        self::assertSame('x', $client->getStringValue('g', 'x'));
    }
}
