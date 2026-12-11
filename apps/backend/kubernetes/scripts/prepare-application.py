#!/usr/bin/env python3
"""Prepare private application settings from reviewed site inputs without cluster writes."""

import argparse
import hashlib
import importlib.util
import ipaddress
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
from urllib.parse import urlsplit, parse_qs
import uuid

import nixos

ROOT = Path(__file__).resolve().parents[1]
OUTPUTS = ("secrets.yaml", "values-generated.yaml", "values-site.json", "hub.json")


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


access = module("application_access", "bootstrap-access.py")
database = module("application_database", "bootstrap-database.py")


def identity_config(value):
    fields = {"provider", "tenantId", "apiClientId", "webClientId", "scope",
              "webOrigin", "apiOrigin", "objectOrigin", "signalingOrigin"}
    if not isinstance(value, dict) or set(value) != fields or value["provider"] != "entra":
        raise ValueError("Identity configuration must contain the documented Entra IDs, scope and four origins")
    for key in ("tenantId", "apiClientId", "webClientId"):
        if not isinstance(value[key], str) or str(uuid.UUID(value[key])) != value[key] or uuid.UUID(value[key]).int == 0:
            raise ValueError(f"{key} must be a nonzero lowercase UUID")
    if value["apiClientId"] == value["webClientId"]:
        raise ValueError("This Entra setup requires separate API and browser registrations")
    if not isinstance(value["scope"], str) or not re.fullmatch(r"[A-Za-z][A-Za-z0-9_.-]{0,100}", value["scope"]):
        raise ValueError("scope must be the delegated API scope name, without its api:// prefix")
    origins = []
    for key in ("webOrigin", "apiOrigin", "objectOrigin", "signalingOrigin"):
        text = value[key]
        if not isinstance(text, str):
            raise ValueError("Application origins must be HTTPS URLs")
        url = urlsplit(text)
        if (url.scheme != "https" or url.username or url.password or url.port is not None
                or url.path or url.query or url.fragment or not url.hostname or text != "https://" + url.hostname
                or any(not access.NAME.fullmatch(part) for part in url.hostname.split("."))):
            raise ValueError("Application origins must be distinct lowercase HTTPS hostnames on port 443, without paths")
        origins.append(text)
    if len(set(origins)) != 4:
        raise ValueError("Use a separate origin for each application service")
    return value


