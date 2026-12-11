"""micropip for the Flow-Like WASI sandboxes.

``await micropip.install("requests")`` (a plain ``micropip.install(...)`` works too) installs
wheels and their dependencies into a writable folder on ``sys.path``, like Pyodide's micropip.
The sandbox has no network of its own: every download is a request the host answers through
files in the mailbox folder, and the host fetches from the package indexes only. Each wheel is
checked against the sha256 its index lists. The WASI builds load pure-Python wheels only; a
WASIX host also takes its platform's native wheels.
"""

import builtins
import email.parser
import hashlib
import html.parser
import importlib
import importlib.metadata
import io
import json
import os
import re
import shutil
import sys
import time
import zipfile
from urllib.parse import unquote, urljoin, urlsplit

__all__ = ["install", "list", "uninstall"]
__version__ = "0.1.0+flow-like"

# For a runtime without `packaging` (the plain WASI build): installed first, checked by hash.
_PACKAGING_WHEEL = (
    "https://files.pythonhosted.org/packages/ba/7b/5504f91c9c2733f693d7759e50ede5d27119d4da7e5836c46d3b5ff81d56/packaging-26.4-py3-none-any.whl",
    "81383611a09c1bc0b08b76e0fd5829d7c6824c65b27a6aee339da133f4233ea2",
)
_ACCEPT = {"json": "application/vnd.pypi.simple.v1+json", "html": "text/html"}

_config = None
_allowlist = None


def _configure(config, allowlist=None):
    """Called by the sandbox bootstrap: where to install, the mailbox, the indexes."""
    global _config, _allowlist
    _config = dict(config)
    _allowlist = None if allowlist is None else {_normalize(n) for n in allowlist}


def _settings():
    if _config is None:
        raise RuntimeError("micropip is not available in this sandbox")
    return _config


def _normalize(name):
    return re.sub(r"[-_.]+", "-", name).lower()


def _python_version():
    return ".".join(str(part) for part in sys.version_info[:3])


# ─── Downloads through the host ──────────────────────────────────────────────


def _fetch(url, accept=None, sha256=None):
    """(HTTP status, content type, body) of `url`, fetched by the host.

    With `sha256` the host refuses a body with another hash and may answer from its cache.
    """
    settings = _settings()
    box = settings["mailbox"]
    request_id = os.urandom(8).hex()
    request = os.path.join(box, "req", request_id)
    with open(request + ".tmp", "w", encoding="utf-8") as fh:
        json.dump({"url": url, "accept": accept, "sha256": sha256}, fh)
    os.rename(request + ".tmp", request + ".json")

    status_path = os.path.join(box, "res", request_id + ".json")
    body_path = os.path.join(box, "res", request_id + ".body")
    deadline = time.monotonic() + settings.get("timeout", 120)
    delay = 0.002
    while not os.path.exists(status_path):
        if time.monotonic() > deadline:
            raise TimeoutError(f"The package host did not answer for {url}")
        time.sleep(delay)
        delay = min(delay * 2, 0.05)
    with open(status_path, encoding="utf-8") as fh:
        status = json.load(fh)
    body = b""
    if os.path.exists(body_path):
        with open(body_path, "rb") as fh:
            body = fh.read()
        os.remove(body_path)
    os.remove(status_path)
    if status.get("error"):
        raise OSError(f"Downloading {url} failed: {status['error']}")
    return status.get("status", 0), status.get("content_type") or "", body


def _download(url, sha256):
    if not sha256:
        raise ValueError(f"The index lists no sha256 for {url}; it is not installed")
    status, _, body = _fetch(url, sha256=sha256.lower())
    if status != 200:
        raise OSError(f"Downloading {url} failed: HTTP {status}")
    actual = hashlib.sha256(body).hexdigest()
    if actual != sha256.lower():
        raise ValueError(f"{url} has sha256 {actual}, but its index lists {sha256}")
    return body


# ─── packaging ───────────────────────────────────────────────────────────────


def _packaging():
    try:
        import packaging.markers
        import packaging.requirements
        import packaging.specifiers
        import packaging.tags
        import packaging.utils
        import packaging.version
    except ImportError:
        url, sha256 = _PACKAGING_WHEEL
        _install_wheel(_download(url, sha256))
        import packaging.markers
        import packaging.requirements
        import packaging.specifiers
        import packaging.tags
        import packaging.utils
        import packaging.version
    return packaging


