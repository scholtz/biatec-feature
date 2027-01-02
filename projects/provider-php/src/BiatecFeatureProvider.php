<?php

declare(strict_types=1);

namespace Biatec\Feature;

use Biatec\Feature\Cache\SignedCache;
use Biatec\Feature\Hook\ErrorHook;
use Biatec\Feature\Http\CurlTransport;
use Biatec\Feature\Http\Response;
use Biatec\Feature\Http\Transport;
use Biatec\Feature\Http\TransportException;
use Biatec\Feature\Internal\Context;
use Biatec\Feature\Internal\Text;
use Biatec\Feature\Tracking\EventCollector;
use Biatec\Feature\Tracking\HttpEventCollector;
use Closure;
use InvalidArgumentException;
use JsonException;
use OpenFeature\implementation\common\Metadata;
use OpenFeature\implementation\provider\ResolutionDetailsBuilder;
use OpenFeature\implementation\provider\ResolutionError;
use OpenFeature\interfaces\common\Metadata as MetadataInterface;
use OpenFeature\interfaces\flags\EvaluationContext;
use OpenFeature\interfaces\provider\ErrorCode;
use OpenFeature\interfaces\provider\Provider;
use OpenFeature\interfaces\provider\ResolutionDetails;
use Psr\Log\LoggerInterface;
use Psr\Log\NullLogger;
use Psr\SimpleCache\CacheInterface;
use stdClass;
use Throwable;

/**
 * The OpenFeature provider of Biatec Feature for PHP. Every evaluation is answered by the edge
 * over OFREP, or by the PSR-16 cache of the application when it is configured. The edge records
 * exposures and usage itself, so the provider sends only tracked events.
 *
 * PHP has no threads that share the provider and, in the usual request model, no process that
 * stays: there are no timers and no streams.
 */
final class BiatecFeatureProvider implements Provider
{
    public const NAME = 'Biatec Feature';

    private const MAX_RETRY_AFTER = 3_600_000;

    private readonly Transport $transport;
    private readonly Clock $clock;
    private readonly SignedCache $store;
    private readonly EventCollector $events;
    private readonly Closure $atExit;
    private LoggerInterface $logger;

    private ProviderStatus $status = ProviderStatus::NotReady;
    private bool $closed = false;
    private bool $flushAtExit = false;
    /** Whether the cache is known to hold an answer that can be a fallback. */
    private bool $copied = false;
    /** @var array<string, list<Closure>> */
    private array $handlers = [];
    /** @var array{refusedAt: int, notBefore: int, failures: int, copyAt: int} */
    private array $state = ['refusedAt' => 0, 'notBefore' => 0, 'failures' => 0, 'copyAt' => 0];

    /**
     * @param CacheInterface|null $cache Any PSR-16 cache, such as one on Redis. It is used for the
     *     evaluation cache (`cacheTtl`) and the fallback copy (`fallback`), and shares what is
     *     known about the edge between the processes of the application.
     * @param (callable(callable): void)|null $atExit Registers what runs at the end of the request,
     *     by default `register_shutdown_function`.
     */
    public function __construct(
        private readonly Options $options,
        ?Transport $transport = null,
        ?CacheInterface $cache = null,
        ?Clock $clock = null,
        ?LoggerInterface $logger = null,
        ?EventCollector $events = null,
        ?callable $atExit = null,
    ) {
        $this->transport = $transport ?? new CurlTransport();
        $this->clock = $clock ?? new SystemClock();
        $this->logger = $logger ?? new NullLogger();
        $this->store = new SignedCache($cache, $options->url, $options->key, $this->logger);
        $this->events = $events ?? new HttpEventCollector($options->url, $options->key, $this->transport, $this->clock, $this->logger);
        $this->atExit = Closure::fromCallable($atExit ?? 'register_shutdown_function');
    }

    public function getMetadata(): MetadataInterface
    {
        return new Metadata(self::NAME);
    }

    /** @inheritDoc */
    public function getHooks(): array
    {
        return [new ErrorHook()];
    }

    public function setLogger(LoggerInterface $logger): void
    {
        $this->logger = $logger;
    }

    public function status(): ProviderStatus
    {
        return $this->status;
    }

