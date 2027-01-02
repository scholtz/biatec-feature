<?php

declare(strict_types=1);

namespace Biatec\Feature;

interface Clock
{
    /** Milliseconds since 1970. */
    public function now(): int;
}
