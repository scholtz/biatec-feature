import dev.openfeature.sdk.OpenFeatureAPI;
import io.github.scholtz.biatec.feature.BiatecFeatureOptions;
import io.github.scholtz.biatec.feature.BiatecFeatureProvider;
import io.github.scholtz.biatec.feature.FlagSource;
import io.github.scholtz.biatec.feature.Snapshot;

/** Evaluates a flag with the packed provider, so that the engine in the jar is used. */
public class Smoke {
    public static void main(String[] args) {
        String flags = "{\"flags\":{\"x\":{\"state\":\"ENABLED\",\"variants\":{\"a\":\"packed\"},\"defaultVariant\":\"a\"}}}";
        BiatecFeatureProvider provider = new BiatecFeatureProvider(
                BiatecFeatureOptions.builder("localhost:8013", "key").build(),
                new BiatecFeatureProvider.Parts().source(listener -> {
                    listener.snapshot(new Snapshot(flags, null));
                    return () -> {};
                }));
        OpenFeatureAPI api = OpenFeatureAPI.getInstance();
        api.setProviderAndWait(provider);
        String value = api.getClient().getStringValue("x", "not evaluated");
        api.shutdown();
        if (!value.equals("packed")) {
            throw new AssertionError(value);
        }
        System.out.println("the package evaluates");
    }
}
