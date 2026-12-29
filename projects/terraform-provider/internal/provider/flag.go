package provider

import (
	"context"
	"encoding/json"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework-validators/mapvalidator"
	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/mapdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/mapplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/setdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type flags struct{ base }

type flagModel struct {
	Project       types.String `tfsdk:"project"`
	Key           types.String `tfsdk:"key"`
	Type          types.String `tfsdk:"type"`
	Kind          types.String `tfsdk:"kind"`
	Description   types.String `tfsdk:"description"`
	Owner         types.String `tfsdk:"owner"`
	Tags          types.Set    `tfsdk:"tags"`
	Variants      types.Map    `tfsdk:"variants"`
	Metadata      types.Map    `tfsdk:"metadata"`
	ClientVisible types.Bool   `tfsdk:"client_visible"`
	Archived      types.Bool   `tfsdk:"archived"`
}

type flagBody struct {
	Key           string                     `json:"key,omitempty"`
	Type          string                     `json:"type,omitempty"`
	Kind          string                     `json:"kind"`
	Description   string                     `json:"description"`
	Owner         string                     `json:"owner"`
	Tags          []string                   `json:"tags"`
	Variants      map[string]json.RawMessage `json:"variants,omitempty"`
	Metadata      map[string]json.RawMessage `json:"metadata"`
	ClientVisible bool                       `json:"client_visible"`
	Archived      *bool                      `json:"archived,omitempty"`
}

type flagRecord struct {
	flagBody
	Version      int64                      `json:"version"`
	Environments map[string]versionedConfig `json:"environments"`
}

func (r *flags) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("flag", req, resp)
}

func (r *flags) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		MarkdownDescription: "A flag. A new one is off in all environments, see `biatecfeature_flag_environment`. " +
			"**Destroying it archives and deletes the flag**, and applications then use their own default.",
		Attributes: map[string]schema.Attribute{
			"project": key("Id of the project."),
			"key":     key("Name in the code of applications."),
			"type": func() schema.StringAttribute {
				a := key("`boolean`, `string`, `number` or `object`.")
				a.Validators = []validator.String{stringvalidator.OneOf("boolean", "string", "number", "object")}
				return a
			}(),
			"kind": schema.StringAttribute{
				Optional: true, Computed: true, Default: stringdefault.StaticString("release"),
				Validators:          []validator.String{stringvalidator.OneOf("release", "experiment", "ops", "permission")},
				MarkdownDescription: "`release` (default), `experiment`, `ops` or `permission`.",
			},
			"description": text("What the flag does."),
			"owner":       text("Who decides about it."),
			"tags": schema.SetAttribute{
				ElementType: types.StringType, Optional: true, Computed: true,
				Default:             setdefault.StaticValue(types.SetValueMust(types.StringType, nil)),
				MarkdownDescription: "Words to search for.",
			},
			"variants": schema.MapAttribute{
				ElementType: jsontypes.NormalizedType{}, Optional: true, Computed: true,
				Validators:    []validator.Map{mapvalidator.SizeAtLeast(1)},
				PlanModifiers: []planmodifier.Map{mapplanmodifier.UseStateForUnknown()},
				MarkdownDescription: "Values by name, as JSON, such as `jsonencode(\"v1\")`. Boolean flags have `on` and `off` by default. " +
					"Numbers are served as written, and `jsonencode` writes `10.0` as `10`: use `\"10.0\"` for a number that is not an integer.",
			},
			"metadata": schema.MapAttribute{
				ElementType: jsontypes.NormalizedType{}, Optional: true, Computed: true,
				Default:             mapdefault.StaticValue(types.MapValueMust(jsontypes.NormalizedType{}, nil)),
				MarkdownDescription: "What applications receive with the value: texts, numbers and booleans as JSON.",
			},
			"client_visible": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(false),
				MarkdownDescription: "SDK keys for browsers and mobile applications can see it.",
			},
			"archived": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(false),
				MarkdownDescription: "It is kept, but not served any more.",
			},
		},
	}
}

func (r *flags) ValidateConfig(ctx context.Context, req resource.ValidateConfigRequest, resp *resource.ValidateConfigResponse) {
	var kind types.String
	var variants types.Map
	resp.Diagnostics.Append(req.Config.GetAttribute(ctx, path.Root("type"), &kind)...)
	resp.Diagnostics.Append(req.Config.GetAttribute(ctx, path.Root("variants"), &variants)...)
	if variants.IsNull() && !kind.IsUnknown() && !kind.IsNull() && kind.ValueString() != "boolean" {
		resp.Diagnostics.AddAttributeError(path.Root("variants"), "No variants", "Only boolean flags have variants of their own.")
	}
}

func readFlag(ctx context.Context, client api.Client, project, key string) (flagRecord, error) {
	var record flagRecord
	err := client.Call(ctx, "GET", api.Path("projects", project, "flags", key), nil, &record)
	return record, err
}

