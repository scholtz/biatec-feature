<?php

declare(strict_types=1);

namespace Biatec\Feature\Cache;

use Biatec\Feature\Internal\Text;
use Psr\Log\LoggerInterface;
use Psr\SimpleCache\CacheInterface;
use Throwable;

/**
 * @internal What the provider keeps in the PSR-16 cache of the application. The value has the
 * layout of the Redis copy of docs/PROVIDERS.md: a text and its HMAC-SHA256 with the SDK key, so
 * that who can write to the cache and has no key cannot change what flags answer. A cache that
 * fails is logged and counts as empty.
 */
final class SignedCache
{
    public function __construct(
        private readonly ?CacheInterface $cache,
        private readonly string $url,
        private readonly string $key,
        private readonly LoggerInterface $logger,
    ) {
    }

    public function enabled(): bool
    {
        return $this->cache !== null;
    }

    /**
     * A key of at most 63 characters of the set that PSR-16 guarantees.
     *
     * @param list<string> $parts
     */
    public function id(array $parts): string
    {
        $text = Text::json([$this->url, hash('sha256', $this->key), ...$parts]);

        return 'bf.' . substr(hash('sha256', $text), 0, 60);
    }

    /** @return array<string, mixed>|null */
    public function read(string $id): ?array
    {
        try {
            $stored = $this->cache?->get($id);
            if (!is_string($stored)) {
                return null;
            }
            $value = json_decode($stored, true, 8, JSON_THROW_ON_ERROR);
            $text = $value['body'] ?? null;
            if (!is_string($text) || !is_string($value['mac'] ?? null) || !hash_equals($this->mac($text), $value['mac'])) {
                return null;
            }
            $body = json_decode($text, true, 8, JSON_THROW_ON_ERROR);

            // The id is signed too, so that a value cannot be moved to another key.
            return is_array($body) && ($body['id'] ?? null) === $id ? $body : null;
        } catch (Throwable $error) {
            $this->failed('read', $error);

            return null;
        }
    }

    /** @param array<string, mixed> $body */
    public function write(string $id, array $body, ?int $ttlSeconds): void
    {
        try {
            $text = Text::json(['id' => $id] + $body);
            $this->cache?->set($id, Text::json(['version' => 1, 'body' => $text, 'mac' => $this->mac($text)]), $ttlSeconds);
        } catch (Throwable $error) {
            $this->failed('write', $error);
        }
    }

    public function delete(string $id): void
    {
        try {
            $this->cache?->delete($id);
        } catch (Throwable $error) {
            $this->failed('delete', $error);
        }
    }

    private function mac(string $text): string
    {
        return base64_encode(hash_hmac('sha256', $text, $this->key, true));
    }

    private function failed(string $what, Throwable $error): void
    {
        $this->logger->warning('Biatec Feature: the cache could not ' . $what . ': ' . $error->getMessage());
    }
}
