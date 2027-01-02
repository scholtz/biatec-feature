package io.github.scholtz.biatec.feature;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.ErrorCode;
import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.EventProvider;
import dev.openfeature.sdk.FlagEvaluationOptions;
import dev.openfeature.sdk.Hook;
import dev.openfeature.sdk.HookContext;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.Metadata;
import dev.openfeature.sdk.OpenFeatureAPI;
import dev.openfeature.sdk.ProviderEvaluation;
import dev.openfeature.sdk.ProviderEvent;
import dev.openfeature.sdk.Value;
import dev.openfeature.sdk.exceptions.FatalError;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.CopyOnWriteArrayList;
import org.junit.jupiter.api.Test;

/**
 * What the compliance matrix says about Java SDK 1.23.0, checked against it without a Biatec provider.
 * A test named "gap" asserts what is missing: when an update of the SDK closes it, the test fails.
 */
class SdkGapsTest {
    private static class Plain extends EventProvider {
        @Override
        public Metadata getMetadata() {
            return () -> "plain";
        }

        @Override
        public ProviderEvaluation<Boolean> getBooleanEvaluation(String k, Boolean d, EvaluationContext c) {
            return ProviderEvaluation.<Boolean>builder().value(true).build();
        }

        @Override
        public ProviderEvaluation<String> getStringEvaluation(String k, String d, EvaluationContext c) {
            return ProviderEvaluation.<String>builder().value(d).build();
        }

        @Override
        public ProviderEvaluation<Integer> getIntegerEvaluation(String k, Integer d, EvaluationContext c) {
            return ProviderEvaluation.<Integer>builder().value(d).build();
        }

        @Override
        public ProviderEvaluation<Double> getDoubleEvaluation(String k, Double d, EvaluationContext c) {
            return ProviderEvaluation.<Double>builder().value(d).build();
        }

        @Override
        public ProviderEvaluation<Value> getObjectEvaluation(String k, Value d, EvaluationContext c) {
            return ProviderEvaluation.<Value>builder().value(d).build();
        }
    }

    @Test
    void gap442HooksOfTheSameCallRunInReverseOrder() {
        OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        api.setProviderAndWait(new Plain());
        List<String> order = new ArrayList<>();
        FlagEvaluationOptions.FlagEvaluationOptionsBuilder options = FlagEvaluationOptions.builder();
        for (String name : List.of("first", "second")) {
            options.hook(new Hook<Boolean>() {
                @Override
                public Optional<EvaluationContext> before(HookContext<Boolean> context, Map<String, Object> hints) {
                    order.add(name);
                    return Optional.empty();
                }
            });
        }
        api.getClient().getBooleanValue("x", false, new ImmutableContext(), options.build());
        assertEquals(List.of("second", "first"), order);
        api.shutdown();
    }

    @Test
    void gap282NoMarkerSoHandlersRunForTheProviderAndForTheSdk() {
        OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        List<String> seen = new ArrayList<>();
        api.on(ProviderEvent.PROVIDER_READY, details -> {
            synchronized (seen) {
                seen.add("ready");
            }
        });
        api.setProviderAndWait(new Plain() {
            @Override
            public void initialize(EvaluationContext context) {
                emitProviderReady(dev.openfeature.sdk.ProviderEventDetails.builder().build());
            }
        });
        Fakes.until(() -> {
            synchronized (seen) {
                return seen.size() == 2;
            }
        });
        api.shutdown();
    }

    /** 1.8: the factory exists, but on the class of the singleton, and refuses a provider of another. */
    @Test
    void isolatedInstancesAreThere() {
        OpenFeatureAPI one = OpenFeatureAPI.createIsolated();
        OpenFeatureAPI two = OpenFeatureAPI.createIsolated();
        Plain provider = new Plain();
        one.setProviderAndWait(provider);
        assertThrows(RuntimeException.class, () -> two.setProviderAndWait(provider));
        one.shutdown();
        two.shutdown();
    }

    /** 1.6.2 and 1.7.6: shutdown of the API resets hooks and context, and clients are not ready. */
    @Test
    void shutdownResetsTheApi() {
        OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        api.setProviderAndWait("d", new Plain());
        Client client = api.getClient("d");
        api.addHooks(new Hook<Object>() {});
        api.setEvaluationContext(new ImmutableContext("x"));
        api.shutdown();
        assertTrue(api.getHooks().isEmpty());
        assertTrue(api.getEvaluationContext().isEmpty());
        assertEquals("NOT_READY", client.getProviderState().name());
    }

    /** A provider instance stays bound to the API that it was first given to, also after that API shut down. */
    @Test
    void gapAProviderOfAShutDownApiCannotMoveToAnother() {
        OpenFeatureAPI one = OpenFeatureAPI.createIsolated();
        Plain provider = new Plain();
        one.setProviderAndWait(provider);
        one.shutdown();
        OpenFeatureAPI two = OpenFeatureAPI.createIsolated();
        assertThrows(RuntimeException.class, () -> two.setProviderAndWait(provider));
        two.shutdown();
    }

    /** 5.1.5: the event that the SDK makes when a start fails has the error code too. */
    @Test
    void errorEventOfAFailedStartHasACode() {
        OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        List<ErrorCode> codes = new CopyOnWriteArrayList<>();
        api.on(ProviderEvent.PROVIDER_ERROR, details -> codes.add(details.getErrorCode()));
        assertThrows(RuntimeException.class, () -> api.setProviderAndWait(new Plain() {
            @Override
            public void initialize(EvaluationContext context) {
                throw new FatalError("no");
            }
        }));
        Fakes.until(() -> codes.contains(ErrorCode.PROVIDER_FATAL));
        api.shutdown();
    }
}
