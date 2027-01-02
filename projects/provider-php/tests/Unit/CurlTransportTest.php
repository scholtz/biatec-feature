<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Unit;

use Biatec\Feature\Http\CurlTransport;
use Biatec\Feature\Http\TransportException;
use Biatec\Feature\Tests\Support\FakeEdge;

/** Over real connections. */
final class CurlTransportTest extends \PHPUnit\Framework\TestCase
{
    public function testSendsAndReadsAnAnswerOnOneConnectionAfterAnother(): void
    {
        $edge = new FakeEdge((object) ['..' => (object) ['variants' => (object) ['on' => true], 'defaultVariant' => 'on']]);
        $edge->start();
        $transport = new CurlTransport();
        $headers = ['Authorization' => 'Bearer server-key', 'Content-Type' => 'application/json'];

        // The flag `..` stays a flag and does not leave the path.
        $response = $transport->post($edge->url() . '/ofrep/v1/evaluate/flags/..', $headers, '{"context":{}}', 2000);
        self::assertSame(200, $response->status);
        self::assertSame(true, json_decode($response->body, true)['value']);
        self::assertNull($response->retryAfter);
        self::assertSame(401, $transport->post($edge->url() . '/v1/events', [], '{}', 2000)->status);

        $edge->stop();
        $this->expectException(TransportException::class);
        $transport->post($edge->url() . '/v1/events', $headers, '{}', 500);
    }

    public function testReadsRetryAfterAndStopsWaiting(): void
    {
        $server = stream_socket_server('tcp://127.0.0.1:0');
        $address = (string) stream_socket_get_name($server, false);
        $transport = new CurlTransport();

        // Nothing is answered: the request ends after its time.
        $started = microtime(true);
        try {
            $transport->post("http://$address/x", [], '{}', 300);
            self::fail('an answer');
        } catch (TransportException) {
            self::assertLessThan(3, microtime(true) - $started);
        }
        $this->expectException(TransportException::class);
        $transport->post('', [], '{}', 300);
    }

    public function testRetryAfterHeader(): void
    {
        $script = tempnam(sys_get_temp_dir(), 'router') . '.php';
        file_put_contents($script, '<?php http_response_code(429); header("Retry-After: 7");');
        $socket = stream_socket_server('tcp://127.0.0.1:0');
        $address = (string) stream_socket_get_name($socket, false);
        fclose($socket);
        $process = proc_open([PHP_BINARY, '-S', $address, $script], [2 => ['file', $script . '.log', 'a']], $pipes);
        try {
            for ($i = 0; $i < 500 && !($open = @stream_socket_client("tcp://$address")); $i++) {
                usleep(10_000);
            }
            $response = (new CurlTransport())->post("http://$address/", [], '{}', 2000);
            self::assertSame([429, '7'], [$response->status, $response->retryAfter]);
        } finally {
            proc_terminate($process, 9);
            proc_close($process);
            unlink($script);
        }
    }
}
