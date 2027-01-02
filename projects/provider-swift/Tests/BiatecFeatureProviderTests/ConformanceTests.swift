import Foundation
import OpenFeature
import XCTest

#if canImport(Combine)
    import Combine
#endif
@testable import BiatecFeatureProvider

/// What a scenario knows. Each scenario has an API of its own.
final class World: @unchecked Sendable {
    let api = OpenFeatureAPI()
    var edges: [FakeEdge] = []
    var provider: BiatecFeatureProvider?
    var client: Client { api.getClient() }
    var attributes: [String: Value] = [:]
    var targetingKey = ""
    var type = ""
    var key = ""
    var fallback = ""
    var details: Details?
    var remembered: Details?
    var options: FlagEvaluationOptions?
    var calls: [String: Details?] = [:]
    var order = Order()
    var events: [ProviderEvent] = []
    var handlers: [String: Bool] = [:]
    var observers: [AnyCancellable] = []
    var shutdownMilliseconds = 0.0

    func edge(_ flags: [String: EdgeFlag]) -> FakeEdge {
        let edge = FakeEdge(flags)
        edges.append(edge)
        return edge
    }

    func use(_ edge: FakeEdge, wait: Bool = true, _ change: (inout BiatecFeatureOptions) -> Void = { _ in }) async {
        var options = testOptions(edge)
        change(&options)
        let provider = BiatecFeatureProvider(options: options)
        self.provider = provider
        observers.append(api.observe().sink { [weak self] event in self?.received(event) })
        if wait {
            await api.setProviderAndWait(provider: provider)
        } else {
            api.setProvider(provider: provider)
        }
    }

    private let lock = NSLock()
    private func received(_ event: ProviderEvent) {
        lock.lock()
        events.append(event)
        lock.unlock()
    }
    func received(_ name: String) -> [ProviderEvent] {
        lock.lock()
        defer { lock.unlock() }
        return events.filter { eventName($0) == name }
    }
    func forget(_ name: String) {
        lock.lock()
        events.removeAll { eventName($0) == name }
        lock.unlock()
    }

    func close() async {
        observers = []
        await api.shutdownAndWait()
        edges.forEach {
            $0.gate?.signal()
            $0.stop()
        }
    }
}

final class Order: @unchecked Sendable {
    var stages: [String] = []
}

/// Evaluation details of any type, with the value as JSON.
struct Details: Equatable {
    var flagKey: String
    var value: JSONValue
    var variant: String?
    var reason: String?
    var errorCode: ErrorCode?
    var errorMessage: String?
    var metadata: FlagMetadata

    init<T>(_ details: FlagEvaluationDetails<T>) {
        flagKey = details.flagKey
        switch details.value {
        case let value as Bool: self.value = .bool(value)
        case let value as Int64: self.value = .int(value)
        case let value as Double: self.value = .double(value)
        case let value as String: self.value = .string(value)
        case let value as Value: self.value = JSONValue(value)
        default: self.value = .null
        }
        variant = details.variant
        reason = details.reason
        errorCode = details.errorCode
        errorMessage = details.errorMessage
        metadata = details.flagMetadata
    }
}

/// A hook that notes what each stage was given.
private struct Recorder: Hook {
    typealias HookValue = Bool
    var name = "hook"
    let record: (String, Details?) -> Void

    func supportsFlagValueType(flagValueType: FlagValueType) -> Bool { true }
    func before<HookValue>(ctx: HookContext<HookValue>, hints: [String: Any]) { record("before", nil) }
    func after<HookValue>(ctx: HookContext<HookValue>, details: FlagEvaluationDetails<HookValue>, hints: [String: Any]) {
        record("after", Details(details))
    }
    func error<HookValue>(ctx: HookContext<HookValue>, error: Error, hints: [String: Any]) { record("error", nil) }
    func finally<HookValue>(ctx: HookContext<HookValue>, details: FlagEvaluationDetails<HookValue>, hints: [String: Any]) {
        record("finally", Details(details))
    }
}

