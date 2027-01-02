<?php

declare(strict_types=1);

namespace Biatec\Feature\Tracking;

/** Takes tracked events and delivers them to the edge. */
interface EventCollector
{
    /** @param array<array-key, mixed> $fields custom fields of the event */
    public function track(string $name, string $targetingKey, float $value, array $fields): void;

    /** Delivers what is queued, in at most the given milliseconds. */
    public function flush(int $timeout): void;
}