def settings(identity, ingress, db, name, allowed_hosts, query_enabled):
    identity_config(identity)
    access.validate(ingress)
    database.validate(db)
    if not isinstance(name, str) or not name.strip() or len(name) > 120:
        raise ValueError("Choose a display name of 1–120 characters")
    namespace = db["namespace"]
    if ingress["tls"]["namespace"] != namespace:
        raise ValueError("Database and application TLS must use the same namespace")
    hosts = {key: urlsplit(identity[key]).hostname for key in ("webOrigin", "apiOrigin", "objectOrigin", "signalingOrigin")}
    if not set(hosts.values()).issubset(ingress["dns"]["names"]):
        raise ValueError("The access certificate and DNS configuration must cover all four application hosts")
    for host in allowed_hosts:
        if not isinstance(host, str) or "." not in host or len(host) > 253 or any(not access.NAME.fullmatch(p) for p in host.split(".")):
            raise ValueError("Approved HTTPS hosts must be exact lowercase DNS names, without wildcards or ports")
        try:
            ipaddress.ip_address(host)
        except ValueError:
            pass
        else:
            raise ValueError("Approved HTTPS hosts must be DNS names, not IP literals")
    tenant, api, web = (identity[key] for key in ("tenantId", "apiClientId", "webClientId"))
    issuer = f"https://login.microsoftonline.com/{tenant}/v2.0"
    hub = json.loads((ROOT / "flow-like.config.example.json").read_text())
    hub.update(name=name, description="Internal Flow-Like workspace", domain=hosts["apiOrigin"], secure=True,
               app=hosts["webOrigin"], web=hosts["webOrigin"], signaling=["wss://" + hosts["signalingOrigin"]],
               terms_of_service="", legal_notice="", privacy_policy="",
               contact={"name": "Workspace administrator", "email": "", "url": identity["webOrigin"]})
    hub["features"]["unauthorized_read"] = False
    hub["conversion"] = {"enabled": False}
    hub["authentication"] = {"variant": "openid", "openid": {
        "authority": issuer, "issuer": issuer, "client_id": web, "audience": api,
        "redirect_uri": identity["webOrigin"] + "/callback",
        "post_logout_redirect_uri": identity["webOrigin"] + "/", "response_type": "code",
        "scope": "openid profile email offline_access api://" + api + "/" + identity["scope"],
        "discovery_url": issuer + "/.well-known/openid-configuration",
        "jwks_url": f"https://login.microsoftonline.com/{tenant}/discovery/v2.0/keys",
        "user_info_url": None, "user_info_source": "access_token_claims",
        "required_access_token_scopes": [identity["scope"]]}}
    db_egress = {"to": [{"podSelector": {"matchLabels": {"cnpg.io/cluster": db["cluster"]}}}],
                 "ports": [{"protocol": "TCP", "port": 5432}]}
    # Service translation can occur before or after policy evaluation. Permit
    # only the declared VIP:443 and the selected Traefik Pods' TLS port.
    tls_egress = [
        {"to": [{"ipBlock": {"cidr": ingress["ingress"]["address"] + "/32"}}],
         "ports": [{"protocol": "TCP", "port": 443}]},
        {"to": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "traefik"}},
                 "podSelector": {"matchLabels": {"app.kubernetes.io/name": "traefik"}}}],
         "ports": [{"protocol": "TCP", "port": 8443}]}]
    route_hosts = [{"host": hosts[key], "paths": [{"path": "/", "pathType": "Prefix", "service": service}]}
                   for key, service in (("webOrigin", "web"), ("apiOrigin", "api"), ("signalingOrigin", "signaling"))]
    tls = [{"secretName": ingress["tls"]["secretName"], "hosts": list(hosts.values())}]
    values = {
        "global": {"trustBundle": {"configMapName": "flow-like-trust" if ingress["tls"]["mode"] == "private-ca" else ""}},
        "api": {"corsAllowedOrigins": [identity["webOrigin"]]},
        "signaling": {"allowedOrigins": [identity["webOrigin"]]},
        "web": {"runtimeConfig": {"apiUrl": identity["apiOrigin"], "redirectUrl": identity["webOrigin"] + "/callback",
                                  "logoutUrl": identity["webOrigin"] + "/"}},
        "ingress": {"enabled": True, "className": "traefik", "hosts": route_hosts, "tls": tls},
        "rustfs": {"gateway": {"ingress": {"enabled": True, "className": "traefik", "host": hosts["objectOrigin"], "tls": tls}}},
        "networkPolicy": {"ingressNamespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "traefik"}},
                          "controlPlaneExtraEgress": [db_egress, *tls_egress], "executionGatewayExtraEgress": tls_egress},
        "audit": {"extraEgress": [db_egress]},
        # Mount only ca.crt from the operator-managed Secret so renewal reaches
        # the projected volume. The chart excludes the CA's private key.
        "database": {"caSecret": db["cluster"] + "-ca"},
        "executionManager": {"objectStoreTlsGateway": True, "allowedHttpsHosts": sorted(set(allowed_hosts))},
        "toolExecutor": {"enabled": True},
        "query": {"enabled": query_enabled},
        "redis": {"master": {"persistence": {"storageClass": db["storageClass"]}}},
    }
    values["rustfs"]["persistence"] = {"storageClass": db["storageClass"]}
    return hub, values


def private_json(path):
    if path.is_symlink() or not path.is_file() or stat.S_IMODE(path.stat().st_mode) & 0o077:
        raise ValueError("Database environment must be a regular private JSON file with mode 0600")
    return nixos.read_config(path)


def database_environment(path, config):
    value = private_json(path)
    required = {"DATABASE_PROVIDER", "DATABASE_CA_FILE", "DATABASE_URL", "API_DATABASE_URL", "AUDIT_DATABASE_URL"}
    if set(value) != required or value["DATABASE_PROVIDER"] != "postgresql":
        raise ValueError("Use the PostgreSQL environment generated by bootstrap-database.py")
    host = f"{config['cluster']}-rw.{config['namespace']}.svc.cluster.local"
    for key, role in zip(("DATABASE_URL", "API_DATABASE_URL", "AUDIT_DATABASE_URL"), database.ROLES):
        url = urlsplit(value[key])
        query = parse_qs(url.query)
        if (url.scheme != "postgresql" or url.hostname != host or url.port != 5432 or url.path != "/flowlike"
                or url.username != role or not url.password or query.get("sslmode") != ["verify-full"]
                or query.get("sslrootcert") != ["/etc/database/ca.crt"]):
            raise ValueError("Database connection does not match the selected site and verified TLS requirements")
    if not Path(value["DATABASE_CA_FILE"]).is_file():
        raise ValueError("Database CA file is missing")
    return value