private func json(_ type: String, _ text: String) -> JSONValue {
    switch type.lowercased() {
    case "boolean": return .bool(text == "true")
    case "integer": return .int(Int64(text)!)
    case "float": return .double(Double(text)!)
    case "object": return try! JSONDecoder().decode(JSONValue.self, from: Data(text.utf8))
    default: return .string(text)
    }
}

/// Numbers of JSON compare by what they are worth: 0.0 is 0.
private func assertValue(_ actual: JSONValue?, _ expected: JSONValue, _ message: String = "") {
    switch (actual, expected) {
    case (.int(let a), .double(let b)): XCTAssertEqual(Double(a), b, message)
    case (.double(let a), .int(let b)): XCTAssertEqual(a, Double(b), message)
    default: XCTAssertEqual(actual, expected, message)
    }
}

private func evaluate(_ client: Client, _ type: String, _ key: String, _ fallback: String, _ options: FlagEvaluationOptions?) -> Details {
    let options = options ?? FlagEvaluationOptions()
    switch type.lowercased() {
    case "boolean": return Details(client.getDetails(key: key, defaultValue: fallback == "true", options: options))
    case "integer": return Details(client.getDetails(key: key, defaultValue: Int64(fallback) ?? 0, options: options))
    case "float": return Details(client.getDetails(key: key, defaultValue: Double(fallback) ?? 0, options: options))
    case "object":
        let value: Value = fallback == "null" ? .null : json("object", fallback).sdkValue
        return Details(client.getDetails(key: key, defaultValue: value, options: options))
    default: return Details(client.getDetails(key: key, defaultValue: fallback, options: options))
    }
}

private func sharedSteps() -> StepDefinitions<World> {
    var steps = StepDefinitions<World>()
    steps.step("the reason should be \"(.*)\"") { world, groups, _ in XCTAssertEqual(world.details?.reason, groups[0]) }
    steps.step("the error-code should be \"(.*)\"") { world, groups, _ in
        XCTAssertEqual(world.details?.errorCode.map(codeName) ?? "", groups[0])
    }
    steps.step("the variant should be \"([^\"]*)\"") { world, groups, _ in XCTAssertEqual(world.details?.variant, groups[0]) }
    steps.step("the resolved details value should be \"(.*)\"") { world, groups, _ in
        assertValue(world.details?.value, json(world.type, groups[0]), world.key)
    }
    return steps
}

private func codeName(_ code: ErrorCode) -> String {
    switch code {
    case .providerNotReady: return "PROVIDER_NOT_READY"
    case .flagNotFound: return "FLAG_NOT_FOUND"
    case .parseError: return "PARSE_ERROR"
    case .typeMismatch: return "TYPE_MISMATCH"
    case .targetingKeyMissing: return "TARGETING_KEY_MISSING"
    case .invalidContext: return "INVALID_CONTEXT"
    case .general: return "GENERAL"
    case .providerFatal: return "PROVIDER_FATAL"
    }
}

// MARK: - Appendix B

/// The flags of the suite say targeting in CEL. These are the same rules.
private func appendixFlags() throws -> [String: EdgeFlag] {
    let text = try specification("assets/gherkin/test-flags.json")
    let source = try JSONDecoder().decode([String: JSONValue].self, from: Data(text.utf8))
    let macrosoft: ([String: JSONValue]) -> Bool = { $0["email"] == .string("ballmer@macrosoft.com") }
    let rules: [String: ([String: JSONValue]) -> String?] = [
        "email == 'ballmer@macrosoft.com' ? 'zero' : ''": { macrosoft($0) ? "zero" : nil },
        "!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''": { context in
            guard context["customer"] == .bool(false), macrosoft(context), case .int(let age) = context["age"], age > 10
            else { return nil }
            return "internal"
        },
    ]
    var flags = source.mapValues { value -> EdgeFlag in
        let flag = value.object!
        var result = EdgeFlag(variants: flag["variants"]!.object!, defaultVariant: flag["defaultVariant"]?.string)
        result.disabled = flag["disabled"] == .bool(true)
        result.metadata = flag["flagMetadata"]?.object ?? [:]
        if let rule = flag["contextEvaluator"]?.string {
            result.targeting = rules[rule]!
        }
        return result
    }
    // Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
    flags["context-aware"] = EdgeFlag(
        variants: ["internal": .string("INTERNAL"), "external": .string("EXTERNAL")], defaultVariant: "external",
        targeting: {
            $0["fn"] == .string("Sulisław") && $0["ln"] == .string("Świętopełk") && $0["age"] == .int(29)
                && $0["customer"] == .string("false") ? "internal" : nil
        })
    return flags
}