    /**
     * Calls the handler on each such event, and at once when the provider is already in that state.
     *
     * @param callable(ProviderEvent, array{message: string, errorCode: string|null}): void $handler
     */
    public function addHandler(ProviderEvent $event, callable $handler): void
    {
        $handler = Closure::fromCallable($handler);
        $this->handlers[$event->value][] = $handler;
        $current = match ($this->status) {
            ProviderStatus::Ready => ProviderEvent::Ready,
            ProviderStatus::Stale => ProviderEvent::Stale,
            ProviderStatus::Error => ProviderEvent::Error,
            ProviderStatus::NotReady => null,
        };
        if ($current === $event) {
            $this->call($handler, $event, '', $event === ProviderEvent::Error ? 'GENERAL' : null);
        }
    }

    /**
     * Optional: evaluations work without it. Asks the edge, with an empty batch of events that is
     * not counted as usage, whether it can be reached and accepts the key.
     *
     * @throws ProviderException with `GENERAL`, unless a fallback copy is there
     */
    public function initialize(?EvaluationContext $context = null): void
    {
        $this->closed = false;
        $this->load();
        try {
            $response = $this->send('/v1/events', '{"exposures":[],"metrics":[]}');
        } catch (TransportException $error) {
            $response = new Response(0, $error->getMessage());
        }
        if ($response->status === 202) {
            $this->reached();

            return;
        }
        if ($response->status === 401 || $response->status === 403) {
            $this->refused();

            throw $this->general('the edge refuses this key');
        }
        $this->unreachable($response);
        $copyAt = $this->state['copyAt'];
        if ($this->options->fallback && $copyAt > $this->state['refusedAt'] && !$this->tooOld($copyAt)) {
            $this->change(ProviderStatus::Ready, ProviderEvent::Ready, 'answers of the fallback copy');
            $this->change(ProviderStatus::Stale, ProviderEvent::Stale, 'the edge cannot be reached');

            return;
        }
        $this->change(ProviderStatus::Error, ProviderEvent::Error, 'the edge cannot be reached', 'GENERAL');

        throw $this->general('the edge cannot be reached');
    }

    /** Delivers the tracked events and closes the provider. It can be initialized again. */
    public function shutdown(): void
    {
        if ($this->closed) {
            return;
        }
        $this->flush();
        $this->closed = true;
        $this->status = ProviderStatus::NotReady;
        $this->copied = false;
        $this->state = ['refusedAt' => 0, 'notBefore' => 0, 'failures' => 0, 'copyAt' => 0];
    }

    /**
     * Records something that an experiment measures, such as a purchase. The PHP SDK has no
     * `track`, so this is a method of the provider: pass the context of the evaluations.
     * Events without a targeting key are left out. `$fields` can hold personal data.
     *
     * @param array<array-key, mixed> $fields
     */
    public function track(string $name, ?EvaluationContext $context = null, int|float|null $value = null, array $fields = []): void
    {
        $targetingKey = $context?->getTargetingKey();
        if ($this->closed || $targetingKey === null) {
            return;
        }
        $this->events->track($name, $targetingKey, (float) ($value ?? 1), $fields);
        if (!$this->flushAtExit) {
            $this->flushAtExit = true;
            ($this->atExit)(function (): void {
                $this->flush();
            });
        }
    }

    /** Delivers the tracked events now. A worker that stays for many requests calls this. */
    public function flush(): void
    {
        try {
            $this->events->flush($this->options->closeTimeout);
        } catch (Throwable $error) {
            $this->logger->warning('Biatec Feature: events could not be delivered: ' . $error->getMessage());
        }
    }

    public function resolveBooleanValue(string $flagKey, bool $defaultValue, ?EvaluationContext $context = null): ResolutionDetails
    {
        return $this->resolve($flagKey, $defaultValue, $context, static fn (mixed $value): ?array => is_bool($value) ? [$value] : null);
    }

    public function resolveStringValue(string $flagKey, string $defaultValue, ?EvaluationContext $context = null): ResolutionDetails
    {
        return $this->resolve($flagKey, $defaultValue, $context, static fn (mixed $value): ?array => is_string($value) ? [$value] : null);
    }

    public function resolveIntegerValue(string $flagKey, int $defaultValue, ?EvaluationContext $context = null): ResolutionDetails
    {
        return $this->resolve($flagKey, $defaultValue, $context, static function (mixed $value): ?array {
            if (is_int($value)) {
                return [$value];
            }
            // `2.0` is an integer; `2.5` is not, and is not cut.
            $whole = is_float($value) && floor($value) === $value && $value >= (float) PHP_INT_MIN && $value < (float) PHP_INT_MAX;

            return $whole ? [(int) $value] : null;
        });
    }

