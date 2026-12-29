package provider

import (
	"context"
	"encoding/json"
	"sort"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type flagEnvironments struct{ base }

type flagEnvironmentModel struct {
	Project     types.String         `tfsdk:"project"`
	Flag        types.String         `tfsdk:"flag"`
	Environment types.String         `tfsdk:"environment"`
	Enabled     types.Bool           `tfsdk:"enabled"`
	OffVariant  types.String         `tfsdk:"off_variant"`
	Rules       []ruleModel          `tfsdk:"rules"`
	Fallthrough serveModel           `tfsdk:"fallthrough"`
	Custom      jsontypes.Normalized `tfsdk:"custom"`
}

type configJSON struct {
	Enabled     bool            `json:"enabled"`
	OffVariant  *string         `json:"off_variant"`
	Rules       []ruleJSON      `json:"rules"`
	Fallthrough serveJSON       `json:"fallthrough"`
	Custom      json.RawMessage `json:"custom"`
}

type versionedConfig struct {
	Config  configJSON `json:"config"`
	Version int64      `json:"version"`
}

func (r *flagEnvironments) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("flag_environment", req, resp)
}

func (r *flagEnvironments) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		MarkdownDescription: "What a flag does in one environment. The whole configuration is set, so rules that were added in the GUI are removed. " +
			"A protected environment refuses changes without approval, and the provider does not ask for it. " +
			"**Destroying it resets the flag in this environment**: off, without rules, and serving `on`, or else the first variant by name.",
		Attributes: map[string]schema.Attribute{
			"project":     key("Id of the project."),
			"flag":        key("Key of the flag."),
			"environment": key("Key of the environment."),
			"enabled":     schema.BoolAttribute{Required: true, MarkdownDescription: "The rules apply. Otherwise `off_variant`."},
			"off_variant": schema.StringAttribute{
				Optional:            true,
				MarkdownDescription: "Served while the flag is off. Without it applications use the default in their own code.",
			},
			"rules": schema.ListNestedAttribute{
				Optional:            true,
				MarkdownDescription: "Checked in order. The first that matches decides.",
				NestedObject: schema.NestedAttributeObject{Attributes: map[string]schema.Attribute{
					"name":       text("Name in the GUI."),
					"match":      matchSchema(),
					"conditions": conditionsSchema("Conditions of the rule."),
					"serve":      serveSchema("What the rule serves."),
				}},
			},
			"fallthrough": serveSchema("Served when no rule matches."),
			"custom": schema.StringAttribute{
				Optional: true, CustomType: jsontypes.NormalizedType{},
				MarkdownDescription: "A rule in JsonLogic in the format of flagd, as JSON. It replaces `rules`.",
			},
		},
	}
}

func (m flagEnvironmentModel) config() configJSON {
	config := configJSON{Enabled: m.Enabled.ValueBool(), OffVariant: m.OffVariant.ValueStringPointer(), Fallthrough: m.Fallthrough.json(), Rules: []ruleJSON{}}
	for _, rule := range m.Rules {
		config.Rules = append(config.Rules, ruleJSON{rule.Name.ValueString(), rule.Match.ValueString(), conditionsJSON(rule.Conditions), rule.Serve.json()})
	}
	if !m.Custom.IsNull() {
		config.Custom = json.RawMessage(m.Custom.ValueString())
	}
	return config
}

func (m *flagEnvironmentModel) set(config configJSON) {
	m.Enabled = types.BoolValue(config.Enabled)
	m.OffVariant = types.StringPointerValue(config.OffVariant)
	m.Fallthrough = serveFrom(config.Fallthrough)
	m.Rules = nil
	for _, rule := range config.Rules {
		m.Rules = append(m.Rules, ruleModel{types.StringValue(rule.Name), types.StringValue(rule.Match), conditionsFrom(rule.Conditions), serveFrom(rule.Serve)})
	}
	m.Custom = jsontypes.NewNormalizedNull()
	if len(config.Custom) > 0 && string(config.Custom) != "null" {
		m.Custom = jsontypes.NewNormalizedValue(string(config.Custom))
	}
}

func (r *flagEnvironments) read(ctx context.Context, m flagEnvironmentModel) (versionedConfig, flagRecord, error) {
	record, err := readFlag(ctx, r.client, m.Project.ValueString(), m.Flag.ValueString())
	if err != nil {
		if api.IsNotFound(err) {
			if beyond := hidden(ctx, r.client, inProject(m.Project.ValueString())); beyond != nil {
				err = beyond
			}
		}
		return versionedConfig{}, record, err
	}
	found, ok := record.Environments[m.Environment.ValueString()]
	if !ok {
		if err := hidden(ctx, r.client, inEnvironment(m.Project.ValueString(), m.Environment.ValueString())); err != nil {
			return found, record, err
		}
		return found, record, &api.Error{Status: 404, Message: "Environment not found"}
	}
	return found, record, nil
}

