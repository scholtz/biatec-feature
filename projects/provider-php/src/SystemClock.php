<?php

declare(strict_types=1);

namespace Biatec\Feature;

final class SystemClock implements Clock
{
    public function now(): int
    {
        return (int) (microtime(true) * 1000);
    }
}
