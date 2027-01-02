<?php

declare(strict_types=1);

namespace Biatec\Feature\Conformance;

use RuntimeException;
use stdClass;

/** The flags of the suites, which `node scripts/fetch-conformance.mjs` downloads. */
final class Flags
{
    private static function downloaded(string $path): stdClass
    {
        $file = __DIR__ . '/../../../.conformance/openfeature/' . $path;
        if (!is_file($file)) {
            throw new RuntimeException('the specification is missing, run: node scripts/fetch-conformance.mjs');
        }

        return json_decode((string) file_get_contents($file), false, 64, JSON_THROW_ON_ERROR);
    }

    public static function canonical(): stdClass
    {
        return self::downloaded('assets/provider-tck/flags/canonical-flags.json')->flags;
    }

    /** Appendix B writes the targeting in CEL. These are the same rules in JsonLogic. */
    public static function appendixB(): stdClass
    {
        $macrosoft = ['==' => [['var' => 'email'], 'ballmer@macrosoft.com']];
        $cel = [
            "email == 'ballmer@macrosoft.com' ? 'zero' : ''" => ['if' => [$macrosoft, 'zero', null]],
            "!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''" =>
                ['if' => [['and' => [['!' => [['var' => 'customer']]], $macrosoft, ['>' => [['var' => 'age'], 10]]]], 'internal', null]],
        ];
        $flags = new stdClass();
        foreach ((array) self::downloaded('assets/gherkin/test-flags.json') as $key => $flag) {
            $rule = $flag->contextEvaluator ?? null;
            if ($rule !== null && !isset($cel[$rule])) {
                throw new RuntimeException("no translation for the rule of $key: $rule");
            }
            $flags->{$key} = (object) array_filter([
                'state' => ($flag->disabled ?? false) ? 'DISABLED' : 'ENABLED',
                'variants' => $flag->variants,
                'defaultVariant' => $flag->defaultVariant ?? null,
                'targeting' => $rule === null ? null : self::objects($cel[$rule]),
                'metadata' => $flag->flagMetadata ?? null,
            ], static fn (mixed $value): bool => $value !== null);
        }
        // Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
        $is = static fn (string $name, mixed $value): array => ['==' => [['var' => $name], $value]];
        $flags->{'context-aware'} = (object) [
            'variants' => (object) ['internal' => 'INTERNAL', 'external' => 'EXTERNAL'],
            'defaultVariant' => 'external',
            'targeting' => self::objects(['if' => [['and' => [$is('fn', 'Sulisław'), $is('ln', 'Świętopełk'), $is('age', 29), $is('customer', 'false')]], 'internal', null]]),
        ];

        return $flags;
    }

    private static function objects(array $value): mixed
    {
        return json_decode(json_encode($value, JSON_THROW_ON_ERROR), false, 64, JSON_THROW_ON_ERROR);
    }
}
