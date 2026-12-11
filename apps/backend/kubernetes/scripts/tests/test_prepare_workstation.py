"""Check workstation review packages without changing hosts or Keychain trust."""

import importlib.util
import hashlib
import io
import json
from pathlib import Path
import ssl
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("workstation", Path(__file__).resolve().parents[1] / "prepare-workstation.py")
workstation = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(workstation)


class WorkstationTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory()
        cls.root = Path(cls.temporary.name)
        cls.ca = cls.root / "ca"
        with patch("sys.stdout", new_callable=io.StringIO):
            workstation.access.init_ca(cls.ca)
        cls.config = workstation.access.read_config(Path(__file__).resolve().parents[2] / "access.example.json")
        cls.key = cls.root / "server.key"
        cls.request = cls.root / "server.csr"
        workstation.access.openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=lab test",
                                   "-keyout", str(cls.key), "-out", str(cls.request))
        cls.serial = 1

    @classmethod
    def tearDownClass(cls):
        cls.temporary.cleanup()

    def issue(self, *, constraints="critical,CA:FALSE", names=None, purpose="serverAuth", days=2, ca=None):
        WorkstationTest.serial += 1
        certificate = self.root / f"server-{self.serial}.crt"
        extensions = self.root / f"server-{self.serial}.ext"
        san = names if names is not None else ["DNS:" + name for name in self.config["dns"]["names"]]
        values = ["subjectAltName=" + ",".join(san), "extendedKeyUsage=" + purpose,
                  "keyUsage=critical,digitalSignature,keyEncipherment"]
        if constraints is not None:
            values.append("basicConstraints=" + constraints)
        extensions.write_text("\n".join(values) + "\n")
        ca = ca or self.ca
        if days < 0:
            database, serial = self.root / "expired.index", self.root / "expired.serial"
            database.write_text("")
            serial.write_text("01\n")
            signing = self.root / "expired.cnf"
            signing.write_text(f"""[ca]
default_ca=issuer
[issuer]
certificate={ca / 'ca.crt'}
private_key={ca / 'ca.key'}
database={database}
serial={serial}
new_certs_dir={self.root}
default_md=sha256
policy=policy
[policy]
commonName=supplied
""")
            workstation.access.openssl("ca", "-batch", "-notext", "-config", str(signing), "-in", str(self.request),
                                       "-startdate", "20200101000000Z", "-enddate", "20200102000000Z",
                                       "-extfile", str(extensions), "-out", str(certificate))
        else:
            workstation.access.openssl("x509", "-req", "-in", str(self.request), "-CA", str(ca / "ca.crt"),
                                       "-CAkey", str(ca / "ca.key"), "-set_serial", str(self.serial), "-days", str(days),
                                       "-extfile", str(extensions), "-out", str(certificate))
        return certificate

    def memory_tls(self, certificate, client_context, address, hostname):
        """Use real TLS verification over memory buffers, without opening a socket."""
        self.assertEqual(address, self.config["ingress"]["address"])
        self.assertTrue(client_context.check_hostname)
        self.assertEqual(client_context.verify_mode, ssl.CERT_REQUIRED)
        server_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        server_context.load_cert_chain(certificate, self.key)
        client_in, client_out, server_in, server_out = (ssl.MemoryBIO() for _ in range(4))
        client = client_context.wrap_bio(client_in, client_out, server_hostname=hostname)
        server = server_context.wrap_bio(server_in, server_out, server_side=True)
        complete = set()
        for _ in range(20):
            for peer, outgoing, incoming in ((client, client_out, server_in), (server, server_out, client_in)):
                try:
                    peer.do_handshake()
                    complete.add(peer)
                except ssl.SSLWantReadError:
                    pass
                incoming.write(outgoing.read())
            if len(complete) == 2:
                return client.getpeercert(binary_form=True)
        self.fail("Memory TLS handshake did not finish")

    def fetch(self, certificate, output, **kwargs):
        with patch.object(workstation, "read_peer_certificate", side_effect=lambda *args: self.memory_tls(certificate, *args)):
            return workstation.prepare(self.config, self.ca / "ca.crt", output, fetch_server_cert=True, **kwargs)

    def test_package_has_only_public_ca_and_exact_hostname_scoped_trust(self):
        output = self.root / "review package"
        review = workstation.prepare(self.config, self.ca / "ca.crt", output)
        setup = (output / "setup-macos.sh").read_text()
        verify = (output / "verify-macos.sh").read_text()
        self.assertEqual((output / "ca.crt").read_bytes(), (self.ca / "ca.crt").read_bytes())
        self.assertFalse((output / "ca.key").exists())
        self.assertNotIn("PRIVATE KEY", "".join(p.read_text() for p in output.iterdir()))
        self.assertEqual(output.stat().st_mode & 0o777, 0o700)
        trust = next(line for line in setup.splitlines() if "add-trusted-cert" in line and " -k " in line)
        for name in self.config["dns"]["names"]:
            self.assertIn("-s " + name, trust)
            self.assertIn("https://" + name + "/", verify)
        self.assertEqual(trust.count("-s "), len(self.config["dns"]["names"]))
        self.assertIn("-p ssl", trust)
        self.assertNotIn(" -d ", trust)
        self.assertNotIn("System.keychain", setup)
        self.assertNotIn("--insecure", verify)
        self.assertNotIn("--cacert", verify)
        self.assertNotIn("--resolve", verify)
        self.assertIn("CURL_SSL_BACKEND=secure-transport", verify)
        self.assertIn("does not verify Chrome trust", verify)
        self.assertIn("Chrome does not use this hostname-scoped Keychain trust", setup)
        self.assertNotIn("serverCertificate", review)
        self.assertFalse((output / "flow-lab-server.crt").exists())
        self.assertLess(setup.index("conflicting hosts mapping"), setup.index("sudo /bin/cp"))
        self.assertLess(setup.index("sudo /bin/cp"), setup.index("sudo /usr/bin/tee"))
        self.assertEqual(json.loads((output / "review.json").read_text()), review)
        for name in ("setup-macos.sh", "verify-macos.sh"):
            subprocess.run(["/bin/sh", "-n", str(output / name)], check=True)
        with self.assertRaisesRegex(ValueError, "never overwritten"):
            workstation.prepare(self.config, self.ca / "ca.crt", output)

    def test_private_key_or_certificate_bundle_never_enters_package(self):
        for filename, contents in (("private.pem", (self.ca / "ca.key").read_bytes()),
                                   ("bundle.pem", 2 * (self.ca / "ca.crt").read_bytes())):
            source = self.root / filename
            source.write_bytes(contents)
            output = self.root / (filename + "-out")
            with self.assertRaisesRegex(ValueError, "single public root"):
                workstation.prepare(self.config, source, output)
            self.assertFalse(output.exists())

    def test_verified_leaf_package_and_fingerprint(self):
        certificate = self.issue()
        output = self.root / "leaf package"
        with patch.object(workstation.socket, "create_connection", side_effect=AssertionError("No live network in tests")):
            review = self.fetch(certificate, output)
        public = (output / "flow-lab-server.crt").read_text()
        der = ssl.PEM_cert_to_DER_cert(public)
        self.assertEqual(der, ssl.PEM_cert_to_DER_cert(certificate.read_text()))
        self.assertEqual(review["serverCertificate"]["certificateSHA256"], hashlib.sha256(der).hexdigest())
        self.assertRegex(review["serverCertificate"]["expiresAt"], r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")
        self.assertEqual(review["serverCertificate"]["verifiedHostnames"], self.config["dns"]["names"])
        self.assertEqual(public.count("-----BEGIN CERTIFICATE-----"), 1)
        self.assertNotIn("PRIVATE KEY", "".join(p.read_text() for p in output.iterdir()))
        self.assertEqual((output / "flow-lab-server.crt").stat().st_mode & 0o777, 0o644)
        self.assertEqual(json.loads((output / "review.json").read_text()), review)

    def test_leaf_rejects_missing_or_true_basic_constraints_and_extra_names(self):
        cases = (({"constraints": None}, "explicitly include basicConstraints"),
                 ({"constraints": "critical,CA:TRUE"}, "CA:FALSE"),
                 ({"names": ["DNS:" + name for name in self.config["dns"]["names"]] + ["DNS:other.example.com"]}, "exactly the declared"),
                 ({"names": ["DNS:" + name for name in self.config["dns"]["names"]] + ["IP:10.50.0.76"]}, "exactly the declared"),
                 ({"names": ["DNS:" + name for name in self.config["dns"]["names"]] + ["URI:https://other.example.com"]}, "exactly the declared"))
        for index, (arguments, message) in enumerate(cases):
            with self.subTest(arguments=arguments):
                output = self.root / f"invalid-extensions-{index}"
                with self.assertRaisesRegex(ValueError, message):
                    self.fetch(self.issue(**arguments), output)
                self.assertFalse(output.exists())

    def test_real_tls_rejects_wrong_authority_hostname_expiry_or_purpose(self):
        other_ca = self.root / "other-ca"
        with patch("sys.stdout", new_callable=io.StringIO):
            workstation.access.init_ca(other_ca)
        cases = ({"ca": other_ca}, {"names": ["DNS:other.example.com"]}, {"days": -1}, {"purpose": "clientAuth"})
        for index, arguments in enumerate(cases):
            with self.subTest(arguments=arguments):
                output = self.root / f"invalid-tls-{index}"
                with self.assertRaises(ssl.SSLCertVerificationError):
                    self.fetch(self.issue(**arguments), output)
                self.assertFalse(output.exists())

    def test_rejects_soon_expiring_leaf_and_inconsistent_sni_certificates(self):
        output = self.root / "expires-soon"
        with self.assertRaisesRegex(ValueError, "OpenSSL validation failed"):
            self.fetch(self.issue(days=1), output)
        self.assertFalse(output.exists())
        first, second = self.issue(), self.issue()
        output = self.root / "different-sni-leaves"
        calls = []

        def peer(context, address, hostname):
            calls.append(hostname)
            return self.memory_tls(first if len(calls) == 1 else second, context, address, hostname)

        with patch.object(workstation, "read_peer_certificate", side_effect=peer):
            with self.assertRaisesRegex(ValueError, "same server certificate"):
                workstation.prepare(self.config, self.ca / "ca.crt", output, fetch_server_cert=True)
        self.assertEqual(calls, self.config["dns"]["names"][:2])
        self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
