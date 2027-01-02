<?php

declare(strict_types=1);

namespace Biatec\Feature\Conformance;

use OpenFeature\interfaces\flags\EvaluationContext;
use OpenFeature\interfaces\hooks\Hook;
use OpenFeature\interfaces\hooks\HookContext;
use OpenFeature\interfaces\hooks\HookHints;
use OpenFeature\interfaces\provider\ResolutionDetails;
use Throwable;

/** A `before` hook that adds context. */
final class ContextHook implements Hook
{
    public function __construct(private readonly EvaluationContext $context)
    {
    }

    public function before(HookContext $context, HookHints $hints): ?EvaluationContext
    {
        return $this->context;
    }

    public function after(HookContext $context, ResolutionDetails $details, HookHints $hints): void
    {
    }

    public function error(HookContext $context, Throwable $error, HookHints $hints): void
    {
    }

    public function finally(HookContext $context, HookHints $hints): void
    {
    }

    public function supportsFlagValueType(string $flagValueType): bool
    {
        return true;
    }
}
