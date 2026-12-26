package provider_test

// Acceptance tests: they use a real installation, the one of compose.yaml, and a binary of Terraform.
// TF_ACC=1 BIATEC_FEATURE_URL=... BIATEC_FEATURE_TOKEN=... go test ./internal/provider

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"regexp"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-testing/helper/resource"
	"github.com/hashicorp/terraform-plugin-testing/terraform"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/provider"
)

var factories = map[string]func() (tfprotov6.ProviderServer, error){
	"biatecfeature": providerserver.NewProtocol6WithError(provider.New("test")()),
}

const header = `provider "biatecfeature" {}
`

var counter atomic.Int64

// unique makes names that do not meet those of an earlier run.
func unique(prefix string) string {
	return fmt.Sprintf("%s-%x-%d", prefix, os.Getpid(), counter.Add(1))
}

func client(t *testing.T) api.Client {
	t.Helper()
	c, err := api.New(os.Getenv("BIATEC_FEATURE_URL"), os.Getenv("BIATEC_FEATURE_TOKEN"), "test", true)
	if err != nil {
		t.Fatal(err)
	}
	return c
}

func acceptance(t *testing.T, steps ...resource.TestStep) {
	t.Helper()
	resource.Test(t, resource.TestCase{
		PreCheck: func() {
			if os.Getenv("BIATEC_FEATURE_URL") == "" || os.Getenv("BIATEC_FEATURE_TOKEN") == "" {
				t.Fatal("BIATEC_FEATURE_URL and BIATEC_FEATURE_TOKEN are needed")
			}
		},
		ProtoV6ProviderFactories: factories,
		Steps:                    steps,
	})
}

func identifierOr(attribute string) string {
	if attribute == "" {
		return "id"
	}
	return attribute
}

func importing(name string, ignore ...string) resource.TestStep {
	// Not all resources have an `id`, and these attributes are unique within each test.
	identifier := map[string]string{
		"biatecfeature_flag": "key", "biatecfeature_flag_environment": "flag", "biatecfeature_segment": "key",
		"biatecfeature_project": "key", "biatecfeature_environment": "key",
	}[strings.Split(name, ".")[0]]
	return resource.TestStep{
		ResourceName: name, ImportState: true, ImportStateVerify: true, ImportStateVerifyIgnore: ignore,
		ImportStateVerifyIdentifierAttribute: identifierOr(identifier),
		ImportStateIdFunc: func(s *terraform.State) (string, error) {
			attributes := s.RootModule().Resources[name].Primary.Attributes
			parts := map[string][]string{
				"biatecfeature_flag":             {"project", "key"},
				"biatecfeature_flag_environment": {"project", "flag", "environment"},
				"biatecfeature_segment":          {"project", "key"},
				"biatecfeature_sdk_key":          {"project", "id"},
			}[strings.Split(name, ".")[0]]
			if parts == nil {
				return s.RootModule().Resources[name].Primary.ID, nil
			}
			var values []string
			for _, part := range parts {
				values = append(values, attributes[part])
			}
			return strings.Join(values, "/"), nil
		},
	}
}

// A binary of Terraform is needed, and is downloaded if it is not there.
func needsTerraform(t *testing.T) {
	if os.Getenv("TF_ACC") == "" {
		t.Skip("TF_ACC=1 runs the tests with Terraform")
	}
}

func TestProject(t *testing.T) {
	key := unique("tf")
	config := func(name string) string {
		return header + fmt.Sprintf(`resource "biatecfeature_project" "p" {
  key  = %q
  name = %q
}
`, key, name)
	}
	deleted := func() {
		if err := client(t).Call(context.Background(), "DELETE", api.Path("projects", key), nil, nil); err != nil {
			t.Fatal(err)
		}
	}
	acceptance(t,
		resource.TestStep{Config: config("One"), Check: resource.ComposeAggregateTestCheckFunc(
			resource.TestCheckResourceAttr("biatecfeature_project.p", "id", key),
			resource.TestCheckResourceAttr("biatecfeature_project.p", "description", ""),
		)},
		resource.TestStep{Config: config("Two"), Check: resource.TestCheckResourceAttr("biatecfeature_project.p", "name", "Two")},
		importing("biatecfeature_project.p"),
		// Somebody deletes it, and the next run creates it again.
		resource.TestStep{PreConfig: deleted, Config: config("Two"), Check: resource.TestCheckResourceAttr("biatecfeature_project.p", "name", "Two")},
	)
}

