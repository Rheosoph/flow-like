"""Opt-in destructive authorization checks in unique temporary test prefixes.

Run against a disposable or backed-up store after bootstrap. Uses only the API
and restricted issuer identities, plus the root identity for the audit and locked
bucket retention checks, because only a principal allowed to delete versions
proves the lock. Every created object is removed in finally.
This checks a single node's prefix boundaries; it does not qualify expiry,
failover, backups, multipart-copy, or the complete Flow-Like application.
"""
import datetime
import json
import sys
import urllib.error
import urllib.request
import uuid

import boto3
from botocore.config import Config
from botocore.exceptions import ClientError

from bootstrap import Admin, s3_client, secret, setting


def denied(call, description, statuses=(403,)):
    try:
        call()
    except ClientError as error:
        if error.response["ResponseMetadata"]["HTTPStatusCode"] in statuses:
            return
        raise AssertionError(f"{description}: expected authorization denial, got HTTP {error.response['ResponseMetadata']['HTTPStatusCode']}") from None
    except urllib.error.HTTPError as error:
        error.close()
        if error.code in statuses:
            return
        raise AssertionError(f"{description}: expected authorization denial, got HTTP {error.code}") from None
    raise AssertionError(f"{description}: request unexpectedly succeeded")


def post_form(form, content, token):
    """Use the browser's multipart layout, including the STS compatibility header."""
    boundary = "flow-like-conformance-" + uuid.uuid4().hex
    body = []
    for name, value in form["fields"].items():
        body.append((f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n').encode())
    body.extend([
        (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="probe.bin"\r\n'
         'Content-Type: application/octet-stream\r\n\r\n').encode(),
        content, f'\r\n--{boundary}--\r\n'.encode(),
    ])
    request = urllib.request.Request(form["url"], data=b"".join(body), method="POST", headers={
        "Content-Type": "multipart/form-data; boundary=" + boundary,
        "x-amz-security-token": token,
    })

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            return None

    # A signed form and its session token must remain on the configured origin.
    with urllib.request.build_opener(NoRedirect).open(request, timeout=30) as response:
        assert response.status == 204, "browser POST: expected HTTP 204"


def check_browser_post(scoped, bucket, allowed, token):
    """The caller's finally block removes every key under this temporary prefix."""
    content = b"browser-upload"
    for case in ("valid", "key", "oversize", "undersize", "token", "missing-form-token"):
        key = allowed + "browser-post-" + case
        form = scoped.generate_presigned_post(bucket, key, ExpiresIn=60,
            Fields={"success_action_status": "204"},
            Conditions=[{"success_action_status": "204"}, ["content-length-range", len(content), len(content)]])
        assert form["fields"].get("x-amz-security-token") == token, "browser POST: missing signed session token"
        body, header_token = content, token
        if case == "key":
            form["fields"]["key"] = allowed + "browser-post-tampered"
        elif case == "oversize":
            body += b"x"
        elif case == "undersize":
            body = body[:-1]
        elif case == "token":
            header_token = "invalid-conformance-token"
        elif case == "missing-form-token":
            del form["fields"]["x-amz-security-token"]
        if case == "valid":
            post_form(form, body, header_token)
            assert scoped.get_object(Bucket=bucket, Key=key)["Body"].read() == content, "browser POST: uploaded bytes differ"
        else:
            # RustFS rc.5 wraps a forged STS token in InternalError. Policy
            # violations must still produce a client error, not a server error.
            statuses = (400, 403, 500) if case == "token" else (400, 403)
            denied(lambda: post_form(form, body, header_token), "browser POST " + case, statuses)


def check_audit_retention(endpoint, region, bucket, root):
    """Deleting an object version under retention must fail even for the root identity."""
    client = s3_client(endpoint, region, *root)
    key = "conformance/" + uuid.uuid4().hex
    until = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=1)
    version = client.put_object(Bucket=bucket, Key=key, Body=b"retention", ChecksumAlgorithm="SHA256",
                                ObjectLockMode="GOVERNANCE", ObjectLockRetainUntilDate=until)["VersionId"]
    try:
        try:
            client.delete_object(Bucket=bucket, Key=key, VersionId=version)
        except ClientError as error:
            if error.response["ResponseMetadata"]["HTTPStatusCode"] not in (400, 403):
                raise
        try:
            client.head_object(Bucket=bucket, Key=key, VersionId=version)
        except ClientError:
            raise AssertionError("audit bucket: deleting an object version under retention succeeded") from None
    finally:
        try:
            client.delete_object(Bucket=bucket, Key=key, VersionId=version, BypassGovernanceRetention=True)
        except ClientError:
            print(f"Audit retention probe {key} stays until its one-day retention ends.", file=sys.stderr)


def check_locked_bucket(endpoint, public_endpoint, region, bucket, api, issuer, root):
    """Only the API reaches the locked bucket, and even the API cannot remove a retained version."""
    client = s3_client(endpoint, region, *api)
    issuer_client = s3_client(endpoint, region, *issuer)
    key = "conformance/" + uuid.uuid4().hex
    until = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=1)
    denied(lambda: issuer_client.put_object(Bucket=bucket, Key=key, Body=b"escape"), "issuer locked PUT")
    # An explicit GOVERNANCE lock overrides a bucket-mode default, so root can remove the probe.
    version = client.put_object(Bucket=bucket, Key=key, Body=b"locked", ChecksumAlgorithm="SHA256",
                                ObjectLockMode="GOVERNANCE", ObjectLockRetainUntilDate=until)["VersionId"]
    try:
        client.put_object_retention(Bucket=bucket, Key=key, VersionId=version, Retention={
            "Mode": "GOVERNANCE", "RetainUntilDate": until + datetime.timedelta(hours=1)})
        denied(lambda: issuer_client.get_object(Bucket=bucket, Key=key, VersionId=version), "issuer locked GET")
        for bypass in ({}, {"BypassGovernanceRetention": True}):
            try:
                client.delete_object(Bucket=bucket, Key=key, VersionId=version, **bypass)
            except ClientError as error:
                if error.response["ResponseMetadata"]["HTTPStatusCode"] not in (400, 403):
                    raise
            try:
                client.head_object(Bucket=bucket, Key=key, VersionId=version)
            except ClientError:
                raise AssertionError(f"locked bucket: the API deleted a retained version (bypass={bool(bypass)})") from None
        url = s3_client(public_endpoint, region, *api).generate_presigned_url(
            "get_object", Params={"Bucket": bucket, "Key": key, "VersionId": version}, ExpiresIn=60)
        with urllib.request.urlopen(url, timeout=30) as response:
            assert response.read() == b"locked", "locked bucket: presigned GET through the gateway returned other bytes"
    finally:
        try:
            s3_client(endpoint, region, *root).delete_object(Bucket=bucket, Key=key, VersionId=version, BypassGovernanceRetention=True)
        except ClientError:
            print(f"Locked retention probe {key} stays until its retention ends.", file=sys.stderr)


