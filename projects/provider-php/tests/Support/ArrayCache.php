<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Support;

use DateInterval;
use Psr\SimpleCache\CacheInterface;
use RuntimeException;

/** A PSR-16 cache in memory that can fail. */
final class ArrayCache implements CacheInterface
{
    /** @var array<string, mixed> */
    public array $items = [];
    /** @var array<string, int|null> */
    public array $ttls = [];
    public bool $broken = false;

    public function get(string $key, mixed $default = null): mixed
    {
        $this->check($key);

        return $this->items[$key] ?? $default;
    }

    public function set(string $key, mixed $value, null|int|DateInterval $ttl = null): bool
    {
        $this->check($key);
        $this->items[$key] = $value;
        $this->ttls[$key] = is_int($ttl) ? $ttl : null;

        return true;
    }

    public function delete(string $key): bool
    {
        $this->check($key);
        unset($this->items[$key]);

        return true;
    }

    public function clear(): bool
    {
        $this->items = [];

        return true;
    }

    public function getMultiple(iterable $keys, mixed $default = null): iterable
    {
        foreach ($keys as $key) {
            yield $key => $this->get($key, $default);
        }
    }

    public function setMultiple(iterable $values, null|int|DateInterval $ttl = null): bool
    {
        foreach ($values as $key => $value) {
            $this->set($key, $value, $ttl);
        }

        return true;
    }

    public function deleteMultiple(iterable $keys): bool
    {
        foreach ($keys as $key) {
            $this->delete($key);
        }

        return true;
    }

    public function has(string $key): bool
    {
        return isset($this->items[$key]);
    }

    private function check(string $key): void
    {
        if ($this->broken) {
            throw new RuntimeException('the cache is broken');
        }
        // What PSR-16 guarantees.
        if (preg_match('/^[A-Za-z0-9_.]{1,64}$/D', $key) !== 1) {
            throw new RuntimeException('not a portable key: ' . $key);
        }
    }
}