def _tag_ranks():
    """Every wheel tag this interpreter loads, lower rank preferred."""
    pk = _packaging()
    system = [tag for tag in pk.tags.sys_tags()]
    ordered = []
    for platform in _settings().get("platforms") or []:
        ordered.extend(
            pk.tags.Tag(tag.interpreter, tag.abi, platform)
            for tag in system
            if tag.platform != "any"
        )
    ordered.extend(tag for tag in system if tag.platform == "any")
    ranks = {}
    for rank, tag in enumerate(ordered):
        ranks.setdefault(tag, rank)
    return ranks


# ─── Indexes ─────────────────────────────────────────────────────────────────


class _Links(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.links = []

    def handle_starttag(self, tag, attrs):
        if tag == "a":
            found = dict(attrs)
            if found.get("href"):
                self.links.append(found)


def _index_files(index, name):
    """The files `index` lists for project `name` (PEP 691 JSON or PEP 503 HTML)."""
    page = index["url"].rstrip("/") + "/" + name + "/"
    kind = index.get("format", "json")
    status, _, body = _fetch(page, _ACCEPT[kind])
    if status == 404:
        return []
    if status != 200:
        raise OSError(f"{page} answered HTTP {status}")
    files = []
    if kind == "html":
        parser = _Links()
        parser.feed(body.decode("utf-8", "replace"))
        for attrs in parser.links:
            target, _, fragment = urljoin(page, attrs["href"]).partition("#")
            files.append(
                {
                    "filename": unquote(urlsplit(target).path.rsplit("/", 1)[-1]),
                    "url": target,
                    "sha256": fragment[7:] if fragment.startswith("sha256=") else None,
                    "requires_python": attrs.get("data-requires-python"),
                    "yanked": "data-yanked" in attrs,
                }
            )
    else:
        for entry in json.loads(body).get("files", []):
            files.append(
                {
                    "filename": entry["filename"],
                    "url": urljoin(page, entry["url"]),
                    "sha256": (entry.get("hashes") or {}).get("sha256"),
                    "requires_python": entry.get("requires-python"),
                    "yanked": bool(entry.get("yanked")),
                }
            )
    return files


def _best_wheel(name, specifier, pre):
    """(version, file) of the newest wheel that loads here and matches, else an error."""
    pk = _packaging()
    ranks = _tag_ranks()
    python = _python_version()
    listed = False
    found = []
    for index in _settings()["indexes"]:
        for entry in _index_files(index, name):
            listed = True
            if not entry["filename"].endswith(".whl") or entry["yanked"]:
                continue
            try:
                _, version, _, tags = pk.utils.parse_wheel_filename(entry["filename"])
            except (pk.utils.InvalidWheelFilename, pk.version.InvalidVersion):
                continue
            usable = [ranks[tag] for tag in tags if tag in ranks]
            if not usable:
                continue
            requires = entry["requires_python"]
            if requires:
                try:
                    if not pk.specifiers.SpecifierSet(requires).contains(
                        python, prereleases=True
                    ):
                        continue
                except pk.specifiers.InvalidSpecifier:
                    pass
            found.append((version, -min(usable), entry))
    if not found:
        if not listed:
            raise ValueError(f"Can't find '{name}' in the package index")
        if _settings().get("platforms"):
            raise ValueError(
                f"Can't find a wheel for '{name}' that runs on this WASIX Python {python}"
            )
        raise ValueError(
            f"Can't find a pure Python 3 wheel for '{name}': this WASI Python {python} can "
            "only add pure-Python packages (micropip.list() shows what is bundled)"
        )
    versions = {version for version, _, _ in found}
    allowed = set(specifier.filter(versions, prereleases=True if pre else None))
    matching = [candidate for candidate in found if candidate[0] in allowed]
    if not matching:
        newest = max(versions)
        raise ValueError(
            f"No wheel of '{name}' matches '{specifier}' here (newest usable: {newest})"
        )
    version, _, entry = max(matching, key=lambda candidate: (candidate[0], candidate[1]))
    return version, entry


# ─── Installing ──────────────────────────────────────────────────────────────


def _member_target(name, data_prefix):
    """Where a wheel member goes under the site folder; None to leave it out."""
    if name.startswith(data_prefix):
        kind, _, rest = name[len(data_prefix) :].partition("/")
        if kind not in ("purelib", "platlib"):
            return None
        name = rest
    parts = name.split("/")
    if (
        not name
        or name.startswith("/")
        or "\\" in name
        or ":" in parts[0]
        or any(part in ("", ".", "..") for part in parts)
    ):
        raise ValueError(f"The wheel holds the unsafe path {name!r}")
    return parts


def _install_wheel(data):
    """Unpacks a wheel into the site folder; returns its METADATA text."""
    site = _settings()["site"]
    with zipfile.ZipFile(io.BytesIO(data)) as wheel:
        names = wheel.namelist()
        dist_info = next(
            (
                n.split("/")[0]
                for n in names
                if n.count("/") == 1
                and n.split("/")[0].endswith(".dist-info")
                and n.endswith("/METADATA")
            ),
            None,
        )
        if dist_info is None:
            raise ValueError("The wheel has no .dist-info/METADATA")
        _remove_from_site(dist_info[: -len(".dist-info")].rsplit("-", 1)[0])
        data_prefix = dist_info[: -len(".dist-info")] + ".data/"
        for info in wheel.infolist():
            if info.is_dir():
                continue
            parts = _member_target(info.filename, data_prefix)
            if parts is None:
                continue
            target = os.path.join(site, *parts)
            os.makedirs(os.path.dirname(target), exist_ok=True)
            with wheel.open(info) as source, open(target, "wb") as sink:
                shutil.copyfileobj(source, sink)
        metadata = wheel.read(f"{dist_info}/METADATA").decode("utf-8", "replace")
    with open(os.path.join(site, dist_info, "INSTALLER"), "w", encoding="utf-8") as fh:
        fh.write("micropip\n")
    importlib.invalidate_caches()
    return metadata


def _site_dists(site):
    if not os.path.isdir(site):
        return []
    return [entry for entry in os.listdir(site) if entry.endswith(".dist-info")]


def _remove_from_site(name):
    """Removes what an earlier install of `name` put into the site folder."""
    site = _settings()["site"]
    key = _normalize(name)
    for entry in _site_dists(site):
        if _normalize(entry[: -len(".dist-info")].rsplit("-", 1)[0]) != key:
            continue
        record = os.path.join(site, entry, "RECORD")
        if os.path.exists(record):
            with open(record, encoding="utf-8") as fh:
                for line in fh:
                    relative = line.split(",", 1)[0]
                    if not relative or relative.startswith("/") or ".." in relative.split("/"):
                        continue
                    path = os.path.join(site, *relative.split("/"))
                    if os.path.isfile(path):
                        os.remove(path)
        shutil.rmtree(os.path.join(site, entry), ignore_errors=True)
    importlib.invalidate_caches()


def _installed_version(pk, name):
    try:
        return pk.version.Version(importlib.metadata.version(name))
    except (importlib.metadata.PackageNotFoundError, pk.version.InvalidVersion):
        return None


def _dependencies(pk, requires, extras):
    """The requirements in Requires-Dist lines that apply here, for the given extras."""
    wanted = []
    for line in requires or []:
        try:
            requirement = pk.requirements.Requirement(line)
        except pk.requirements.InvalidRequirement:
            continue
        marker = requirement.marker
        if marker is not None and not any(
            marker.evaluate({"extra": extra}) for extra in (extras or {""})
        ):
            continue
        wanted.append(requirement)
    return wanted


def _install_file(path):
    with open(path, "rb") as fh:
        metadata = _install_wheel(fh.read())
    return email.parser.Parser().parsestr(metadata)


def _install_now(
    requirements,
    keep_going=False,
    deps=True,
    pre=False,
    constraints=None,
    reinstall=False,
):
    """Installs `requirements` and their dependencies; returns [(name, version)] installed."""
    pk = _packaging()
    if isinstance(requirements, str):
        requirements = [requirements]
    limits = {}
    for line in constraints or []:
        constraint = pk.requirements.Requirement(line)
        limits[pk.utils.canonicalize_name(constraint.name)] = constraint.specifier

    installed = []
    errors = []
    queue = []
    for text in requirements:
        text = text.strip()
        if text.endswith(".whl") and os.path.isfile(text):
            metadata = _install_file(text)
            installed.append((metadata["Name"], metadata["Version"]))
            if deps:
                queue.extend(
                    (requirement, True)
                    for requirement in _dependencies(pk, metadata.get_all("Requires-Dist"), None)
                )
            continue
        try:
            requirement = pk.requirements.Requirement(text)
        except pk.requirements.InvalidRequirement as exc:
            raise ValueError(f"'{text}' is not a valid requirement: {exc}") from None
        if requirement.url:
            raise ValueError(
                f"'{text}' names a URL; only the package index is reachable, so give a name "
                "and version instead"
            )
        if requirement.marker is not None and not requirement.marker.evaluate():
            continue
        if _allowlist is not None and _normalize(requirement.name) not in _allowlist:
            raise PermissionError(
                f"Package '{requirement.name}' is not in the allowlist "
                f"({', '.join(sorted(_allowlist)) or 'empty'})"
            )
        queue.append((requirement, False))

    chosen = {}
    while queue:
        requirement, is_dependency = queue.pop(0)
        key = pk.utils.canonicalize_name(requirement.name)
        specifier = requirement.specifier & limits.get(key, pk.specifiers.SpecifierSet())
        try:
            if key in chosen:
                if not specifier.contains(chosen[key], prereleases=True):
                    raise ValueError(
                        f"'{requirement}' conflicts with {requirement.name} {chosen[key]}, "
                        "chosen for another requirement"
                    )
                continue
            have = _installed_version(pk, requirement.name)
            if (
                have is not None
                and specifier.contains(have, prereleases=True)
                and (is_dependency or not reinstall)
            ):
                chosen[key] = have
                if deps and requirement.extras:
                    queue.extend(
                        (dependency, True)
                        for dependency in _dependencies(
                            pk, importlib.metadata.requires(requirement.name), requirement.extras
                        )
                    )
                continue
            version, entry = _best_wheel(key, specifier, pre)
            metadata = email.parser.Parser().parsestr(
                _install_wheel(_download(entry["url"], entry["sha256"]))
            )
            chosen[key] = version
            installed.append((metadata["Name"] or requirement.name, str(version)))
            if deps:
                queue.extend(
                    (dependency, True)
                    for dependency in _dependencies(
                        pk, metadata.get_all("Requires-Dist"), requirement.extras
                    )
                )
        except (ValueError, OSError) as exc:
            if not keep_going:
                raise
            errors.append(str(exc))
    if errors:
        raise ValueError("Some packages could not be installed:\n" + "\n".join(errors))
    if installed:
        summary = ", ".join(f"{name}-{version}" for name, version in installed)
        print(f"micropip: installed {summary}", file=sys.stderr)
    return installed


class _Done:
    """What `install` returns: the work is done, so awaiting it only hands back None."""

    def __await__(self):
        return None
        yield


# ─── Public API (Pyodide's micropip) ─────────────────────────────────────────


def install(
    requirements,
    keep_going=False,
    deps=True,
    credentials=None,
    pre=False,
    index_urls=None,
    *,
    constraints=None,
    reinstall=False,
    verbose=None,
):
    """Installs packages from the package index, with their dependencies.

    Runs at once, so it works with and without ``await``. ``requirements`` is a requirement
    string (``"requests>=2"``, ``"pkg[extra]"``), a path to a ``.whl`` file, or a list of them.
    """
    if index_urls is not None:
        configured = {index["url"].rstrip("/") for index in _settings()["indexes"]}
        asked = [index_urls] if isinstance(index_urls, str) else index_urls
        if any(url.rstrip("/") not in configured for url in asked):
            raise ValueError(
                "Only these package indexes are reachable here: " + ", ".join(sorted(configured))
            )
    _install_now(
        requirements,
        keep_going=keep_going,
        deps=deps,
        pre=pre,
        constraints=constraints,
        reinstall=reinstall,
    )
    return _Done()


def list():  # noqa: A001 — the name Pyodide's micropip uses
    """{normalized name: {"name", "version", "source"}} for every importable distribution."""
    importlib.invalidate_caches()
    site = os.path.abspath(_settings()["site"])
    packages = {}
    for dist in importlib.metadata.distributions():
        name = dist.metadata["Name"]
        if not name:
            continue
        key = _normalize(name)
        if key in packages:
            continue
        location = os.path.abspath(str(dist.locate_file("")))
        packages[key] = {
            "name": name,
            "version": dist.version,
            "source": "micropip" if location.startswith(site) else "bundled",
        }
    return packages


def uninstall(packages, *, verbose=None):
    """Removes packages micropip installed in this run; bundled ones stay."""
    names = [packages] if isinstance(packages, str) else builtins.list(packages)
    for name in names:
        _remove_from_site(name)
