"""Offline checks for the browser upload authorization probe."""
import base64
from email import policy
from email.parser import BytesParser
import io
import json
import unittest
import urllib.error
import urllib.request
from unittest.mock import Mock, patch

from bootstrap import s3_client
from conformance import check_browser_post, denied, post_form


class BrowserPostTests(unittest.TestCase):
    def setUp(self):
        self.client = s3_client("https://storage.example.test", "us-east-1", "fixture-access",
                                "fixture-secret", "fixture-session-token")
        self.bucket = "fixture-content"
        self.prefix = "tmp/qualification/fixture/app-a/"

    def test_signed_form_keeps_token_key_and_exact_byte_limit(self):
        calls = []

        def capture(form, body, token):
            calls.append((form, body, token))
            if len(calls) > 1:
                raise urllib.error.HTTPError(form["url"], 400, "rejected", {}, None)

        with patch("conformance.post_form", side_effect=capture), patch.object(self.client, "get_object",
                return_value={"Body": io.BytesIO(b"browser-upload")}):
            check_browser_post(self.client, self.bucket, self.prefix, "fixture-session-token")
        self.assertEqual(len(calls), 6)
        for form, _, _ in calls:
            self.assertEqual(form["url"], "https://storage.example.test/fixture-content")
            self.assertTrue(form["fields"]["key"].startswith(self.prefix))
            signed = json.loads(base64.b64decode(form["fields"]["policy"]))
            self.assertIn(["content-length-range", 14, 14], signed["conditions"])
            self.assertIn({"x-amz-security-token": "fixture-session-token"}, signed["conditions"])
            signed_key = next(item["key"] for item in signed["conditions"] if isinstance(item, dict) and "key" in item)
            self.assertTrue(signed_key.startswith(self.prefix))
        valid, tampered, oversized, undersized, wrong_token, missing_token = calls
        self.assertEqual(valid[0]["fields"]["x-amz-security-token"], valid[2])
        self.assertEqual(tampered[0]["fields"]["key"], self.prefix + "browser-post-tampered")
        self.assertEqual(len(oversized[1]), 15)
        self.assertEqual(len(undersized[1]), 13)
        self.assertNotEqual(wrong_token[2], wrong_token[0]["fields"]["x-amz-security-token"])
        self.assertNotIn("x-amz-security-token", missing_token[0]["fields"])

    def test_post_sends_matching_header_and_file_last_without_following_redirects(self):
        form = self.client.generate_presigned_post(self.bucket, self.prefix + "upload")
        response = Mock(status=204)
        response.__enter__ = Mock(return_value=response)
        response.__exit__ = Mock(return_value=False)
        opener = Mock()
        opener.open.return_value = response
        with patch("conformance.urllib.request.build_opener", return_value=opener) as factory:
            post_form(form, b"small-fixture", "fixture-session-token")
        request = opener.open.call_args.args[0]
        self.assertEqual(request.method, "POST")
        self.assertEqual(request.full_url, form["url"])
        headers = {key.lower(): value for key, value in request.header_items()}
        self.assertEqual(headers["x-amz-security-token"], form["fields"]["x-amz-security-token"])
        message = BytesParser(policy=policy.default).parsebytes(
            ("Content-Type: " + headers["content-type"] + "\r\n\r\n").encode() + request.data)
        parts = list(message.iter_parts())
        self.assertEqual(parts[-1].get_param("name", header="content-disposition"), "file")
        self.assertEqual(parts[-1].get_payload(decode=True), b"small-fixture")
        fields = {part.get_param("name", header="content-disposition"): part.get_payload(decode=True).decode()
                  for part in parts[:-1]}
        self.assertEqual(fields, form["fields"])
        redirect_handler = factory.call_args.args[0]()
        self.assertIsNone(redirect_handler.redirect_request(request, None, 302, "redirect", {}, "https://other.invalid"))

    def test_probe_fails_if_a_modified_policy_is_accepted(self):
        with patch("conformance.post_form"), patch.object(self.client, "get_object",
                return_value={"Body": io.BytesIO(b"browser-upload")}):
            with self.assertRaisesRegex(AssertionError, "browser POST key: request unexpectedly succeeded"):
                check_browser_post(self.client, self.bucket, self.prefix, "fixture-session-token")

    def test_policy_denials_do_not_accept_server_failures(self):
        def server_error():
            raise urllib.error.HTTPError("https://storage.example.test", 500, "failure", {}, None)
        with self.assertRaisesRegex(AssertionError, "got HTTP 500"):
            denied(server_error, "browser POST size", (400, 403))
        denied(server_error, "known RustFS invalid token", (400, 403, 500))


if __name__ == "__main__":
    unittest.main()