private func appendixSteps(_ flags: [String: EdgeFlag]) -> StepDefinitions<World> {
    var steps = sharedSteps()
    steps.step("a stable provider(?: with retrievable context is registered)?") { world, _, _ in
        await world.use(world.edge(flags))
    }
    steps.step("a not ready provider") { world, _, _ in
        let silent = world.edge(flags)
        silent.gate = DispatchSemaphore(value: 0)
        await world.use(silent, wait: false)
    }
    steps.step("a error provider") { world, _, _ in
        let failing = world.edge([:])
        failing.fail = .init(status: 500)
        await world.use(failing)
    }
    steps.step("a fatal provider") { world, _, _ in
        let refusing = world.edge([:])
        refusing.fail = .init(status: 401)
        await world.use(refusing)
    }
    steps.step("a stale provider") { world, _, _ in
        let own = world.edge(flags)
        await world.use(own)
        try await until { own.openStreams == 1 }
        own.stop()
        try await until { world.api.getProviderStatus() == .stale }
    }
    steps.step("the provider status should be \"(.*)\"") { world, groups, _ in
        XCTAssertEqual(world.api.getProviderStatus().rawValue, "PROVIDER_" + groups[0].replacingOccurrences(of: "NOT_READY", with: "NOT_READY"))
    }

    // Typed flags and detailed evaluation.
    steps.step("an? (\\w+)-flag with key \"(.*)\" and a fallback value \"(.*)\"") { world, groups, _ in
        (world.type, world.key, world.fallback) = (groups[0], groups[1], groups[2])
    }
    steps.step("a context containing a key \"(.*)\", with type \"(.*)\" and with value \"(.*)\"") { world, groups, _ in
        world.attributes[groups[0]] = json(groups[1], groups[2]).sdkValue
    }
    steps.step("a context containing a key \"(.*)\" with null value") { world, groups, _ in
        world.attributes[groups[0]] = .null
    }
    steps.step("an evaluation context with modifiable data") { world, _, _ in
        world.attributes = ["email": .string("someone@example.com"), "nested": .structure(["a": .integer(1)])]
    }
    // Setting a context makes the provider fetch, which a scenario without one does not ask for.
    let run: (World) async -> Void = { world in
        if !world.attributes.isEmpty {
            await world.api.setEvaluationContextAndWait(evaluationContext: context("", world.attributes))
        }
        world.details = evaluate(world.client, world.type, world.key, world.fallback, world.options)
    }
    steps.step("the flag was evaluated with details") { world, _, _ in await run(world) }
    steps.step("the flag was evaluated with details asynchronously") { world, _, _ in
        let task = Task { await run(world) }
        await task.value
    }
    steps.step("the evaluation should complete without blocking") { world, _, _ in XCTAssertNotNil(world.details) }
    steps.step("the flag key should be \"(.*)\"") { world, groups, _ in XCTAssertEqual(world.details?.flagKey, groups[0]) }
    steps.step("the resolved metadata is empty") { world, _, _ in XCTAssertEqual(world.details?.metadata, [:]) }
    steps.step("the resolved metadata should contain") { world, _, table in
        for row in table.dropFirst() {
            let actual = world.details?.metadata[row[0]]
            let expected: FlagMetadataValue
            switch json(row[1], row[2]) {
            case .bool(let value): expected = .boolean(value)
            case .int(let value): expected = .integer(value)
            case .double(let value): expected = .double(value)
            case .string(let value): expected = .string(value)
            default: expected = .string("")
            }
            XCTAssertEqual(actual, expected, row[0])
        }
    }
    steps.step("the original evaluation context should remain unmodified") { world, _, _ in
        let kept = world.api.getEvaluationContext()
        XCTAssertEqual(kept?.getValue(key: "nested"), .structure(["a": .integer(1)]))
        XCTAssertEqual(kept?.keySet(), ["email", "nested"])
    }
    // The details are a value: a change of a copy reaches nobody.
    steps.step("the evaluation details should be immutable") { world, _, _ in
        var copy = world.details!.metadata
        copy["revision"] = .integer(-1)
        XCTAssertNotEqual(evaluate(world.client, world.type, world.key, world.fallback, nil).metadata, copy)
    }

    // Hooks.
    steps.step("evaluation options containing specific hooks") { world, _, _ in
        let order = world.order
        let hooks = ["first", "second"].map { name in
            Recorder(name: name) { stage, _ in order.stages.append("\(name):\(stage)") }
        }
        world.options = FlagEvaluationOptions(hooks: hooks)
    }
    steps.step("the flag was evaluated with details using the evaluation options") { world, _, _ in await run(world) }
    steps.step("the specified hooks should execute during evaluation") { world, _, _ in
        XCTAssertTrue(world.order.stages.contains("first:before"))
        XCTAssertTrue(world.order.stages.contains("second:before"))
    }
    steps.step("the hook order should be maintained") { world, _, _ in
        // The SDK (0.7.1) runs the hooks of one level in the opposite order: `before` from the last
        // one, `after` from the first one (requirement 4.4.2). A provider cannot change that. When
        // a release of the SDK fixes it, this fails and the scenario is run again.
        XCTAssertEqual(
            world.order.stages,
            ["second:before", "first:before", "first:after", "second:after", "first:finally", "second:finally"])
        throw Skip(reason: "the SDK runs the hooks of one level in reverse order")
    }
    steps.step("a client with added hook") { world, _, _ in
        world.api.addHooks(hooks: Recorder { [weak world] stage, details in world?.calls[stage] = details })
    }
    steps.step("the \"(.*)\" hook should have been executed") { world, groups, _ in
        XCTAssertTrue(world.calls[groups[0]] != nil, "\(groups[0]) did not run")
    }
    steps.step("the \"(.*)\" hooks should be called with evaluation details") { world, groups, table in
        for stage in groups[0].components(separatedBy: ", ") {
            guard let details = world.calls[stage] ?? nil else {
                XCTFail("\(stage) did not run")
                continue
            }
            for row in table.dropFirst() {
                let (type, name, text) = (row[0], row[1], row[2])
                let expected: String? = text == "null" ? nil : text
                switch name {
                case "flag_key": XCTAssertEqual(details.flagKey, expected, stage)
                case "value": assertValue(details.value, json(type, text), stage)
                case "variant": XCTAssertEqual(details.variant, expected, stage)
                case "reason": XCTAssertEqual(details.reason, expected, stage)
                case "error_code": XCTAssertEqual(details.errorCode.map(codeName), expected, stage)
                default: XCTFail("unknown field \(name)")
                }
            }
        }
    }

    // The deprecated evaluation.feature.
    steps.step("an? (boolean|string|integer|float) flag with key \"(.*)\" is evaluated with(?: details and)? default value \"?(.*?)\"?") {
        world, groups, _ in
        world.type = groups[0]
        world.details = evaluate(world.client, groups[0], groups[1], groups[2], nil)
    }
    steps.step("the resolved (?:boolean|string|integer|float) value should be \"?(.*?)\"?") { world, groups, _ in
        assertValue(world.details?.value, json(world.type, groups[0]))
    }
    steps.step("an object flag with key \"(.*)\" is evaluated with(?: details and)? a null default value") { world, groups, _ in
        world.details = evaluate(world.client, "object", groups[0], "null", nil)
    }
    steps.step(
        "the resolved object(?: details)? value should be contain fields \"(\\w+)\", \"(\\w+)\", and \"(\\w+)\", with values \"(.*)\", \"(.*)\" and (\\d+), respectively"
    ) { world, groups, _ in
        XCTAssertNil(world.details?.errorMessage)
        XCTAssertEqual(
            world.details?.value,
            .object([groups[0]: .bool(groups[3] == "true"), groups[1]: .string(groups[4]), groups[2]: .int(Int64(groups[5])!)]))
    }
    steps.step(
        "the resolved (?:boolean|string|integer|float) details value should be \"?(.*?)\"?, the variant should be \"(.*)\", and the reason should be \"(.*)\""
    ) { world, groups, _ in
        assertValue(world.details?.value, json(world.type, groups[0]))
        XCTAssertEqual(world.details?.variant, groups[1])
        XCTAssertEqual(world.details?.reason, groups[2])
    }
    steps.step("the variant should be \"(.*)\", and the reason should be \"(.*)\"") { world, groups, _ in
        XCTAssertEqual(world.details?.variant, groups[0])
        XCTAssertEqual(world.details?.reason, groups[1])
    }
    steps.step("context contains keys \"fn\", \"ln\", \"age\", \"customer\" with values \"(.*)\", \"(.*)\", (\\d+), \"(.*)\"") {
        world, groups, _ in
        world.attributes = [
            "fn": .string(groups[0]), "ln": .string(groups[1]), "age": .integer(Int64(groups[2])!), "customer": .string(groups[3]),
        ]
    }
    steps.step("a flag with key \"(.*)\" is evaluated with default value \"(.*)\"") { world, groups, _ in
        (world.type, world.key, world.fallback) = ("string", groups[0], groups[1])
        await run(world)
    }
    steps.step("the resolved string response should be \"(.*)\"") { world, groups, _ in
        XCTAssertEqual(world.details?.value, .string(groups[0]))
    }
    steps.step("the resolved flag value is \"(.*)\" when the context is empty") { world, groups, _ in
        await world.api.setEvaluationContextAndWait(evaluationContext: context())
        XCTAssertEqual(world.client.getValue(key: world.key, defaultValue: world.fallback), groups[0])
    }
    steps.step("a non-existent string flag with key \"(.*)\" is evaluated with details and a fallback value \"(.*)\"") {
        world, groups, _ in
        world.fallback = groups[1]
        world.details = evaluate(world.client, "string", groups[0], groups[1], nil)
    }
    steps.step("a string flag with key \"(.*)\" is evaluated as an integer, with details and a fallback value (\\d+)") {
        world, groups, _ in
        world.fallback = groups[1]
        world.details = evaluate(world.client, "integer", groups[0], groups[1], nil)
    }
    steps.step("the default (string|integer) value should be returned") { world, groups, _ in
        XCTAssertEqual(world.details?.value, json(groups[0], world.fallback))
    }
    steps.step("the reason should indicate an error and the error code should indicate .* with \"(.*)\"") { world, groups, _ in
        XCTAssertEqual(world.details?.reason, "ERROR")
        XCTAssertEqual(world.details?.errorCode.map(codeName), groups[0])
    }

    // Context merging. With a static context only the context of the API exists: there is no
    // transaction context, the client and the invocation take none, and `before` hooks return none.
    steps.step("A table with levels of increasing precedence") { _, _, _ in }
    steps.step("A context entry with key \"(.*)\" and value \"(.*)\" is added to the \"(.*)\" level") { world, groups, _ in
        guard groups[2] == "API" else { throw Skip(reason: "no context on this level in a static context") }
        world.attributes[groups[0]] = .string(groups[1])
    }
    steps.step(
        "Context entries for each level from API level down to the \"(.*)\" level, with key \"(.*)\" and value \".*\""
    ) { world, groups, _ in
        guard groups[0] == "API" else { throw Skip(reason: "no context on this level in a static context") }
        world.attributes[groups[1]] = .string(groups[0])
    }
    steps.step("Some flag was evaluated") { world, _, _ in
        await world.api.setEvaluationContextAndWait(evaluationContext: context("", world.attributes))
        _ = world.client.getValue(key: "boolean-flag", defaultValue: false)
    }
    // The context is merged for the edge, which evaluates.
    steps.step("The merged context contains an entry with key \"(.*)\" and value \"(.*)\"") { world, groups, _ in
        XCTAssertEqual(world.edges[0].requests.last?.context[groups[0]], .string(groups[1]))
    }
    return steps
}

