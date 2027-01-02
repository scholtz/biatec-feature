<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Unit;

use Biatec\Feature\ProviderStatus;
use Biatec\Feature\Tests\Support\FakeTransport;
use Biatec\Feature\Version;
use DateTimeImmutable;
use DateTimeZone;
use OpenFeature\implementation\flags\Attributes;
use OpenFeature\implementation\flags\EvaluationContext;
use PHPUnit\Framework\Attributes\DataProvider;
use stdClass;

final class EvaluationTest extends TestCase
{
    public function testSendsTheKeyTheContextAndTheFlag(): void
    {
        $this->edge->will(FakeTransport::value(true));
        $date = new DateTimeImmutable('2027-01-02 16:04:05.5', new DateTimeZone('Europe/Bratislava'));
        $context = new EvaluationContext('user-1', new Attributes([
            'when' => $date, 'nested' => ['list' => [$date, 1, 1.0], 'empty' => new stdClass()], 'none' => null,
        ]));
        $details = $this->provider(key: "\t server-key\u{A0}\n")->resolveBooleanValue('a b/c?', false, $context);

        self::assertTrue($details->getValue());
        self::assertSame(['on', 'STATIC', null], [$details->getVariant(), $details->getReason(), $details->getError()]);
        $request = $this->edge->requests[0];
        self::assertSame('http://edge:8080/ofrep/v1/evaluate/flags/a%20b%2Fc%3F', $request['url']);
        self::assertSame('Bearer server-key', $request['headers']['Authorization']);
        self::assertSame('biatec-feature-php/' . Version::VERSION, $request['headers']['User-Agent']);
        self::assertSame(2000, $request['timeout']);
        self::assertSame(
            '{"context":{"when":"2027-01-02T15:04:05.500Z","nested":{"list":["2027-01-02T15:04:05.500Z",1,1.0],"empty":{}},"none":null,"targetingKey":"user-1"}}',
            $request['body'],
        );
    }

    public function testNoContextIsAnEmptyObject(): void
    {
        $this->edge->will(FakeTransport::value(true));
        $provider = $this->provider();
        $provider->resolveBooleanValue('flag', false);
        $provider->resolveBooleanValue('flag', false, new EvaluationContext());

        self::assertSame(['{"context":{}}', '{"context":{}}'], array_column($this->edge->requests, 'body'));
    }

    /** @return iterable<string, array{mixed}> */
    public static function unsendable(): iterable
    {
        yield 'not a number' => [NAN];
        yield 'an object' => [new self('x')];
        yield 'not UTF-8' => ["\xff"];
        $deep = [];
        for ($i = 0; $i < 80; $i++) {
            $deep = [$deep];
        }
        yield 'too deep' => [$deep];
    }

    #[DataProvider('unsendable')]
    public function testAContextThatCannotBeSentIsInvalid(mixed $value): void
    {
        $details = $this->provider()->resolveStringValue('flag', 'x', new EvaluationContext(null, new Attributes(['a' => $value])));

        self::assertSame('INVALID_CONTEXT', $details->getError()?->getResolutionErrorCode()->getValue());
        self::assertSame(['x', 'ERROR'], [$details->getValue(), $details->getReason()]);
        self::assertSame([], $this->edge->requests);
    }

    /** @return iterable<string, array{string, string, mixed, mixed}> method, JSON of the value, default, answer or null for TYPE_MISMATCH */
    public static function types(): iterable
    {
        yield 'boolean' => ['resolveBooleanValue', 'false', true, false];
        yield 'string' => ['resolveStringValue', '""', 'x', ''];
        yield 'integer' => ['resolveIntegerValue', '0', 1, 0];
        yield 'whole float as integer' => ['resolveIntegerValue', '10.0', 1, 10];
        yield 'huge integer' => ['resolveIntegerValue', '9007199254740991', 1, 9007199254740991];
        yield 'fraction as integer' => ['resolveIntegerValue', '0.5', 1, null];
        yield 'beyond 64 bits' => ['resolveIntegerValue', '1e30', 1, null];
        yield 'float' => ['resolveFloatValue', '0.5', 1.0, 0.5];
        yield 'integer as float' => ['resolveFloatValue', '10', 1.0, 10.0];
        yield 'object' => ['resolveObjectValue', '{"a":{"b":[1]},"c":{}}', [], ['a' => ['b' => [1]], 'c' => []]];
        yield 'list as object' => ['resolveObjectValue', '[1]', [], null];
        yield 'null' => ['resolveStringValue', 'null', 'x', null];
        yield 'string as boolean' => ['resolveBooleanValue', '"true"', false, null];
        yield 'number as string' => ['resolveStringValue', '1', 'x', null];
        yield 'boolean as float' => ['resolveFloatValue', 'true', 1.0, null];
    }