def initialize(args, identity, ingress, db, hub, values):
    environment = database_environment(args.database_environment, db)
    public = {"identity": identity, "access": ingress, "database": db, "hub": hub, "values": values}
    fingerprint = hashlib.sha256(json.dumps(public, sort_keys=True).encode()).hexdigest()
    destination = args.output_dir.absolute()
    if destination.exists() or destination.is_symlink():
        if destination.is_symlink() or not destination.is_dir() or stat.S_IMODE(destination.stat().st_mode) != 0o700:
            raise ValueError("Application output must be a private directory with mode 0700")
        expected = [*OUTPUTS, "inputs.json"]
        if any(not (destination / name).is_file() or (destination / name).is_symlink()
               or stat.S_IMODE((destination / name).stat().st_mode) != 0o600 for name in expected):
            raise ValueError("Existing application output is incomplete or has unsafe permissions; preserve it for inspection")
        record = json.loads((destination / "inputs.json").read_text())
        if record["sha256"] != fingerprint:
            raise ValueError("Site inputs changed; review a configuration migration. Existing credentials were preserved")
        actual = {name: hashlib.sha256((destination / name).read_bytes()).hexdigest() for name in OUTPUTS}
        if record.get("outputsSHA256") != actual:
            raise ValueError("Generated application files changed; review those edits before deployment. Existing files were preserved")
        existing = json.loads((destination / "secrets.yaml").read_text())
        by_name = {item["metadata"]["name"]: item.get("stringData", {}) for item in existing["items"]}
        release = db.get("release", "flow-like")
        for suffix, key in (("database", "API_DATABASE_URL"), ("database-migration", "DATABASE_URL"), ("database-audit", "AUDIT_DATABASE_URL")):
            if by_name.get(release + "-" + suffix, {}).get("DATABASE_URL") != environment[key]:
                raise ValueError("Database credentials changed; review a credential migration. Existing application secrets were preserved")
        print("Existing application configuration matches. Reusing all credentials without rotation.")
        return
    os.umask(0o077)
    destination.mkdir(mode=0o700, parents=False)
    for filename, data in (("hub.json", hub), ("values-site.json", values)):
        (destination / filename).write_text(json.dumps(data, indent=2) + "\n")
    environment.update(PATH=os.environ.get("PATH", ""), PUBLIC_WEB_URL=identity["webOrigin"],
                       PUBLIC_API_URL=identity["apiOrigin"], S3_PUBLIC_ENDPOINT=identity["objectOrigin"],
                       FLOW_LIKE_CONFIG_FILE=str(destination / "hub.json"))
    subprocess.run([sys.executable, "-B", str(ROOT / "scripts/setup-config.py"), "--namespace", db["namespace"],
                    "--release", db.get("release", "flow-like"), "--output-dir", str(destination)], env=environment, check=True)
    hashes = {name: hashlib.sha256((destination / name).read_bytes()).hexdigest() for name in OUTPUTS}
    (destination / "inputs.json").write_text(json.dumps({"sha256": fingerprint, "public": public, "outputsSHA256": hashes}, indent=2) + "\n")
    print("Prepared private application configuration. No cluster resources were changed.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--identity-config", required=True, type=Path)
    parser.add_argument("--access-config", required=True, type=Path)
    parser.add_argument("--database-config", required=True, type=Path)
    parser.add_argument("--database-environment", required=True, type=Path)
    parser.add_argument("--output-dir", required=True, type=Path)
    parser.add_argument("--name", default="Flow-Like Lab")
    parser.add_argument("--allowed-https-host", action="append", default=[])
    parser.add_argument("--query-enabled", action="store_true", help="Requires a separately built and pinned query image")
    parser.add_argument("--initialize", action="store_true", help="Write private local configuration; never apply to Kubernetes")
    args = parser.parse_args(argv)
    identity, ingress, db = (nixos.read_config(path) for path in (args.identity_config, args.access_config, args.database_config))
    hub, values = settings(identity, ingress, db, args.name, args.allowed_https_host, args.query_enabled)
    if args.initialize:
        initialize(args, identity, ingress, db, hub, values)
    else:
        print(json.dumps({"namespace": db["namespace"], "release": db.get("release", "flow-like"),
                          "origins": {key: identity[key] for key in identity if key.endswith("Origin")},
                          "apiAudience": identity["apiClientId"], "browserClient": identity["webClientId"],
                          "approvedWorkflowHttpsHosts": sorted(set(args.allowed_https_host)), "queryEnabled": args.query_enabled,
                          "outputDirectory": str(args.output_dir), "clusterWrites": False}, indent=2))
        print("Add --initialize to generate configuration. Apply with values-lab.yaml, generated values, site values and reviewed image pins.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.CalledProcessError) as error:
        raise SystemExit("application: " + str(error)) from None
