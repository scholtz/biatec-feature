package io.github.scholtz.biatec.feature;

import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.HookContext;
import java.util.Map;

/** Collects experiment data and delivers it in the background. Errors never reach the application. */
public interface EventCollector extends AutoCloseable {
    /** Reports the exposure of an evaluation, when it is one of an experiment. */
    void exposure(HookContext<Object> context, FlagEvaluationDetails<Object> details);

    /**
     * Records something that an experiment measures, such as a purchase.
     *
     * @param fields custom fields: maps, lists, strings, numbers, booleans and nulls; may be empty
     */
    void track(String name, EvaluationContext context, double value, Map<String, Object> fields);

    /** Delivers what is left and stops. */
    @Override
    void close();
}
