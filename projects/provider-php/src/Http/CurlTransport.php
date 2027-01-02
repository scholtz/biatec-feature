<?php

declare(strict_types=1);

namespace Biatec\Feature\Http;

use CurlHandle;

/** The default transport. It keeps the connection to the edge open between requests. */
final class CurlTransport implements Transport
{
    private ?CurlHandle $handle = null;

    public function post(string $url, array $headers, string $body, int $timeout): Response
    {
        if ($url === '') {
            throw new TransportException('no address');
        }
        // Resets the options and keeps the connections.
        $handle = $this->handle ??= curl_init();
        curl_reset($handle);
        $retryAfter = null;
        $lines = ['Expect:'];
        foreach ($headers as $name => $value) {
            $lines[] = $name . ': ' . $value;
        }
        curl_setopt_array($handle, [
            CURLOPT_URL => $url,
            CURLOPT_POST => true,
            CURLOPT_POSTFIELDS => $body,
            CURLOPT_HTTPHEADER => $lines,
            CURLOPT_RETURNTRANSFER => true,
            CURLOPT_FOLLOWLOCATION => false,
            // A flag key `..` stays a flag key.
            CURLOPT_PATH_AS_IS => true,
            CURLOPT_PROTOCOLS => CURLPROTO_HTTP | CURLPROTO_HTTPS,
            CURLOPT_TIMEOUT_MS => $timeout,
            CURLOPT_CONNECTTIMEOUT_MS => $timeout,
            // Needed for timeouts of less than a second.
            CURLOPT_NOSIGNAL => true,
            CURLOPT_HEADERFUNCTION => static function (CurlHandle $handle, string $line) use (&$retryAfter): int {
                if (stripos($line, 'retry-after:') === 0) {
                    $retryAfter = trim(substr($line, 12));
                }

                return strlen($line);
            },
        ]);
        $answer = curl_exec($handle);
        if (!is_string($answer)) {
            throw new TransportException('the edge cannot be reached: ' . curl_error($handle));
        }

        return new Response(curl_getinfo($handle, CURLINFO_RESPONSE_CODE), $answer, $retryAfter);
    }
}
