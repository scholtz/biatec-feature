<?php

declare(strict_types=1);

namespace Biatec\Feature\Hook;

use Biatec\Feature\Internal\Context;
use Biatec\Feature\Internal\Text;
use OpenFeature\interfaces\flags\EvaluationContext;
use OpenFeature\interfaces\hooks\Hook;
use OpenFeature\interfaces\hooks\HookContext;
use OpenFeature\interfaces\hooks\HookHints;
use OpenFeature\interfaces\provider\ResolutionDetails;
use OpenFeature\interfaces\provider\ThrowableWithResolutionError;
use Psr\Log\LoggerInterface;
use Psr\Log\LogLevel;
use Throwable;

/** The logging hook of Appendix A of the specification. The PHP SDK has none. */
final class LoggingHook implements Hook
{
    /** The context often holds personal data, so it is left out by default. */
    public function __construct(
        private readonly LoggerInterface $logger,
        private readonly bool $includeEvaluationContext = false,
    ) {
    }

    public function before(HookContext $context, HookHints $hints): ?EvaluationContext
    {
        $this->log(LogLevel::DEBUG, 'before', $context, []);

        return null;
    }

    public function after(HookContext $context, ResolutionDetails $details, HookHints $hints): void
    {
        // The client of the PHP SDK runs `after`, not `error`, for an error that a provider returns.
        $error = $details->getError();
        if ($error !== null) {
            $this->log(LogLevel::ERROR, 'error', $context, [
                'error_code' => $error->getResolutionErrorCode()->getValue(),
                'error_message' => $error->getResolutionErrorMessage(),
            ]);

            return;
        }
        $this->log(LogLevel::DEBUG, 'after', $context, [
            'reason' => $details->getReason(),
            'variant' => $details->getVariant(),
            'value' => $details->getValue(),
        ]);
    }

    public function error(HookContext $context, Throwable $error, HookHints $hints): void
    {
        $resolution = $error instanceof ThrowableWithResolutionError ? $error->getResolutionError() : null;
        $this->log(LogLevel::ERROR, 'error', $context, [
            'error_code' => $resolution?->getResolutionErrorCode()->getValue() ?? 'GENERAL',
            'error_message' => $resolution?->getResolutionErrorMessage() ?? $error->getMessage(),
        ]);
    }

    public function finally(HookContext $context, HookHints $hints): void
    {
    }

    public function supportsFlagValueType(string $flagValueType): bool
    {
        return true;
    }

    /** @param array<string, mixed> $more */
    private function log(string $level, string $stage, HookContext $context, array $more): void
    {
        try {
            $record = [
                'stage' => $stage,
                'domain' => $context->getClientMetadata()->getName(),
                'provider_name' => $context->getProviderMetadata()->getName(),
                'flag_key' => $context->getFlagKey(),
                'default_value' => $context->getDefaultValue(),
            ];
            if ($this->includeEvaluationContext) {
                $record['evaluation_context'] = (object) Context::values($context->getEvaluationContext());
            }
            $this->logger->log($level, Text::json($record + $more));
        } catch (Throwable) {
            // A value that cannot be written as text must not change the evaluation.
        }
    }
}
