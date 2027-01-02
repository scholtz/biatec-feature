import {
  createEvaluationEvent,
  type EvaluationDetails,
  type FlagValue,
  type Hook,
  type HookContext,
  type Logger,
  TelemetryAttribute,
  TypeMismatchError,
} from '@openfeature/server-sdk';

export interface LoggingHookOptions {
  /** Adds the evaluation context to what is logged. It often holds personal data, so it is left out by default. */
  includeEvaluationContext?: boolean;
  /** Where to log; without it the logger of the SDK. */
  logger?: Logger;
}

/** The logging hook of Appendix A of the specification. The server SDK has none. */
export function loggingHook(options: LoggingHookOptions = {}): Hook {
  const log = (level: 'debug' | 'error', stage: string, context: Readonly<HookContext>, more: Record<string, unknown>) => {
    try {
      const record = {
        stage,
        domain: context.clientMetadata.domain,
        provider_name: context.providerMetadata.name,
        flag_key: context.flagKey,
        default_value: context.defaultValue,
        ...(options.includeEvaluationContext ? { evaluation_context: context.context } : {}),
        ...more,
      };
      (options.logger ?? context.logger)[level](JSON.stringify(record));
    } catch {
      // A value that cannot be written as text must not change the evaluation.
    }
  };
  return {
    before: (context) => log('debug', 'before', context, {}),
    after: (context, { reason, variant, value }) => log('debug', 'after', context, { reason, variant, value }),
    error: (context, error) => log('error', 'error', context, {
      error_code: (error as { code?: string })?.code ?? 'GENERAL',
      error_message: (error as Error)?.message,
    }),
  };
}

export interface TelemetryEvent {
  name: string;
  attributes: Record<string, string | number | boolean>;
}

export interface TelemetryHookOptions {
  /** Takes each evaluation, for example as an event of the current span of OpenTelemetry. */
  emit(event: TelemetryEvent): void;
  /** Leaves the value of the flag out, where it may be large or confidential. */
  excludeValue?: boolean;
  /** Leaves the identifier of the subject out, which is the targeting key. */
  excludeContextId?: boolean;
}

/**
 * The telemetry hook of Appendix D: one event `feature_flag.evaluation` for each evaluation, with the
 * attributes of the OpenTelemetry conventions. It has no dependency on OpenTelemetry.
 */
export function telemetryHook(options: TelemetryHookOptions): Hook {
  return {
    finally: (context: Readonly<HookContext>, details: EvaluationDetails<FlagValue>) => {
      try {
        const event = createEvaluationEvent(context, details) as TelemetryEvent;
        if (options.excludeValue) delete event.attributes[TelemetryAttribute.VALUE];
        if (options.excludeContextId) delete event.attributes[TelemetryAttribute.CONTEXT_ID];
        options.emit(event);
      } catch (error) {
        context.logger.debug(`Biatec Feature: telemetry of an evaluation failed: ${(error as Error).message}`);
      }
    },
  };
}

/**
 * Gives the default value with `TYPE_MISMATCH` when a provider answers with another type (specification
 * 1.3.4), which the server SDK does not check. The Biatec provider checks by itself; this is for others.
 */
export const typeCheckHook: Hook = Object.freeze({
  after: (context: Readonly<HookContext>, details: EvaluationDetails<FlagValue>) => {
    if (typeof details.value !== context.flagValueType) {
      throw new TypeMismatchError(`the provider answered ${typeof details.value} where ${context.flagValueType} was asked for`);
    }
  },
});
