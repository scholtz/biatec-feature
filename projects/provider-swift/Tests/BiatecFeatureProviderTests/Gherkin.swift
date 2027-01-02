import Foundation
import XCTest

/// There is no Cucumber for Swift that runs under `swift test` on macOS and Linux. This reads what
/// the suites of the specification use: backgrounds, outlines with examples, tables and tags.
struct Scenario {
    struct Step {
        var text: String
        var table: [[String]] = []
    }
    var name: String
    var tags: Set<String>
    var steps: [Step]
}

func parseFeature(_ source: String) -> [Scenario] {
    var scenarios: [Scenario] = []
    var featureTags: Set<String> = []
    var pendingTags: Set<String> = []
    var background: [Scenario.Step] = []
    var current: Scenario?
    var outline = false
    var inBackground = false
    var examples: (tags: Set<String>, header: [String])?
    var inExamples = false
    var exampleTags: Set<String> = []

    func finish() {
        if let scenario = current, !outline { scenarios.append(scenario) }
        current = nil
        inExamples = false
        examples = nil
    }
    func cells(_ line: String) -> [String] {
        line.dropFirst().dropLast().components(separatedBy: "|")
            .map { $0.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: "\\\"", with: "\"") }
    }

    for raw in source.components(separatedBy: .newlines) {
        let line = raw.trimmingCharacters(in: .whitespaces)
        if line.isEmpty || line.hasPrefix("#") { continue }
        if line.hasPrefix("@") {
            pendingTags.formUnion(line.split(separator: " ").map(String.init))
        } else if line.hasPrefix("Feature:") {
            featureTags = pendingTags
            pendingTags = []
        } else if line.hasPrefix("Background:") {
            inBackground = true
        } else if line.hasPrefix("Scenario:") || line.hasPrefix("Scenario Outline:") {
            finish()
            inBackground = false
            outline = line.hasPrefix("Scenario Outline:")
            let name = line[line.index(after: line.firstIndex(of: ":")!)...].trimmingCharacters(in: .whitespaces)
            current = Scenario(name: name, tags: featureTags.union(pendingTags), steps: background)
            pendingTags = []
        } else if line.hasPrefix("Examples:") {
            inExamples = true
            examples = nil
            exampleTags = pendingTags
            pendingTags = []
        } else if line.hasPrefix("|") {
            if inExamples, let template = current {
                guard let header = examples?.header else {
                    examples = (exampleTags, cells(line))
                    continue
                }
                let values = cells(line)
                func fill(_ text: String) -> String {
                    zip(header, values).reduce(text) { $0.replacingOccurrences(of: "<\($1.0)>", with: $1.1) }
                }
                var scenario = template
                scenario.name += " [\(values.joined(separator: ", "))]"
                scenario.tags.formUnion(exampleTags)
                scenario.steps = template.steps.map { .init(text: fill($0.text), table: $0.table.map { $0.map(fill) }) }
                scenarios.append(scenario)
            } else if inBackground {
                background[background.count - 1].table.append(cells(line))
            } else {
                current!.steps[current!.steps.count - 1].table.append(cells(line))
            }
        } else if let keyword = ["Given ", "When ", "Then ", "And ", "But "].first(where: line.hasPrefix) {
            let text = line.dropFirst(keyword.count).replacingOccurrences(of: "\\\"", with: "\"")
            let step = Scenario.Step(text: text)
            if inBackground { background.append(step) } else { current?.steps.append(step) }
        }
    }
    finish()
    return scenarios
}

/// A step that does not apply: the scenario is skipped, and the reason says why.
struct Skip: Error { let reason: String }

struct StepDefinitions<World> {
    typealias Body = (World, [String], [[String]]) async throws -> Void
    private var steps: [(NSRegularExpression, Body)] = []

    mutating func step(_ pattern: String, _ body: @escaping Body) {
        steps.append((try! NSRegularExpression(pattern: "^" + pattern + "$"), body))
    }

    func run(_ step: Scenario.Step, in world: World) async throws {
        let text = step.text
        let range = NSRange(text.startIndex..., in: text)
        let found = steps.compactMap { pattern, body in pattern.firstMatch(in: text, range: range).map { ($0, body) } }
        guard found.count == 1 else { throw Mismatch(text: "\(found.count) definitions for the step: \(text)") }
        let (match, body) = found[0]
        let groups = (1..<match.numberOfRanges).map { index in
            Range(match.range(at: index), in: text).map { String(text[$0]) } ?? ""
        }
        try await body(world, groups, step.table)
    }

    struct Mismatch: Error, CustomStringConvertible {
        let text: String
        var description: String { text }
    }
}

/// A downloaded suite. Without the repository around the package (its mirror) the test is skipped.
func specification(_ path: String) throws -> String {
    let file = repositoryRoot().appendingPathComponent(".conformance/openfeature/" + path)
    guard let text = try? String(contentsOf: file, encoding: .utf8) else {
        let message = "the specification is missing, run: node scripts/fetch-conformance.mjs"
        if ProcessInfo.processInfo.environment["BIATEC_CONFORMANCE_REQUIRED"] != nil {
            XCTFail(message)
        }
        throw XCTSkip(message)
    }
    return text
}
