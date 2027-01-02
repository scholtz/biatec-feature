<?php

declare(strict_types=1);

namespace Biatec\Feature\Http;

interface Transport
{
    /**
     * Sends a POST request. A transport does not follow redirects.
     *
     * @param array<string, string> $headers
     * @param int $timeout Milliseconds for the whole request.
     * @throws TransportException when no response arrived
     */
    public function post(string $url, array $headers, string $body, int $timeout): Response;
}
