// Package provider describes Biatec Feature to Terraform and OpenTofu.
package provider

import (
	"context"
	"os"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/provider/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

// Connect makes the client. Tests replace it.
type Connect func(address, token, agent string, plainHTTP bool) (api.Client, error)

type feature struct {
	version string
	connect Connect
}

// New returns the provider for the API over HTTP.
func New(version string) func() provider.Provider { return With(version, api.New) }

// With returns the provider with another way to connect.
func With(version string, connect Connect) func() provider.Provider {
	return func() provider.Provider { return &feature{version, connect} }
}

func (p *feature) Metadata(_ context.Context, _ provider.MetadataRequest, resp *provider.MetadataResponse) {
	resp.TypeName = "biatecfeature"
	resp.Version = p.version
}

func (p *feature) Schema(_ context.Context, _ provider.SchemaRequest, resp *provider.SchemaResponse) {
	resp.Schema = schema.Schema{
		MarkdownDescription: "Projects, flags and access in [Biatec Feature](https://feature.biatec.io).",
		Attributes: map[string]schema.Attribute{
			"url": schema.StringAttribute{
				Optional:            true,
				MarkdownDescription: "Address of the installation, such as `https://feature.example.com`. By default the variable `BIATEC_FEATURE_URL`.",
			},
			"allow_http": schema.BoolAttribute{
				Optional: true,
				MarkdownDescription: "Accept an address that starts with `http://` for another computer than this one. The token is then sent without encryption: " +
					"only for a network that you trust. By default the variable `BIATEC_FEATURE_ALLOW_HTTP=true`.",
			},
			"token": schema.StringAttribute{
				Optional:            true,
				Sensitive:           true,
				MarkdownDescription: "API token. By default the variable `BIATEC_FEATURE_TOKEN`, which keeps it out of the files.",
			},
		},
	}
}

func (p *feature) Configure(ctx context.Context, req provider.ConfigureRequest, resp *provider.ConfigureResponse) {
	var config struct {
		URL       types.String `tfsdk:"url"`
		Token     types.String `tfsdk:"token"`
		AllowHTTP types.Bool   `tfsdk:"allow_http"`
	}
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	setting := func(name, variable string, value types.String) string {
		if value.IsUnknown() {
			resp.Diagnostics.AddAttributeError(path.Root(name), "Unknown "+name, "It has to be known before the plan.")
			return ""
		}
		text := strings.TrimSpace(value.ValueString())
		if text == "" {
			text = strings.TrimSpace(os.Getenv(variable))
		}
		if text == "" {
			resp.Diagnostics.AddAttributeError(path.Root(name), "No "+name, "Set it in the provider, or in the variable "+variable+".")
		}
		return text
	}
	address := setting("url", "BIATEC_FEATURE_URL", config.URL)
	token := setting("token", "BIATEC_FEATURE_TOKEN", config.Token)
	if resp.Diagnostics.HasError() {
		return
	}
	plain := config.AllowHTTP.ValueBool() || (config.AllowHTTP.IsNull() && os.Getenv("BIATEC_FEATURE_ALLOW_HTTP") == "true")
	client, err := p.connect(address, token, "terraform-provider-biatecfeature/"+p.version, plain)
	if err != nil {
		resp.Diagnostics.AddAttributeError(path.Root("url"), "Wrong address", err.Error())
		return
	}
	resp.ResourceData = client
}

func (p *feature) Resources(context.Context) []func() resource.Resource {
	return []func() resource.Resource{
		func() resource.Resource { return &projects{} },
		func() resource.Resource { return &environments{} },
		func() resource.Resource { return &flags{} },
		func() resource.Resource { return &flagEnvironments{} },
		func() resource.Resource { return &segments{} },
		func() resource.Resource { return &sdkKeys{} },
		func() resource.Resource { return &roleBindings{} },
		func() resource.Resource { return &webhooks{} },
	}
}

func (p *feature) DataSources(context.Context) []func() datasource.DataSource { return nil }
