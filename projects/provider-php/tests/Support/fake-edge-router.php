<?php

// The router of `php -S` for FakeEdge: it answers as the edge of Biatec Feature does over OFREP and
// for /v1/events. It is not the edge of the product; tests/E2e runs against that one.
declare(strict_types=1);

$directory = (string) getenv('FAKE_EDGE_DIRECTORY');
$state = json_decode((string) file_get_contents($directory . '/state.json'), false, 64, JSON_THROW_ON_ERROR);
$path = (string) parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
$body = (string) file_get_contents('php://input');
file_put_contents($directory . '/requests.log', json_encode(['path' => $path, 'body' => $body]) . "\n", FILE_APPEND | LOCK_EX);

$send = static function (int $status, array|object|null $answer = null): never {
    http_response_code($status);
    header('Content-Type: application/json');
    echo $answer === null ? '' : json_encode($answer, JSON_PRESERVE_ZERO_FRACTION | JSON_THROW_ON_ERROR);
    exit;
};
if (($_SERVER['HTTP_AUTHORIZATION'] ?? '') !== 'Bearer ' . $state->key) {
    $send(401);
}
if ($path === '/v1/events') {
    $send(202);
}
if (!preg_match('~^/ofrep/v1/evaluate/flags/([^/]+)$~D', $path, $match)) {
    $send(404);
}
$key = rawurldecode($match[1]);
$flag = $state->flags->{$key} ?? null;
if ($flag === null) {
    $send(404, ['key' => $key, 'errorCode' => 'FLAG_NOT_FOUND', 'errorDetails' => "flag '{$key}' not found"]);
}
$context = (array) (json_decode($body, false, 64, JSON_THROW_ON_ERROR)->context ?? []);

/** As much of JsonLogic as the flags of the suites need. */
$logic = static function (mixed $rule) use (&$logic, $context): mixed {
    if (!$rule instanceof stdClass) {
        return $rule;
    }
    $operator = array_key_first((array) $rule);
    $arguments = is_array($rule->{$operator}) ? $rule->{$operator} : [$rule->{$operator}];
    if ($operator === 'var') {
        return $context[$arguments[0]] ?? null;
    }
    if ($operator === 'if') {
        return $logic($arguments[0]) ? $logic($arguments[1]) : $logic($arguments[2] ?? null);
    }
    if ($operator === '==') {
        return $logic($arguments[0]) === $logic($arguments[1]);
    }
    if ($operator === '!') {
        return !$logic($arguments[0]);
    }
    if ($operator === '>') {
        return $logic($arguments[0]) > $logic($arguments[1]);
    }
    if ($operator === 'and') {
        foreach ($arguments as $argument) {
            if (!$logic($argument)) {
                return false;
            }
        }

        return true;
    }
    throw new LogicException("the fake edge does not know the operator {$operator}");
};

$metadata = (array) ($flag->metadata ?? []) + ['revision' => $state->revision];
$answer = ['key' => $key];
if (($flag->state ?? 'ENABLED') === 'DISABLED') {
    $send(200, $answer + ['reason' => 'DISABLED', 'metadata' => (object) $metadata]);
}
$variant = $flag->defaultVariant ?? null;
$reason = 'STATIC';
if (isset($flag->targeting)) {
    $chosen = $logic($flag->targeting);
    $reason = $chosen === null ? 'DEFAULT' : 'TARGETING_MATCH';
    $variant = $chosen ?? $variant;
}
if ($variant === null) {
    $reason = 'DEFAULT';
} else {
    $answer += ['value' => $flag->variants->{$variant}, 'variant' => $variant];
}
// OFREP has no DEFAULT, so the edge says it in the metadata.
if ($reason === 'DEFAULT') {
    $reason = 'UNKNOWN';
    $metadata['reason'] = 'DEFAULT';
}
$send(200, $answer + ['reason' => $reason, 'metadata' => (object) $metadata]);
