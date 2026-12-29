package provider

import (
	"context"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type projects struct{ base }

type projectModel struct {
	ID          types.String `tfsdk:"id"`
	Key         types.String `tfsdk:"key"`
	Name        types.String `tfsdk:"name"`
	Description types.String `tfsdk:"description"`
}

type projectRecord struct {
	Key         string `json:"key"`
	Name        string `json:"name"`
	Description string `json:"description"`
}

func (r *projects) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	r.metadata("project", req, resp)
}

func (r *projects) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		MarkdownDescription: "A project, which contains flags. **Destroying it fails while it has live flags**: Terraform archives and deletes the flags that it manages, but not those that somebody made in the GUI.",
		Attributes: map[string]schema.Attribute{
			"id":          identifier("Key for other resources and applications. In an organization other than that of the operator, it starts with the key of the organization."),
			"key":         key("Lowercase letters, digits and hyphens."),
			"name":        schema.StringAttribute{Required: true, MarkdownDescription: "Name in the GUI."},
			"description": text("What the project is for."),
		},
	}
}

func (r *projects) find(ctx context.Context, id string) (*projectRecord, error) {
	var all []projectRecord
	if err := r.client.Call(ctx, "GET", "/projects", nil, &all); err != nil {
		return nil, err
	}
	for i := range all {
		if all[i].Key == id {
			return &all[i], nil
		}
	}
	return nil, nil
}

func (r *projects) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan projectModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := projectRecord{plan.Key.ValueString(), plan.Name.ValueString(), plan.Description.ValueString()}
	var created projectRecord
	if err := r.client.Call(ctx, "POST", "/projects", body, &created); err != nil {
		refused(&resp.Diagnostics, "Project "+body.Key, err)
		return
	}
	plan.ID = types.StringValue(created.Key)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *projects) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var id types.String
	resp.Diagnostics.Append(req.State.GetAttribute(ctx, path.Root("id"), &id)...)
	if resp.Diagnostics.HasError() {
		return
	}
	project, err := r.find(ctx, id.ValueString())
	if err != nil {
		refused(&resp.Diagnostics, "Project "+id.ValueString(), err)
		return
	}
	if project == nil {
		if err := hidden(ctx, r.client, inProject(id.ValueString())); err != nil {
			refused(&resp.Diagnostics, "Project "+id.ValueString(), err)
			return
		}
		resp.State.RemoveResource(ctx)
		return
	}
	// Keys have no dot, so the last part is what the configuration contains.
	own := project.Key[strings.LastIndex(project.Key, ".")+1:]
	resp.Diagnostics.Append(resp.State.Set(ctx, projectModel{
		types.StringValue(project.Key), types.StringValue(own),
		types.StringValue(project.Name), types.StringValue(project.Description),
	})...)
}

func (r *projects) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan projectModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	body := map[string]string{"name": plan.Name.ValueString(), "description": plan.Description.ValueString()}
	if err := r.client.Call(ctx, "PATCH", api.Path("projects", plan.ID.ValueString()), body, nil); err != nil {
		refused(&resp.Diagnostics, "Project "+plan.ID.ValueString(), err)
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *projects) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var id types.String
	resp.Diagnostics.Append(req.State.GetAttribute(ctx, path.Root("id"), &id)...)
	if resp.Diagnostics.HasError() {
		return
	}
	err := r.client.Call(ctx, "DELETE", api.Path("projects", id.ValueString()), nil, nil)
	if err := deleted(ctx, r.client, err, inProject(id.ValueString())); err != nil {
		refused(&resp.Diagnostics, "Project "+id.ValueString(), err)
	}
}

func (r *projects) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	resource.ImportStatePassthroughID(ctx, path.Root("id"), req, resp)
}
