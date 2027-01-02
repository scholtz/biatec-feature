<?php

declare(strict_types=1);

namespace Biatec\Feature\Http;

final class Response
{
    public function __construct(
        public readonly int $status,
        public readonly string $body = '',
        /** The `Retry-After` header, if there is one. */
        public readonly ?string $retryAfter = null,
    ) {
    }
}
