package provider

import (
	"context"

	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type segments struct{ base }

type segmentModel struct {
	Project     types.String     `tfsdk:"project"`
	Key         types.String     `tfsdk:"key"`
	Name        types.String     `tfsdk:"name"`
	Description types.String     `tfsdk:"description"`
	Match       types.String     `tfsdk:"match"`
	Conditions  []conditionModel `tfsdk:"conditions"`
}

type segmentJSON struct {
	Key         string `json:"key"`
	Name        string `json:"name"`
	Description string `json:"description"`
	Rule        struct {
		Match      string          `json:"match"`
		Conditions []conditionJSON `json:"conditions"`
	} `json:"rule"`
	Version int64 `json:"version"`
}

func (r *segments) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("segment", req, resp)
}

func (r *segments) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		MarkdownDescription: "A group of people that rules can refer to, with `in_segment`. A segment that a flag uses cannot be destroyed. " +
			"A change of a segment can change flags in protected environments, which then needs approval.",
		Attributes: map[string]schema.Attribute{
			"project":     key("Id of the project."),
			"key":         key("Lowercase letters, digits and hyphens."),
			"name":        schema.StringAttribute{Required: true, MarkdownDescription: "Name in the GUI."},
			"description": text("What the segment is for."),
			"match":       matchSchema(),
			"conditions":  conditionsSchema("Who belongs to the segment."),
		},
	}
}

func (r *segments) find(ctx context.Context, project, key string) (*segmentJSON, error) {
	var all []segmentJSON
	if err := r.client.Call(ctx, "GET", api.Path("projects", project, "segments"), nil, &all); err != nil {
		return nil, err
	}
	for i := range all {
		if all[i].Key == key {
			return &all[i], nil
		}
	}
	return nil, nil
}

func (m segmentModel) body() any {
	return map[string]any{
		"key": m.Key.ValueString(), "name": m.Name.ValueString(), "description": m.Description.ValueString(),
		"rule": map[string]any{"match": m.Match.ValueString(), "conditions": conditionsJSON(m.Conditions)},
	}
}

func (r *segments) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan segmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	address := api.Path("projects", plan.Project.ValueString(), "segments", plan.Key.ValueString())
	if err := r.client.Call(ctx, "PUT", address+"?version=0", plan.body(), nil); err != nil {
		if found, lookup := r.find(ctx, plan.Project.ValueString(), plan.Key.ValueString()); api.IsOutdated(err) && lookup == nil && found != nil {
			resp.Diagnostics.AddError("The segment exists", "Segment "+plan.Key.ValueString()+" exists already. Import it with `terraform import`, or choose another key.")
			return
		}
		refused(&resp.Diagnostics, "Segment "+plan.Key.ValueString(), err)
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
	now, err := r.find(ctx, plan.Project.ValueString(), plan.Key.ValueString())
	if err != nil || now == nil {
		// The next run reads it again, and finds the version.
		resp.Diagnostics.AddWarning("The version of the segment is not known", "It was saved, but not read again. Run the plan again.")
		return
	}
	resp.Diagnostics.Append(remember(ctx, resp.Private, now.Version)...)
}

func (r *segments) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan segmentModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	sent := recall(ctx, req.Private, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	address := api.Path("projects", plan.Project.ValueString(), "segments", plan.Key.ValueString())
	if err := r.client.Call(ctx, "PUT", address+sent, plan.body(), nil); err != nil {
		refused(&resp.Diagnostics, "Segment "+plan.Key.ValueString(), err)
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
	now, err := r.find(ctx, plan.Project.ValueString(), plan.Key.ValueString())
	if err != nil || now == nil {
		resp.Diagnostics.AddWarning("The version of the segment is not known", "It was saved, but not read again. Run the plan again.")
		return
	}
	resp.Diagnostics.Append(remember(ctx, resp.Private, written(sent, now.Version))...)
}

func (r *segments) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state segmentModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	found, err := r.find(ctx, state.Project.ValueString(), state.Key.ValueString())
	if err != nil && !api.IsNotFound(err) {
		refused(&resp.Diagnostics, "Segment "+state.Key.ValueString(), err)
		return
	}
	if found == nil {
		if err := hidden(ctx, r.client, inProject(state.Project.ValueString())); err != nil {
			refused(&resp.Diagnostics, "Segment "+state.Key.ValueString(), err)
			return
		}
		resp.State.RemoveResource(ctx)
		return
	}
	state.Name, state.Description = types.StringValue(found.Name), types.StringValue(found.Description)
	state.Match, state.Conditions = types.StringValue(found.Rule.Match), conditionsFrom(found.Rule.Conditions)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
	resp.Diagnostics.Append(remember(ctx, resp.Private, found.Version)...)
}

func (r *segments) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state segmentModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	address := api.Path("projects", state.Project.ValueString(), "segments", state.Key.ValueString())
	err := r.client.Call(ctx, "DELETE", address, nil, nil)
	if err := deleted(ctx, r.client, err, inProject(state.Project.ValueString())); err != nil {
		refused(&resp.Diagnostics, "Segment "+state.Key.ValueString(), err)
	}
}

func (r *segments) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	parts(ctx, req, resp, "project", "key")
}
