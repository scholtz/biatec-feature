package io.github.scholtz.biatec.feature;

import dev.openfeature.sdk.EvaluationEvent;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.Hook;
import dev.openfeature.sdk.HookContext;
import dev.openfeature.sdk.Telemetry;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.function.Consumer;
import org.slf4j.LoggerFactory;

/**
 * The telemetry hook of Appendix D: one event {@code feature_flag.evaluation} for each evaluation. The
 * SDK makes the event ({@link Telemetry}) and has no hook that does it. It does not depend on
 * OpenTelemetry. The value, the targeting key and error messages can be personal data.
 */
public final class TelemetryHook implements Hook<Object> {
    private final Consumer<EvaluationEvent> emit;
    private final boolean excludeValue;
    private final boolean excludeContextId;

    /** A hook that gives each event to {@code emit}, for example as an event of the current span. */
    public TelemetryHook(Consumer<EvaluationEvent> emit) {
        this(emit, false, false);
    }

    /**
     * @param excludeValue leaves the value of the flag out, where it may be large or confidential
     * @param excludeContextId leaves the identifier of the subject out, which is the targeting key
     */
    public TelemetryHook(Consumer<EvaluationEvent> emit, boolean excludeValue, boolean excludeContextId) {
        this.emit = Objects.requireNonNull(emit);
        this.excludeValue = excludeValue;
        this.excludeContextId = excludeContextId;
    }

    @Override
    public void finallyAfter(
            HookContext<Object> context, FlagEvaluationDetails<Object> details, Map<String, Object> hints) {
        try {
            EvaluationEvent event = Telemetry.createEvaluationEvent(context, Optional.ofNullable(details).orElseThrow());
            Map<String, Object> attributes = new LinkedHashMap<>(event.getAttributes());
            if (excludeValue) {
                attributes.remove(Telemetry.TELEMETRY_VALUE);
            }
            if (excludeContextId) {
                attributes.remove(Telemetry.TELEMETRY_CONTEXT_ID);
            }
            attributes.values().removeIf(Objects::isNull);
            emit.accept(EvaluationEvent.builder().name(event.getName()).attributes(attributes).build());
        } catch (RuntimeException e) {
            LoggerFactory.getLogger(TelemetryHook.class)
                    .debug("Biatec Feature: telemetry of an evaluation failed: {}", e.getMessage());
        }
    }
}
