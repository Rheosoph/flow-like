#!/usr/bin/env python3
"""Write only the web application's allowlisted, public runtime settings."""

import argparse
import html
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
from urllib.parse import quote, urlsplit

BRAND_ASSET_ALLOWLIST = (
    "app-logo.webp",
    "app-logo-light.webp",
    "app-logo.png",
    "favicon.svg",
    "favicon-32x32.png",
    "favicon-16x16.png",
    "apple-touch-icon.png",
    "og.png",
    "android-chrome-192x192.png",
    "android-chrome-512x512.png",
)
HEX_COLOR_RE = re.compile(r"^#[0-9a-fA-F]{6}$")
HEAD_TOKENS_RE = re.compile(
    r"""<!--.*?-->|<script\b(?:[^>"']|"[^"]*"|'[^']*')*>.*?</script\b[^>]*>|<style\b(?:[^>"']|"[^"]*"|'[^']*')*>.*?</style\b[^>]*>|<title\b(?:[^>"']|"[^"]*"|'[^']*')*>.*?</title\b[^>]*>|</?head\b(?:[^>"']|"[^"]*"|'[^']*')*>|<(?:meta|link)\b(?:[^>"']|"[^"]*"|'[^']*')*>""",
    re.IGNORECASE | re.DOTALL,
)
ATTR_RE = re.compile(r"""([^\s=/>]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))""", re.DOTALL)


def public_url(value, name, *, required=False, api=False):
    if not value:
        if required:
            raise ValueError(f"{name} is required")
        return None
    # Reject ambiguous browser URL parsing and credentials, including URL queries.
    if any(character.isspace() or ord(character) < 32 or ord(character) == 127 for character in value) or "\\" in value:
        raise ValueError(f"{name} must be an absolute HTTP(S) URL without whitespace")
    try:
        parsed = urlsplit(value)
        hostname = parsed.hostname
        if not value.startswith(("http://", "https://")) or not hostname:
            raise ValueError()
        if parsed.username is not None or parsed.password is not None or "?" in value or "#" in value:
            raise ValueError()
        # Accessing port also validates malformed and out-of-range ports.
        if parsed.port == 0 or parsed.netloc.endswith(":"):
            raise ValueError()
        if ":" in hostname:
            if "%" in hostname:
                raise ValueError()
            ipaddress.IPv6Address(hostname)
        else:
            ascii_host = hostname.encode("idna").decode("ascii").rstrip(".")
            if len(ascii_host) > 253 or not all(
                re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?", label)
                for label in ascii_host.split(".")
            ):
                raise ValueError()
            # Browsers parse numeric final labels as IPv4, not DNS names.
            final_label = ascii_host.split(".")[-1]
            if final_label.isdigit() or re.fullmatch(r"0[xX][0-9a-fA-F]+", final_label):
                ipaddress.IPv4Address(ascii_host)
    except (ValueError, UnicodeError):
        # Never echo a potentially secret or malicious value into container logs.
        raise ValueError(f"{name} must be an absolute HTTP(S) URL without credentials, query, or fragment") from None
    return value.rstrip("/") if api else value


def brand_text(value, name, max_length):
    if value is None:
        return None
    cleaned = value.strip()
    if not cleaned:
        return None
    if len(cleaned) > max_length or any(ord(character) < 32 or ord(character) == 127 for character in cleaned):
        raise ValueError(f"{name} must be plain text of at most {max_length} characters")
    return cleaned


def brand_color(value, name):
    if value is None:
        return None
    cleaned = value.strip()
    if not cleaned:
        return None
    if not HEX_COLOR_RE.fullmatch(cleaned):
        raise ValueError(f"{name} must be a 6-digit hex color")
    return cleaned


