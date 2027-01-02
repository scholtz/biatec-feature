<?php

declare(strict_types=1);

namespace Biatec\Feature\Internal;

use JsonException;

/** @internal */
final class Text
{
    /** What ECMAScript `String.prototype.trim` removes, and nothing else (docs/PROVIDERS.md). */
    private const SPACE = '[\x{09}-\x{0D}\x{20}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]+';

    public static function trim(string $text): string
    {
        // Null for text that is not UTF-8: left as it is.
        return preg_replace('/^' . self::SPACE . '|' . self::SPACE . '$/Du', '', $text) ?? $text;
    }

    /** @throws JsonException */
    public static function json(mixed $value): string
    {
        return json_encode($value, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_PRESERVE_ZERO_FRACTION | JSON_THROW_ON_ERROR);
    }
}
