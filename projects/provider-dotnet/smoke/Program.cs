// The packages as an application gets them: the module is in the assembly and the native library of
// Wasmtime is there. Run by pack-test.sh.
using Biatec.Feature.Provider;
using Biatec.Feature.Provider.Redis;
using OpenFeature;
using OpenFeature.Model;

var provider = new BiatecFeatureProvider(
    new BiatecFeatureOptions
    {
        Address = "edge:8013",
        Key = "k",
        Copy = new SavedCopyOptions { Redis = BiatecRedis.Connect("127.0.0.1:1") },
    },
    new BiatecFeatureParts { Source = new Fixed() });
try
{
    await Api.Instance.SetProviderAsync(provider);
}
catch (Exception error)
{
    Console.WriteLine($"{error.GetType().Name}: {error.Message}");
}

Console.WriteLine($"status = {Api.Instance.GetClient().ProviderStatus}");
var value = await Api.Instance.GetClient().GetBooleanValueAsync("on", false);
await Api.Instance.ShutdownAsync();
Console.WriteLine($"on = {value}");
return value ? 0 : 1;

internal sealed class Fixed : IFlagSource
{
    public void Watch(IFlagListener listener, CancellationToken stop) => listener.Snapshot(new FlagSnapshot(
        """{"flags":{"on":{"state":"ENABLED","variants":{"yes":true},"defaultVariant":"yes"}}}"""));
}