const flagConfiguration = `
resource "biatecfeature_project" "p" {
  key  = %[1]q
  name = "Shop"
}

resource "biatecfeature_segment" "beta" {
  project = biatecfeature_project.p.id
  key     = "beta"
  name    = "Beta testers"
  match   = "any"
  conditions = [
    { attribute = "plan", operator = "one_of", values = jsonencode(["beta", "preview"]) },
    { attribute = "email", operator = "ends_with", values = jsonencode(["@example.com"]) },
  ]
}

resource "biatecfeature_flag" "checkout" {
  project     = biatecfeature_project.p.id
  key         = "new-checkout"
  type        = "boolean"
  description = %[2]q
  tags        = ["checkout", "web"]
  metadata    = { team = jsonencode("shop"), level = jsonencode(3) }
}

resource "biatecfeature_flag" "engine" {
  project = biatecfeature_project.p.id
  key     = "search.engine"
  type    = "string"
  variants = {
    old = jsonencode("v1")
    new = jsonencode("v2")
  }
}

resource "biatecfeature_flag_environment" "checkout" {
  project     = biatecfeature_project.p.id
  flag        = biatecfeature_flag.checkout.key
  environment = "development"
  enabled     = true
  rules = [
    {
      name = "Beta"
      conditions = [{ operator = "in_segment", values = jsonencode([biatecfeature_segment.beta.key]) }]
      serve      = { variant = "on" }
    },
    {
      name  = "Some of the rest"
      match = "any"
      conditions = [{ attribute = "country", operator = "one_of", values = jsonencode(["SK", "CZ"]) }]
      serve = {
        split     = [{ variant = "on", weight = 20000 }, { variant = "off", weight = 80000 }]
        bucket_by = "country"
      }
    },
  ]
  fallthrough = { variant = "off" }
}

resource "biatecfeature_flag_environment" "engine" {
  project     = biatecfeature_project.p.id
  flag        = biatecfeature_flag.engine.key
  environment = "development"
  enabled     = false
  off_variant = "old"
  fallthrough = { use_default = true }
}
`

func TestFlags(t *testing.T) {
	key := unique("tf")
	checkout := func(description string) string { return header + fmt.Sprintf(flagConfiguration, key, description) }
	acceptance(t,
		resource.TestStep{Config: checkout("Shorter form"), Check: resource.ComposeAggregateTestCheckFunc(
			resource.TestCheckResourceAttr("biatecfeature_flag.checkout", "variants.on", "true"),
			resource.TestCheckResourceAttr("biatecfeature_flag.checkout", "kind", "release"),
			resource.TestCheckResourceAttr("biatecfeature_flag_environment.checkout", "rules.#", "2"),
			// "No variant" and "the default of the application" are not the same.
			func(*terraform.State) error {
				var flag struct {
					Environments map[string]struct {
						Config struct {
							Fallthrough map[string]any `json:"fallthrough"`
						} `json:"config"`
					} `json:"environments"`
				}
				err := client(t).Call(context.Background(), "GET", api.Path("projects", key, "flags", "search.engine"), nil, &flag)
				if err != nil {
					return err
				}
				fallthrough_, present := flag.Environments["development"].Config.Fallthrough["variant"]
				if !present || fallthrough_ != nil {
					return fmt.Errorf("the default of the application is %v", flag.Environments["development"].Config.Fallthrough)
				}
				return nil
			},
		)},
		// A change in place, and still an empty plan after it.
		resource.TestStep{Config: checkout("Shorter form, 2"), Check: resource.TestCheckResourceAttr("biatecfeature_flag.checkout", "description", "Shorter form, 2")},
		importing("biatecfeature_flag.checkout"),
		importing("biatecfeature_flag.engine"),
		importing("biatecfeature_segment.beta"),
		importing("biatecfeature_flag_environment.checkout"),
		importing("biatecfeature_flag_environment.engine"),
		// Somebody changes the rules in the GUI. The next run sets them again.
		resource.TestStep{
			PreConfig: func() {
				body := map[string]any{"enabled": false, "rules": []any{}, "fallthrough": map[string]any{"variant": "on"}}
				address := api.Path("projects", key, "flags", "new-checkout", "environments", "development")
				// The version of the GUI is the current one.
				if err := client(t).Call(context.Background(), "PUT", fmt.Sprintf("%s?version=%d", address, 1), body, nil); err != nil {
					t.Fatal(err)
				}
			},
			Config: checkout("Shorter form, 2"),
			Check:  resource.TestCheckResourceAttr("biatecfeature_flag_environment.checkout", "enabled", "true"),
		},
	)
}

