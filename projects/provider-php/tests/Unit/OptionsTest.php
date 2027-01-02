<?php

declare(strict_types=1);

namespace Biatec\Feature\Tests\Unit;

use Biatec\Feature\Internal\Text;
use Biatec\Feature\Options;
use Biatec\Feature\SystemClock;
use InvalidArgumentException;
use PHPUnit\Framework\Attributes\DataProvider;

final class OptionsTest extends \PHPUnit\Framework\TestCase
{
    /** @return iterable<array{array<string, mixed>}> */
    public static function refused(): iterable
    {
        foreach ([
            ['url' => 'edge:8080'], ['url' => ''], ['key' => "  \n"], ['key' => "a\nb"], ['timeout' => 0], ['cacheTtl' => -1],
            ['backoff' => -1], ['maxBackoff' => 1], ['closeTimeout' => -1], ['maxAge' => 0],
        ] as $options) {
            yield [$options];
        }
    }

    #[DataProvider('refused')]
    public function testRefusesSettingsThatCouldNotWork(array $options): void
    {
        $this->expectException(InvalidArgumentException::class);
        new Options(...($options + ['url' => 'http://edge', 'key' => 'k']));
    }

    public function testTrimsAsEcmaScriptDoes(): void
    {
        $all = "\u{9}\u{A}\u{B}\u{C}\u{D} \u{A0}\u{1680}\u{2000}\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}";

        self::assertSame("k \u{85}", Text::trim($all . "k \u{85}" . $all));
        self::assertSame("\0k\0", Text::trim("\0k\0"));
        self::assertSame("\xff ", Text::trim("\xff "));
        self::assertSame('https://e/p', (new Options('https://e/p//', 'k'))->url);
    }

    public function testTheClock(): void
    {
        self::assertEqualsWithDelta(time() * 1000, (new SystemClock())->now(), 5000);
    }
}
