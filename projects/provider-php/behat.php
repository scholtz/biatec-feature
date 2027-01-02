<?php

declare(strict_types=1);

use Behat\Config\Config;
use Behat\Config\Profile;
use Behat\Config\Suite;
use Biatec\Feature\Conformance\AppendixBContext;
use Biatec\Feature\Conformance\ProviderContext;

// The suites that `node scripts/fetch-conformance.mjs` downloads.
$assets = __DIR__ . '/../../.conformance/openfeature/assets';

return (new Config())->withProfile(
    (new Profile('default'))
        ->withSuite((new Suite('appendix-b'))->withContexts(AppendixBContext::class)->withPaths($assets . '/gherkin'))
        ->withSuite((new Suite('provider'))->withContexts(ProviderContext::class)->withPaths($assets . '/provider-tck/gherkin')),
);
