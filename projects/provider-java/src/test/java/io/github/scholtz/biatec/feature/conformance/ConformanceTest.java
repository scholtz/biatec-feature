package io.github.scholtz.biatec.feature.conformance;

import static org.junit.jupiter.api.Assertions.assertEquals;

import io.cucumber.core.cli.Main;
import io.cucumber.plugin.ConcurrentEventListener;
import io.cucumber.plugin.event.EventPublisher;
import io.cucumber.plugin.event.Status;
import io.cucumber.plugin.event.TestCaseFinished;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;

/**
 * The Gherkin suites of the OpenFeature specification, which {@code node scripts/fetch-conformance.mjs}
 * downloads. The numbers are what must happen: a scenario that is lost, or skipped without anybody
 * deciding it, fails as a failed one does.
 */
@Tag("conformance")
public class ConformanceTest {
    private static final Path ASSETS = Path.of("../../.conformance/openfeature/assets");
    private static final Map<String, Integer> RESULTS = new TreeMap<>();
    private static final List<String> FAILED = new ArrayList<>();

    /** Counts the scenarios by their result. */
    public static final class Counter implements ConcurrentEventListener {
        @Override
        public void setEventPublisher(EventPublisher publisher) {
            publisher.registerHandlerFor(TestCaseFinished.class, finished -> {
                synchronized (RESULTS) {
                    RESULTS.merge(finished.getResult().getStatus().name(), 1, Integer::sum);
                    if (finished.getResult().getStatus() != Status.PASSED) {
                        FAILED.add(finished.getTestCase().getName());
                    }
                }
            });
        }
    }

    private static void run(
            String name, String glue, String features, Map<String, Integer> expected, List<String> failing) {
        Path path = ASSETS.resolve(features);
        if (!Files.isDirectory(path)) {
            throw new AssertionError("the specification is missing, run: node scripts/fetch-conformance.mjs");
        }
        RESULTS.clear();
        FAILED.clear();
        byte exit = Main.run(
                new String[] {
                    "--glue", ConformanceTest.class.getPackageName() + "." + glue,
                    "--plugin", "progress",
                    "--plugin", Counter.class.getName(),
                    path.toString()
                },
                Thread.currentThread().getContextClassLoader());
        System.out.println("\n" + name + ": " + RESULTS);
        assertEquals(new TreeMap<>(expected), RESULTS, name);
        assertEquals(failing, FAILED, name);
        assertEquals(failing.isEmpty() ? 0 : 1, exit, name);
    }

    /**
     * One scenario fails by a gap of Java SDK 1.23.0: of two hooks of the same call it runs the second
     * before the first (specification 4.4.2). {@code SdkGapsTest} shows it without a Biatec provider.
     */
    @Test
    void appendixB() {
        run("Appendix B", "appendixb", "gherkin", Map.of("PASSED", 131, "FAILED", 1),
                List.of("Evaluation options with hooks"));
    }

    /** With the three scenarios of numeric coercion, which Java passes: it tells integers from floats. */
    @Test
    void providerConformance() {
        run("Provider conformance", "tck", "provider-tck/gherkin", Map.of("PASSED", 65), List.of());
    }
}
