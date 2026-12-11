"""Validate public S3 or Azure repository coordinates shared by inventory and backup runtimes."""

import re
from urllib.parse import urlsplit

S3 = {"type", "endpoint", "bucket", "prefix", "region"}
AZURE = {"type", "accountName", "container", "prefix"}
LABEL = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"


def validate(value):
    if value is None:
        return None  # Existing inventories use the dedicated SFTP backup host.
    if not isinstance(value, dict) or not (
            (value.get("type") == "s3" and set(value) == S3)
            or (value.get("type") == "azure" and AZURE <= set(value) <= AZURE | {"endpointSuffix"})):
        raise ValueError("repository requires type=s3 with endpoint, bucket, prefix and region, or type=azure with "
                         "accountName, container, prefix and optional endpointSuffix; credentials belong on the source server")
    if any(not isinstance(item, str) for item in value.values()):
        raise ValueError("Repository coordinates must be strings")
    if (not 1 <= len(value["prefix"]) <= 200 or any(not re.fullmatch(r"[A-Za-z0-9_-]+", part) for part in value["prefix"].split("/"))):
        raise ValueError("Repository prefix must contain nonempty alphanumeric, underscore or hyphen path segments")
    if value["type"] == "azure":
        if not re.fullmatch(r"[a-z0-9]{3,24}", value["accountName"]):
            raise ValueError("Repository accountName must be a 3-24 character lowercase Azure storage account name")
        if not re.fullmatch(r"(?=.{3,63}$)[a-z0-9]+(?:-[a-z0-9]+)*", value["container"]):
            raise ValueError("Repository container must be a lowercase Azure container name without consecutive hyphens")
        if "endpointSuffix" in value and (len(value["endpointSuffix"]) > 200
                                          or not re.fullmatch(LABEL + r"(?:\." + LABEL + r")+", value["endpointSuffix"])):
            raise ValueError("Repository endpointSuffix must be a DNS suffix such as core.windows.net")
        return value
    endpoint = urlsplit(value["endpoint"])
    try:
        port = endpoint.port
    except ValueError:
        raise ValueError("Repository endpoint has an invalid port") from None
    if (endpoint.scheme != "https" or not endpoint.hostname or endpoint.username or endpoint.password
            or endpoint.path not in {"", "/"} or endpoint.query or endpoint.fragment
            or not re.fullmatch(r"https://[A-Za-z0-9.-]+(?::[0-9]+)?/?", value["endpoint"])
            or (port is not None and not 1 <= port <= 65535)):
        raise ValueError("Repository endpoint must be an HTTPS origin without credentials, path, query or fragment")
    if not re.fullmatch(r"[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]", value["bucket"]) or ".." in value["bucket"]:
        raise ValueError("Repository bucket must be a lowercase S3 bucket name")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,62}", value["region"]):
        raise ValueError("Repository region must be a region name")
    return value


def url(value):
    value = validate(value)
    if value["type"] == "azure":
        return "azure:" + value["container"] + ":/" + value["prefix"]
    return "s3:" + value["endpoint"].rstrip("/") + "/" + value["bucket"] + "/" + value["prefix"]


def options(value):
    value = validate(value)
    return ["-o", "s3.region=" + value["region"]] if value["type"] == "s3" else []


def credential_file(value):
    return validate(value)["type"] + "-credentials.json"


def environment(value, credentials):
    value = validate(value)
    if not isinstance(credentials, dict) or any(not isinstance(item, str) or not item or len(item) > 4096 or not item.isascii()
                                                or any(c.isspace() or ord(c) < 32 for c in item) for item in credentials.values()):
        raise ValueError("Repository credentials must be single-line ASCII strings")
    if value["type"] == "s3":
        required = {"AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"}
        if not required <= set(credentials) or set(credentials) - required - {"AWS_SESSION_TOKEN"}:
            raise ValueError("S3 credentials require access key, secret key and optional session token only")
        return {**credentials, "AWS_EC2_METADATA_DISABLED": "true"}
    if len(credentials) != 1 or set(credentials) - {"AZURE_ACCOUNT_KEY", "AZURE_ACCOUNT_SAS"}:
        raise ValueError("Azure credentials require exactly one AZURE_ACCOUNT_KEY or AZURE_ACCOUNT_SAS")
    # A key or SAS always selects explicit authentication; Restic never falls back to ambient Azure identities.
    result = {**credentials, "AZURE_ACCOUNT_NAME": value["accountName"]}
    if "endpointSuffix" in value:
        result["AZURE_ENDPOINT_SUFFIX"] = value["endpointSuffix"]
    return result


def location(value):
    value = validate(value)
    if value["type"] == "azure":
        return "azure", value["accountName"], value.get("endpointSuffix", "core.windows.net"), value["container"]
    endpoint = urlsplit(value["endpoint"])
    return "s3", endpoint.hostname.lower(), endpoint.port or 443, value["bucket"]


def overlaps(left, right):
    return location(left) == location(right) and (
        left["prefix"] == right["prefix"] or left["prefix"].startswith(right["prefix"] + "/")
        or right["prefix"].startswith(left["prefix"] + "/"))
