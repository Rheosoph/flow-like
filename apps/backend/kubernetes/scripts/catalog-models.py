#!/usr/bin/env python3
"""Prepare Azure hosted-model catalog requests without contacting a server."""

import argparse
import copy
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import re
import unicodedata
from urllib.parse import urlsplit


CLASSIFICATION = (
    "cost", "speed", "reasoning", "creativity", "factuality", "function_calling",
    "safety", "openness", "multilinguality", "coding",
)
SPEC_FIELDS = {"deployment", "type", "api_surface", "name", "context_length", "tier"}
OPTIONAL_FIELDS = {"pricing", "pricing_reference", "model_evaluation", "icon"}
IMAGE_SPEC_FIELDS = {"deployment", "type", "flavor", "name", "tier", "pricing"}
IMAGE_OPTIONAL_FIELDS = {"route", "max_pixels", "pricing_reference", "icon"}
TOKEN_PRICING = ("input_micro_usd_per_million_tokens", "output_micro_usd_per_million_tokens")
# Azure image APIs differ per flavor: each fixes its settings, limits and price units.
IMAGE_FLAVORS = {
    "openai": {"pricing": TOKEN_PRICING, "settings": (), "min_pixels": 0},
    "mai": {"pricing": TOKEN_PRICING, "settings": ("max_pixels",), "min_pixels": 589_824},
    "bfl": {"pricing": ("request_micro_usd", "additional_megapixel_micro_usd"),
        "settings": ("route", "max_pixels"), "min_pixels": 65_536},
}
MAX_IMAGE_PIXELS = 4_194_304
EVALUATION_OPTIONAL = {"release_date", "pricing", "median_output_tokens_per_second",
    "median_time_to_first_token_seconds", "median_time_to_first_answer_token"}


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def identity(bit):
    provider = bit.get("parameters", {}).get("provider", {})
    return (str(provider.get("provider_name", "")).strip().lower(), provider.get("model_id"))


def configuration(bit):
    result = {key: bit.get(key) for key in (
        "type", "parameters", "download_link", "file_name", "dependencies", "model_slug",
    )}
    result["model_evaluation"] = normalized_evaluation(bit.get("model_evaluation"))
    return result


def normalized_evaluation(value):
    if value is None:
        return None
    result = {**dict.fromkeys(EVALUATION_OPTIONAL), **value}
    if result["release_date"] is not None:
        try:
            date = datetime.fromisoformat(result["release_date"].replace("Z", "+00:00"))
            if date.tzinfo is None:
                date = date.replace(tzinfo=timezone.utc)
            result["release_date"] = date.astimezone(timezone.utc).isoformat()
        except (TypeError, ValueError, AttributeError) as error:
            raise ValueError("Invalid model release date") from error
    return result


def evidence_url(value):
    if not isinstance(value, str):
        return False
    parsed = urlsplit(value)
    return parsed.scheme == "https" and bool(parsed.hostname) and not parsed.username and not parsed.password


def bounded_json(value, depth=0):
    if depth > 8:
        return False
    if isinstance(value, dict):
        return len(value) <= 128 and all(isinstance(k, str) and k.strip() and len(k.encode()) <= 128
            and not any(unicodedata.category(c) == "Cc" for c in k)
            and bounded_json(v, depth + 1) for k, v in value.items())
    if isinstance(value, list):
        return len(value) <= 128 and all(bounded_json(v, depth + 1) for v in value)
    if isinstance(value, str):
        return len(value.encode()) <= 2048 and not any(unicodedata.category(c) == "Cc" for c in value)
    return True


