using Biatec.Feature.Provider;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;

namespace OpenFeature;

/// <summary>Registers the provider with <c>OpenFeature.Hosting</c>.</summary>
public static class BiatecFeatureOpenFeatureBuilderExtensions
{
    /// <summary>The Biatec Feature provider as the default provider.</summary>
    public static Hosting.OpenFeatureBuilder AddBiatecFeature(this Hosting.OpenFeatureBuilder builder, Action<BiatecFeatureOptions> configure)
    {
        ArgumentNullException.ThrowIfNull(configure);
        return builder.AddProvider(services => Create(services, configure, null));
    }

    /// <summary>
    /// A Biatec Feature provider for one domain. With <see cref="BiatecFeatureOptions.DomainScoped"/> the domain
    /// is part of the identity of its saved copy.
    /// </summary>
    public static Hosting.OpenFeatureBuilder AddBiatecFeature(this Hosting.OpenFeatureBuilder builder, string domain, Action<BiatecFeatureOptions> configure)
    {
        ArgumentNullException.ThrowIfNull(configure);
        return builder.AddProvider(domain, (services, name) => Create(services, configure, name));
    }

    private static BiatecFeatureProvider Create(IServiceProvider services, Action<BiatecFeatureOptions> configure, string? domain)
    {
        var options = new BiatecFeatureOptions
        {
            Domain = domain,
            Logger = services.GetService<ILogger<BiatecFeatureProvider>>(),
        };
        configure(options);
        return new BiatecFeatureProvider(options);
    }
}