func TestNumbersAreKeptAsWritten(t *testing.T) {
	key := unique("tf")
	config := header + fmt.Sprintf(`
resource "biatecfeature_project" "p" {
  key  = %q
  name = "Limits"
}
resource "biatecfeature_flag" "upload" {
  project = biatecfeature_project.p.id
  key     = "max-upload-mb"
  type    = "number"
  variants = {
    integer = "10"
    decimal = "10.0"
    text    = jsonencode(1e3)
  }
}
`, key)
	acceptance(t, resource.TestStep{Config: config, Check: func(*terraform.State) error {
		var flag struct {
			Variants map[string]json.RawMessage `json:"variants"`
		}
		if err := client(t).Call(context.Background(), "GET", api.Path("projects", key, "flags", "max-upload-mb"), nil, &flag); err != nil {
			return err
		}
		if string(flag.Variants["integer"]) != "10" || string(flag.Variants["decimal"]) != "10.0" {
			return fmt.Errorf("the numbers are %s and %s", flag.Variants["integer"], flag.Variants["decimal"])
		}
		return nil
	}})
}

func TestAProtectedEnvironmentIsNotChangedWithoutApproval(t *testing.T) {
	key, environment := unique("tf"), unique("prod")
	config := func(protected bool, flagEnvironment string) string {
		return header + fmt.Sprintf(`
resource "biatecfeature_environment" "e" {
  key       = %q
  name      = "Production"
  protected = %t
}
resource "biatecfeature_project" "p" {
  key  = %q
  name = "Protected"
}
resource "biatecfeature_flag" "f" {
  project = biatecfeature_project.p.id
  key     = "f"
  type    = "boolean"
  # Destroyed before the environment, so that the two deletes do not run at the same time (one run in CI got a 409).
  depends_on = [biatecfeature_environment.e]
}
%s
`, environment, protected, key, flagEnvironment)
	}
	setting := `resource "biatecfeature_flag_environment" "f" {
  project     = biatecfeature_project.p.id
  flag        = biatecfeature_flag.f.key
  environment = biatecfeature_environment.e.key
  enabled     = true
  fallthrough = { variant = "on" }
}`
	acceptance(t,
		resource.TestStep{Config: config(true, setting), ExpectError: regexp.MustCompile(`(?s)protected environment needs approval.*does not\s+open a change request`)},
		// The environment has to be open before it can be deleted.
		resource.TestStep{Config: config(false, "")},
	)
}

func TestAServeNeedsExactlyOneThing(t *testing.T) {
	both := header + `
resource "biatecfeature_flag_environment" "f" {
  project     = "x"
  flag        = "f"
  environment = "development"
  enabled     = true
  fallthrough = { variant = "on", use_default = true }
}`
	none := strings.Replace(both, `{ variant = "on", use_default = true }`, `{ bucket_by = "x" }`, 1)
	for _, config := range []string{both, none, strings.Replace(both, `variant = "on", use_default = true`, `use_default = false`, 1)} {
		needsTerraform(t)
		resource.UnitTest(t, resource.TestCase{
			ProtoV6ProviderFactories: factories,
			Steps:                    []resource.TestStep{{Config: config, PlanOnly: true, ExpectError: regexp.MustCompile(`(?s)Invalid Attribute Combination|No attribute specified|Invalid Attribute Value Match`)}},
		})
	}
}