def brand_asset_url(value, name):
    if value is None:
        return None
    cleaned = value.strip()
    if not cleaned:
        return None
    if cleaned.startswith("/"):
        if (
            cleaned.startswith("//")
            or len(cleaned) > 2048
            or any(character.isspace() or ord(character) < 32 or ord(character) == 127 for character in cleaned)
            or "\\" in cleaned
            or "?" in cleaned
            or "#" in cleaned
            or ".." in cleaned.split("/")
        ):
            raise ValueError(f"{name} must be an absolute HTTP(S) URL or safe root-relative path")
        return cleaned
    return public_url(cleaned, name)


def detect_mounted_assets(assets_dir):
    if not assets_dir:
        return {}
    directory = Path(assets_dir)
    if not directory.is_dir():
        return {}
    mounted = {}
    for filename in BRAND_ASSET_ALLOWLIST:
        candidate = directory / filename
        if candidate.is_file():
            mounted[filename] = candidate
    return mounted


def build_branding(environment, assets_dir=None):
    branding = {}
    name = brand_text(environment.get("FLOW_LIKE_WEB_BRAND_NAME"), "FLOW_LIKE_WEB_BRAND_NAME", 120)
    title = brand_text(environment.get("FLOW_LIKE_WEB_BRAND_TITLE"), "FLOW_LIKE_WEB_BRAND_TITLE", 200)
    description = brand_text(
        environment.get("FLOW_LIKE_WEB_BRAND_DESCRIPTION"), "FLOW_LIKE_WEB_BRAND_DESCRIPTION", 500
    )
    site_url = public_url(
        environment.get("FLOW_LIKE_WEB_BRAND_SITE_URL"), "FLOW_LIKE_WEB_BRAND_SITE_URL", api=True
    )
    logo_url = brand_asset_url(
        environment.get("FLOW_LIKE_WEB_BRAND_LOGO_URL"), "FLOW_LIKE_WEB_BRAND_LOGO_URL"
    )
    logo_light_url = brand_asset_url(
        environment.get("FLOW_LIKE_WEB_BRAND_LOGO_LIGHT_URL"), "FLOW_LIKE_WEB_BRAND_LOGO_LIGHT_URL"
    )
    favicon_url = brand_asset_url(
        environment.get("FLOW_LIKE_WEB_BRAND_FAVICON_URL"), "FLOW_LIKE_WEB_BRAND_FAVICON_URL"
    )
    og_image_url = brand_asset_url(
        environment.get("FLOW_LIKE_WEB_BRAND_OG_IMAGE_URL"), "FLOW_LIKE_WEB_BRAND_OG_IMAGE_URL"
    )
    theme_color = brand_color(
        environment.get("FLOW_LIKE_WEB_BRAND_THEME_COLOR"), "FLOW_LIKE_WEB_BRAND_THEME_COLOR"
    )

    effective_assets_dir = environment.get("FLOW_LIKE_WEB_BRAND_ASSETS_DIR") or assets_dir
    mounted = detect_mounted_assets(effective_assets_dir)

    if logo_url is None:
        if "app-logo.webp" in mounted:
            logo_url = "/app-logo.webp"
        elif "app-logo.png" in mounted:
            logo_url = "/app-logo.png"
    if logo_light_url is None and "app-logo-light.webp" in mounted:
        logo_light_url = "/app-logo-light.webp"
    if favicon_url is None:
        if "favicon.svg" in mounted:
            favicon_url = "/favicon.svg"
        elif "favicon-32x32.png" in mounted:
            favicon_url = "/favicon-32x32.png"
        elif "favicon-16x16.png" in mounted:
            favicon_url = "/favicon-16x16.png"
    if og_image_url is None and "og.png" in mounted:
        og_image_url = "/og.png"

    if name is not None:
        branding["name"] = name
        if title is None:
            title = name
    if title is not None:
        branding["title"] = title
    if description is not None:
        branding["description"] = description
    if site_url is not None:
        branding["siteUrl"] = site_url
    if logo_url is not None:
        branding["logoUrl"] = logo_url
    if logo_light_url is not None:
        branding["logoLightUrl"] = logo_light_url
    if favicon_url is not None:
        branding["faviconUrl"] = favicon_url
    if og_image_url is not None:
        branding["ogImageUrl"] = og_image_url
    if theme_color is not None:
        branding["themeColor"] = theme_color

    return branding, mounted


