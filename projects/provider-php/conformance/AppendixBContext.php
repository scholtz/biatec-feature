<?php

declare(strict_types=1);

namespace Biatec\Feature\Conformance;

use Behat\Behat\Context\Context;
use Behat\Behat\Tester\Exception\PendingException;
use Behat\Gherkin\Node\TableNode;
use Behat\Hook\AfterScenario;
use Behat\Hook\BeforeScenario;
use Behat\Step\Given;
use Behat\Step\Then;
use Behat\Step\When;
use Biatec\Feature\BiatecFeatureProvider;
use Biatec\Feature\Options;
use Biatec\Feature\Tests\Support\ArrayCache;
use Biatec\Feature\Tests\Support\FakeEdge;
use OpenFeature\implementation\flags\Attributes;
use OpenFeature\implementation\flags\EvaluationContext;
use OpenFeature\implementation\flags\EvaluationOptions;
use OpenFeature\interfaces\flags\API;
use OpenFeature\interfaces\flags\Client;
use OpenFeature\interfaces\flags\EvaluationDetails;
use OpenFeature\isolated\OpenFeatureAPIFactory;
use PHPUnit\Framework\Assert;

/**
 * The Gherkin suites of Appendix B of the OpenFeature specification, through the PHP SDK and the
 * Biatec provider. A scenario that the SDK of PHP cannot run is pending, with the reason; the
 * runner checks how many there are.
 */
final class AppendixBContext implements Context
{
    private const METHODS = ['Boolean' => 'getBooleanDetails', 'String' => 'getStringDetails', 'Integer' => 'getIntegerDetails', 'Float' => 'getFloatDetails', 'Object' => 'getObjectDetails'];
    private const VALUES = ['boolean' => 'Boolean', 'string' => 'String', 'integer' => 'Integer', 'float' => 'Float'];

    private static ?FakeEdge $edge = null;

    private API $api;
    private Client $client;
    private BiatecFeatureProvider $provider;
    private bool $cache = false;
    private bool $errorHooks = false;
    private string $type = 'Boolean';
    private string $key = '';
    private mixed $fallback = null;
    private mixed $value = null;
    private ?EvaluationDetails $details = null;
    /** @var array<string, mixed> */
    private array $context = [];
    private ?string $targetingKey = null;
    /** @var array<string, array<string, string>> */
    private array $levels = [];
    /** @var list<string> */
    private array $precedence = [];
    /** @var list<string> */
    private array $order = [];
    private ?RecordingHook $hook = null;
    private ?EvaluationOptions $options = null;
    /** @var array<string, mixed> */
    private array $original = [];

    public static function edge(): FakeEdge
    {
        if (self::$edge === null) {
            self::$edge = new FakeEdge(Flags::appendixB());
            self::$edge->start();
        }

        return self::$edge;
    }

    #[BeforeScenario]
    public function reset(): void
    {
        $this->api = OpenFeatureAPIFactory::createAPI();
        self::edge()->clearRequests();
    }

    #[AfterScenario]
    public function close(): void
    {
        if (isset($this->provider)) {
            $this->provider->shutdown();
        }
    }

    // The cache is an option, off by default: only the scenarios that ask for CACHED have it.
    #[BeforeScenario('@reason-codes-cached')]
    public function withCache(): void
    {
        $this->cache = true;
    }

    // The hooks scenarios ask for the `error` stage, which is an option with the PHP SDK.
    #[BeforeScenario('@hooks')]
    public function withErrorHooks(): void
    {
        $this->errorHooks = true;
    }

    private function use(Options $options): void
    {
        $this->provider = new BiatecFeatureProvider($options, cache: $this->cache ? new ArrayCache() : null);
        $this->api->setProvider($this->provider);
        $this->client = $this->api->getClient('suite');
    }

    private function options(?string $url = null, ?string $key = null): Options
    {
        return new Options($url ?? self::edge()->url(), $key ?? self::edge()->key(), cacheTtl: $this->cache ? 60_000 : 0, errorHooks: $this->errorHooks);
    }

    // ---- providers and their states

    #[Given('/^a stable provider(?: with retrievable context is registered)?$/')]
    public function aStableProvider(): void
    {
        $this->use($this->options());
        $this->provider->initialize();
    }

    #[Given('/^a not ready provider$/')]
    public function aNotReadyProvider(): void
    {
        $this->use($this->options());
        // A provider for PHP answers without `initialize`; after `shutdown` it is not ready.
        $this->provider->shutdown();
    }