func TestKeysAndSecrets(t *testing.T) {
	key, group := unique("tf"), unique("group")
	config := header + fmt.Sprintf(`
resource "biatecfeature_project" "p" {
  key  = %q
  name = "Access"
}
resource "biatecfeature_sdk_key" "server" {
  project     = biatecfeature_project.p.id
  environment = "development"
  kind        = "server"
  name        = "backend"
}
resource "biatecfeature_role_binding" "team" {
  group_name = %q
  role       = "editor"
  project    = biatecfeature_project.p.id
}
resource "biatecfeature_webhook" "tickets" {
  name     = "Tickets"
  url      = "http://host.docker.internal:9/hook"
  events   = ["flag"]
  projects = [biatecfeature_project.p.id]
}
`, key, group)
	acceptance(t,
		resource.TestStep{Config: config, Check: resource.ComposeAggregateTestCheckFunc(
			resource.TestMatchResourceAttr("biatecfeature_sdk_key.server", "key", regexp.MustCompile(`^bfs_`)),
			resource.TestMatchResourceAttr("biatecfeature_webhook.tickets", "secret", regexp.MustCompile(`^whsec_`)),
			resource.TestCheckResourceAttr("biatecfeature_webhook.tickets", "enabled", "true"),
		)},
		// The secrets are not returned again.
		importing("biatecfeature_sdk_key.server", "key"),
		importing("biatecfeature_role_binding.team"),
		importing("biatecfeature_webhook.tickets", "secret"),
		resource.TestStep{Config: strings.Replace(config, `events   = ["flag"]`, `events   = ["flag", "segment"]
  enabled  = false`, 1), Check: resource.ComposeAggregateTestCheckFunc(
			resource.TestCheckResourceAttr("biatecfeature_webhook.tickets", "enabled", "false"),
			resource.TestCheckResourceAttr("biatecfeature_webhook.tickets", "events.#", "2"),
		)},
	)
}

func TestAWrongAddressDoesNotLookLikeDeletedThings(t *testing.T) {
	needsTerraform(t)
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: factories,
		Steps: []resource.TestStep{{
			Config: `provider "biatecfeature" {
  url   = "http://127.0.0.1:1"
  token = "x"
}
resource "biatecfeature_project" "p" {
  key  = "a"
  name = "A"
}`,
			ExpectError: regexp.MustCompile(`refuses the request`),
		}},
	})
}

// The variants of a flag cannot be changed while an experiment uses it, and a change of the description is no reason to try.
func TestAChangeOfTheDescriptionDoesNotTouchTheVariants(t *testing.T) {
	key := unique("tf")
	config := func(description string) string {
		return header + fmt.Sprintf(`
resource "biatecfeature_project" "p" {
  key  = %q
  name = "Experiments"
}
resource "biatecfeature_flag" "f" {
  project     = biatecfeature_project.p.id
  key         = "new-checkout"
  type        = "boolean"
  kind        = "experiment"
  description = %q
}
resource "biatecfeature_flag_environment" "f" {
  project     = biatecfeature_project.p.id
  flag        = biatecfeature_flag.f.key
  environment = "development"
  enabled     = true
  fallthrough = { split = [{ variant = "on", weight = 50000 }, { variant = "off", weight = 50000 }] }
}
`, key, description)
	}
	experiments := api.Path("projects", key, "experiments")
	acceptance(t,
		resource.TestStep{Config: config("One")},
		resource.TestStep{
			PreConfig: func() {
				body := map[string]any{
					"key": "shorter", "name": "Shorter", "environment": "development", "flag": "new-checkout", "control_variant": "off",
					"metrics": []any{map[string]any{"event": "purchase", "kind": "conversion"}},
				}
				for _, call := range []struct {
					method, path string
					body         any
				}{{"POST", experiments, body}, {"POST", experiments + "/shorter/start", nil}} {
					if err := client(t).Call(context.Background(), call.method, call.path, call.body, nil); err != nil {
						t.Fatal(err)
					}
				}
			},
			Config: config("Two"),
			Check:  resource.TestCheckResourceAttr("biatecfeature_flag.f", "description", "Two"),
		},
		// Only the end of the experiment lets Terraform reset the flag.
		resource.TestStep{
			PreConfig: func() {
				for _, call := range [][2]string{{"POST", experiments + "/shorter/stop"}, {"DELETE", experiments + "/shorter"}} {
					if err := client(t).Call(context.Background(), call[0], call[1], nil, nil); err != nil {
						t.Fatal(err)
					}
				}
			},
			Config: config("Two"),
		},
	)
}
