#!/usr/bin/env python3
"""Review and grant the first administrator role to an existing signed-in account."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import re

SPEC = importlib.util.spec_from_file_location("database", Path(__file__).with_name("bootstrap-database.py"))
database = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(database)
foundation = database.foundation


def account_sql(apply=False):
    profile = """json_build_object('id', id, 'email', email, 'name', name,
        'permission', permission::text, 'status', status, 'createdAt', "createdAt")"""
    if not apply:
        return f"""SELECT json_build_object(
            'administrators', (SELECT count(*) FROM public."User" WHERE permission & 1 = 1),
            'account', (SELECT {profile} FROM public."User" WHERE id = :'user_id'));"""
    # Serializes concurrent first-admin grants and refuses a stale account snapshot.
    return f"""BEGIN ISOLATION LEVEL READ COMMITTED;
        SET LOCAL lock_timeout = '5s';
        SET LOCAL statement_timeout = '15s';
        LOCK TABLE public."User" IN SHARE ROW EXCLUSIVE MODE;
        WITH granted AS (
            UPDATE public."User" SET permission = permission | 1, "updatedAt" = clock_timestamp()
            WHERE id = :'user_id' AND permission = :'expected_permission'::bigint
              AND "createdAt" = :'expected_created'::timestamptz AND status = 'ACTIVE'
              AND NOT EXISTS (SELECT 1 FROM public."User" WHERE permission & 1 = 1)
            RETURNING {profile} AS account
        ) SELECT COALESCE((SELECT account FROM granted), 'null'::json);
        COMMIT;"""


def target(client, args, config):
    foundation.validate_context(json.loads(client.kubectl("config", "view", "--minify", "-o", "json")), args)
    cluster = client.get("clusters.postgresql.cnpg.io", config["cluster"], "-n", config["namespace"])
    database.owned(cluster)
    if cluster["spec"].get("bootstrap", {}).get("initdb", {}).get("database") != "flowlike":
        raise ValueError("The selected PostgreSQL cluster must contain the Flow-Like database")
    primary = cluster.get("status", {}).get("currentPrimary")
    if not primary:
        raise ValueError("The database has no current primary")
    pod = client.get("pod", primary, "-n", config["namespace"])
    if (not any(owner.get("uid") == cluster["metadata"]["uid"] for owner in pod["metadata"].get("ownerReferences", []))
            or not any(c.get("type") == "Ready" and c.get("status") == "True" for c in pod.get("status", {}).get("conditions", []))):
        raise ValueError("The selected primary must be a Ready Pod owned by this database")
    identity = {"server": args.server, "context": args.context, "namespace": config["namespace"],
                "databaseCluster": config["cluster"], "databaseUID": cluster["metadata"]["uid"],
                "clusterUID": client.get("namespace", "kube-system")["metadata"]["uid"]}
    return primary, identity


def query(client, config, primary, user_id, account=None):
    command = ["exec", "-i", "-n", config["namespace"], primary, "-c", "postgres", "--",
               "psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "flowlike",
               "--set", "user_id=" + user_id]
    if account is not None:
        command += ["--set", "expected_permission=" + account["permission"],
                    "--set", "expected_created=" + account["createdAt"]]
    return json.loads(client.kubectl(*command, input_value=account_sql(account is not None)))


def eligible(value, user_id):
    if value.get("administrators") != 0:
        raise ValueError("An administrator already exists; use the application to manage further grants")
    account = value.get("account")
    if (not isinstance(account, dict) or account.get("id") != user_id
            or account.get("status") != "ACTIVE" or not re.fullmatch(r"[0-9]+", str(account.get("permission", "")))):
        raise ValueError("Select the exact API account ID of an existing active user after their first login")
    return account


def execute(client, args, config):
    primary, identity = target(client, args, config)
    account = eligible(query(client, config, primary, args.user_id), args.user_id)
    review = {"schemaVersion": 1, "target": identity, "account": account, "grant": "Admin"}
    if not args.apply:
        if args.plan.exists() or args.plan.is_symlink():
            raise ValueError("Use a new private plan filename")
        with open(args.plan, "x", opener=lambda path, flags: os.open(path, flags, 0o600)) as stream:
            json.dump(review, stream, indent=2)
            stream.write("\n")
        print(f"Review the account identity in {args.plan}. No permissions changed.")
        return
    if args.plan.is_symlink() or not args.plan.is_file() or args.plan.stat().st_mode & 0o077:
        raise ValueError("The reviewed plan must be a regular private file with mode 0600")
    if json.loads(args.plan.read_text()) != review:
        raise ValueError("The target or account changed; create and review a new plan")
    result = query(client, config, primary, args.user_id, account)
    if result is None:
        raise ValueError("The account or administrator state changed; no permission was granted")
    if result["id"] != args.user_id or int(result["permission"]) != (int(account["permission"]) | 1):
        raise ValueError("Unexpected grant result; inspect the selected account")
    print("Granted the first administrator role to the reviewed account. Refresh its signed-in session.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database-config", type=Path, required=True)
    parser.add_argument("--kubeconfig", type=Path, required=True)
    parser.add_argument("--context", required=True)
    parser.add_argument("--server", required=True)
    parser.add_argument("--user-id", required=True, help="Canonical API account ID; never an email or SPA ID-token subject")
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args(argv)
    if not args.user_id or len(args.user_id) > 1024 or any(ord(c) < 32 for c in args.user_id):
        raise ValueError("Invalid account identifier")
    config = database.validate(database.nixos.read_config(args.database_config))
    execute(foundation.Client(args), args, config)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError) as error:
        raise SystemExit("administrator: " + str(error)) from None
