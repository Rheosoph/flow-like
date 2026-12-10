import copy
import importlib.util
import json
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("catalog_models", Path(__file__).parents[1] / "catalog-models.py")
catalog = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(catalog)


class CatalogModelsTests(unittest.TestCase):
    def example_definitions(self):
        return json.loads((Path(__file__).parents[2] / "azure-models.example.json").read_text())

    def test_six_azure_examples_preserve_prices_and_rating_provenance(self):
        plan = catalog.prepare(self.example_definitions(), [], "azure-resource", "api.example.test")
        self.assertEqual(len(plan["entries"]), 6)
        expected = [(2400000, 12000000), (1200000, 6000000), (50000, 0), (840000, 2520000), (210000, 560000)]
        for entry, (inp, out) in zip(plan["entries"], expected):
            price = entry["payload"]["parameters"]["pricing"]
            self.assertEqual(price["input_micro_usd_per_million_tokens"], inp)
            self.assertEqual(price["output_micro_usd_per_million_tokens"], out)
            self.assertEqual(entry["payload"]["model_slug"], entry["payload"]["model_evaluation"]["slug"])
        sol = plan["entries"][0]["payload"]["model_evaluation"]["evaluations"]
        self.assertEqual(sol["artificial_analysis_intelligence_index"], 57)
        self.assertEqual(sol["artificial_analysis_intelligence_index_version"], "5.0.2")
        self.assertIn("artificialanalysis.ai", sol["benchmark_source_url"])
        self.assertEqual(plan["entries"][0]["payload"]["parameters"]["classification_unavailable_fields"], list(catalog.CLASSIFICATION))
        deepseek = plan["entries"][4]["payload"]["model_evaluation"]["evaluations"]
        self.assertEqual(deepseek["benchmark_status"], "unavailable")
        router = plan["entries"][5]["payload"]["parameters"]
        self.assertNotIn("pricing", router)
        self.assertEqual(router["pricing_reference"]["status"], "unlisted")
        self.assertIn("routing fee", router["pricing_reference"]["basis"])

    def test_pricing_rejects_negative_boolean_nonfinite_and_mismatched_display(self):
        example = self.example_definitions()[0]
        for invalid in (-1, True, 0.1, float("nan"), 2**53):
            bad = copy.deepcopy(example)
            bad["pricing"]["input_micro_usd_per_million_tokens"] = invalid
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                catalog.model_payload(bad, "lab", "api.example.test")
        for field, value in (("requested_model_id", "wrong-deployment"),
                             ("source", "openrouter"), ("checked_at", "bad date"),
                             ("source_urls", ["https://username:secret@example.test"]),
                             ("display", {"kind": "tokens", "input": 0, "output": 0, "request": 0})):
            bad = copy.deepcopy(example)
            bad["pricing_reference"][field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                catalog.model_payload(bad, "lab", "api.example.test")
        bad = self.example_definitions()[-1]
        bad["pricing"] = example["pricing"]
        with self.assertRaises(ValueError):
            catalog.model_payload(bad, "lab", "api.example.test")

    def test_evaluation_changes_identity_and_slug_conflict_is_not_silently_kept(self):
        spec = self.example_definitions()[0]
        before = catalog.model_payload(spec, "lab", "api.example.test")[0]
        spec["model_evaluation"]["slug"] += "-reviewed"
        after = catalog.model_payload(spec, "lab", "api.example.test")[0]
        self.assertNotEqual(before["hash"], after["hash"])
        with self.assertRaises(ValueError):
            catalog.prepare([spec], [before], "lab", "api.example.test")
        for evaluation in ({}, {**spec["model_evaluation"], "api_key": "never-accept"},
                           {**spec["model_evaluation"], "creator_slug": "not a slug"},
                           {**spec["model_evaluation"], "median_output_tokens_per_second": -1},
                           {**spec["model_evaluation"], "evaluations": {"oversize": "x" * 2049}},
                           {**spec["model_evaluation"], "evaluations": {"score": float("inf")}}):
            with self.subTest(evaluation=evaluation), self.assertRaises(ValueError):
                catalog.model_payload({**spec, "model_evaluation": evaluation}, "lab", "api.example.test")

    def test_existing_or_returned_catalog_must_include_exact_joined_evidence(self):
        definition = self.example_definitions()[0]
        payload = catalog.model_payload(definition, "lab", "api.example.test")[0]
        for mutation in ("absent", "changed"):
            stored = copy.deepcopy(payload)
            if mutation == "absent":
                stored.pop("model_evaluation")
            else:
                stored["model_evaluation"]["evaluations"]["artificial_analysis_intelligence_index"] = 1
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                catalog.prepare([definition], [stored], "lab", "api.example.test")
            with self.assertRaises(ValueError):
                catalog.upsert_result(self.event("done", stored), payload)
        stored = copy.deepcopy(payload)
        for key in catalog.EVALUATION_OPTIONAL:
            if stored["model_evaluation"][key] is None:
                stored["model_evaluation"].pop(key)
        self.assertEqual(catalog.configuration(stored), catalog.configuration(payload))

    def definition(self, **changes):
        return {"deployment": "example-deployment", "name": "Example lab model", "type": "Llm",
            "api_surface": "Responses", "context_length": 4096, "tier": "FREE", **changes}

    def payload(self):
        return catalog.model_payload(self.definition(), "lab-resource", "api.example.test")[0]

    def test_explicit_lab_tier_and_no_pricing_or_credentials(self):
        payload = self.payload()
        self.assertEqual(payload["parameters"]["provider"]["params"], {"tier": "FREE"})
        self.assertNotIn("pricing", payload["parameters"])
        self.assertNotIn("model_evaluation", payload)
        with self.assertRaises(ValueError):
            catalog.model_payload(self.definition(api_key="secret"), "lab", "api.example.test")

    def test_icon_and_context_window_reach_metadata_without_changing_identity(self):
        icon = "https://cdn.example.test/model.webp"
        payload, metadata = catalog.model_payload(self.definition(icon=icon, context_length=128000), "lab", "api.example.test")
        self.assertEqual(metadata["icon"], icon)
        self.assertIn("Context window: 128,000 tokens.", metadata["description"])
        plain = catalog.model_payload(self.definition(context_length=128000), "lab", "api.example.test")
        self.assertEqual(payload["hash"], plain[0]["hash"])
        self.assertNotIn("icon", plain[1])
        for bad in ("http://cdn.example.test/model.webp", "https://user:secret@cdn.example.test/x.webp", 7, "https://x.test/" + "a" * 2048):
            with self.subTest(icon=bad), self.assertRaises(ValueError):
                catalog.model_payload(self.definition(icon=bad), "lab", "api.example.test")
        for spec in self.example_definitions():
            self.assertTrue(catalog.evidence_url(spec["icon"]))
            self.assertGreaterEqual(spec["context_length"], 32768)

    def image(self, **changes):
        spec = {"deployment": "FLUX.2-pro", "type": "ImageGeneration", "flavor": "bfl",
            "route": "flux-2-pro", "name": "FLUX.2 [pro]", "tier": "PRO",
            "pricing": {"request_micro_usd": 30000, "additional_megapixel_micro_usd": 15000}}
        spec.update(changes)
        return {key: value for key, value in spec.items() if value is not None}

    def test_image_flavors_carry_their_own_settings_and_price_units(self):
        payload, metadata = catalog.model_payload(self.image(max_pixels=1048576), "lab", "api.example.test")
        parameters = payload["parameters"]
        self.assertEqual(payload["type"], "ImageGeneration")
        self.assertEqual(parameters["provider"], {"provider_name": "hosted:azure", "model_id": "FLUX.2-pro",
            "params": {"tier": "PRO", "flavor": "bfl", "route": "flux-2-pro", "max_pixels": 1048576}})
        self.assertEqual(parameters["pricing"], {"request_micro_usd": 30000, "additional_megapixel_micro_usd": 15000})
        self.assertNotIn("context_length", parameters)
        self.assertNotIn("model_classification", parameters)
        self.assertIn("bfl image API", metadata["description"])
        tokens = {"input_micro_usd_per_million_tokens": 5000000, "output_micro_usd_per_million_tokens": 38000000}
        mai = catalog.model_payload(self.image(deployment="MAI-Image-2.6", flavor="mai", route=None, pricing=tokens),
            "lab", "api.example.test")[0]
        self.assertEqual(mai["parameters"]["provider"]["params"], {"tier": "PRO", "flavor": "mai"})
        self.assertEqual(mai["parameters"]["pricing"], tokens)
        reference = {"version": 1, "source": "azure", "requested_model_id": "MAI-Image-2.6", "status": "listed",
            "basis": "1024x1024 image", "caveats": [], "checked_at": "2026-12-07T00:00:00Z",
            "source_urls": ["https://azure.microsoft.com/pricing/"], "display": {"kind": "image", "perImage": 0.039}}
        listed = catalog.model_payload(self.image(deployment="MAI-Image-2.6", flavor="mai", route=None,
            pricing=tokens, pricing_reference=reference), "lab", "api.example.test")
        self.assertEqual(listed[1]["description"].split(". ", 2)[-1], "1024x1024 image")
        for bad in (
            self.image(flavor="dall-e"),
            self.image(route=None),
            self.image(route="../openai"),
            self.image(flavor="openai", route=None),
            self.image(flavor="mai", route=None),
            self.image(flavor="mai", route=None, pricing=tokens, max_pixels=1024),
            self.image(pricing=tokens),
            self.image(pricing={"request_micro_usd": 30000}),
            self.image(pricing=None),
            self.image(context_length=4096),
            self.image(api_surface="Responses"),
            self.image(endpoint="https://other.invalid"),
            self.image(deployment="MAI-Image-2.6", flavor="mai", route=None, pricing=tokens,
                pricing_reference={**reference, "display": {"kind": "tokens", "input": 5, "output": 38, "request": 0}}),
        ):
            with self.subTest(spec=bad), self.assertRaises(ValueError):
                catalog.model_payload(bad, "lab", "api.example.test")

    def test_stable_content_identity_and_native_decision_surface(self):
        self.assertEqual(self.payload(), self.payload())
        changed = catalog.model_payload(self.definition(context_length=2048), "lab-resource", "api.example.test")[0]
        self.assertNotEqual(changed["hash"], self.payload()["hash"])
        decision = catalog.model_payload(self.definition(type="SystemOne", api_surface="SystemOne"), "lab", "api.example.test")[0]
        self.assertNotIn("model_classification", decision["parameters"])
        for changes in ({"type": "SystemOne"}, {"context_length": True}, {"context_length": 0}, {"deployment": "https://example.test"}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                catalog.model_payload(self.definition(**changes), "lab", "api.example.test")

    def test_existing_match_is_kept_with_metadata_untouched(self):
        bit = self.payload()
        bit.update(id="assigned-by-server", meta={"en": {"name": "Operator chosen name"}})
        before = copy.deepcopy(bit)
        plan = catalog.prepare([self.definition()], [bit], "lab-resource", "api.example.test")
        self.assertEqual(plan["entries"][0]["action"], "keep-existing")
        self.assertEqual(plan["entries"][0]["existingBitId"], "assigned-by-server")
        self.assertEqual(bit, before)

    def test_conflict_or_duplicate_refuses_the_whole_plan(self):
        changed = self.payload()
        changed["parameters"]["provider"]["params"]["tier"] = "PREMIUM"
        for bits in ([changed], [self.payload(), self.payload()]):
            with self.subTest(bits=len(bits)), self.assertRaises(ValueError):
                catalog.prepare([self.definition()], bits, "lab-resource", "api.example.test")
        with self.assertRaises(ValueError):
            catalog.prepare([self.definition(), self.definition()], [], "lab-resource", "api.example.test")

    def event(self, kind, value):
        return f"event: {kind}\ndata: {json.dumps(value)}\n\n".encode()

    def test_complete_sse_uses_server_assigned_id(self):
        result = {**self.payload(), "id": "actual-server-id"}
        stream = b": keep-alive\r\n\r\n" + self.event("progress", {"stage": "start"}) + self.event("done", result)
        self.assertEqual(catalog.upsert_result(stream, self.payload())["id"], "actual-server-id")

    def test_sse_errors_are_not_success_even_after_done(self):
        done = self.event("done", self.payload())
        error = self.event("error", {"message": "private-database-detail"})
        for stream in (error, done + error, done + done, done[:-1], self.event("progress", {})):
            with self.subTest(length=len(stream)), self.assertRaises(ValueError) as caught:
                catalog.upsert_result(stream, self.payload())
            self.assertNotIn("private-database-detail", str(caught.exception))

    def test_sse_rejects_deduplication_to_a_different_configuration(self):
        result = self.payload()
        result["parameters"]["context_length"] = 8192
        with self.assertRaises(ValueError):
            catalog.upsert_result(self.event("done", result), self.payload())
        for invalid_id in (None, 42, "unexpected/id"):
            with self.subTest(invalid_id=invalid_id), self.assertRaises(ValueError):
                catalog.upsert_result(self.event("done", {**self.payload(), "id": invalid_id}), self.payload())

    def test_responses_smoke_reads_nested_rest_content_and_requires_completion(self):
        response = {"model": "example-deployment", "status": "completed", "output": [
            {"type": "reasoning"}, {"type": "message", "content": [{"type": "output_text", "text": "4"}]}]}
        self.assertTrue(catalog.smoke_result(response, "Responses", ["example-deployment"])["syntheticAnswerVerified"])
        for changes in ({"status": "incomplete"}, {"output": [], "output_text": "4"},
                        {"output": [{"type": "function_call"}]}, {"model": "unrelated"}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                catalog.smoke_result({**response, **changes}, "Responses", ["example-deployment"])

    def test_decision_smoke_accepts_observed_underlying_model(self):
        response = {"model": "microsoft-decision-1.1", "answers": {"matching": {
            "type": "choice", "choice": "forty_two", "probabilities": {"forty_two": 0.9, "other": 0.1}, "confidence": 0.9}}}
        allowed = ["Decision-1.1", "Microsoft-Decision-1.1"]
        self.assertTrue(catalog.smoke_result(response, "SystemOne", allowed)["syntheticAnswerVerified"])
        for changes in ({"confidence": float("nan")}, {"choice": "other"}, {"probabilities": {"forty_two": 0.1, "other": 0.1}}):
            changed = copy.deepcopy(response)
            changed["answers"]["matching"].update(changes)
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                catalog.smoke_result(changed, "SystemOne", allowed)

    def test_chat_smoke_requires_one_completed_text_answer(self):
        response = {"model": "example-deployment", "choices": [{"finish_reason": "stop",
            "message": {"role": "assistant", "content": "4"}}]}
        self.assertTrue(catalog.smoke_result(response, "ChatCompletions", ["example-deployment"])["syntheticAnswerVerified"])
        for choice in ({"finish_reason": "length", "message": {"role": "assistant", "content": "4"}},
                       {"finish_reason": "stop", "message": {"role": "assistant", "content": "4", "tool_calls": [{}]}},
                       {"finish_reason": "stop", "message": {"role": "assistant", "content": "5"}},
                       {"finish_reason": "stop", "message": {"role": "user", "content": "4"}}):
            with self.subTest(choice=choice), self.assertRaises(ValueError):
                catalog.smoke_result({**response, "choices": [choice]}, "ChatCompletions", ["example-deployment"])
        for choices in ([], response["choices"] * 2, [None]):
            with self.subTest(choices=choices), self.assertRaises(ValueError):
                catalog.smoke_result({**response, "choices": choices}, "ChatCompletions", ["example-deployment"])

    def test_router_identity_is_explicit_and_does_not_weaken_fixed_model_checks(self):
        response = {"model": "routed-model-2026-01-01", "choices": [{"finish_reason": "stop",
            "message": {"role": "assistant", "content": "4"}}]}
        result = catalog.smoke_result(response, "ChatCompletions", [], routed_model=True)
        self.assertEqual(result["responseModel"], response["model"])
        for surface, allowed, routed in (("ChatCompletions", ["model-router"], False),
                                        ("ChatCompletions", ["model-router"], True),
                                        ("Responses", [], True)):
            with self.subTest(surface=surface, routed=routed), self.assertRaises(ValueError):
                catalog.smoke_result(response, surface, allowed, routed_model=routed)
        for name in (None, "", "bad\nname", "x" * 257):
            with self.subTest(name=name), self.assertRaises(ValueError):
                catalog.smoke_result({**response, "model": name}, "ChatCompletions", [], routed_model=True)


if __name__ == "__main__":
    unittest.main()
