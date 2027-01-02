import Foundation
import OpenFeature

/// A value of JSON. Booleans, integers and other numbers are kept apart.
public enum JSONValue: Equatable, Sendable, Codable {
    case null
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    public init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if value.decodeNil() {
            self = .null
        } else if let flag = try? value.decode(Bool.self) {
            self = .bool(flag)
        } else if let number = try? value.decode(Int64.self) {
            self = .int(number)
        } else if let number = try? value.decode(Double.self) {
            self = .double(number)
        } else if let text = try? value.decode(String.self) {
            self = .string(text)
        } else if let list = try? value.decode([JSONValue].self) {
            self = .array(list)
        } else {
            self = .object(try value.decode([String: JSONValue].self))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var value = encoder.singleValueContainer()
        switch self {
        case .null: try value.encodeNil()
        case .bool(let flag): try value.encode(flag)
        case .int(let number): try value.encode(number)
        case .double(let number): try value.encode(number)
        case .string(let text): try value.encode(text)
        case .array(let list): try value.encode(list)
        case .object(let members): try value.encode(members)
        }
    }

    var object: [String: JSONValue]? {
        if case .object(let members) = self { return members }
        return nil
    }

    var string: String? {
        if case .string(let text) = self { return text }
        return nil
    }

    /// The text without spaces, with the names in order, so that equal values have one text.
    /// Nothing for a number that JSON cannot say.
    func compact() -> String? {
        var text = ""
        return write(into: &text) ? text : nil
    }

    private func write(into text: inout String) -> Bool {
        switch self {
        case .null: text += "null"
        case .bool(let flag): text += flag ? "true" : "false"
        case .int(let number): text += String(number)
        case .double(let number):
            guard number.isFinite else { return false }
            if number == number.rounded(), abs(number) < 1e15 {
                text += String(Int64(number))
            } else {
                text += String(number)
            }
        case .string(let value): Self.quote(value, into: &text)
        case .array(let list):
            text += "["
            for (index, item) in list.enumerated() {
                if index > 0 { text += "," }
                if !item.write(into: &text) { return false }
            }
            text += "]"
        case .object(let members):
            text += "{"
            for (index, name) in members.keys.sorted().enumerated() {
                if index > 0 { text += "," }
                Self.quote(name, into: &text)
                text += ":"
                if let member = members[name], !member.write(into: &text) { return false }
            }
            text += "}"
        }
        return true
    }

    private static func quote(_ value: String, into text: inout String) {
        text += "\""
        for scalar in value.unicodeScalars {
            switch scalar {
            case "\"": text += "\\\""
            case "\\": text += "\\\\"
            case "\u{8}": text += "\\b"
            case "\t": text += "\\t"
            case "\n": text += "\\n"
            case "\u{c}": text += "\\f"
            case "\r": text += "\\r"
            default:
                if scalar.value < 0x20 {
                    let hex = String(scalar.value, radix: 16)
                    text += "\\u" + String(repeating: "0", count: 4 - hex.count) + hex
                } else {
                    text.unicodeScalars.append(scalar)
                }
            }
        }
        text += "\""
    }
}

extension JSONValue {
    /// A value of the SDK as it is sent. A date is its ISO 8601 text in UTC with milliseconds.
    init(_ value: Value) {
        switch value {
        case .boolean(let flag): self = .bool(flag)
        case .string(let text): self = .string(text)
        case .integer(let number): self = .int(number)
        case .double(let number): self = .double(number)
        case .date(let date): self = .string(Self.iso8601(date))
        case .list(let list): self = .array(list.map { JSONValue($0) })
        case .structure(let members): self = .object(members.mapValues { JSONValue($0) })
        case .null: self = .null
        }
    }

    /// The value as the SDK gives it to the application.
    var sdkValue: Value {
        switch self {
        case .null: return .null
        case .bool(let flag): return .boolean(flag)
        case .int(let number): return .integer(number)
        case .double(let number): return .double(number)
        case .string(let text): return .string(text)
        case .array(let list): return .list(list.map(\.sdkValue))
        case .object(let members): return .structure(members.mapValues(\.sdkValue))
        }
    }

    private static func iso8601(_ date: Date) -> String {
        let format = ISO8601DateFormatter()
        format.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        format.timeZone = TimeZone(secondsFromGMT: 0)
        return format.string(from: date)
    }
}

/// A context as the provider works with it.
struct ContextSnapshot: Equatable, Sendable {
    let targetingKey: String
    /// What is sent to the edge.
    let json: JSONValue
    /// Whose values the context asks for: its targeting key, or without one the whole context,
    /// because nothing else tells two users apart.
    let identity: String

    init(_ context: EvaluationContext?) {
        var members = (context?.asMap() ?? [:]).mapValues { JSONValue($0) }
        targetingKey = context?.getTargetingKey() ?? ""
        if !targetingKey.isEmpty { members["targetingKey"] = .string(targetingKey) }
        json = .object(members)
        if !targetingKey.isEmpty {
            identity = "key:" + targetingKey
        } else {
            // A context that cannot be written cannot be sent either, and is nobody else's.
            identity = JSONValue.object(members).compact().map { "context:" + $0 } ?? "unreadable:" + UUID().uuidString
        }
    }
}