def catalog_metadata(spec):
    """Validate operator-supplied prices and evidence without fetching external data."""
    parameters, evaluation = {}, spec.get("model_evaluation")
    image = spec["type"] == "ImageGeneration"
    if image:
        price, units = spec["pricing"], set(IMAGE_FLAVORS[spec["flavor"]]["pricing"])
        if (not isinstance(price, dict) or set(price) != units
                or any(type(v) is not int or not 0 <= v <= 2**53 - 1 for v in price.values())):
            raise ValueError(f"The {spec['flavor']} image flavor is priced by {sorted(units)} in nonnegative integer micro-USD")
        parameters["pricing"] = dict(price)
    elif "pricing" in spec:
        price = spec["pricing"]
        required = {"input_micro_usd_per_million_tokens", "output_micro_usd_per_million_tokens"}
        if (not isinstance(price, dict) or not required <= price.keys()
                or set(price) - required - {"request_micro_usd"}
                or any(type(v) is not int or not 0 <= v <= 2**53 - 1 for v in price.values())):
            raise ValueError("Pricing requires nonnegative integer micro-USD token rates")
        parameters["pricing"] = {"request_micro_usd": 0, **price}
    if "pricing_reference" in spec:
        ref = spec["pricing_reference"]
        if (not isinstance(ref, dict) or ref.get("version") != 1 or ref.get("source") != "azure"
                or ref.get("requested_model_id") != spec["deployment"]
                or ref.get("status") not in ("listed", "unlisted", "variable")
                or not isinstance(ref.get("basis"), str) or not ref["basis"].strip()
                or not isinstance(ref.get("caveats"), list)
                or any(not isinstance(x, str) for x in ref["caveats"])
                or not isinstance(ref.get("source_urls"), list) or not ref["source_urls"]
                or not all(evidence_url(x) for x in ref["source_urls"])):
            raise ValueError("Azure pricing reference requires matching deployment and HTTPS evidence")
        try:
            datetime.fromisoformat(ref["checked_at"].replace("Z", "+00:00"))
        except (KeyError, TypeError, ValueError, AttributeError) as error:
            raise ValueError("Pricing reference needs a valid verification date") from error
        if image:
            display = ref.get("display")
            # Token-metered images vary with size and quality; only a listed price shows one amount.
            if ref["status"] == "listed" and (not isinstance(display, dict)
                    or set(display) != {"kind", "perImage"} or display["kind"] != "image"
                    or type(display["perImage"]) not in (int, float)
                    or not math.isfinite(display["perImage"]) or display["perImage"] < 0):
                raise ValueError("A listed image price needs a per-image display")
        elif ref["status"] == "listed":
            price = parameters.get("pricing")
            display = ref.get("display")
            expected = {"kind": "tokens", "input": price["input_micro_usd_per_million_tokens"] / 1e6,
                "output": price["output_micro_usd_per_million_tokens"] / 1e6,
                "request": price["request_micro_usd"] / 1e6} if price else None
            if (expected is None or not isinstance(display, dict) or display != expected
                    or any(type(display.get(k)) not in (int, float) for k in ("input", "output", "request"))):
                raise ValueError("Listed display price must match the Bit's metering rates")
        elif "pricing" in parameters:
            raise ValueError("Variable or unknown pricing cannot set a fixed metering tariff")
        parameters["pricing_reference"] = copy.deepcopy(ref)
    if evaluation is not None:
        required = {"slug", "name", "creator_name", "creator_slug", "evaluations"}
        allowed = required | EVALUATION_OPTIONAL
        if (not isinstance(evaluation, dict) or not required <= evaluation.keys()
                or set(evaluation) - allowed
                or any(not isinstance(evaluation[k], str) or not evaluation[k].strip()
                    or len(evaluation[k].encode()) > 200
                    or any(unicodedata.category(c) == "Cc" for c in evaluation[k])
                    for k in required - {"evaluations"})
                or not re.fullmatch(r"[a-z0-9][a-z0-9._-]{0,199}", evaluation["slug"])
                or not re.fullmatch(r"[A-Za-z0-9._:/-]+", evaluation["creator_slug"])
                or not isinstance(evaluation["evaluations"], dict)):
            raise ValueError("Model evaluation requires a stable slug and bounded model metadata")
        for field in ("evaluations", "pricing"):
            value = evaluation.get(field)
            if value is not None and (not isinstance(value, dict) or not bounded_json(value)):
                raise ValueError("Evaluation evidence must be bounded JSON objects")
        for field in EVALUATION_OPTIONAL - {"release_date", "pricing"}:
            value = evaluation.get(field)
            if value is not None and (type(value) not in (int, float) or not math.isfinite(value) or not 0 <= value <= 1e9):
                raise ValueError("Evaluation performance metrics must be finite nonnegative numbers")
        evaluation = normalized_evaluation(copy.deepcopy(evaluation))
    try:
        encoded = json.dumps({"parameters": parameters, "evaluation": evaluation}, allow_nan=False)
    except (TypeError, ValueError) as error:
        raise ValueError("Catalog metadata must be finite JSON") from error
    if len(encoded.encode()) > 32768:
        raise ValueError("Catalog evidence exceeds 32 KiB")
    return parameters, evaluation