    #[DataProvider('types')]
    public function testAnswersOnlyTheTypeThatWasAskedFor(string $method, string $json, mixed $default, mixed $expected): void
    {
        $this->edge->will(FakeTransport::response(200, '{"key":"flag","reason":"STATIC","variant":"v","value":' . $json . '}'));
        $details = $this->provider()->{$method}('flag', $default);

        if ($expected === null) {
            self::assertSame('TYPE_MISMATCH', $details->getError()?->getResolutionErrorCode()->getValue());
            self::assertSame([$default, 'ERROR', null], [$details->getValue(), $details->getReason(), $details->getVariant()]);
        } else {
            self::assertSame($expected, $details->getValue());
            self::assertNull($details->getError());
        }
    }

    public function testDefaultReasonAndMetadata(): void
    {
        $this->edge->will(FakeTransport::response(200, [
            'key' => 'flag', 'reason' => 'UNKNOWN',
            'metadata' => ['reason' => 'DEFAULT', 'revision' => 7, 'experiment' => 'e', 'ratio' => 0.5, 'on' => true, 'list' => [1], 'none' => null],
        ]));
        $details = $this->provider()->resolveStringValue('flag', 'mine');

        self::assertSame(['mine', 'DEFAULT', null, null], [$details->getValue(), $details->getReason(), $details->getVariant(), $details->getError()]);
        self::assertSame(['revision' => 7, 'experiment' => 'e', 'ratio' => 0.5, 'on' => true], $details->getMetadata());
    }

    public function testDisabledGivesTheDefaultOfTheApplication(): void
    {
        $this->edge->will(FakeTransport::response(200, ['key' => 'flag', 'reason' => 'DISABLED']));
        $details = $this->provider()->resolveIntegerValue('flag', 3);

        self::assertSame([3, 'DISABLED', null, null], [$details->getValue(), $details->getReason(), $details->getVariant(), $details->getError()]);
    }

    /** @return iterable<string, array{int, string, string}> */
    public static function errors(): iterable
    {
        yield 'no such flag' => [404, '{"errorCode":"FLAG_NOT_FOUND","errorDetails":"no flag"}', 'FLAG_NOT_FOUND'];
        yield 'targeting' => [400, '{"errorCode":"PARSE_ERROR"}', 'PARSE_ERROR'];
        yield 'context' => [400, '{"errorCode":"INVALID_CONTEXT"}', 'INVALID_CONTEXT'];
        yield 'unknown code' => [400, '{"errorCode":"NEW"}', 'GENERAL'];
        yield 'no body' => [400, 'nonsense', 'GENERAL'];
        yield 'too large' => [413, '', 'INVALID_CONTEXT'];
        yield 'a wrong address' => [404, 'page not found', 'GENERAL'];
        yield 'a server error' => [500, '', 'GENERAL'];
        yield 'not an answer' => [200, '<html>', 'GENERAL'];
        yield 'an error in a 200' => [200, '{"key":"flag","errorCode":"GENERAL","errorDetails":"broken"}', 'GENERAL'];
        yield 'an unknown error in a 200' => [200, '{"key":"flag","errorCode":"NEW"}', 'GENERAL'];
    }

    #[DataProvider('errors')]
    public function testErrorsAnswerTheDefault(int $status, string $body, string $code): void
    {
        $this->edge->will(FakeTransport::response($status, $body));
        $details = $this->provider()->resolveBooleanValue('flag', true);

        self::assertSame([true, 'ERROR'], [$details->getValue(), $details->getReason()]);
        self::assertSame($code, $details->getError()?->getResolutionErrorCode()->getValue());
    }

    public function testAnEmptyKeyIsNotFoundWithoutARequest(): void
    {
        $details = $this->provider()->resolveBooleanValue('', true);

        self::assertSame('FLAG_NOT_FOUND', $details->getError()?->getResolutionErrorCode()->getValue());
        self::assertSame([], $this->edge->requests);
    }

    public function testAFailingTransportNeverThrows(): void
    {
        $this->edge->will(static fn (): never => throw new \LogicException('a bug'));
        $details = $this->provider()->resolveBooleanValue('flag', true);

        self::assertSame('GENERAL', $details->getError()?->getResolutionErrorCode()->getValue());
        self::assertSame('error', $this->logger->records[0][0]);
    }

    public function testMetadataName(): void
    {
        self::assertSame('Biatec Feature', $this->provider()->getMetadata()->getName());
        self::assertSame(ProviderStatus::NotReady, $this->provider()->status());
    }
}