def build_config(environment, assets_dir=None):
    config = {
        "version": 1,
        "apiUrl": public_url(environment.get("FLOW_LIKE_WEB_API_URL"), "FLOW_LIKE_WEB_API_URL", required=True, api=True),
    }
    for key, name in (
        ("redirectUrl", "FLOW_LIKE_WEB_REDIRECT_URL"),
        ("logoutUrl", "FLOW_LIKE_WEB_LOGOUT_URL"),
    ):
        value = public_url(environment.get(name), name)
        if value is not None:
            config[key] = value
    branding, _mounted = build_branding(environment, assets_dir=assets_dir)
    if branding:
        config["branding"] = branding
    return config


def render_script(config):
    # Safe even if a proxy later embeds this script in HTML. ensure_ascii also
    # escapes U+2028/U+2029; JSON handles quotes and backslashes without shell eval.
    payload = json.dumps(config, ensure_ascii=True, separators=(",", ":"))
    for character, escaped in (("<", "\\u003c"), (">", "\\u003e"), ("&", "\\u0026")):
        payload = payload.replace(character, escaped)
    return f"window.__FLOW_LIKE_PUBLIC_CONFIG__=Object.freeze({payload});\n"


def render_hosted_proxy(config, resolv_conf=Path("/etc/resolv.conf"), hosted_api_url=None):
    parsed = urlsplit(hosted_api_url or config["apiUrl"])
    hostname = parsed.hostname.encode("idna").decode("ascii")
    authority = f"[{hostname}]" if ":" in hostname else hostname
    if parsed.port is not None:
        authority += f":{parsed.port}"
    # Percent-encode configuration syntax, including nginx's variable marker.
    prefix = quote(parsed.path.rstrip("/"), safe="/%")
    destination = f"{parsed.scheme}://{authority}{prefix}/frontend/document"
    lines = []
    try:
        ipaddress.ip_address(hostname)
    except ValueError:
        resolvers = []
        for line in resolv_conf.read_text().splitlines():
            fields = line.split()
            if len(fields) < 2 or fields[0] != "nameserver":
                continue
            try:
                address = ipaddress.ip_address(fields[1])
            except ValueError:
                continue
            if "%" in str(address):
                continue
            resolvers.append(f"[{address}]" if address.version == 6 else str(address))
        if not resolvers:
            raise ValueError("Hosted page proxy requires a DNS server in resolv.conf")
        lines.extend([
            f"resolver {' '.join(resolvers)} valid=30s;",
            "resolver_timeout 3s;",
        ])
    lines.append(f'proxy_pass "{destination}$flowlike_hosted_document";')
    if parsed.scheme == "https":
        lines.extend([
            "proxy_ssl_server_name on;",
            f'proxy_ssl_name "{hostname}";',
            "proxy_ssl_verify on;",
            "proxy_ssl_trusted_certificate /etc/ssl/certs/ca-certificates.crt;",
        ])
    return "\n".join(lines) + "\n"


def _html_attribute(tag, name):
    for match in ATTR_RE.finditer(tag):
        if match.group(1).lower() == name.lower():
            return match.group(2) if match.group(2) is not None else (
                match.group(3) if match.group(3) is not None else match.group(4)
            )
    return None