def image_provider(spec):
    flavor = IMAGE_FLAVORS.get(spec["flavor"])
    if flavor is None:
        raise ValueError("Image flavor must be openai, mai or bfl")
    extra = {"route", "max_pixels"} & spec.keys() - set(flavor["settings"])
    if extra:
        raise ValueError(f"The {spec['flavor']} image flavor does not accept {sorted(extra)}")
    params = {"tier": spec["tier"], "flavor": spec["flavor"]}
    if spec["flavor"] == "bfl":
        route = spec.get("route")
        if not isinstance(route, str) or not re.fullmatch(r"[a-z0-9][a-z0-9.-]{0,63}", route) or ".." in route:
            raise ValueError("A bfl image deployment needs its route, such as flux-2-pro")
        params["route"] = route
    if "max_pixels" in spec:
        pixels = spec["max_pixels"]
        if type(pixels) is not int or not flavor["min_pixels"] <= pixels <= MAX_IMAGE_PIXELS:
            raise ValueError(f"max_pixels must be an integer from {flavor['min_pixels']} to {MAX_IMAGE_PIXELS}")
        params["max_pixels"] = pixels
    return {"provider_name": "hosted:azure", "model_id": spec["deployment"], "params": params}


def model_payload(spec, namespace, hub):
    image = isinstance(spec, dict) and spec.get("type") == "ImageGeneration"
    required, optional = (IMAGE_SPEC_FIELDS, IMAGE_OPTIONAL_FIELDS) if image else (SPEC_FIELDS, OPTIONAL_FIELDS)
    if not isinstance(spec, dict) or not required <= spec.keys() or set(spec) - required - optional:
        raise ValueError("Model definition has missing or unsupported fields")
    for key in ("deployment", "name", "tier"):
        value = spec[key]
        if not isinstance(value, str) or not value.strip() or value != value.strip() or len(value) > 160:
            raise ValueError("Model definition contains an invalid text field")
    if not re.fullmatch(r"[A-Za-z0-9._-]+", spec["deployment"]):
        raise ValueError("Deployment must be a deployment name, not a URL")
    icon = spec.get("icon")
    if icon is not None and (not evidence_url(icon) or len(icon) > 2048):
        raise ValueError("Icon must be an https URL without credentials")
    if not re.fullmatch(r"[A-Z][A-Z0-9_]*", spec["tier"]):
        raise ValueError("Tier must explicitly name a Flow-Like access tier")
    kind = spec["type"]
    if image:
        context = None
        parameters = {"provider": image_provider(spec)}
    else:
        context = spec["context_length"]
        if type(context) is not int or not 1 <= context <= 2**32 - 1:
            raise ValueError("Context length must be a positive uint32")
        surface = spec["api_surface"]
        if (kind == "SystemOne" and surface != "SystemOne") or (
            kind in ("Llm", "Vlm") and surface not in ("Responses", "ChatCompletions")
        ) or kind not in ("Llm", "Vlm", "SystemOne"):
            raise ValueError("Bit type and API surface do not match")
        parameters = {"context_length": context, "provider": {
            "provider_name": "hosted:azure", "model_id": spec["deployment"],
            "api_surface": surface, "params": {"tier": spec["tier"]},
        }}
    if kind in ("Llm", "Vlm"):
        # Required schema fields use its zero defaults; these are not benchmark scores.
        parameters["model_classification"] = dict.fromkeys(CLASSIFICATION, 0)
    evidence, evaluation = catalog_metadata(spec)
    parameters.update(evidence)
    if evaluation is not None and kind in ("Llm", "Vlm"):
        # An overall index does not establish scores for individual capabilities.
        parameters["classification_unavailable_fields"] = list(CLASSIFICATION)
    content = {"namespace": namespace, "type": kind, "parameters": parameters}
    if evaluation is not None:
        content["model_evaluation"] = evaluation
    digest = hashlib.sha256(canonical(content).encode()).hexdigest()
    payload = {"id": "catalog-" + digest[:32], "type": kind, "meta": {},
        "authors": [], "download_link": None, "file_name": None,
        "hash": digest, "size": 0, "hub": hub, "parameters": parameters,
        "dependencies": [], "dependency_tree_hash": ""}
    if evaluation is not None:
        payload.update(model_slug=evaluation["slug"], model_evaluation=evaluation)
    # The API assigns timestamps; these input values satisfy the Metadata schema.
    epoch = {"secs_since_epoch": 0, "nanos_since_epoch": 0}
    price_note = "Provider pricing is not configured."
    if "pricing_reference" in evidence:
        price_note = evidence["pricing_reference"]["basis"]
    elif "pricing" in evidence:
        price_note = "The operator configured token rates in USD; Azure billing can differ."
        if image:
            price_note = "The operator configured the provider rates in USD; Azure billing can differ."
    detail = (f"Image generation through the Azure {spec['flavor']} image API." if image
        else f"Context window: {context:,} tokens.")
    metadata = {"name": spec["name"],
        "description": f"Azure deployment {spec['deployment']}. {detail} {price_note}",
        "tags": ["azure", "hosted", "image-generation"] if image else ["azure", "hosted"],
        "preview_media": [],
        "created_at": epoch, "updated_at": epoch}
    if icon is not None:
        metadata["icon"] = icon
    return payload, metadata


