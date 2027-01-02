<?php

declare(strict_types=1);

namespace Biatec\Feature\Hook;

use Biatec\Feature\ProviderException;
use OpenFeature\interfaces\flags\EvaluationContext;
use OpenFeature\interfaces\hooks\Hook;
use OpenFeature\interfaces\hooks\HookContext;
use OpenFeature\interfaces\hooks\HookHints;
use OpenFeature\interfaces\provider\ResolutionDetails;
use Throwable;

/**
 * @internal The client of the PHP SDK runs the `after` hooks, not the `error` hooks, for an error
 * that a provider returns. This hook of the provider, which is the first `after` hook, throws the
 * error, so that the SDK runs the error hooks as the specification says. A provider that is
 * called without the SDK returns the error.
 */
final class ErrorHook implements Hook
{
    public function before(HookContext $context, HookHints $hints): ?EvaluationContext
    {
        return null;
    }

    public function after(HookContext $context, ResolutionDetails $details, HookHints $hints): void
    {
        $error = $details->getError();
        if ($error !== null) {
            throw new ProviderException($error);
        }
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