def rewrite_branded_html(document, branding):
    if not branding:
        return document
    title = branding.get("title")
    name = branding.get("name")
    description = branding.get("description")
    site_url = branding.get("siteUrl")
    og_image = branding.get("ogImageUrl")
    favicon = branding.get("faviconUrl")
    theme_color = branding.get("themeColor")

    out = []
    position = 0
    in_head = False
    replaced_icon = False

    for token in HEAD_TOKENS_RE.finditer(document):
        out.append(document[position:token.start()])
        tag = token.group(0)
        lower = tag.lower()
        if lower.startswith("<head"):
            in_head = True
            out.append(tag)
        elif lower.startswith("</head") and in_head:
            in_head = False
            out.append(tag)
        elif not in_head:
            out.append(tag)
        elif lower.startswith("<title") and title is not None:
            out.append(f"<title>{html.escape(title, quote=True)}</title>")
        elif lower.startswith("<meta"):
            meta_name = (_html_attribute(tag, "name") or "").lower()
            meta_prop = (_html_attribute(tag, "property") or "").lower()
            if meta_name == "description" and description is not None:
                out.append(f'<meta name="description" content="{html.escape(description, quote=True)}"/>')
            elif meta_name == "twitter:title" and title is not None:
                out.append(f'<meta name="twitter:title" content="{html.escape(title, quote=True)}"/>')
            elif meta_name == "twitter:description" and description is not None:
                out.append(f'<meta name="twitter:description" content="{html.escape(description, quote=True)}"/>')
            elif meta_name == "twitter:image" and og_image is not None:
                out.append(f'<meta name="twitter:image" content="{html.escape(og_image, quote=True)}"/>')
            elif meta_name == "theme-color" and theme_color is not None:
                out.append(f'<meta name="theme-color" content="{html.escape(theme_color, quote=True)}"/>')
            elif meta_prop == "og:site_name" and name is not None:
                out.append(f'<meta property="og:site_name" content="{html.escape(name, quote=True)}"/>')
            elif meta_prop == "og:title" and title is not None:
                out.append(f'<meta property="og:title" content="{html.escape(title, quote=True)}"/>')
            elif meta_prop == "og:description" and description is not None:
                out.append(f'<meta property="og:description" content="{html.escape(description, quote=True)}"/>')
            elif meta_prop == "og:image" and og_image is not None:
                out.append(f'<meta property="og:image" content="{html.escape(og_image, quote=True)}"/>')
            elif meta_prop == "og:url" and site_url is not None:
                out.append(f'<meta property="og:url" content="{html.escape(site_url, quote=True)}"/>')
            else:
                out.append(tag)
        elif lower.startswith("<link"):
            rel_parts = {part.lower() for part in (_html_attribute(tag, "rel") or "").split()}
            if "canonical" in rel_parts and site_url is not None:
                out.append(f'<link rel="canonical" href="{html.escape(site_url, quote=True)}"/>')
            elif ("icon" in rel_parts or "apple-touch-icon" in rel_parts) and favicon is not None:
                if not replaced_icon:
                    replaced_icon = True
                    out.append(f'<link rel="icon" href="{html.escape(favicon, quote=True)}"/>')
            else:
                out.append(tag)
        else:
            out.append(tag)
        position = token.end()

    out.append(document[position:])
    return "".join(out)


def rewrite_manifest(manifest_path, branding, mounted):
    if not manifest_path.is_file():
        return None
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(data, dict):
        return None
    if "title" in branding or "name" in branding:
        data["name"] = branding.get("title") or branding["name"]
    if "name" in branding:
        data["short_name"] = branding["name"]
    if "description" in branding:
        data["description"] = branding["description"]
    if "themeColor" in branding:
        data["theme_color"] = branding["themeColor"]
    if "faviconUrl" in branding and "android-chrome-192x192.png" not in mounted and "android-chrome-512x512.png" not in mounted:
        data["icons"] = [{"src": branding["faviconUrl"], "sizes": "any"}]
    return json.dumps(data, ensure_ascii=True, separators=(",", ":"))


