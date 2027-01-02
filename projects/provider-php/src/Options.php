<?php

declare(strict_types=1);

namespace Biatec\Feature;

use Biatec\Feature\Internal\Text;
use InvalidArgumentException;

/** Settings of the provider. Durations are in milliseconds. */
final class Options
{
    public readonly string $url;

    public readonly string $key;

    /**
     * @param string $url Base address of the HTTP port of the edge, usually `http://…:8080`.
     * @param string $key Server SDK key. Characters that `String.prototype.trim` removes are removed.
     * @param int $timeout Longest time of one evaluation request, connecting included.
     * @param int $cacheTtl How long an answer is used without asking the edge again; 0 turns the
     *     evaluation cache off. Needs a PSR-16 cache.
     * @param bool $fallback Use the last answer from the PSR-16 cache when the edge is unreachable.
     * @param int $maxAge Older answers are not used as fallback, and leave the cache; 30 days.
     * @param int $backoff Pause after the edge was unreachable, doubled up to `maxBackoff`.
     * @param int $closeTimeout Longest time for the delivery of the tracked events.
     * @param bool $errorHooks Run the `error` hooks for a failed evaluation. The client of the PHP
     *     SDK runs them only for a thrown error, and then the reason is `Error` and not `ERROR`, the
     *     flag metadata is lost and the SDK logs the error.
     */
    public function __construct(
        string $url,
        string $key,
        public readonly int $timeout = 2000,
        public readonly int $cacheTtl = 0,
        public readonly bool $fallback = false,
        public readonly int $maxAge = 2_592_000_000,
        public readonly int $backoff = 500,
        public readonly int $maxBackoff = 30000,
        public readonly int $closeTimeout = 5000,
        public readonly bool $errorHooks = false,
    ) {
        $this->url = rtrim($url, '/');
        $this->key = Text::trim($key);
        if (preg_match('~^https?://[^\s]+$~i', $this->url) !== 1) {
            throw new InvalidArgumentException('url has to be the http or https address of the edge');
        }
        // A key that no header can hold could never work.
        if ($this->key === '' || preg_match('/^[\x20-\x7e\x80-\xff]+$/D', $this->key) !== 1) {
            throw new InvalidArgumentException('key is empty or has characters that a header cannot hold');
        }
        if ($timeout < 1 || $cacheTtl < 0 || $backoff < 0 || $maxBackoff < $backoff || $closeTimeout < 0) {
            throw new InvalidArgumentException('a duration is out of range');
        }
        if ($maxAge < 1) {
            throw new InvalidArgumentException('maxAge has to be positive');
        }
    }
}
