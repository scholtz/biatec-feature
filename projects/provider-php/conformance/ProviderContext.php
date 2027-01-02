<?php

declare(strict_types=1);

namespace Biatec\Feature\Conformance;

use Behat\Behat\Context\Context;
use Behat\Behat\Tester\Exception\PendingException;
use Behat\Gherkin\Node\TableNode;
use Behat\Hook\AfterScenario;
use Behat\Step\Given;
use Behat\Step\Then;
use Behat\Step\When;
use Biatec\Feature\BiatecFeatureProvider;
use Biatec\Feature\Options;
use Biatec\Feature\ProviderEvent;
use Biatec\Feature\ProviderException;
use Biatec\Feature\Tests\Support\FakeEdge;
use OpenFeature\implementation\flags\Attributes;
use OpenFeature\implementation\flags\EvaluationContext;
use OpenFeature\interfaces\flags\Client;
use OpenFeature\interfaces\flags\EvaluationDetails;
use OpenFeature\isolated\OpenFeatureAPIFactory;
use PHPUnit\Framework\Assert;
use Throwable;

/**
 * The provider conformance suite of the specification (assets/provider-tck), which is
 * experimental. The PHP SDK has no provider events and no status, so the events and the state
 * that the scenarios read are the provider's own. It has no stream: it learns of the edge when a
 * flag is evaluated, so a step that waits for an event evaluates while it waits.
 */
final class ProviderContext implements Context
{
    private static ?FakeEdge $edge = null;

    private BiatecFeatureProvider $provider;
    private Client $client;
    private string $type = 'Boolean';
    private string $key = '';
    private mixed $fallback = null;
    private ?string $targetingKey = null;
    private ?EvaluationDetails $details = null;
    /** @var array<string, int> */
    private array $events = [];
    /** @var list<Throwable> */
    private array $thrown = [];
    private float $shutdownTook = 0;

    private static function edge(): FakeEdge
    {
        self::$edge ??= new FakeEdge(Flags::canonical());
        self::$edge->start();

        return self::$edge;
    }

    #[AfterScenario]
    public function close(): void
    {
        if (isset($this->provider)) {
            $this->provider->shutdown();
        }
    }

    private function use(string $url): void
    {
        $this->provider = new BiatecFeatureProvider(new Options($url, self::edge()->key(), timeout: 2000, backoff: 1, maxBackoff: 1));
        $api = OpenFeatureAPIFactory::createAPI();
        $api->setProvider($this->provider);
        $this->client = $api->getClient('suite');
        try {
            $this->provider->initialize();
        } catch (ProviderException) {
            // The event and the state say it.
        }
    }

    #[Given('/^a stable provider$/')]
    public function aStableProvider(): void
    {
        $this->use(self::edge()->url());
    }

    #[Given('/^a unavailable provider$/')]
    public function anUnavailableProvider(): void
    {
        // A port on which nothing listens.
        $this->use('http://127.0.0.1:1');
    }

    #[Given('/^an? (ready|stale|error|change) event handler$/')]
    public function anEventHandler(string $kind): void
    {
        if ($kind === 'change') {
            throw new PendingException('no configuration change events: over OFREP nothing tells of a change');
        }
        $this->provider->addHandler(ProviderEvent::from('PROVIDER_' . strtoupper($kind)), function () use ($kind): void {
            $this->events[$kind] = ($this->events[$kind] ?? 0) + 1;
        });
    }

    private function until(callable $condition, int $milliseconds = 10_000): void
    {
        $end = microtime(true) + $milliseconds / 1000;
        while (!$condition()) {
            Assert::assertLessThan($end, microtime(true), "not within $milliseconds ms");
            usleep(5000);
            $this->client->getBooleanValue('boolean-flag', false);
        }
    }

    #[Then('/^the (ready|stale|error) event handler should have been executed(?: within (\d+)ms)?$/')]
    public function theHandlerRan(string $kind, string $milliseconds = '10000'): void
    {
        $this->until(fn (): bool => ($this->events[$kind] ?? 0) > 0, (int) $milliseconds);
    }

