import { ErrorCode, type FlagMetadata, type ResolutionDetails, StandardResolutionReasons } from '@openfeature/web-sdk';
import type { Flag } from './ofrep.js';

const codes = Object.values(ErrorCode) as string[];

/** Flag metadata holds booleans, texts and numbers only. */
function metadataOf(metadata: Record<string, unknown> | undefined): FlagMetadata {
  return Object.fromEntries(
    Object.entries(metadata ?? {}).filter(([, value]) => ['boolean', 'string', 'number'].includes(typeof value)),
  ) as FlagMetadata;
}

const failed = <T>(value: T, errorCode: ErrorCode, errorMessage: string, flagMetadata: FlagMetadata = {}): ResolutionDetails<T> =>
  ({ value, errorCode, errorMessage, reason: StandardResolutionReasons.ERROR, flagMetadata });

/**
 * One value of the held ones, as OpenFeature gives it.
 *
 * @param flags the held values; without them nothing has arrived
 * @param cached whether they are from the cache and the edge has not confirmed them
 */
export function resolve<T>(
  flags: Map<string, Flag> | undefined,
  key: string,
  fallback: T,
  type: 'boolean' | 'string' | 'number' | 'object',
  cached: boolean,
): ResolutionDetails<T> {
  if (!flags) return failed(fallback, ErrorCode.PROVIDER_NOT_READY, 'no values have arrived from the edge');
  const flag = flags.get(key);
  if (!flag) return failed(fallback, ErrorCode.FLAG_NOT_FOUND, `flag '${key}' not found`);
  const metadata = metadataOf(flag.metadata);
  if (flag.errorCode) {
    const code = codes.includes(flag.errorCode) ? (flag.errorCode as ErrorCode) : ErrorCode.GENERAL;
    return failed(fallback, code, flag.errorDetails ?? code, metadata);
  }
  // OFREP has no DEFAULT in its list of reasons, so the edge says it in the metadata.
  let reason = flag.reason;
  if (reason === 'UNKNOWN' && metadata.reason === 'DEFAULT') {
    reason = StandardResolutionReasons.DEFAULT;
    delete (metadata as Record<string, unknown>).reason;
  }
  const details = {
    variant: flag.variant,
    reason: cached ? StandardResolutionReasons.CACHED : reason,
    flagMetadata: metadata,
  };
  // Without a value the default of the code applies, for example for a flag that is off.
  if (flag.value === undefined) return { ...details, value: fallback };
  if (typeof flag.value !== type || flag.value === null) {
    return failed(fallback, ErrorCode.TYPE_MISMATCH, `flag '${key}' is not of the type ${type}`, metadata);
  }
  // A copy, so that the application cannot change what is held.
  return { ...details, value: (type === 'object' ? structuredClone(flag.value) : flag.value) as T };
}
