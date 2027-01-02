<?php

declare(strict_types=1);

namespace Biatec\Feature;

use OpenFeature\interfaces\provider\ResolutionError;
use OpenFeature\interfaces\provider\ThrowableWithResolutionError;
use RuntimeException;

/** A failure with an error code of OpenFeature. */
final class ProviderException extends RuntimeException implements ThrowableWithResolutionError
{
    public function __construct(private readonly ResolutionError $error)
    {
        parent::__construct($error->getResolutionErrorMessage() ?? (string) $error->getResolutionErrorCode()->getValue());
    }

    public function getResolutionError(): ResolutionError
    {
        return $this->error;
    }
}
