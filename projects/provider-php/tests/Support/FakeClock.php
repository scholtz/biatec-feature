<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Support;

use Biatec\Feature\Clock;

final class FakeClock implements Clock
{
    public function __construct(public int $time = 1_800_000_000_000)
    {
    }

    public function now(): int
    {
        return $this->time;
    }
}