    #[When('/^a ready event was fired$/')]
    public function readyWasFired(): void
    {
        $this->theHandlerRan('ready');
        $this->events['ready'] = 0;
    }

    #[When('/^the connection is lost$/')]
    public function connectionLost(): void
    {
        self::edge()->stop();
    }

    #[When('/^the connection is restored$/')]
    public function connectionRestored(): void
    {
        $this->events['ready'] = 0;
        self::edge()->start();
    }

    #[Then('/^the client should be in (\w+) state$/')]
    public function theState(string $state): void
    {
        Assert::assertSame(strtoupper($state), $this->provider->status()->value);
    }

    // The rest of the configuration change scenario, which is pending at its handler.
    #[When('/^the resolved value is remembered$/')]
    #[When('/^the flag was modified$/')]
    #[Then('/^the change event handler should have been executed$/')]
    #[Then('/^the flag should be part of the event payload$/')]
    #[Then('/^the resolved details value should have changed$/')]
    public function configurationChange(): void
    {
        throw new PendingException('no configuration change events');
    }

    #[Given('/^an? (\w+)-flag with key "(.*)" and a default value "(.*)"$/')]
    public function aFlag(string $type, string $key, string $fallback): void
    {
        $this->type = ucfirst($type);
        $this->key = $key;
        $this->fallback = AppendixBContext::typed($type, $fallback);
    }

    #[Given('/^a context containing a targeting key with value "(.*)"$/')]
    public function aTargetingKey(string $value): void
    {
        $this->targetingKey = $value;
    }

    #[When('/^the flag was evaluated with details$/')]
    public function evaluated(): void
    {
        try {
            $this->details = $this->client->{"get{$this->type}Details"}(
                $this->key,
                $this->fallback,
                new EvaluationContext($this->targetingKey, new Attributes()),
            );
        } catch (Throwable $error) {
            $this->thrown[] = $error;
        }
    }

    #[Then('/^the resolved details value should be "(.*)"$/')]
    public function theValue(string $value): void
    {
        Assert::assertSame(AppendixBContext::typed($this->type, $value), $this->details?->getValue());
    }

    #[Then('/^the resolved object value should contain$/')]
    public function theObjectContains(TableNode $table): void
    {
        foreach ($table->getHash() as $row) {
            Assert::assertSame(AppendixBContext::typed($row['type'], $row['value']), $this->details?->getValue()[$row['key']], $row['key']);
        }
    }

    #[Then('/^the variant should be "(.*)"$/')]
    public function theVariant(string $variant): void
    {
        Assert::assertSame($variant, $this->details?->getVariant());
    }

    #[Then('/^the reason should be "(.*)"$/')]
    public function theReason(string $reason): void
    {
        Assert::assertSame($reason, AppendixBContext::reason($this->details?->getReason()));
    }

    #[Then('/^the error-code should be "(.*)"$/')]
    public function theErrorCode(string $code): void
    {
        Assert::assertSame($code, (string) $this->details?->getError()?->getResolutionErrorCode()->getValue());
    }

    #[Then('/^the error message should be empty$/')]
    public function noErrorMessage(): void
    {
        Assert::assertSame('', (string) $this->details?->getError()?->getResolutionErrorMessage());
    }

    #[Then('/^no exception should have been thrown$/')]
    public function noException(): void
    {
        Assert::assertSame([], $this->thrown);
    }

    #[When('/^the provider is shut down$/')]
    public function shutDown(): void
    {
        $started = microtime(true);
        try {
            $this->provider->shutdown();
        } catch (Throwable $error) {
            $this->thrown[] = $error;
        }
        $this->shutdownTook = (microtime(true) - $started) * 1000;
    }

    #[When('/^the provider is initialized again$/')]
    public function initializedAgain(): void
    {
        $this->provider->initialize();
    }

    #[Then('/^the shutdown should have completed within (\d+)ms$/')]
    public function shutdownCompleted(string $milliseconds): void
    {
        Assert::assertLessThanOrEqual((int) $milliseconds, $this->shutdownTook);
    }

    #[Then('/^the provider metadata name should not be empty$/')]
    public function theName(): void
    {
        Assert::assertNotSame('', $this->provider->getMetadata()->getName());
    }
}