    #[Given('/^a (error|stale) provider$/')]
    public function aFailingProvider(string $state): void
    {
        throw new PendingException("the PHP SDK has no provider status ($state); the provider's own is tested by the unit tests");
    }

    #[Given('/^a fatal provider$/')]
    public function aFatalProvider(): void
    {
        throw new PendingException('the PHP SDK has no PROVIDER_FATAL; settings that cannot work are refused by the constructor');
    }

    #[Then('/^the provider status should be "(.*)"$/')]
    public function theProviderStatus(string $status): void
    {
        throw new PendingException('the PHP SDK has no provider status');
    }

    // ---- typed flags, detailed evaluation

    public static function typed(string $type, string $text): mixed
    {
        $plain = str_replace('\\"', '"', $text);

        return match (ucfirst($type)) {
            'Boolean' => $plain === 'true',
            'Integer' => (int) $plain,
            'Float' => (float) $plain,
            'Object' => json_decode($plain, true, 16, JSON_THROW_ON_ERROR),
            default => $plain,
        };
    }

    #[Given('/^an? (\w+)-flag with key "(.*)" and a fallback value "(.*)"$/')]
    public function aFlag(string $type, string $key, string $fallback): void
    {
        $this->type = ucfirst($type);
        $this->key = $key;
        $this->fallback = self::typed($type, $fallback);
    }

    #[Given('/^a context containing a key "(.*)", with type "(.*)" and with value "(.*)"$/')]
    public function aContextValue(string $key, string $type, string $value): void
    {
        $this->context[$key] = self::typed($type, $value);
    }

    #[Given('/^a context containing a key "(.*)" with null value$/')]
    public function aNullContextValue(string $key): void
    {
        $this->context[$key] = null;
    }

    #[Given('/^an evaluation context with modifiable data$/')]
    public function modifiableContext(): void
    {
        $this->context = ['email' => 'someone@example.com', 'nested' => ['a' => 1]];
        $this->original = $this->context;
    }

    private function invocation(): EvaluationContext
    {
        return new EvaluationContext($this->targetingKey, new Attributes($this->context));
    }

    private function evaluate(?EvaluationOptions $options = null): void
    {
        $this->details = $this->client->{self::METHODS[$this->type]}($this->key, $this->fallback, $this->invocation(), $options);
    }

    #[When('/^the flag was evaluated with details$/')]
    public function evaluated(): void
    {
        $this->evaluate($this->options);
    }

    #[When('/^the flag was evaluated with details asynchronously$/')]
    public function evaluatedAsynchronously(): void
    {
        throw new PendingException('PHP has no asynchronous evaluation (1.4.12)');
    }

    #[Then('/^the evaluation should complete without blocking$/')]
    public function completesWithoutBlocking(): void
    {
        throw new PendingException('PHP has no asynchronous evaluation (1.4.12)');
    }

    #[Then('/^the resolved details value should be "(.*)"$/')]
    public function theValueShouldBe(string $value): void
    {
        $expected = self::typed($this->type, $value);
        $this->type === 'Object'
            ? Assert::assertEquals($expected, $this->details?->getValue())
            : Assert::assertSame($expected, $this->details?->getValue());
    }

    #[Then('/^the reason should be "(.*)"$/')]
    public function theReasonShouldBe(string $reason): void
    {
        Assert::assertSame($reason, $this->details?->getReason());
    }

    #[Then('/^the error-code should be "(.*)"$/')]
    public function theErrorCodeShouldBe(string $code): void
    {
        Assert::assertSame($code, (string) $this->details?->getError()?->getResolutionErrorCode()->getValue());
    }

    #[Then('/^the variant should be "([^"]*)"$/')]
    public function theVariantShouldBe(string $variant): void
    {
        Assert::assertSame($variant, $this->details?->getVariant());
    }

    #[Then('/^the flag key should be "(.*)"$/')]
    public function theFlagKeyShouldBe(string $key): void
    {
        Assert::assertSame($key, $this->details?->getFlagKey());
    }

    #[Then('/^the resolved metadata is empty$/')]
    public function theMetadataIsEmpty(): void
    {
        throw new PendingException('the edge adds the revision of the flags to the metadata of every flag');
    }

    #[Then('/^the resolved metadata should contain$/')]
    public function theMetadataContains(TableNode $table): void
    {
        foreach ($table->getHash() as $row) {
            Assert::assertSame(self::typed($row['metadata_type'], $row['value']), $this->details?->getMetadata()[$row['key']], $row['key']);
        }
    }

