<?php

declare(strict_types=1);

namespace Biatec\Feature\Hook;

use Closure;
use OpenFeature\interfaces\flags\EvaluationContext;
use OpenFeature\interfaces\hooks\Hook;
use OpenFeature\interfaces\hooks\HookContext;
use OpenFeature\interfaces\hooks\HookHints;
use OpenFeature\interfaces\provider\ResolutionDetails;
use OpenFeature\interfaces\provider\ThrowableWithResolutionError;
use Throwable;

/**
 * The telemetry hook of Appendix D: one event `feature_flag.evaluation` for each evaluation, with
 * the attributes of the OpenTelemetry conventions. It has no dependency on OpenTelemetry. The
 * `finally` hook of the PHP SDK gets no details, so the event is made in `after` and `error`.
 */
final class TelemetryHook implements Hook
{
    public const EVENT = 'feature_flag.evaluation';

    private readonly Closure $emit;

    /** @param callable(string, array<string, mixed>): void $emit Gets the name and the attributes. */
    public function __construct(
        callable $emit,
        private readonly bool $excludeValue = false,
        private readonly bool $excludeContextId = false,
    ) {
        $this->emit = Closure::fromCallable($emit);
    }

    public function before(HookContext $context, HookHints $hints): ?EvaluationContext
    {
        return null;
    }

    public function after(HookContext $context, ResolutionDetails $details, HookHints $hints): void
    {
        $error = $details->getError();
        // The error hook reports it when the provider throws; another provider returns it.
        $this->emit($context, [
            'feature_flag.result.reason' => strtolower($details->getReason() ?? 'unknown'),
            'feature_flag.result.variant' => $details->getVariant(),
            'feature_flag.result.value' => $this->excludeValue ? null : $details->getValue(),
            'error.type' => $error === null ? null : strtolower((string) $error->getResolutionErrorCode()->getValue()),
            'error.message' => $error?->getResolutionErrorMessage(),
        ], $details->getMetadata() ?? []);
    }

    public function error(HookContext $context, Throwable $error, HookHints $hints): void
    {
        $resolution = $error instanceof ThrowableWithResolutionError ? $error->getResolutionError() : null;
        $this->emit($context, [
            'feature_flag.result.reason' => 'error',
            'feature_flag.result.value' => $this->excludeValue ? null : $context->getDefaultValue(),
            'error.type' => strtolower((string) ($resolution?->getResolutionErrorCode()->getValue() ?? 'GENERAL')),
            'error.message' => $resolution?->getResolutionErrorMessage() ?? $error->getMessage(),
        ], []);
    }

    public function finally(HookContext $context, HookHints $hints): void
    {
    }

    public function supportsFlagValueType(string $flagValueType): bool
    {
        return true;
    }

    /**
     * @param array<string, mixed> $result
     * @param array<string, mixed> $metadata
     */
    private function emit(HookContext $context, array $result, array $metadata): void
    {
        $targetingKey = $context->getEvaluationContext()->getTargetingKey();
        $attributes = [
            'feature_flag.key' => $context->getFlagKey(),
            'feature_flag.provider.name' => $context->getProviderMetadata()->getName(),
            'feature_flag.context.id' => $this->excludeContextId ? null : ($metadata['contextId'] ?? $targetingKey),
            'feature_flag.set.id' => $metadata['flagSetId'] ?? null,
            'feature_flag.version' => $metadata['version'] ?? null,
        ] + $result;
        try {
            ($this->emit)(self::EVENT, array_filter($attributes, static fn (mixed $value): bool => $value !== null && $value !== ''));
        } catch (Throwable) {
            // Telemetry must not change the evaluation.
        }
    }
}