def prepare(specs, catalog, namespace, hub):
    if not isinstance(specs, list) or not 1 <= len(specs) <= 100:
        raise ValueError("Expected between one and 100 model definitions")
    if not isinstance(catalog, list) or any(not isinstance(bit, dict) for bit in catalog):
        raise ValueError("Expected a complete catalog array")
    if not namespace or not hub or any(c.isspace() for c in hub) or "/" in hub:
        raise ValueError("Namespace and hub hostname are required")
    entries, seen = [], set()
    for spec in specs:
        payload, metadata = model_payload(spec, namespace, hub)
        key = identity(payload)
        if key in seen:
            raise ValueError("Duplicate deployment definition")
        seen.add(key)
        matches = [bit for bit in catalog if identity(bit) == key]
        if len(matches) > 1:
            raise ValueError("Multiple existing Bits match a deployment; reconcile manually")
        if matches and configuration(matches[0]) != configuration(payload):
            raise ValueError("Existing deployment configuration differs; no overwrite is planned")
        entries.append({"deployment": spec["deployment"],
            "action": "keep-existing" if matches else "create-if-still-absent",
            "existingBitId": matches[0]["id"] if matches else None,
            "payload": payload, "englishMetadata": metadata})
    return {"schemaVersion": 1, "mode": "plan-only", "hub": hub, "namespace": namespace,
        "catalogSHA256": hashlib.sha256(canonical(catalog).encode()).hexdigest(),
        "entries": entries}


def upsert_result(body, expected_payload):
    """Validate the bounded complete SSE body, including errors after a done event."""
    if not isinstance(body, bytes) or len(body) > 2 * 1024 * 1024:
        raise ValueError("Invalid or oversized catalog response")
    event, data, result = "", [], None
    text = body.decode("utf-8")
    for line in text.splitlines():
        if len(line.encode()) > 65536:
            raise ValueError("Oversized catalog event line")
        if line.startswith(":"):
            continue
        if line.startswith("event:"):
            event = line[6:].lstrip(" ")
        elif line.startswith("data:"):
            data.append(line[5:].lstrip(" "))
        elif not line and data:
            if event == "error":
                # The server error may contain internal details. Do not copy it to logs.
                raise ValueError("Catalog server reported an SSE error")
            if event == "done":
                if result is not None:
                    raise ValueError("Multiple catalog completion events")
                result = json.loads("\n".join(data))
                if not isinstance(result, dict) or not isinstance(result.get("id"), str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,160}", result["id"]):
                    raise ValueError("Catalog completion has no valid server ID")
                if configuration(result) != configuration(expected_payload):
                    raise ValueError("Catalog completion differs from the planned configuration")
                if result.get("hash") != expected_payload["hash"]:
                    raise ValueError("Catalog completion has an unexpected content identity")
            elif event != "progress":
                raise ValueError("Unexpected catalog event")
            event, data = "", []
    if data or event or result is None:
        raise ValueError("Catalog stream ended without exactly one complete done event")
    return result