    public function resolveFloatValue(string $flagKey, float $defaultValue, ?EvaluationContext $context = null): ResolutionDetails
    {
        return $this->resolve($flagKey, $defaultValue, $context, static fn (mixed $value): ?array => is_int($value) || is_float($value) ? [(float) $value] : null);
    }

    /** @param mixed[] $defaultValue */
    public function resolveObjectValue(string $flagKey, array $defaultValue, ?EvaluationContext $context = null): ResolutionDetails
    {
        return $this->resolve($flagKey, $defaultValue, $context, static function (mixed $value): ?array {
            // A structure is a JSON object, not a list.
            return $value instanceof stdClass ? [json_decode(Text::json($value), true, 512, JSON_THROW_ON_ERROR)] : null;
        });
    }

    /**
     * @param bool|string|int|float|mixed[] $default
     * @param Closure(mixed): (array{0: bool|string|int|float|mixed[]}|null) $convert
     */
    private function resolve(string $flagKey, bool|string|int|float|array $default, ?EvaluationContext $context, Closure $convert): ResolutionDetails
    {
        try {
            if ($this->closed) {
                return $this->failure($default, ErrorCode::PROVIDER_NOT_READY(), 'the provider was shut down');
            }
            [$answer, $cached] = $this->answer($flagKey, $context);

            return $this->details($flagKey, $answer, $cached, $default, $convert);
        } catch (ProviderException $error) {
            return $this->failure(
                $default,
                $error->getResolutionError()->getResolutionErrorCode(),
                (string) $error->getResolutionError()->getResolutionErrorMessage(),
            );
        } catch (Throwable $error) {
            $this->logger->error('Biatec Feature: ' . $error->getMessage());

            return $this->failure($default, ErrorCode::GENERAL(), $error->getMessage());
        }
    }

    /**
     * The answer of the edge or of the cache, and whether it is from the cache.
     *
     * @return array{stdClass, bool}
     * @throws ProviderException
     */
    private function answer(string $flagKey, ?EvaluationContext $context): array
    {
        if ($flagKey === '') {
            throw $this->error(ErrorCode::FLAG_NOT_FOUND(), 'the flag key is empty');
        }
        try {
            $values = Context::values($context);
            $body = Text::json(['context' => (object) $values]);
        } catch (InvalidArgumentException | JsonException $error) {
            throw $this->error(ErrorCode::INVALID_CONTEXT(), $error->getMessage());
        }
        $cacheable = $this->store->enabled() && ($this->options->cacheTtl > 0 || $this->options->fallback);
        $canonical = $cacheable ? Context::canonical($values) : null;
        $id = $canonical === null ? null : $this->store->id([$flagKey, $canonical]);
        $this->load();
        $entry = $id === null ? null : $this->entry($id);

        if ($entry !== null && $this->options->cacheTtl > 0 && $this->clock->now() - $entry[1] < $this->options->cacheTtl) {
            $answer = $entry[0];
            // A flag that is switched off, or without a variant, is asked for again.
            if (isset($answer->variant) && ($answer->reason ?? null) !== 'DISABLED') {
                return [$answer, true];
            }
        }

        $response = null;
        if ($this->clock->now() >= $this->state['notBefore']) {
            try {
                $response = $this->send('/ofrep/v1/evaluate/flags/' . rawurlencode($flagKey), $body);
            } catch (TransportException $error) {
                $response = new Response(0, $error->getMessage());
            }
        }

        $decoded = $response === null ? null : $this->object($response->body);
        if ($response?->status === 200 && $decoded !== null) {
            $this->reached();
            if ($id !== null) {
                $this->remember($id, $response->body);
            }

            return [$decoded, false];
        }
        $code = $decoded->errorCode ?? null;
        if ($response !== null && ($response->status === 400 || ($response->status === 404 && $code === 'FLAG_NOT_FOUND'))) {
            $this->reached();
            // A flag that is gone does not come back during an outage.
            if ($id !== null) {
                $this->store->delete($id);
            }
            $details = $decoded->errorDetails ?? null;

            throw $this->error($this->code($code), is_string($details) ? $details : 'the edge answered ' . $response->status);
        }
        if ($response !== null && ($response->status === 401 || $response->status === 403)) {
            $this->refused();

            // Nothing of what this key answered before is used: there are no flags.
            throw $this->error(ErrorCode::FLAG_NOT_FOUND(), 'the edge refuses this key');
        }
        // Too large: the fault of this context, and no sign that the edge is gone.
        if ($response?->status === 413) {
            throw $this->error(ErrorCode::INVALID_CONTEXT(), 'the context is too large for the edge');
        }

        $message = 'the edge cannot be reached';
        if ($response !== null) {
            $this->unreachable($response);
            $message = $response->status === 0 ? $response->body : 'the edge answered ' . $response->status;
        }
        if ($this->options->fallback && $entry !== null && !$this->tooOld($entry[1])) {
            if ($this->status !== ProviderStatus::Stale) {
                if ($this->status !== ProviderStatus::Ready) {
                    $this->change(ProviderStatus::Ready, ProviderEvent::Ready, 'answers of the fallback copy');
                }
                $this->change(ProviderStatus::Stale, ProviderEvent::Stale, $message);
            }

            return [$entry[0], true];
        }
        if ($this->status === ProviderStatus::Ready) {
            $this->change(ProviderStatus::Stale, ProviderEvent::Stale, $message);
        } elseif ($this->status === ProviderStatus::NotReady) {
            $this->change(ProviderStatus::Error, ProviderEvent::Error, $message, 'GENERAL');
        }

        throw $this->error(ErrorCode::GENERAL(), $message);
    }

