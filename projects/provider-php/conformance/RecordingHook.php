<?php

declare(strict_types=1);

namespace Biatec\Feature\Conformance;

use OpenFeature\interfaces\flags\EvaluationContext;
use OpenFeature\interfaces\hooks\Hook;
use OpenFeature\interfaces\hooks\HookContext;
use OpenFeature\interfaces\hooks\HookHints;
use OpenFeature\interfaces\provider\ResolutionDetails;
use Throwable;

/** Notes the stages that ran. */
final class RecordingHook implements Hook
{
    /** @param list<string> $order */
    public function __construct(private array &$order, private readonly string $name)
    {
    }

    public function before(HookContext $context, HookHints $hints): ?EvaluationContext
    {
        $this->order[] = "{$this->name}:before";

        return null;
    }

    public function after(HookContext $context, ResolutionDetails $details, HookHints $hints): void
    {
        $this->order[] = "{$this->name}:after";
    }

    public function error(HookContext $context, Throwable $error, HookHints $hints): void
    {
        $this->order[] = "{$this->name}:error";
    }

    public function finally(HookContext $context, HookHints $hints): void
    {
        $this->order[] = "{$this->name}:finally";
    }

    public function supportsFlagValueType(string $flagValueType): bool
    {
        return true;
    }
}