def _populate_branded_dir(src_dir, dst_dir, branding, *, is_root=False):
    dst_dir.mkdir(parents=True, exist_ok=True)
    for entry in src_dir.iterdir():
        target = dst_dir / entry.name
        if entry.is_dir():
            # Only recurse into directories that might contain HTML pages.
            if any(entry.rglob("*.html")):
                _populate_branded_dir(entry, target, branding, is_root=False)
            else:
                target.symlink_to(entry)
        elif entry.suffix.lower() == ".html":
            # Keep /a.html unbranded so hosted apps preserve their own metadata shell.
            if is_root and entry.name == "a.html":
                target.symlink_to(entry)
            else:
                rewritten = rewrite_branded_html(entry.read_text(encoding="utf-8"), branding)
                target.write_text(rewritten, encoding="utf-8")
                target.chmod(0o644)
        elif is_root and entry.name == "site.webmanifest":
            target.symlink_to(entry)
        else:
            target.symlink_to(entry)


def write_branded_html_root(html_src, html_root, branding, mounted):
    if not html_src.is_dir():
        return str(html_src)
    if not branding and not mounted:
        return str(html_src)
    staging = html_root.parent / f".{html_root.name}-staging-{os.getpid()}"
    if staging.exists():
        shutil.rmtree(staging)
    try:
        _populate_branded_dir(html_src, staging, branding, is_root=True)
        for filename, asset_path in mounted.items():
            destination = staging / filename
            if destination.exists() or destination.is_symlink():
                destination.unlink()
            destination.symlink_to(asset_path)
        manifest_json = rewrite_manifest(html_src / "site.webmanifest", branding, mounted)
        if manifest_json is not None:
            manifest_dst = staging / "site.webmanifest"
            if manifest_dst.exists() or manifest_dst.is_symlink():
                manifest_dst.unlink()
            manifest_dst.write_text(manifest_json, encoding="utf-8")
            manifest_dst.chmod(0o644)
        if html_root.exists():
            shutil.rmtree(html_root)
        staging.replace(html_root)
    finally:
        if staging.exists():
            shutil.rmtree(staging, ignore_errors=True)
    return str(html_root)


def write_public_file(output, content):
    output.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=output.parent, prefix=".runtime-config-", delete=False) as stream:
            temporary = Path(stream.name)
            stream.write(content)
        temporary.chmod(0o644)
        temporary.replace(output)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def write_config(
    output,
    environment,
    nginx_output=None,
    resolv_conf=Path("/etc/resolv.conf"),
    *,
    root_conf=None,
    html_src=None,
    html_root=None,
    assets_dir=None,
):
    config = build_config(environment, assets_dir=assets_dir)
    branding, mounted = build_branding(environment, assets_dir=assets_dir)
    script = render_script(config)
    hosted_api_url = public_url(environment.get("FLOW_LIKE_WEB_HOSTED_API_URL"), "FLOW_LIKE_WEB_HOSTED_API_URL", api=True)
    proxy = render_hosted_proxy(config, resolv_conf, hosted_api_url) if nginx_output is not None else None
    effective_root = None
    if root_conf is not None and html_src is not None and html_root is not None:
        effective_root = write_branded_html_root(html_src, html_root, branding, mounted)
    write_public_file(output, script)
    if nginx_output is not None:
        write_public_file(nginx_output, proxy)
    if root_conf is not None and effective_root is not None:
        write_public_file(root_conf, f'root "{effective_root}";\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("/tmp/flow-like-web/runtime-config.js"))
    parser.add_argument("--nginx-output", type=Path)
    parser.add_argument("--root-conf", type=Path)
    parser.add_argument("--html-src", type=Path, default=Path("/usr/share/nginx/html"))
    parser.add_argument("--html-root", type=Path, default=Path("/tmp/flow-like-web/html-root"))
    parser.add_argument("--assets-dir", type=Path, default=Path("/etc/flow-like/branding"))
    arguments = parser.parse_args()
    try:
        write_config(
            arguments.output,
            os.environ,
            arguments.nginx_output,
            root_conf=arguments.root_conf,
            html_src=arguments.html_src,
            html_root=arguments.html_root,
            assets_dir=arguments.assets_dir,
        )
    except (ValueError, OSError) as error:
        print(f"Web runtime configuration failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
