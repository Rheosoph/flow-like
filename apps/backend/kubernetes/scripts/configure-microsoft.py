#!/usr/bin/env python3
"""Prepare Microsoft connector Hub and Helm settings without contacting a service."""

import argparse
import copy
import json
import os
from pathlib import Path
import re
import uuid

SECRET_ENV = "MICROSOFT_OAUTH_CLIENT_SECRET"
GRAPH_HOST = "graph.microsoft.com"
DEFAULT_RUNTIME_KEY = "flow-like.config.json"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def identifier(value, label):
    require(isinstance(value, str), label + " must be a UUID")
    try:
        parsed = uuid.UUID(value)
    except ValueError:
        raise ValueError(label + " must be a UUID") from None
    require(str(parsed) == value and parsed.int != 0, label + " must be a nonzero lowercase UUID")
    return value


def resource_name(value):
    require(isinstance(value, str) and len(value) <= 253 and
            all(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]*[a-z0-9])?", part)
                for part in value.split(".")), "Use a Kubernetes Secret name")
    return value


def provider(tenant_id, client_id, extra_base_scopes=()):
    tenant_id = identifier(tenant_id, "Tenant ID")
    client_id = identifier(client_id, "Connector client ID")
    scopes = ["User.Read", "offline_access"]
    for scope in extra_base_scopes:
        require(isinstance(scope, str) and re.fullmatch(r"[A-Za-z][A-Za-z0-9_.]{0,150}", scope),
                "Extra scopes must be individual Microsoft Graph delegated scope names")
        if scope not in scopes:
            scopes.append(scope)
    return {
        "name": "Microsoft", "client_id": client_id, "client_secret_env": SECRET_ENV,
        "auth_url": f"https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/authorize",
        "token_url": f"https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/token",
        "userinfo_url": "https://graph.microsoft.com/v1.0/me", "scopes": scopes,
        "pkce_required": True, "requires_secret_proxy": True,
        "use_device_flow": False, "use_implicit_flow": False,
    }


def merge_hub(hub, microsoft):
    require(isinstance(hub, dict), "Hub must be a JSON object")
    result = copy.deepcopy(hub)
    providers = result.setdefault("oauth_providers", {})
    require(isinstance(providers, dict), "oauth_providers must be an object")
    existing = providers.get("microsoft")
    require(existing is None or existing == microsoft,
            "An existing Microsoft provider differs; reconcile it before replacement")
    authentication = result.get("authentication") or {}
    require(isinstance(authentication, dict), "authentication must be an object or null")
    login = authentication.get("openid") or {}
    require(isinstance(login, dict), "authentication.openid must be an object or null")
    require(microsoft["client_id"] not in [login.get("client_id"), login.get("audience")],
            "Use a separate connector registration from application login")
    providers["microsoft"] = copy.deepcopy(microsoft)
    return result


def runtime_reference(values):
    runtime = values.get("api", {}).get("runtimeConfig", {})
    require(isinstance(runtime, dict), "api.runtimeConfig must be an object")
    selectors = [runtime.get("existingSecret"), runtime.get("existingConfigMap"),
                 runtime.get("secretKeyRef", {}).get("name"), runtime.get("secretRef")]
    require(sum(bool(v) for v in selectors) == 1,
            "Select exactly one existing Hub runtime source in the input values")
    if runtime.get("existingSecret"):
        return {"mode": "volume", "name": runtime["existingSecret"],
                "key": runtime.get("key", DEFAULT_RUNTIME_KEY)}
    ref = runtime.get("secretKeyRef", {})
    require(bool(ref.get("name")) and bool(ref.get("key")),
            "This helper supports Hub Secret mounts or secretKeyRef JSON only")
    return {"mode": "env", "name": ref["name"], "key": ref["key"]}


def merge_values(values, secret_name, runtime_secret_name, secret_key=SECRET_ENV):
    require(isinstance(values, dict), "Helm values must be a JSON object")
    secret_name, runtime_secret_name = resource_name(secret_name), resource_name(runtime_secret_name)
    require(secret_name != runtime_secret_name, "Keep the connector and Hub in separate Secrets")
    require(isinstance(secret_key, str) and re.fullmatch(r"[A-Za-z0-9_.-]+", secret_key),
            "Invalid Secret key")
    ref = runtime_reference(values)
    require(ref["name"] != secret_name, "The connector Secret cannot be the existing Hub")
    result = copy.deepcopy(values)
    api = result.setdefault("api", {})
    env = api.setdefault("env", [])
    require(isinstance(env, list) and all(isinstance(e, dict) and isinstance(e.get("name"), str)
                                        for e in env), "api.env must be named environment entries")
    require(len({e["name"] for e in env}) == len(env), "Duplicate API environment names")
    desired = {"name": SECRET_ENV, "valueFrom": {"secretKeyRef": {"name": secret_name, "key": secret_key}}}
    previous = [e for e in env if e["name"] == SECRET_ENV]
    require(not previous or previous == [desired], "Existing connector environment differs")
    if not previous:
        env.append(desired)
    runtime = api["runtimeConfig"]
    if ref["mode"] == "volume":
        runtime["existingSecret"] = runtime_secret_name
    else:
        runtime["secretKeyRef"]["name"] = runtime_secret_name
    manager = result.setdefault("executionManager", {})
    hosts = manager.setdefault("allowedHttpsHosts", [])
    require(isinstance(hosts, list) and all(isinstance(h, str) and h for h in hosts)
            and len(set(hosts)) == len(hosts), "Expected distinct existing HTTPS host names")
    if GRAPH_HOST not in hosts:
        hosts.append(GRAPH_HOST)
    return result


def write_outputs(directory, hub, values):
    directory = Path(directory).absolute()
    require(directory.parent.resolve(strict=True) == directory.parent,
            "Output parent must exist without symbolic links")
    directory.mkdir(mode=0o700, exist_ok=False)
    for name, value in (("hub.json", hub), ("values-site.json", values)):
        fd = os.open(directory / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w") as stream:
            json.dump(value, stream, indent=2)
            stream.write("\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hub", required=True, type=Path, help="Current full Hub JSON")
    parser.add_argument("--values", required=True, type=Path, help="Current site values JSON, including runtimeConfig")
    parser.add_argument("--tenant-id", required=True)
    parser.add_argument("--client-id", required=True, help="Separate connector application ID")
    parser.add_argument("--secret-name", required=True, help="Existing or operator-created API-only Secret")
    parser.add_argument("--runtime-secret-name", required=True, help="New Secret for the merged Hub document")
    parser.add_argument("--secret-key", default=SECRET_ENV)
    parser.add_argument("--extra-base-scope", action="append", default=[])
    parser.add_argument("--output-dir", required=True, type=Path)
    args = parser.parse_args(argv)
    hub = json.loads(args.hub.read_text())
    values = json.loads(args.values.read_text())
    microsoft = provider(args.tenant_id, args.client_id, args.extra_base_scope)
    write_outputs(args.output_dir, merge_hub(hub, microsoft),
                  merge_values(values, args.secret_name, args.runtime_secret_name, args.secret_key))
    print("Prepared hub.json and values-site.json. Review the merged files before creating Secrets or deploying.")
    print("No secret value was requested and no service was contacted. Existing images and other providers were preserved.")


if __name__ == "__main__":
    os.umask(0o077)
    main()