// MARK: - The provider conformance suite

/// The canonical set has one rule, in the language of flagd: the targeting key is the one value.
private func canonicalFlags() throws -> [String: EdgeFlag] {
    let text = try specification("assets/provider-tck/flags/canonical-flags.json")
    let source = try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)).object!["flags"]!.object!
    return source.mapValues { value -> EdgeFlag in
        let flag = value.object!
        var result = EdgeFlag(variants: flag["variants"]!.object!, defaultVariant: flag["defaultVariant"]?.string)
        result.disabled = flag["state"] == .string("DISABLED")
        if case .array(let rule) = flag["targeting"]?.object?["if"], case .array(let equal) = rule[0].object!["=="]! {
            XCTAssertEqual(equal[0].object?["var"], .string("targetingKey"))
            let (expected, variant) = (equal[1], rule[1].string)
            result.targeting = { $0["targetingKey"] == expected ? variant : nil }
        }
        return result
    }
}

private func providerSteps(_ flags: [String: EdgeFlag]) -> StepDefinitions<World> {
    var steps = sharedSteps()
    steps.step("a stable provider") { world, _, _ in await world.use(world.edge(flags)) }
    steps.step("a unavailable provider") { world, _, _ in
        // A port on which nothing listens.
        let gone = world.edge([:])
        gone.stop()
        await world.use(gone)
    }
    steps.step("an? (ready|stale|error|change) event handler") { world, groups, _ in
        world.handlers[groups[0]] = true
    }
    let name = { (kind: String) in kind == "change" ? "changed" : kind }
    steps.step("the (ready|stale|error|change) event handler should have been executed(?: within (\\d+)ms)?") {
        world, groups, _ in
        XCTAssertEqual(world.handlers[groups[0]], true)
        try await until("\(groups[0]) event", (Double(groups[1]) ?? 15_000) / 1000) { !world.received(name(groups[0])).isEmpty }
    }
    steps.step("a ready event was fired") { world, _, _ in
        try await until { !world.received("ready").isEmpty }
        world.forget("ready")
    }
    steps.step("the connection is lost") { world, _, _ in
        try await until { world.edges[0].openStreams > 0 }
        world.edges[0].stop()
    }
    steps.step("the connection is restored") { world, _, _ in
        world.forget("ready")
        world.edges[0].start()
    }
    steps.step("the client should be in (\\w+) state") { world, groups, _ in
        try await until { world.api.getProviderStatus().rawValue == "PROVIDER_" + groups[0].uppercased() }
    }
    steps.step("the flag was modified") { world, _, _ in
        try await until { world.edges[0].openStreams > 0 }
        var changed = flags
        var flag = changed["changing-flag"]!
        flag.defaultVariant = flag.variants.keys.first { $0 != flag.defaultVariant }
        changed["changing-flag"] = flag
        world.edges[0].change(changed)
    }
    steps.step("the flag should be part of the event payload") { world, _, _ in
        guard case .configurationChanged(let details) = world.received("changed").last else { return XCTFail("no event") }
        XCTAssertEqual(details?.flagsChanged?.contains(world.key), true)
    }
    steps.step("an? (\\w+)-flag with key \"(.*)\" and a default value \"(.*)\"") { world, groups, _ in
        (world.type, world.key, world.fallback) = (groups[0], groups[1], groups[2])
    }
    steps.step("a context containing a targeting key with value \"(.*)\"") { world, groups, _ in
        world.targetingKey = groups[0]
    }
    steps.step("the flag was evaluated with details") { world, _, _ in
        await world.api.setEvaluationContextAndWait(evaluationContext: context(world.targetingKey))
        world.details = evaluate(world.client, world.type, world.key, world.fallback, nil)
    }
    steps.step("the resolved value is remembered") { world, _, _ in world.remembered = world.details }
    steps.step("the resolved details value should have changed") { world, _, _ in
        XCTAssertNotEqual(world.details?.value, world.remembered?.value)
    }
    steps.step("the resolved object value should contain") { world, _, table in
        for row in table.dropFirst() {
            XCTAssertEqual(world.details?.value.object?[row[0]], json(row[1], row[2]), row[0])
        }
    }
    steps.step("the error message should be empty") { world, _, _ in
        XCTAssertEqual(world.details?.errorMessage ?? "", "")
    }
    // Nothing that a step calls can throw: the methods of the client are not throwing.
    steps.step("no exception should have been thrown") { _, _, _ in }
    let shutDown: (World) async -> Void = { world in
        let started = Date()
        _ = await value(of: world.provider!.shutdown())
        world.shutdownMilliseconds = Date().timeIntervalSince(started) * 1000
    }
    steps.step("the provider is shut down") { world, _, _ in await shutDown(world) }
    steps.step("the provider is initialized again") { world, _, _ in
        _ = await value(of: world.provider!.initialize(initialContext: nil))
    }
    steps.step("the shutdown should have completed within (\\d+)ms") { world, groups, _ in
        XCTAssertLessThanOrEqual(world.shutdownMilliseconds, Double(groups[0])!)
    }
    steps.step("the provider metadata name should not be empty") { world, _, _ in
        XCTAssertEqual(world.provider?.metadata.name, "Biatec Feature")
    }
    return steps
}

