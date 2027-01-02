<?php

declare(strict_types=1);

namespace Biatec\Feature\Tracking;

use Biatec\Feature\Clock;
use Biatec\Feature\Http\Transport;
use Biatec\Feature\Http\TransportException;
use Biatec\Feature\Internal\Context;
use Biatec\Feature\Internal\Text;
use InvalidArgumentException;
use JsonException;
use Psr\Log\LoggerInterface;
use stdClass;

/**
 * Sends tracked events as `POST /v1/events`. Exposures are never sent: the edge records them
 * itself when it evaluates. Errors never reach the application.
 */
final class HttpEventCollector implements EventCollector
{
    private const MAX_QUEUE = 10_000;
    private const MAX_BATCH = 1000;
    // The edge refuses 256 KiB.
    private const MAX_REQUEST = 200_000;
    private const MAX_VALUE = 1e15;
    // The limits of custom fields, the same as those of the edge.
    private const MAX_FIELDS = 20;
    private const MAX_FIELD_NAME = 100;
    private const MAX_FIELD_DEPTH = 5;
    private const MAX_FIELD_BYTES = 2048;
    private const REQUEST_TIMEOUT = 10_000;

    /** @var list<string> the events, each as its JSON text */
    private array $queue = [];

    /** Events that were sent without their custom fields, because those were beyond the limits. */
    private int $droppedFields = 0;

    public function __construct(
        private readonly string $url,
        private readonly string $key,
        private readonly Transport $transport,
        private readonly Clock $clock,
        private readonly LoggerInterface $logger,
    ) {
    }

    public function droppedFields(): int
    {
        return $this->droppedFields;
    }

    public function queued(): int
    {
        return count($this->queue);
    }

    public function track(string $name, string $targetingKey, float $value, array $fields): void
    {
        // The edge refuses a whole batch for one unreadable event.
        if (
            $targetingKey === '' || $name === '' || strlen($name) > 100 || str_contains($name, "\0")
            || !is_finite($value) || abs($value) > self::MAX_VALUE || count($this->queue) >= self::MAX_QUEUE
        ) {
            return;
        }
        $metric = ['name' => $name, 'targetingKey' => $targetingKey, 'value' => $value];
        $custom = $fields === [] ? null : $this->custom($fields);
        try {
            $this->queue[] = Text::json($custom === null ? $metric : $metric + ['fields' => $custom]);
        } catch (JsonException) {
            $this->logger->warning('Biatec Feature: an event whose name or targeting key is not UTF-8 was left out');
        }
    }

    public function flush(int $timeout): void
    {
        $end = $this->clock->now() + $timeout;
        while ($this->queue !== []) {
            $left = $end - $this->clock->now();
            if ($left <= 0) {
                return;
            }
            $count = 0;
            $bytes = 0;
            while ($count < count($this->queue) && $count < self::MAX_BATCH) {
                $bytes += strlen($this->queue[$count]) + 1;
                // One event always fits, whatever its size.
                if ($bytes > self::MAX_REQUEST && $count > 0) {
                    break;
                }
                $count++;
            }
            $batch = array_slice($this->queue, 0, $count);
            try {
                $response = $this->transport->post(
                    $this->url . '/v1/events',
                    ['Content-Type' => 'application/json', 'Authorization' => 'Bearer ' . $this->key],
                    '{"exposures":[],"metrics":[' . implode(',', $batch) . ']}',
                    min($left, self::REQUEST_TIMEOUT),
                );
            } catch (TransportException $error) {
                // Kept for the next delivery.
                $this->logger->warning('Biatec Feature: ' . $error->getMessage());

                return;
            }
            if ($response->status === 429 || $response->status >= 500) {
                return;
            }
            if ($response->status !== 202) {
                $this->logger->warning('Biatec Feature: the edge refused ' . $count . ' events with ' . $response->status);
            }
            array_splice($this->queue, 0, $count);
        }
    }

    /**
     * The fields as they are sent, or null when they are beyond the limits or cannot be written.
     *
     * @param array<array-key, mixed> $fields
     */
    private function custom(array $fields): ?stdClass
    {
        try {
            $fields = Context::normalise($fields);
        } catch (InvalidArgumentException) {
            $this->droppedFields++;

            return null;
        }
        if (count($fields) <= self::MAX_FIELDS && $this->within($fields, 1, true)) {
            try {
                // A copy, so that a later change by the application is not sent.
                $text = Text::json((object) $fields);
                if (strlen($text) <= self::MAX_FIELD_BYTES) {
                    return json_decode($text, false, 16, JSON_THROW_ON_ERROR);
                }
            } catch (JsonException) {
                // Counted below.
            }
        }
        $this->droppedFields++;

        return null;
    }

    private function within(mixed $value, int $depth, bool $isObject = false): bool
    {
        if (is_string($value)) {
            return !str_contains($value, "\0") && preg_match('//u', $value) === 1;
        }
        if ($value === null || is_bool($value) || is_int($value) || is_float($value)) {
            return true;
        }
        if (!is_array($value) && !$value instanceof stdClass) {
            return false;
        }
        if ($depth > self::MAX_FIELD_DEPTH) {
            return false;
        }
        $named = $isObject || !is_array($value) || !array_is_list($value);
        foreach ((array) $value as $name => $item) {
            if ($named && (strlen((string) $name) > self::MAX_FIELD_NAME || !$this->within((string) $name, $depth))) {
                return false;
            }
            if (!$this->within($item, $depth + 1)) {
                return false;
            }
        }

        return true;
    }
}