    #[Then('/^the original evaluation context should remain unmodified$/')]
    public function theContextIsUnmodified(): void
    {
        Assert::assertSame($this->original, $this->context);
    }

    #[Then('/^the evaluation details should be immutable$/')]
    public function theDetailsAreImmutable(): void
    {
        throw new PendingException('the evaluation details of the PHP SDK have setters');
    }

    // ---- hooks

    #[Given('/^evaluation options containing specific hooks$/')]
    public function optionsWithHooks(): void
    {
        $this->options = new EvaluationOptions([new RecordingHook($this->order, 'first'), new RecordingHook($this->order, 'second')]);
    }

    #[When('/^the flag was evaluated with details using the evaluation options$/')]
    public function evaluatedWithOptions(): void
    {
        $this->evaluate($this->options);
    }

    #[Then('/^the specified hooks should execute during evaluation$/')]
    public function theHooksExecute(): void
    {
        Assert::assertContains('first:before', $this->order);
        Assert::assertContains('second:before', $this->order);
    }

    #[Then('/^the hook order should be maintained$/')]
    public function theHookOrder(): void
    {
        Assert::assertSame(['first:before', 'second:before', 'second:after', 'first:after', 'second:finally', 'first:finally'], $this->order);
    }

    #[Given('/^a client with added hook$/')]
    public function aClientWithHook(): void
    {
        $this->hook = new RecordingHook($this->order, 'hook');
        $this->client->addHooks($this->hook);
    }

    #[Then('/^the "(before|after|error|finally)" hook should have been executed$/')]
    public function theHookRan(string $stage): void
    {
        Assert::assertContains("hook:$stage", $this->order);
    }

    #[Then('/^the "(.*)" hooks should be called with evaluation details$/')]
    public function theHooksGotDetails(string $stages, TableNode $table): void
    {
        throw new PendingException('the finally hook of the PHP SDK gets no evaluation details (4.3.8)');
    }

    // ---- the deprecated evaluation.feature

    #[When('/^an? (boolean|string|integer|float) flag with key "(.*)" is evaluated with default value "?(.*?)"?$/')]
    public function legacyValue(string $kind, string $key, string $fallback): void
    {
        $type = self::VALUES[$kind];
        $this->value = $this->client->{"get{$type}Value"}($key, self::typed($type, $fallback));
    }

    #[Then('/^the resolved (boolean|string|integer|float) value should be "?(.*?)"?$/')]
    public function legacyValueIs(string $kind, string $value): void
    {
        Assert::assertSame(self::typed(self::VALUES[$kind], $value), $this->value);
    }

    // The provider interface of PHP takes an array as the default of a structure, never null.
    #[When('/^an object flag with key "(.*)" is evaluated with a null default value$/')]
    public function legacyObject(string $key): void
    {
        $this->value = $this->client->getObjectValue($key, []);
    }

    #[Then('/^the resolved object value should be contain fields "(\w+)", "(\w+)", and "(\w+)", with values "(.*)", "(.*)" and (\d+), respectively$/')]
    public function legacyFields(string $a, string $b, string $c, string $show, string $title, string $page): void
    {
        Assert::assertEquals([$a => $show === 'true', $b => $title, $c => (int) $page], $this->value);
    }

    #[When('/^an? (boolean|string|integer|float) flag with key "(.*)" is evaluated with details and default value "?(.*?)"?$/')]
    public function legacyDetails(string $kind, string $key, string $fallback): void
    {
        $type = self::VALUES[$kind];
        $this->details = $this->client->{"get{$type}Details"}($key, self::typed($type, $fallback));
    }

    #[Then('/^the resolved (boolean|string|integer|float) details value should be "?(.*?)"?, the variant should be "(.*)", and the reason should be "(.*)"$/')]
    public function legacyDetailsAre(string $kind, string $value, string $variant, string $reason): void
    {
        Assert::assertSame(
            [self::typed(self::VALUES[$kind], $value), $variant, $reason],
            [$this->details?->getValue(), $this->details?->getVariant(), $this->details?->getReason()],
        );
    }

    #[When('/^an object flag with key "(.*)" is evaluated with details and a null default value$/')]
    public function legacyObjectDetails(string $key): void
    {
        $this->details = $this->client->getObjectDetails($key, []);
    }

    #[Then('/^the resolved object details value should be contain fields "(\w+)", "(\w+)", and "(\w+)", with values "(.*)", "(.*)" and (\d+), respectively$/')]
    public function legacyDetailFields(string $a, string $b, string $c, string $show, string $title, string $page): void
    {
        Assert::assertEquals([$a => $show === 'true', $b => $title, $c => (int) $page], $this->details?->getValue());
    }

