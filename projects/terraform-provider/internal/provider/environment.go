package provider

import (
	"context"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/int32default"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type environments struct{ base }

type environmentModel struct {
	Key       types.String `tfsdk:"key"`
	Name      types.String `tfsdk:"name"`
	Protected types.Bool   `tfsdk:"protected"`
	Position  types.Int32  `tfsdk:"position"`
}

type environmentRecord struct {
	Key       string `json:"key,omitempty"`
	Name      string `json:"name"`
	Protected bool   `json:"protected"`
	Position  int32  `json:"position"`
}

func (r *environments) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("environment", req, resp)
}

func (r *environments) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		MarkdownDescription: "An environment of the installation, such as `production`. Only the operator of the installation can manage it. " +
			"**Destroying it deletes the configuration of all flags in it.** A protected environment has to be made unprotected first.",
		Attributes: map[string]schema.Attribute{
			"key":  key("Lowercase letters, digits and hyphens."),
			"name": schema.StringAttribute{Required: true, MarkdownDescription: "Name in the GUI."},
			"protected": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(false),
				MarkdownDescription: "Changes of flags need the approval of a second person. Terraform then cannot change them there.",
			},
			"position": schema.Int32Attribute{
				Optional: true, Computed: true, Default: int32default.StaticInt32(0),
				MarkdownDescription: "Place in the lists of the GUI, the smallest first.",
			},
		},
	}
}

func (m environmentModel) body() environmentRecord {
	return environmentRecord{Name: m.Name.ValueString(), Protected: m.Protected.ValueBool(), Position: m.Position.ValueInt32()}
}

func (r *environments) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan environmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := plan.body()
	body.Key = plan.Key.ValueString()
	if err := r.client.Call(ctx, "POST", "/environments", body, nil); err != nil {
		refused(&resp.Diagnostics, "Environment "+body.Key, err)
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *environments) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var key types.String
	resp.Diagnostics.Append(req.State.GetAttribute(ctx, path.Root("key"), &key)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var all []environmentRecord
	if err := r.client.Call(ctx, "GET", "/environments", nil, &all); err != nil {
		refused(&resp.Diagnostics, "Environment "+key.ValueString(), err)
		return
	}
	for _, e := range all {
		if e.Key == key.ValueString() {
			resp.Diagnostics.Append(resp.State.Set(ctx, environmentModel{
				key, types.StringValue(e.Name), types.BoolValue(e.Protected), types.Int32Value(e.Position),
			})...)
			return
		}
	}
	resp.State.RemoveResource(ctx)
}

func (r *environments) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan environmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.client.Call(ctx, "PATCH", api.Path("environments", plan.Key.ValueString()), plan.body(), nil); err != nil {
		refused(&resp.Diagnostics, "Environment "+plan.Key.ValueString(), err)
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *environments) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var key types.String
	resp.Diagnostics.Append(req.State.GetAttribute(ctx, path.Root("key"), &key)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.client.Call(ctx, "DELETE", api.Path("environments", key.ValueString()), nil, nil); err != nil && !api.IsNotFound(err) {
		refused(&resp.Diagnostics, "Environment "+key.ValueString(), err)
	}
}

func (r *environments) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	resource.ImportStatePassthroughID(ctx, path.Root("key"), req, resp)
}
