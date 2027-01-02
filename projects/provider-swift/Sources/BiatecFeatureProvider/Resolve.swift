import Foundation
import OpenFeature

/// Flag metadata holds booleans, texts and numbers only.
private func metadata(_ values: [String: JSONValue]) -> [String: FlagMetadataValue] {
    values.compactMapValues { value in
        switch value {
        case .bool(let flag): return .boolean(flag)
        case .string(let text): return .string(text)
        case .int(let number): return .integer(number)
        case .double(let number): return .double(number)
        default: return nil
        }
    }
}

/// One value of the held ones, as OpenFeature gives it. What is wrong is thrown, so that the
/// `error` hooks of the SDK run.
///
/// - Parameters:
///   - convert: The value of the flag as the type asked for, or nothing when it is of another one.
///   - cached: Whether the values are from the cache and the edge has not confirmed them.
func resolve<T>(
    _ flags: [String: Flag], _ key: String, _ fallback: T, cached: Bool, convert: (JSONValue) -> T?
) throws -> ProviderEvaluation<T> {
    guard let flag = flags[key] else { throw OpenFeatureError.flagNotFoundError(key: key) }
    if let code = flag.errorCode {
        let message = flag.errorDetails ?? code
        switch errorCode(code) {
        case .flagNotFound: throw OpenFeatureError.flagNotFoundError(key: key)
        case .parseError: throw OpenFeatureError.parseError(message: message)
        case .typeMismatch: throw OpenFeatureError.typeMismatchError
        case .targetingKeyMissing: throw OpenFeatureError.targetingKeyMissingError
        case .invalidContext: throw OpenFeatureError.invalidContextError
        default: throw OpenFeatureError.generalError(message: message)
        }
    }
    var values = flag.metadata ?? [:]
    // OFREP has no DEFAULT in its list of reasons, so the edge says it in the metadata.
    var reason = flag.reason
    if reason == "UNKNOWN", values["reason"] == .string("DEFAULT") {
        reason = Reason.defaultReason.rawValue
        values["reason"] = nil
    }
    if cached { reason = Reason.cached.rawValue }
    // Without a value the default of the application applies, for example for a flag that is off.
    var value = fallback
    if let held = flag.value {
        guard let converted = convert(held) else { throw OpenFeatureError.typeMismatchError }
        value = converted
    }
    return ProviderEvaluation(value: value, flagMetadata: metadata(values), variant: flag.variant, reason: reason)
}

/// Integers and floating point numbers are kept apart: an integer is also a float, and a number
/// without a fraction is also an integer. A fraction is never cut off.
enum Convert {
    static func boolean(_ value: JSONValue) -> Bool? {
        if case .bool(let flag) = value { return flag }
        return nil
    }

    static func string(_ value: JSONValue) -> String? { value.string }

    static func integer(_ value: JSONValue) -> Int64? {
        switch value {
        case .int(let number): return number
        case .double(let number): return Int64(exactly: number)
        default: return nil
        }
    }

    static func double(_ value: JSONValue) -> Double? {
        switch value {
        case .int(let number): return Double(number)
        case .double(let number): return number
        default: return nil
        }
    }

    /// A structure evaluation answers objects and lists.
    static func structure(_ value: JSONValue) -> Value? {
        switch value {
        case .object, .array: return value.sdkValue
        default: return nil
        }
    }
}