    #[Then('/^the variant should be "(.*)", and the reason should be "(.*)"$/')]
    public function legacyVariantAndReason(string $variant, string $reason): void
    {
        Assert::assertSame([$variant, $reason], [$this->details?->getVariant(), $this->details?->getReason()]);
    }

    #[When('/^context contains keys "fn", "ln", "age", "customer" with values "(.*)", "(.*)", (\d+), "(.*)"$/')]
    public function legacyContext(string $fn, string $ln, string $age, string $customer): void
    {
        $this->context = ['fn' => $fn, 'ln' => $ln, 'age' => (int) $age, 'customer' => $customer];
    }

    #[When('/^a flag with key "(.*)" is evaluated with default value "(.*)"$/')]
    public function legacyTargeted(string $key, string $fallback): void
    {
        $this->key = $key;
        $this->fallback = $fallback;
        $this->value = $this->client->getStringValue($key, $fallback, $this->invocation());
    }

    #[Then('/^the resolved string response should be "(.*)"$/')]
    public function legacyResponse(string $value): void
    {
        Assert::assertSame($value, $this->value);
    }

    #[Then('/^the resolved flag value is "(.*)" when the context is empty$/')]
    public function legacyEmptyContext(string $value): void
    {
        Assert::assertSame($value, $this->client->getStringValue($this->key, (string) $this->fallback));
    }

    #[When('/^a non-existent string flag with key "(.*)" is evaluated with details and a fallback value "(.*)"$/')]
    public function legacyMissing(string $key, string $fallback): void
    {
        $this->fallback = $fallback;
        $this->details = $this->client->getStringDetails($key, $fallback);
    }

    #[When('/^a string flag with key "(.*)" is evaluated as an integer, with details and a fallback value (\d+)$/')]
    public function legacyMismatch(string $key, string $fallback): void
    {
        $this->fallback = (int) $fallback;
        $this->details = $this->client->getIntegerDetails($key, (int) $fallback);
    }

    #[Then('/^the default (?:string|integer) value should be returned$/')]
    public function legacyDefault(): void
    {
        Assert::assertSame($this->fallback, $this->details?->getValue());
    }

    #[Then('/^the reason should indicate an error and the error code should indicate .* with "(.*)"$/')]
    public function legacyError(string $code): void
    {
        $this->theReasonShouldBe('ERROR');
        $this->theErrorCodeShouldBe($code);
    }

    // ---- context merging

    #[Given('/^A table with levels of increasing precedence$/')]
    public function precedenceTable(TableNode $table): void
    {
        $this->precedence = array_map(static fn (array $row): string => $row[0], array_values($table->getRows()));
    }

    #[Given('/^A context entry with key "(.*)" and value "(.*)" is added to the "(.*)" level$/')]
    public function addEntry(string $key, string $value, string $level): void
    {
        if ($level === 'Transaction') {
            throw new PendingException('the PHP SDK has no transaction context (3.3)');
        }
        $this->levels[$level][$key] = $value;
    }

    #[Given('/^Context entries for each level from API level down to the "(.*)" level, with key "(.*)" and value "(?:.*)"$/')]
    public function addEntries(string $level, string $key): void
    {
        $index = (int) array_search($level, $this->precedence, true);
        foreach (array_slice($this->precedence, 0, $index + 1) as $each) {
            // The value of each level is its name.
            $this->addEntry($key, $each, $each);
        }
    }

    #[When('/^Some flag was evaluated$/')]
    public function someFlag(): void
    {
        $context = static fn (array $values): EvaluationContext => new EvaluationContext(null, new Attributes($values));
        if (isset($this->levels['API'])) {
            $this->api->setEvaluationContext($context($this->levels['API']));
        }
        if (isset($this->levels['Client'])) {
            $this->client->setEvaluationContext($context($this->levels['Client']));
        }
        if (isset($this->levels['Before Hooks'])) {
            $this->client->addHooks(new ContextHook($context($this->levels['Before Hooks'])));
        }
        $this->client->getBooleanValue('boolean-flag', false, $context($this->levels['Invocation'] ?? []));
    }

    #[Then('/^The merged context contains an entry with key "(.*)" and value "(.*)"$/')]
    public function mergedContains(string $key, string $value): void
    {
        // What reached the edge.
        Assert::assertSame($value, self::edge()->lastContext()[$key] ?? null);
    }
}