def smoke_result(response, surface, allowed_model_names, *, routed_model=False):
    """Check only the synthetic prompts described by the catalog smoke plan."""
    if not isinstance(response, dict) or response.get("error"):
        raise ValueError("Model smoke returned an invalid response")
    name = response.get("model")
    if not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._:/-]{0,255}", name):
        raise ValueError("Model smoke returned an unexpected model identity")
    # A router reports the model that answered, which can differ on every request.
    if routed_model:
        if surface != "ChatCompletions" or allowed_model_names:
            raise ValueError("Routed model validation requires an explicit chat routing policy")
    elif name.casefold() not in {x.casefold() for x in allowed_model_names}:
        raise ValueError("Model smoke returned an unexpected model identity")
    if surface == "Responses":
        if response.get("status") != "completed" or not isinstance(response.get("output"), list):
            raise ValueError("Responses smoke did not complete")
        text = []
        for item in response["output"]:
            if item.get("type") == "reasoning":
                continue
            if item.get("type") != "message" or not isinstance(item.get("content"), list):
                raise ValueError("Responses smoke returned an unexpected output item")
            for content in item["content"]:
                if content.get("type") != "output_text" or not isinstance(content.get("text"), str):
                    raise ValueError("Responses smoke returned non-text content")
                text.append(content["text"])
        if "".join(text).strip() != "4":
            raise ValueError("Responses smoke returned an unexpected synthetic answer")
    elif surface == "ChatCompletions":
        choices = response.get("choices")
        if not isinstance(choices, list) or len(choices) != 1 or not isinstance(choices[0], dict):
            raise ValueError("Chat smoke returned unexpected choices")
        choice = choices[0]
        message = choice.get("message")
        if choice.get("finish_reason") != "stop" or not isinstance(message, dict):
            raise ValueError("Chat smoke did not complete")
        if message.get("role") != "assistant" or message.get("tool_calls") or message.get("function_call") or message.get("refusal"):
            raise ValueError("Chat smoke returned an unexpected message")
        if not isinstance(message.get("content"), str) or message["content"].strip() != "4":
            raise ValueError("Chat smoke returned an unexpected synthetic answer")
    elif surface == "SystemOne":
        answers = response.get("answers", {})
        if not isinstance(answers, dict) or set(answers) != {"matching"}:
            raise ValueError("Decision smoke returned unexpected question IDs")
        answer = answers["matching"]
        if answer.get("type") != "choice" or answer.get("choice") != "forty_two":
            raise ValueError("Decision smoke returned an unexpected synthetic answer")
        probabilities = answer.get("probabilities", {})
        if set(probabilities) != {"forty_two", "other"}:
            raise ValueError("Decision smoke returned unexpected choice options")
        values = [answer.get("confidence"), *probabilities.values()]
        if any(type(x) not in (int, float) or not math.isfinite(x) or not 0 <= x <= 1 for x in values):
            raise ValueError("Decision smoke returned invalid probabilities")
        if abs(sum(probabilities.values()) - 1) > 0.001:
            raise ValueError("Decision smoke probabilities do not sum to one")
    else:
        raise ValueError("Unsupported smoke-test surface")
    return {"surface": surface, "responseModel": name, "syntheticAnswerVerified": True,
        "usagePresent": isinstance(response.get("usage"), dict)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--definitions", type=Path, required=True)
    parser.add_argument("--catalog", type=Path, required=True)
    parser.add_argument("--namespace", required=True, help="Stable operator name for this Azure resource")
    parser.add_argument("--hub", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    plan = prepare(json.loads(args.definitions.read_text()), json.loads(args.catalog.read_text()), args.namespace, args.hub)
    os.umask(0o077)
    with args.output.open("x") as output:
        output.write(json.dumps(plan, indent=2) + "\n")
    print(json.dumps({"mode": "plan-only", "models": len(plan["entries"]),
        "create": sum(x["action"] == "create-if-still-absent" for x in plan["entries"])}))


if __name__ == "__main__":
    main()
