<?php

declare(strict_types=1);

namespace Biatec\Feature;

/**
 * The lifecycle events of the provider. The PHP SDK has no provider events, so the provider has
 * them itself. There is no configuration change event: over OFREP there is nothing that tells of it.
 */
enum ProviderEvent: string
{
    case Ready = 'PROVIDER_READY';
    case Error = 'PROVIDER_ERROR';
    case Stale = 'PROVIDER_STALE';
}
