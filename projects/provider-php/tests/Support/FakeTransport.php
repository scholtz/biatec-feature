<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Support;

use Biatec\Feature\Http\Response;
use Biatec\Feature\Http\Transport;
use Biatec\Feature\Http\TransportException;
use Closure;

/** Answers with what the test queues; the last one stays. */
final class FakeTransport implements Transport
{
    /** @var list<array{url: string, headers: array<string, string>, body: string, timeout: int}> */
    public array $requests = [];
    /** @var list<Response|TransportException|Closure> */
    private array $answers = [];
    private Response|TransportException|Closure|null $last = null;

    public function will(Response|TransportException|Closure ...$answers): self
    {
        $this->answers = array_values($answers);

        return $this;
    }

    /** @param array<string, mixed>|string $body */
    public static function response(int $status, array|string $body = '', ?string $retryAfter = null): Response
    {
        return new Response($status, is_string($body) ? $body : json_encode($body, JSON_PRESERVE_ZERO_FRACTION | JSON_THROW_ON_ERROR), $retryAfter);
    }

    public static function value(mixed $value, string $reason = 'STATIC', string $variant = 'on', array $metadata = []): Response
    {
        return self::response(200, ['key' => 'flag', 'value' => $value, 'reason' => $reason, 'variant' => $variant, 'metadata' => (object) $metadata]);
    }

    public static function down(): TransportException
    {
        return new TransportException('the edge cannot be reached: refused');
    }

    public function post(string $url, array $headers, string $body, int $timeout): Response
    {
        $this->requests[] = compact('url', 'headers', 'body', 'timeout');
        $this->last = array_shift($this->answers) ?? $this->last;
        $answer = $this->last instanceof Closure ? ($this->last)($url, $body) : $this->last;
        if ($answer instanceof TransportException) {
            throw $answer;
        }

        return $answer ?? new Response(500);
    }
}
