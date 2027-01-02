<?php

// Runs the Gherkin suites. The numbers are what must happen: a scenario that is lost, or pending
// without anybody deciding it, fails the run as a failed one does. Why a scenario is pending is
// said in the step that says so.
declare(strict_types=1);

$expected = [
    'appendix-b' => ['passed' => 98, 'pending' => 34],
    'provider' => ['passed' => 64, 'pending' => 1],
];
$failed = false;
$root = dirname(__DIR__);
foreach ($expected as $suite => $counts) {
    $output = [];
    exec(PHP_BINARY . ' ' . escapeshellarg("$root/vendor/bin/behat") . ' --config=' . escapeshellarg("$root/behat.php")
        . " --suite=$suite --format=progress --no-colors 2>&1", $output);
    $text = implode("\n", $output);
    echo "$text\n";
    preg_match('/^(\d+) scenarios? \(([^)]*)\)/m', $text, $summary);
    $actual = [];
    foreach (explode(', ', $summary[2] ?? '') as $part) {
        if (preg_match('/^(\d+) (\w+)$/', $part, $found)) {
            $actual[$found[2]] = (int) $found[1];
        }
    }
    echo "$suite: " . json_encode($actual) . "\n";
    if ($actual != array_filter($counts)) {
        echo "$suite: expected " . json_encode($counts) . "\n";
        $failed = true;
    }
}
exit($failed ? 1 : 0);