func (r *flags) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan flagModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	body := plan.body(ctx, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	project, key := plan.Project.ValueString(), plan.Key.ValueString()
	body.Key, body.Type = key, plan.Type.ValueString()
	body.Archived = nil
	if err := r.client.Call(ctx, "POST", api.Path("projects", project, "flags"), body, nil); err != nil {
		refused(&resp.Diagnostics, "Flag "+key, err)
		return
	}
	// From here on the flag exists, so the state has to know it whatever happens.
	archived := plan.Archived
	plan.Archived = types.BoolValue(false)
	if plan.Variants.IsUnknown() {
		plan.Variants = types.MapNull(jsontypes.NormalizedType{})
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
	created, err := readFlag(ctx, r.client, project, key)
	if err != nil {
		refused(&resp.Diagnostics, "Flag "+key, err)
		return
	}
	resp.Diagnostics.Append(plan.variants(ctx, created)...)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
	resp.Diagnostics.Append(remember(ctx, resp.Private, created.Version)...)
	if resp.Diagnostics.HasError() || !archived.ValueBool() {
		return
	}
	sent := "?version=" + version(created.Version)
	if err := r.client.Call(ctx, "PATCH", api.Path("projects", project, "flags", key)+sent, map[string]bool{"archived": true}, nil); err != nil {
		refused(&resp.Diagnostics, "Flag "+key, err)
		return
	}
	plan.Archived = archived
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
	resp.Diagnostics.Append(remember(ctx, resp.Private, created.Version+1)...)
}

func (m *flagModel) body(ctx context.Context, diagnostics *diag.Diagnostics) flagBody {
	body := flagBody{
		Kind: m.Kind.ValueString(), Description: m.Description.ValueString(), Owner: m.Owner.ValueString(),
		Tags: []string{}, ClientVisible: m.ClientVisible.ValueBool(), Archived: m.Archived.ValueBoolPointer(),
	}
	diagnostics.Append(m.Tags.ElementsAs(ctx, &body.Tags, false)...)
	values := func(from types.Map) map[string]json.RawMessage {
		out := map[string]jsontypes.Normalized{}
		if !from.IsNull() && !from.IsUnknown() {
			diagnostics.Append(from.ElementsAs(ctx, &out, false)...)
		}
		return raw(out)
	}
	body.Variants, body.Metadata = values(m.Variants), values(m.Metadata)
	return body
}

// changes is what differs from the state. The server refuses to change the variants of a flag
// that an experiment uses, and a change of the description should not be refused for that.
func (m *flagModel) changes(ctx context.Context, state flagModel, diagnostics *diag.Diagnostics) map[string]any {
	all := m.body(ctx, diagnostics)
	changes := map[string]any{}
	set := func(name string, same bool, value any) {
		if !same {
			changes[name] = value
		}
	}
	set("kind", m.Kind.Equal(state.Kind), all.Kind)
	set("description", m.Description.Equal(state.Description), all.Description)
	set("owner", m.Owner.Equal(state.Owner), all.Owner)
	set("tags", m.Tags.Equal(state.Tags), all.Tags)
	set("variants", m.Variants.Equal(state.Variants), all.Variants)
	set("metadata", m.Metadata.Equal(state.Metadata), all.Metadata)
	set("client_visible", m.ClientVisible.Equal(state.ClientVisible), all.ClientVisible)
	set("archived", m.Archived.Equal(state.Archived), all.Archived)
	return changes
}

// variants fills in what the server has chosen.
func (m *flagModel) variants(ctx context.Context, record flagRecord) diag.Diagnostics {
	if !m.Variants.IsNull() {
		return nil
	}
	value, problems := types.MapValueFrom(ctx, jsontypes.NormalizedType{}, normalized(record.Variants))
	m.Variants = value
	return problems
}

func (r *flags) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state flagModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	record, err := readFlag(ctx, r.client, state.Project.ValueString(), state.Key.ValueString())
	if api.IsNotFound(err) {
		if err = hidden(ctx, r.client, inProject(state.Project.ValueString())); err == nil {
			resp.State.RemoveResource(ctx)
			return
		}
	}
	if err != nil {
		refused(&resp.Diagnostics, "Flag "+state.Key.ValueString(), err)
		return
	}
	tags, problems := types.SetValueFrom(ctx, types.StringType, record.Tags)
	resp.Diagnostics.Append(problems...)
	variants, problems := types.MapValueFrom(ctx, jsontypes.NormalizedType{}, normalized(record.Variants))
	resp.Diagnostics.Append(problems...)
	metadata, problems := types.MapValueFrom(ctx, jsontypes.NormalizedType{}, normalized(record.Metadata))
	resp.Diagnostics.Append(problems...)
	resp.Diagnostics.Append(resp.State.Set(ctx, flagModel{
		state.Project, state.Key, types.StringValue(record.Type), types.StringValue(record.Kind),
		types.StringValue(record.Description), types.StringValue(record.Owner), tags, variants, metadata,
		types.BoolValue(record.ClientVisible), types.BoolPointerValue(record.Archived),
	})...)
	resp.Diagnostics.Append(remember(ctx, resp.Private, record.Version)...)
}

func (r *flags) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state flagModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	body := plan.changes(ctx, state, &resp.Diagnostics)
	sent := recall(ctx, req.Private, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	project, key := plan.Project.ValueString(), plan.Key.ValueString()
	if err := r.client.Call(ctx, "PATCH", api.Path("projects", project, "flags", key)+sent, body, nil); err != nil {
		refused(&resp.Diagnostics, "Flag "+key, err)
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
	record, err := readFlag(ctx, r.client, project, key)
	if err != nil {
		refused(&resp.Diagnostics, "Flag "+key, err)
		return
	}
	resp.Diagnostics.Append(remember(ctx, resp.Private, written(sent, record.Version))...)
}

func (r *flags) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state flagModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	key := state.Key.ValueString()
	address := api.Path("projects", state.Project.ValueString(), "flags", key)
	record, err := readFlag(ctx, r.client, state.Project.ValueString(), key)
	if err == nil && (record.Archived == nil || !*record.Archived) {
		err = r.client.Call(ctx, "PATCH", address+"?version="+version(record.Version), map[string]bool{"archived": true}, nil)
	}
	if err == nil {
		err = r.client.Call(ctx, "DELETE", address, nil, nil)
	}
	if err := deleted(ctx, r.client, err, inProject(state.Project.ValueString())); err != nil {
		refused(&resp.Diagnostics, "Flag "+key, err)
	}
}

func (r *flags) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	parts(ctx, req, resp, "project", "key")
}
