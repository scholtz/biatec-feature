# Terraform and OpenTofu provider

[![Terraform provider coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=terraform-provider)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=terraform-provider)

Manages projects, flags and access of Biatec Feature as code. It uses only the public REST API and an API token.

**It is not in a registry yet.** Publishing needs a repository of its own, a signing key and the account of the owner of the project, and a published version cannot be taken back. Until then, build it from the source.

## Use

```sh
cd projects/terraform-provider
go build -o ~/go/bin/terraform-provider-biatecfeature .
```

Tell Terraform or OpenTofu where it is, in `~/.terraformrc` (or `~/.tofurc`):

```hcl
provider_installation {
  dev_overrides { "registry.terraform.io/scholtz/biatecfeature" = "/home/you/go/bin" }
  direct {}
}
```

```hcl
terraform {
  required_providers {
    biatecfeature = { source = "registry.terraform.io/scholtz/biatecfeature" }
  }
}

# BIATEC_FEATURE_URL and BIATEC_FEATURE_TOKEN keep the token out of the files.
provider "biatecfeature" {}

resource "biatecfeature_project" "shop" {
  key  = "shop"
  name = "Web shop"
}

resource "biatecfeature_flag" "checkout" {
  project = biatecfeature_project.shop.id
  key     = "new-checkout"
  type    = "boolean"
}

resource "biatecfeature_flag_environment" "checkout" {
  project     = biatecfeature_project.shop.id
  flag        = biatecfeature_flag.checkout.key
  environment = "development"
  enabled     = true
  rules = [{
    name       = "Employees"
    conditions = [{ attribute = "email", operator = "ends_with", values = jsonencode(["@example.com"]) }]
    serve      = { variant = "on" }
  }]
  fallthrough = { split = [{ variant = "on", weight = 20000 }, { variant = "off", weight = 80000 }] }
}
```

Plain `http://` is accepted for this computer only; for a network that you trust set `allow_http = true` (or `BIATEC_FEATURE_ALLOW_HTTP=true`). The token needs the role that the resources need: for example Admin of the organization for projects, keys, roles and webhooks, and Editor of the project for flags and segments. It must cover every environment that the configuration manages: a token limited to one environment does not see the others, and the provider reports an error for their resources.

## Resources

| Resource | Import id |
|---|---|
| `biatecfeature_project` | `key` |
| `biatecfeature_environment` (only for the operator of an installation) | `key` |
| `biatecfeature_flag` | `project/key` |
| `biatecfeature_flag_environment` | `project/flag/environment` |
| `biatecfeature_segment` | `project/key` |
| `biatecfeature_sdk_key` | `project/id`, and `key` is not available afterwards |
| `biatecfeature_role_binding` | `id` |
| `biatecfeature_webhook` | `id`, and `secret` is not available afterwards |

Change requests, experiments, invitations, tokens, users and organizations are not included.

## Good to know

- **Protected environments.** A change there needs the approval of a second person. The provider reports this and stops: it never opens a change request, because the state would then describe something that is not in force. Make the change in the GUI, and run the plan again after the approval.
- **Values are JSON texts.** Variants, metadata and the values of conditions are written with `jsonencode`, because the product serves `10` and `10.0` as written and numbers in HCL do not keep the difference. For a number that is not an integer, write the text, `"10.0"`.
- **The default of the application** is `serve = { use_default = true }`. This is not the same as leaving `variant` out, which is refused.
- **Changes by others.** The provider sends the version that it has read. If somebody has changed the same flag or segment since, the apply fails and asks for a new plan.
- **Destroy.** A flag is archived and then deleted, and applications use their own default. `biatecfeature_flag_environment` has no delete in the API, so destroying it resets the flag in that environment: off, without rules, serving `on` or else the first variant by name. A project can be deleted only when it has no live flags: those that Terraform does not manage have to be archived in the GUI first.
- **Secrets are in the state.** The secrets of SDK keys and webhooks are returned once, and stay in the state as sensitive values. Protect the state like a password.
- **Not everything is managed.** `biatecfeature_flag_environment` sets the whole configuration, so rules that were added in the GUI are removed at the next apply. Roles and webhooks that were created in the GUI are not touched.

## Tests

`go test ./...` runs the unit tests, anywhere. With `TF_ACC=1` the rest runs too. These use the real services and a real Terraform, with the environment of `projects/e2e`:

```sh
cd projects/e2e && npm run up
npm run test:terraform
```

They create, change, import and delete each resource, delete things behind the back of Terraform, and check the decisions above: a protected environment, numbers as written, the default of the application, secrets and the arguments that exclude each other.

The framework, `terraform-plugin-framework`, is under the MPL-2.0 licence and used as a library. No file of it is copied into this repository.
