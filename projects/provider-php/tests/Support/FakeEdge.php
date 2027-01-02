<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Support;

use RuntimeException;

/** A server on a port of this computer that answers as the edge does, and can disappear. */
final class FakeEdge
{
    /** @var resource|null */
    private $process;
    private readonly string $directory;
    private readonly int $port;

    public function __construct(private readonly object $flags, private readonly string $key = 'server-key')
    {
        $this->directory = sys_get_temp_dir() . '/biatec-fake-edge-' . bin2hex(random_bytes(6));
        mkdir($this->directory);
        $this->write($flags, 1);
        $socket = stream_socket_server('tcp://127.0.0.1:0');
        if ($socket === false) {
            throw new RuntimeException('no free port');
        }
        $this->port = (int) substr((string) strrchr((string) stream_socket_get_name($socket, false), ':'), 1);
        fclose($socket);
    }

    public function url(): string
    {
        return "http://127.0.0.1:{$this->port}";
    }

    public function key(): string
    {
        return $this->key;
    }

    public function start(): void
    {
        if ($this->process !== null) {
            return;
        }
        $process = proc_open(
            [PHP_BINARY, '-S', "127.0.0.1:{$this->port}", __DIR__ . '/fake-edge-router.php'],
            [1 => ['file', $this->directory . '/server.log', 'a'], 2 => ['file', $this->directory . '/server.log', 'a']],
            $pipes,
            null,
            ['FAKE_EDGE_DIRECTORY' => $this->directory],
        );
        if ($process === false) {
            throw new RuntimeException('the fake edge did not start');
        }
        $this->process = $process;
        for ($attempt = 0; $attempt < 500; $attempt++) {
            $connection = @fsockopen('127.0.0.1', $this->port);
            if ($connection !== false) {
                fclose($connection);

                return;
            }
            usleep(10_000);
        }
        throw new RuntimeException('the fake edge does not listen');
    }

    public function stop(): void
    {
        if ($this->process !== null) {
            proc_terminate($this->process, 9);
            proc_close($this->process);
            $this->process = null;
        }
    }

    public function reset(): void
    {
        $this->write($this->flags, 1);
    }

    public function clearRequests(): void
    {
        @unlink($this->directory . '/requests.log');
    }

    /** @return array<string, mixed> the context of the last evaluation that arrived */
    public function lastContext(): array
    {
        $lines = is_file($this->directory . '/requests.log') ? file($this->directory . '/requests.log', FILE_IGNORE_NEW_LINES) : [];
        foreach (array_reverse($lines ?: []) as $line) {
            $request = json_decode($line, true);
            if (str_starts_with($request['path'], '/ofrep/')) {
                return json_decode($request['body'], true)['context'];
            }
        }

        return [];
    }

    private function write(object $flags, int $revision): void
    {
        file_put_contents(
            $this->directory . '/state.json',
            json_encode(['key' => $this->key, 'revision' => $revision, 'flags' => $flags], JSON_PRESERVE_ZERO_FRACTION | JSON_THROW_ON_ERROR),
        );
    }

    public function __destruct()
    {
        $this->stop();
        array_map('unlink', glob($this->directory . '/*') ?: []);
        @rmdir($this->directory);
    }
}
