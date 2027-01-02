<?php

declare(strict_types=1);

namespace Biatec\Feature;

enum ProviderStatus: string
{
    case NotReady = 'NOT_READY';
    case Ready = 'READY';
    case Stale = 'STALE';
    case Error = 'ERROR';
}
