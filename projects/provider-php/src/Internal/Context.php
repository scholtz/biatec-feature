<?php

declare(strict_types=1);

namespace Biatec\Feature\Internal;

use DateTimeImmutable;
use DateTimeInterface;
use DateTimeZone;
use InvalidArgumentException;
use OpenFeature\interfaces\flags\EvaluationContext;
use stdClass;

/** @internal The evaluation context as it is sent, and as it is a part of a cache key. */
final class Context
{
    /** Deeper than this, and also a circle of references, cannot be sent. */
    private const MAX_DEPTH = 64;
    public const CACHE_DEPTH = 32;
    public const CACHE_LENGTH = 4096;

    /**
     * @return array<array-key, mixed>
     * @throws InvalidArgumentException for values that cannot be written faithfully
     */
    public static function values(?EvaluationContext $context): array
    {
        if ($context === null) {
            return [];
        }
        $values = self::normalise($context->getAttributes()->toArray());
        $targetingKey = $context->getTargetingKey();
        if ($targetingKey !== null && $targetingKey !== '') {
            $values['targetingKey'] = $targetingKey;
        }

        return $values;
    }

    /**
     * Dates become ISO 8601 text in UTC with milliseconds, also inside maps and lists.
     *
     * @param array<array-key, mixed> $values
     * @return array<array-key, mixed>
     * @throws InvalidArgumentException for values that cannot be written faithfully
     */
    public static function normalise(array $values): array
    {
        return self::members($values, 1);
    }

    /**
     * The text of the context with sorted members, or null when it is too long or too deep to be
     * a cache key.
     *
     * @param array<array-key, mixed> $values
     */
    public static function canonical(array $values): ?string
    {
        if (self::depth($values) > self::CACHE_DEPTH) {
            return null;
        }
        $text = Text::json((object) self::sorted($values));

        return strlen($text) > self::CACHE_LENGTH ? null : $text;
    }

    /**
     * @param array<array-key, mixed> $values
     * @return array<array-key, mixed>
     */
    private static function members(array $values, int $depth): array
    {
        if ($depth > self::MAX_DEPTH) {
            throw new InvalidArgumentException('the context is nested too deeply');
        }

        return array_map(static fn (mixed $value): mixed => self::value($value, $depth), $values);
    }

    private static function value(mixed $value, int $depth): mixed
    {
        if ($value instanceof DateTimeInterface) {
            return DateTimeImmutable::createFromInterface($value)
                ->setTimezone(new DateTimeZone('UTC'))
                ->format('Y-m-d\TH:i:s.v\Z');
        }
        if (is_array($value)) {
            return self::members($value, $depth + 1);
        }
        if ($value instanceof stdClass) {
            return (object) self::members((array) $value, $depth + 1);
        }
        if ($value === null || is_bool($value) || is_int($value) || is_string($value) || (is_float($value) && is_finite($value))) {
            return $value;
        }

        throw new InvalidArgumentException('the context holds a value that JSON cannot hold: ' . get_debug_type($value));
    }

    private static function depth(mixed $value): int
    {
        if (!is_array($value) && !$value instanceof stdClass) {
            return 0;
        }
        $deepest = 0;
        foreach ((array) $value as $item) {
            $deepest = max($deepest, self::depth($item));
        }

        return $deepest + 1;
    }

    private static function sorted(mixed $value): mixed
    {
        if ($value instanceof stdClass) {
            return (object) self::sorted((array) $value);
        }
        if (!is_array($value)) {
            return $value;
        }
        if (!array_is_list($value)) {
            ksort($value, SORT_STRING);
        }

        return array_map(self::sorted(...), $value);
    }
}