// write sets the configuration, and keeps what the server answers.
func (r *flagEnvironments) write(ctx context.Context, plan flagEnvironmentModel, sent string, diagnostics *diag.Diagnostics,
	set func(context.Context, any) diag.Diagnostics, remembered private) {
	address := api.Path("projects", plan.Project.ValueString(), "flags", plan.Flag.ValueString(), "environments", plan.Environment.ValueString())
	if err := r.client.Call(ctx, "PUT", address+sent, plan.config(), nil); err != nil {
		refused(diagnostics, "Flag "+plan.Flag.ValueString()+" in "+plan.Environment.ValueString(), err)
		return
	}
	diagnostics.Append(set(ctx, plan)...)
	current, _, err := r.read(ctx, plan)
	if err != nil {
		refused(diagnostics, "Flag "+plan.Flag.ValueString(), err)
		return
	}
	diagnostics.Append(remember(ctx, remembered, written(sent, current.Version))...)
}

func (r *flagEnvironments) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan flagEnvironmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	current, _, err := r.read(ctx, plan)
	if err != nil {
		refused(&resp.Diagnostics, "Flag "+plan.Flag.ValueString(), err)
		return
	}
	sent := "?version=" + version(current.Version)
	r.write(ctx, plan, sent, &resp.Diagnostics, resp.State.Set, resp.Private)
}

func (r *flagEnvironments) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan flagEnvironmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	sent := recall(ctx, req.Private, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	r.write(ctx, plan, sent, &resp.Diagnostics, resp.State.Set, resp.Private)
}

func (r *flagEnvironments) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	// After an import only the key is there.
	var state flagEnvironmentModel
	for name, value := range map[string]*types.String{"project": &state.Project, "flag": &state.Flag, "environment": &state.Environment} {
		resp.Diagnostics.Append(req.State.GetAttribute(ctx, path.Root(name), value)...)
	}
	if resp.Diagnostics.HasError() {
		return
	}
	current, _, err := r.read(ctx, state)
	if api.IsNotFound(err) {
		resp.State.RemoveResource(ctx)
		return
	}
	if err != nil {
		refused(&resp.Diagnostics, "Flag "+state.Flag.ValueString(), err)
		return
	}
	var rules types.List
	resp.Diagnostics.Append(req.State.GetAttribute(ctx, path.Root("rules"), &rules)...)
	state.set(current.Config)
	// `rules = []` and no `rules` are the same for the server, and not for Terraform.
	if len(current.Config.Rules) == 0 && !rules.IsNull() {
		state.Rules = []ruleModel{}
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
	resp.Diagnostics.Append(remember(ctx, resp.Private, current.Version)...)
}

func (r *flagEnvironments) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state flagEnvironmentModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	current, record, err := r.read(ctx, state)
	if api.IsNotFound(err) {
		return
	}
	if err != nil {
		refused(&resp.Diagnostics, "Flag "+state.Flag.ValueString(), err)
		return
	}
	// As the server starts a flag: off, and the first variant.
	names := make([]string, 0, len(record.Variants))
	for name := range record.Variants {
		names = append(names, name)
	}
	sort.Strings(names)
	first := serveJSON{Default: true}
	if _, on := record.Variants["on"]; on {
		first = serveJSON{Variant: ptr("on")}
	} else if len(names) > 0 {
		first = serveJSON{Variant: &names[0]}
	}
	initial := configJSON{Fallthrough: first, Rules: []ruleJSON{}}
	address := api.Path("projects", state.Project.ValueString(), "flags", state.Flag.ValueString(), "environments", state.Environment.ValueString())
	err = r.client.Call(ctx, "PUT", address+"?version="+version(current.Version), initial, nil)
	wanted := inEnvironment(state.Project.ValueString(), state.Environment.ValueString())
	if err := deleted(ctx, r.client, err, wanted); err != nil {
		refused(&resp.Diagnostics, "Flag "+state.Flag.ValueString()+" in "+state.Environment.ValueString(), err)
	}
}

func (r *flagEnvironments) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	parts(ctx, req, resp, "project", "flag", "environment")
}

func ptr[T any](value T) *T { return &value }