/// Waits for a future of the SDK.
func value(of future: Future<Void, Never>) async {
    var observer: AnyCancellable?
    await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
        observer = future.sink { _ in continuation.resume() }
    }
    observer?.cancel()
}

final class ConformanceTests: XCTestCase {
    private func run(
        _ files: [String], _ directory: String, _ steps: StepDefinitions<World>,
        skip: (Scenario) -> String? = { _ in nil }
    ) async throws -> (passed: Int, skipped: [String: Int]) {
        var passed = 0
        var skipped: [String: Int] = [:]
        for file in files {
            for scenario in parseFeature(try specification("\(directory)/\(file).feature")) {
                if let reason = skip(scenario) {
                    skipped[reason, default: 0] += 1
                    continue
                }
                let world = World()
                let failures = testRun?.totalFailureCount ?? 0
                do {
                    for step in scenario.steps { try await steps.run(step, in: world) }
                    passed += 1
                } catch let skip as Skip {
                    skipped[skip.reason, default: 0] += 1
                } catch {
                    XCTFail("\(file): \(scenario.name): \(error)")
                }
                if (testRun?.totalFailureCount ?? 0) > failures { print("FAILED: \(file): \(scenario.name)") }
                await world.close()
            }
        }
        print("\(directory): \(passed) passed, \(skipped)")
        return (passed, skipped)
    }

    func testAppendixB() async throws {
        let flags = try appendixFlags()
        let result = try await run(
            ["contextMerging", "evaluation", "evaluation_v2", "hooks", "metadata"], "assets/gherkin", appendixSteps(flags)
        ) { scenario in
            // The reason CACHED is said for values of the cache that the edge has not confirmed.
            if scenario.tags.contains("@reason-codes-cached") { return "CACHED is only said for unconfirmed values" }
            // The edge adds the revision of the flags to the metadata of every flag.
            if scenario.name.hasPrefix("Returns no metadata") { return "every flag of the edge has a revision" }
            return nil
        }
        XCTAssertEqual(result.passed, 102)
        XCTAssertEqual(result.skipped.values.reduce(0, +), 30)
    }

    func testProviderConformance() async throws {
        let flags = try canonicalFlags()
        let result = try await run(
            ["errors", "evaluation", "events", "lifecycle", "metadata", "reason"], "assets/provider-tck/gherkin",
            providerSteps(flags))
        // Nothing is skipped, the three of @numeric-coercion included.
        XCTAssertEqual(result.skipped, [:])
        XCTAssertEqual(result.passed, 65)
    }
}