    /**
     * @param bool|string|int|float|mixed[] $default
     * @param Closure(mixed): (array{0: bool|string|int|float|mixed[]}|null) $convert
     */
    private function details(string $flagKey, stdClass $answer, bool $cached, bool|string|int|float|array $default, Closure $convert): ResolutionDetails
    {
        $metadata = [];
        foreach ((array) ($answer->metadata ?? []) as $name => $item) {
            if (is_bool($item) || is_string($item) || is_int($item) || is_float($item)) {
                $metadata[$name] = $item;
            }
        }
        $reason = is_string($answer->reason ?? null) ? $answer->reason : 'UNKNOWN';
        // OFREP has no DEFAULT in its list of reasons, so the edge says it in the metadata.
        if ($reason === 'UNKNOWN' && ($metadata['reason'] ?? null) === 'DEFAULT') {
            $reason = 'DEFAULT';
            unset($metadata['reason']);
        }
        if (is_string($answer->errorCode ?? null)) {
            return $this->failure($default, $this->code($answer->errorCode), is_string($answer->errorDetails ?? null) ? $answer->errorDetails : $answer->errorCode);
        }
        $value = $default;
        // Without a value the default of the code applies, for example for a flag that is off.
        if (property_exists($answer, 'value')) {
            $converted = $convert($answer->value);
            if ($converted === null) {
                return $this->failure($default, ErrorCode::TYPE_MISMATCH(), "flag '{$flagKey}' is not of the type that was asked for");
            }
            $value = $converted[0];
        }
        $builder = (new ResolutionDetailsBuilder())
            ->withValue($value)
            ->withReason($cached && $reason !== 'DISABLED' ? 'CACHED' : $reason)
            ->withMetadata($metadata);
        if (is_string($answer->variant ?? null)) {
            $builder->withVariant($answer->variant);
        }

        return $builder->build();
    }

    /** @param bool|string|int|float|mixed[] $default */
    private function failure(bool|string|int|float|array $default, ErrorCode $code, string $message): ResolutionDetails
    {
        return (new ResolutionDetailsBuilder())
            ->withValue($default)
            ->withReason('ERROR')
            ->withError(new ResolutionError($code, $message))
            ->build();
    }

    private function code(mixed $name): ErrorCode
    {
        return in_array($name, ErrorCode::toArray(), true) ? ErrorCode::from($name) : ErrorCode::GENERAL();
    }

    private function error(ErrorCode $code, string $message): ProviderException
    {
        return new ProviderException(new ResolutionError($code, $message));
    }

    private function general(string $message): ProviderException
    {
        return $this->error(ErrorCode::GENERAL(), $message);
    }

    /** @throws TransportException */
    private function send(string $path, string $body): Response
    {
        return $this->transport->post(
            $this->options->url . $path,
            [
                'Content-Type' => 'application/json',
                'Authorization' => 'Bearer ' . $this->options->key,
                'User-Agent' => 'biatec-feature-php/' . Version::VERSION,
            ],
            $body,
            $this->options->timeout,
        );
    }

    private function object(string $body): ?stdClass
    {
        try {
            $value = json_decode($body, false, 512, JSON_THROW_ON_ERROR);
        } catch (JsonException) {
            return null;
        }

        return $value instanceof stdClass ? $value : null;
    }