def main():
    endpoint = setting("S3_INTERNAL_ENDPOINT", "http://object-store:9000")
    public_endpoint = setting("S3_PUBLIC_ENDPOINT", endpoint)
    region = setting("AWS_REGION", "us-east-1")
    bucket = setting("CONTENT_BUCKET")
    api_key, api_secret = secret("AWS_ACCESS_KEY_ID"), secret("AWS_SECRET_ACCESS_KEY")
    issuer_key, issuer_secret = secret("STS_ISSUER_ACCESS_KEY"), secret("STS_ISSUER_SECRET_KEY")
    master = s3_client(endpoint, region, api_key, api_secret)
    sts = boto3.client("sts", endpoint_url=setting("STS_ENDPOINT_URL", endpoint), region_name=region,
                       aws_access_key_id=issuer_key, aws_secret_access_key=issuer_secret,
                       config=Config(retries={"max_attempts": 0}))
    prefix = "tmp/qualification/" + uuid.uuid4().hex
    allowed, sibling = prefix + "/app-a/", prefix + "/app-b/"
    keys = [allowed + "input", sibling + "input", allowed + "output", allowed + "copy", allowed + "presigned"]
    policy = {"Version": "2012-10-17", "Statement": [
        {"Effect": "Allow", "Action": ["s3:ListBucket"], "Resource": [f"arn:aws:s3:::{bucket}"],
         "Condition": {"StringLike": {"s3:prefix": [allowed + "*"]}}},
        {"Effect": "Allow", "Action": ["s3:GetObject", "s3:PutObject", "s3:DeleteObject",
         "s3:AbortMultipartUpload", "s3:ListMultipartUploadParts"],
         "Resource": [f"arn:aws:s3:::{bucket}/{allowed}*"]},
        {"Effect": "Deny", "Action": ["s3:GetObject"], "Resource": [f"arn:aws:s3:::{bucket}/{allowed}denied"]},
    ]}
    text = json.dumps(policy, separators=(",", ":"))
    assert len(text.encode()) <= 2048
    role_args = {"RoleArn": "arn:aws:iam::000000000000:role/flow-like-runtime", "RoleSessionName": "flow-like-qualification",
                 "DurationSeconds": 900, "Policy": text}
    credentials = sts.assume_role(**role_args)["Credentials"]
    assert credentials["Expiration"] > datetime.datetime.now(datetime.timezone.utc)
    key, password, token = (credentials[name] for name in ("AccessKeyId", "SecretAccessKey", "SessionToken"))
    scoped = s3_client(public_endpoint, region, key, password, token)
    internal = s3_client(endpoint, region, key, password, token)
    try:
        for name in keys[:2]:
            master.put_object(Bucket=bucket, Key=name, Body=b"qualification")
        assert scoped.get_object(Bucket=bucket, Key=keys[0])["Body"].read() == b"qualification"
        scoped.put_object(Bucket=bucket, Key=keys[2], Body=b"output")
        assert all(item["Key"].startswith(allowed) for item in scoped.list_objects_v2(Bucket=bucket, Prefix=allowed).get("Contents", []))
        denied(lambda: scoped.get_object(Bucket=bucket, Key=keys[1]), "sibling GET")
        denied(lambda: scoped.put_object(Bucket=bucket, Key=sibling + "output", Body=b"escape"), "sibling PUT")
        denied(lambda: scoped.put_object(Bucket=bucket, Key=allowed.rstrip("/") + "-confusable/input", Body=b"escape"), "prefix-confusable PUT")
        denied(lambda: scoped.list_objects_v2(Bucket=bucket), "empty-prefix LIST")
        denied(lambda: scoped.list_objects_v2(Bucket=bucket, Prefix=sibling), "sibling LIST")
        denied(lambda: scoped.get_object(Bucket=bucket, Key=allowed + "denied"), "explicit deny")
        locked_bucket = setting("LOCKED_BUCKET")
        for name in [setting("META_BUCKET"), setting("LOG_BUCKET")] + ([locked_bucket] if locked_bucket else []):
            denied(lambda name=name: scoped.put_object(Bucket=name, Key=allowed + "output", Body=b"escape"), "other bucket PUT")
        denied(lambda: scoped.copy_object(Bucket=bucket, Key=keys[3], CopySource={"Bucket": bucket, "Key": keys[1]}), "cross-prefix COPY source")
        scoped.copy_object(Bucket=bucket, Key=keys[3], CopySource={"Bucket": bucket, "Key": keys[0]})
        upload = scoped.create_multipart_upload(Bucket=bucket, Key=keys[2])["UploadId"]
        try:
            scoped.upload_part(Bucket=bucket, Key=keys[2], UploadId=upload, PartNumber=1, Body=b"multipart")
            scoped.list_parts(Bucket=bucket, Key=keys[2], UploadId=upload)
        finally:
            scoped.abort_multipart_upload(Bucket=bucket, Key=keys[2], UploadId=upload)
        for bad_token in (None, "invalid-token"):
            invalid = s3_client(endpoint, region, key, password, bad_token)
            # RustFS 1.0.0-rc.5 rejects a missing or forged session token with 500 InternalError.
            denied(lambda: invalid.get_object(Bucket=bucket, Key=keys[0]), "invalid/missing session token", (403, 500))
        # Test denial directly on RustFS as well as through the network gateway.
        child_sts = boto3.client("sts", endpoint_url=endpoint, region_name=region,
                                 aws_access_key_id=key, aws_secret_access_key=password, aws_session_token=token)
        denied(lambda: child_sts.assume_role(**role_args), "session STS escalation")
        api_sts = boto3.client("sts", endpoint_url=endpoint, region_name=region,
                               aws_access_key_id=api_key, aws_secret_access_key=api_secret)
        denied(lambda: api_sts.assume_role(**role_args), "API user STS issuance")
        denied(lambda: Admin(endpoint, region, key, password, token).request("GET", "/list-users"), "session admin access")
        denied(lambda: Admin(endpoint, region, issuer_key, issuer_secret).request("GET", "/list-users"), "issuer admin access")
        denied(internal.list_buckets, "session list all buckets")
        url = scoped.generate_presigned_url("get_object", Params={"Bucket": bucket, "Key": keys[0]}, ExpiresIn=60)
        with urllib.request.urlopen(url, timeout=30) as response:
            assert response.read() == b"qualification"
        url = scoped.generate_presigned_url("put_object", Params={"Bucket": bucket, "Key": keys[4]}, ExpiresIn=60)
        with urllib.request.urlopen(urllib.request.Request(url, data=b"presigned", method="PUT"), timeout=30):
            pass
        check_browser_post(scoped, bucket, allowed, token)
        audit_bucket = setting("AUDIT_BUCKET")
        if audit_bucket:
            check_audit_retention(endpoint, region, audit_bucket, (secret("RUSTFS_ROOT_USER"), secret("RUSTFS_ROOT_PASSWORD")))
        if locked_bucket:
            check_locked_bucket(endpoint, public_endpoint, region, locked_bucket, (api_key, api_secret),
                                (issuer_key, issuer_secret), (secret("RUSTFS_ROOT_USER"), secret("RUSTFS_ROOT_PASSWORD")))
        print("Single-node STS prefix, copy-source, token, admin, presigned URL, browser POST, audit and locked retention checks passed.")
    finally:
        # Also clean unexpected writes if a denial regression was found.
        for cleanup_bucket in (bucket, setting("META_BUCKET"), setting("LOG_BUCKET")):
            for page in master.get_paginator("list_objects_v2").paginate(Bucket=cleanup_bucket, Prefix=prefix + "/"):
                for item in page.get("Contents", []):
                    master.delete_object(Bucket=cleanup_bucket, Key=item["Key"])



if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(f"Object-store conformance failed ({type(error).__name__}).", file=sys.stderr)
        if isinstance(error, AssertionError):
            print(str(error), file=sys.stderr)
        sys.exit(1)
