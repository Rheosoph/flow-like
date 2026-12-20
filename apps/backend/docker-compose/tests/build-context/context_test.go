package buildcontext

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/moby/patternmatcher"
	"github.com/moby/patternmatcher/ignorefile"
)

func contextMatcher(t *testing.T) (string, *patternmatcher.PatternMatcher) {
	t.Helper()
	root, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	for {
		if _, err := os.Stat(filepath.Join(root, "Cargo.toml")); err == nil {
			break
		}
		parent := filepath.Dir(root)
		if parent == root {
			t.Fatal("repository root not found")
		}
		root = parent
	}
	file, err := os.Open(filepath.Join(root, ".dockerignore"))
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	patterns, err := ignorefile.ReadAll(file)
	if err != nil {
		t.Fatal(err)
	}
	matcher, err := patternmatcher.New(patterns)
	if err != nil {
		t.Fatal(err)
	}
	return root, matcher
}

func TestRequiredWorkspaceInputsRemainInContext(t *testing.T) {
	root, matcher := contextMatcher(t)
	paths := []string{
		"Cargo.toml", "Cargo.lock", ".cargo/config.toml", "package.json", "bun.lock", "LICENSE",
		"flow-like.config.json", "assets/mcp-inspector.html",
		"apps/website/src/content/legal/payments/2026-09-20-draft-1.json",
		"apps/backend/aws/api/Dockerfile", "apps/backend/aws/api/Cargo.toml",
		"apps/backend/aws/api-ecs/Dockerfile", "apps/backend/aws/api-ecs/Cargo.toml",
		"apps/backend/aws/shared/api_bootstrap.rs", "apps/backend/aws/shared/span_export.rs",
		"apps/backend/aws/executor/Dockerfile", "apps/backend/aws/executor/Cargo.toml",
		"apps/backend/aws/executor-ecs/Dockerfile", "apps/backend/aws/executor-ecs/Cargo.toml",
		"apps/backend/aws/compiler-ecs/Dockerfile", "apps/backend/aws/compiler-ecs/Cargo.toml",
		"apps/backend/aws/file-tracker/Dockerfile", "apps/backend/aws/file-tracker/Cargo.toml",
		"apps/backend/aws/media-transformer/Dockerfile", "apps/backend/aws/media-transformer/Cargo.toml",
		"packages/api/Cargo.toml", "packages/api/src/lib.rs",
		"packages/api/src/routes/tmp/multipart.rs", "packages/api/src/routes/tmp/multipart/s3.rs",
		"packages/secrets/Cargo.toml", "packages/secrets/src/lib.rs",
		"packages/compiler/Cargo.toml", "packages/compiler/src/lib.rs",
		"packages/executor/Cargo.toml", "packages/executor/src/lib.rs",
		"packages/locales/package.json", "packages/ui/package.json", "apps/web/package.json",
		"scripts/sync-node-icons.ts", "apps/backend/docker-compose/api/src/main.rs",
		"apps/backend/docker-compose/runtime/src/main.rs",
		"apps/backend/docker-compose/runtime/src/once.rs",
		"apps/backend/execution-manager/Cargo.toml",
		"apps/backend/execution-manager/src/lib.rs",
		"apps/backend/execution-manager/src/server.rs",
		"apps/backend/execution-manager/src/docker/engine.rs",
		"apps/backend/execution-manager/src/gateway/proxy.rs",
		"apps/backend/shared/api_hardening.rs",
		"apps/backend/shared/audit_database_roles.ts",
		"apps/backend/audit-worker/Dockerfile",
		"apps/backend/audit-worker/Cargo.toml",
		"apps/backend/azure/audit-worker/Dockerfile",
		"apps/backend/azure/audit-worker/entrypoint.py",
		"apps/backend/gcp/audit-worker/Dockerfile",
		"apps/backend/gcp/audit-worker/entrypoint.py",
		"apps/backend/kubernetes/api/src/main.rs",
		"apps/backend/execution-manager/src/kubernetes/mod.rs",
		"apps/backend/execution-manager/src/kubernetes/slot.rs",
		"apps/backend/kubernetes/flow-like.config.example.json",
		"apps/backend/docker-compose/flow-like.config.example.json",
		"apps/backend/kubernetes/helm/values-secrets.yaml.example",
		"packages/ui/components/flow/logs/board-graph.ts",
		"packages/api/src/teams/testdata/connector-test-key.pem",
	}
	err := filepath.WalkDir(filepath.Join(root, "packages/secrets/src"), func(path string, entry os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if !entry.IsDir() {
			relative, _ := filepath.Rel(root, path)
			paths = append(paths, filepath.ToSlash(relative))
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range paths {
		t.Run(path, func(t *testing.T) {
			if _, err := os.Stat(filepath.Join(root, path)); err != nil {
				t.Fatal(err)
			}
			excluded, err := matcher.MatchesOrParentMatches(path)
			if err != nil {
				t.Fatal(err)
			}
			if excluded {
				t.Fatalf("required source %s is excluded from the Docker build context", path)
			}
		})
	}
}

func TestSyntheticDeploymentSecretsAreExcluded(t *testing.T) {
	_, matcher := contextMatcher(t)
	// Evaluate synthetic paths without opening any operator credential file.
	for _, path := range []string{
		".env", "real.env", "apps/backend/docker-compose/real.env",
		"flow-like.azure.config.json", "flow-like.gcp.config.json",
		"apps/backend/flow-like.azure.config.json", "apps/backend/flow-like.gcp.config.json",
		"apps/backend/docker-compose/.env", "packages/api/.env.local",
		"apps/backend/docker-compose/.env.local.oidc/ca.key",
		"apps/backend/docker-compose/.env.local.oidc/tls.key",
		"apps/backend/docker-compose/.env.local.oidc/flow-like.config.json",
		"apps/backend/docker-compose/custom-name.env.oidc/flow-like-realm.json",
		"apps/backend/docker-compose/custom-name.env.oidc/flow-like.config.json",
		"secrets/backend.key", "apps/backend/docker-compose/secrets/issuer.key",
		"apps/backend/docker-compose/.secrets/backend.key", "keys/backend.pem",
		".codex/config.toml", ".agents/private-config.json",
		".local-notes/self-hosting/OBJECT_STORE_RESEARCH.md",
		"apps/backend/kubernetes/.generated/secrets.yaml",
		"apps/backend/kubernetes/.generated/nested/backend.key",
		"apps/backend/kubernetes/helm/values-secrets.yaml",
		".git/config", "nested/.git", "nested/.git/config",
		".git-credentials", "nested/.git-credentials", ".netrc", "nested/.netrc",
		".npmrc", "nested/.npmrc", ".cargo/credentials", "nested/.cargo/credentials.toml",
		".aws/credentials", "nested/.aws/config", ".azure/accessTokens.json",
		"nested/.azure/azureProfile.json", ".config/gcloud/application_default_credentials.json",
		"nested/.config/gcloud/credentials.db", ".ssh/id_ed25519", "nested/.ssh/config",
		".kube/config", "nested/.kube/config",
		"signing.key", "nested/signing.key", "nested/client.p12", "client.pfx",
		"terraform.tfstate", "nested/terraform.tfstate.backup",
		"apps/backend/kubernetes/helm/values-local.yaml",
		"apps/backend/kubernetes/opentofu/proxmox/.terraform/terraform.tfstate",
		"apps/backend/kubernetes/opentofu/proxmox/terraform.tfvars",
		"nested/prod.auto.tfvars.json", "nested/release.tfplan",
		"nested/lab.kubeconfig", "nested/kubeconfig", "nested/.flow-like-workspace.json",
		".envrc", "apps/web/.dev.vars", "apps/web/.dev.vars.production",
		"nested/AuthKey_ABC123.p8", "nested/release.jks", "nested/upload.keystore",
		"nested/keystore.properties", "nested/app.mobileprovision", "nested/.pypirc",
		"nested/.docker/config.json", ".terraformrc", "nested/.vercel/project.json",
		".claude/settings.local.json", ".claude/worktrees/wf/apps/backend/kubernetes/helm/values-local.yaml",
		"nested/.claude/agent-memory-local/notes.md",
		"todo/security-audit/credentials.md", "todo/harness/.profile/Default/Network/Cookies",
		"output/pdf/customer-brief.pdf", "reports/audit.json", "artifacts/run/artifact.json",
		"notes.md", "apps/book/INTERVIEWS.md",
		"apps/web/.wrangler/state/v3/d1/miniflare-D1DatabaseObject/db.sqlite",
		"nested/.env.swp",
	} {
		t.Run(path, func(t *testing.T) {
			excluded, err := matcher.MatchesOrParentMatches(path)
			if err != nil {
				t.Fatal(err)
			}
			if !excluded {
				t.Fatalf("credential path %s enters the Docker build context", path)
			}
		})
	}
}

func TestLocalBuildOutputsAreExcluded(t *testing.T) {
	_, matcher := contextMatcher(t)
	for _, path := range []string{
		"target/release/aws-api", "node_modules/package/index.js",
		"apps/web/.next/cache/build.pack", "apps/web/tsconfig.tsbuildinfo",
		"libs/wasm-sdk/wasm-sdk-kotlin/build/classes/example.class",
		"libs/wasm-sdk/wasm-sdk-moonbit/_build/example.wasm",
		"apps/desktop/src-tauri/gen/apple/Assets.car",
		"apps/desktop/src-tauri/binaries/linux/x64/libggml-vulkan.so",
		"apps/desktop/src-tauri/binaries/win/x64/ggml-vulkan.dll",
		"assets/example-large-model.bin", "assets/nested/example.bin",
		"packages/core/tmp/example.pdf", "apps/backend/kubernetes/tmp/bin/kind",
		"apps/desktop/src-tauri/llama.log", "libs/wasm-sdk/wasm-sdk-typescript/dist/index.js",
		"tools/model-evaluator/.venv/bin/python", "nested/.pytest_cache/v/cache/nodeids",
		"nested/.ruff_cache/CACHEDIR.TAG", "templates/wasm-node-zig/.zig-cache/h/example.txt",
		"apps/docs/.astro/collections/docs.schema.json",
		"apps/desktop/src-tauri/runtimes/stablediffusion/.source/CMakeLists.txt",
		"apps/desktop/src-tauri/binaries/mac/arm/mlx-resources/example.bundle/Info.plist",
		"apps/desktop/src-tauri/binaries/apple-native/FlowLikeNative.framework/FlowLikeNative",
		"packages/catalog/onnx/tests/models/example.onnx",
		"libs/nodes/code-interpreter/python-interpreter/vendor/example.py",
		"apps/web/public/editors/example/index.html", "apps/desktop/public/maplibre/6.4.1/maplibre-gl.js",
		"apps/web/public/excalidraw/0.18.1/fonts/example.woff2", "apps/web/public/monaco/0.54.0/LICENSE",
		"apps/web/public/board-canvas/Inter-Medium.ttf", "apps/desktop/public/device-crypto/example.wasm",
	} {
		t.Run(path, func(t *testing.T) {
			excluded, err := matcher.MatchesOrParentMatches(path)
			if err != nil {
				t.Fatal(err)
			}
			if !excluded {
				t.Fatalf("local build output %s enters the Docker build context", path)
			}
		})
	}
}