    /**
     * An answer from the cache that may be used, and when it was written.
     *
     * @return array{stdClass, int}|null
     */
    private function entry(string $id): ?array
    {
        $stored = $this->store->read($id);
        $savedAt = $stored['savedAt'] ?? null;
        // Nothing from before a refusal, or from more than a minute in the future.
        if (!is_int($savedAt) || $savedAt <= $this->state['refusedAt'] || $savedAt > $this->clock->now() + 60_000) {
            return null;
        }
        $answer = is_string($stored['answer'] ?? null) ? $this->object($stored['answer']) : null;

        return $answer === null ? null : [$answer, $savedAt];
    }

    private function remember(string $id, string $answer): void
    {
        $now = $this->clock->now();
        // Kept as long as it can be of use; without maxAge, as long as the cache keeps it.
        $keep = $this->options->maxAge === null ? null : max($this->options->maxAge, $this->options->cacheTtl);
        $ttl = $this->options->fallback ? $keep : $this->options->cacheTtl;
        $this->store->write($id, ['savedAt' => $now, 'answer' => $answer], $ttl === null ? null : intdiv($ttl + 999, 1000));
        if ($this->options->fallback && !$this->copied) {
            $this->copied = true;
            $this->state['copyAt'] = $now;
            $this->save();
        }
    }

    private function tooOld(int $savedAt): bool
    {
        return $this->options->maxAge !== null && $this->clock->now() - $savedAt > $this->options->maxAge;
    }

    /** What other processes know about the edge. */
    private function load(): void
    {
        if (!$this->store->enabled()) {
            return;
        }
        $stored = $this->store->read($this->store->id(['state']));
        if ($stored === null) {
            return;
        }
        foreach ($this->state as $name => $value) {
            $this->state[$name] = is_int($stored[$name] ?? null) ? $stored[$name] : $value;
        }
        // A clock that jumped must not stop the provider for long.
        $this->state['notBefore'] = min($this->state['notBefore'], $this->clock->now() + self::MAX_RETRY_AFTER);
    }

    private function save(): void
    {
        if ($this->store->enabled()) {
            $this->store->write($this->store->id(['state']), $this->state, null);
        }
    }

    private function reached(): void
    {
        if ($this->state['failures'] !== 0 || $this->state['notBefore'] !== 0) {
            $this->state['failures'] = 0;
            $this->state['notBefore'] = 0;
            $this->save();
        }
        $this->change(ProviderStatus::Ready, ProviderEvent::Ready, '');
    }

    /** No requests for a while: the time that the edge asks for, or a pause that grows. */
    private function unreachable(Response $response): void
    {
        $this->state['failures'] = min($this->state['failures'] + 1, 30);
        $pause = min($this->options->maxBackoff, $this->options->backoff * 2 ** ($this->state['failures'] - 1));
        $asked = $this->retryAfter($response->retryAfter);
        $this->state['notBefore'] = $this->clock->now() + max((int) $pause, $asked);
        $this->save();
    }

    /** `Retry-After` in seconds or as a date, in milliseconds. */
    private function retryAfter(?string $header): int
    {
        if ($header === null) {
            return 0;
        }
        $header = trim($header);
        if (preg_match('/^\d{1,9}$/D', $header) === 1) {
            return min(self::MAX_RETRY_AFTER, (int) $header * 1000);
        }
        $time = strtotime($header);

        return $time === false ? 0 : max(0, min(self::MAX_RETRY_AFTER, $time * 1000 - $this->clock->now()));
    }

    /** The key is not valid, revoked or blocked: what it answered before is not used again. */
    private function refused(): void
    {
        $now = $this->clock->now();
        $this->state['refusedAt'] = $now;
        $this->state['failures'] = min($this->state['failures'] + 1, 30);
        // It is asked again later: a blocked organization gets its keys back.
        $this->state['notBefore'] = 0;
        $this->copied = false;
        $this->save();
        $this->change(ProviderStatus::Error, ProviderEvent::Error, 'the edge refuses this key', 'GENERAL');
    }

    /** One event for each change of the status. */
    private function change(ProviderStatus $status, ProviderEvent $event, string $message, ?string $errorCode = null): void
    {
        if ($this->status === $status) {
            return;
        }
        $this->status = $status;
        foreach ($this->handlers[$event->value] ?? [] as $handler) {
            $this->call($handler, $event, $message, $errorCode);
        }
    }

    private function call(Closure $handler, ProviderEvent $event, string $message, ?string $errorCode): void
    {
        try {
            $handler($event, ['message' => $message, 'errorCode' => $errorCode]);
        } catch (Throwable $error) {
            $this->logger->warning('Biatec Feature: an event handler failed: ' . $error->getMessage());
        }
    }
}
