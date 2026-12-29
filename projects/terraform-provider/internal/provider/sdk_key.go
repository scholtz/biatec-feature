package provider

import (
	"context"

	"github.com/hashicorp/terraform-plugin-framework-validators/stringvalidator"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type sdkKeys struct{ base }

type sdkKeyModel struct {
	Project     types.String `tfsdk:"project"`
	Environment types.String `tfsdk:"environment"`
	Kind        types.String `tfsdk:"kind"`
	Name        types.String `tfsdk:"name"`
	ID          types.String `tfsdk:"id"`
	Key         types.String `tfsdk:"key"`
}

type sdkKeyRecord struct {
	ID          string `json:"id"`
	Environment string `json:"environment"`
	Kind        string `json:"kind"`
	Name        string `json:"name"`
}

func (r *sdkKeys) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("sdk_key", req, resp)
}

func (r *sdkKeys) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	kind := key("`server` evaluates all flags and has to stay secret. `client` evaluates the flags that are visible to clients, and may be published.")
	kind.Validators = []validator.String{stringvalidator.OneOf("server", "client")}
	resp.Schema = schema.Schema{
		MarkdownDescription: "A key for applications and edges of one environment. The secret is returned once, and stays in the state of Terraform: " +
			"protect it. A key cannot be changed, and after an import it has no `key`.",
		Attributes: map[string]schema.Attribute{
			"project":     key("Id of the project."),
			"environment": key("Key of the environment."),
			"kind":        kind,
			"name":        key("Name in the GUI."),
			"id":          identifier("Id of the key."),
			"key": schema.StringAttribute{
				Computed: true, Sensitive: true,
				PlanModifiers:       []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
				MarkdownDescription: "The secret, which applications send as a bearer token.",
			},
		},
	}
}

func (r *sdkKeys) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan sdkKeyModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]string{"environment": plan.Environment.ValueString(), "kind": plan.Kind.ValueString(), "name": plan.Name.ValueString()}
	var created struct{ ID, Key string }
	if err := r.client.Call(ctx, "POST", api.Path("projects", plan.Project.ValueString(), "sdk-keys"), body, &created); err != nil {
		refused(&resp.Diagnostics, "SDK key "+plan.Name.ValueString(), err)
		return
	}
	plan.ID, plan.Key = types.StringValue(created.ID), types.StringValue(created.Key)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *sdkKeys) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state sdkKeyModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var all []sdkKeyRecord
	if err := r.client.Call(ctx, "GET", api.Path("projects", state.Project.ValueString(), "sdk-keys"), nil, &all); err != nil {
		if api.IsNotFound(err) {
			if err = hidden(ctx, r.client, inProject(state.Project.ValueString())); err == nil {
				resp.State.RemoveResource(ctx)
				return
			}
		}
		refused(&resp.Diagnostics, "SDK key "+state.Name.ValueString(), err)
		return
	}
	for _, found := range all {
		if found.ID == state.ID.ValueString() {
			state.Environment, state.Kind, state.Name = types.StringValue(found.Environment), types.StringValue(found.Kind), types.StringValue(found.Name)
			resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
			return
		}
	}
	if err := hidden(ctx, r.client, inEnvironment(state.Project.ValueString(), state.Environment.ValueString())); err != nil {
		refused(&resp.Diagnostics, "SDK key "+state.Name.ValueString(), err)
		return
	}
	resp.State.RemoveResource(ctx)
}

func (r *sdkKeys) Update(_ context.Context, _ resource.UpdateRequest, resp *resource.UpdateResponse) {
	resp.Diagnostics.AddError("Not possible", "Every attribute creates a new key. This is a mistake in the provider.")
}

func (r *sdkKeys) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state sdkKeyModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	address := api.Path("projects", state.Project.ValueString(), "sdk-keys", state.ID.ValueString())
	err := r.client.Call(ctx, "DELETE", address, nil, nil)
	if err := deleted(ctx, r.client, err, inEnvironment(state.Project.ValueString(), state.Environment.ValueString())); err != nil {
		refused(&resp.Diagnostics, "SDK key "+state.Name.ValueString(), err)
	}
}

func (r *sdkKeys) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	parts(ctx, req, resp, "project", "id")
}
