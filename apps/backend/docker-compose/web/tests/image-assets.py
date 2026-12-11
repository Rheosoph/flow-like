#!/usr/bin/env python3
"""Check browser canvas assets through the final image's local Nginx server."""

from pathlib import Path
import subprocess
import time
from urllib.error import HTTPError, URLError
from urllib.request import ProxyHandler, build_opener


def main():
    client = build_opener(ProxyHandler({}))
    origin = "http://127.0.0.1:3001"
    server = subprocess.Popen(["nginx", "-g", "daemon off;"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 10
        while True:
            if server.poll() is not None:
                raise RuntimeError("Nginx exited before the asset check")
            try:
                with client.open(origin + "/health", timeout=1) as response:
                    assert response.status == 200
                break
            except URLError:
                if time.monotonic() >= deadline:
                    raise RuntimeError("Nginx did not become ready") from None
                time.sleep(0.1)
        for name, media_types in {
            "board_canvas.js": {"application/javascript", "text/javascript"},
            "board_canvas_bg.wasm": {"application/wasm"},
            "Inter-Regular.ttf": {"font/ttf", "application/octet-stream", "application/x-font-ttf"},
            "Inter-Medium.ttf": {"font/ttf", "application/octet-stream", "application/x-font-ttf"},
            "OFL-Inter.txt": {"text/plain"},
        }.items():
            path = "/board-canvas/" + name
            expected = (Path("/usr/share/nginx/html") / path.lstrip("/")).read_bytes()
            assert expected, f"Empty asset: {name}"
            with client.open(origin + path, timeout=5) as response:
                assert response.status == 200
                assert response.headers.get_content_type() in media_types, f"Incorrect MIME type: {name}"
                assert response.read() == expected, f"Response differs from exported asset: {name}"
                for header in ("Content-Security-Policy", "Content-Security-Policy-Report-Only"):
                    policy = response.headers.get(header)
                    if policy:
                        assert "'wasm-unsafe-eval'" in policy or "'unsafe-eval'" in policy, "CSP blocks WebAssembly"
        for path in ("/board-canvas/missing.js", "/board-canvas/missing.wasm"):
            try:
                with client.open(origin + path, timeout=5):
                    raise AssertionError("Missing asset returned a successful response")
            except HTTPError as error:
                with error:
                    assert error.code == 404
        print("Canvas JS, WASM, fonts, license, MIME, CSP and missing-asset responses passed.")
    finally:
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()


if __name__ == "__main__":
    main()
