#!/usr/bin/env python3
"""Check or restore Guix fixed sources using the source kit's reviewed links."""

import argparse
import datetime
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import tarfile
import tempfile
from urllib import error, parse, request


notices = runpy.run_path(Path(__file__).with_name("linux-notices.py"))


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "Duplicate JSON key in source inventory")
    return result


def read(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def sources(plan, recipes, guix="guix"):
    """Read hashes and modes from the derivations, never from the link table."""
    inventory = read(plan)
    notices["check_plan"](inventory)
    script = Path(__file__).with_suffix(".scm")
    rows = subprocess.check_output([guix, "repl", "-q", "--", script, plan, recipes], text=True)
    fixed, bootstrap, expected = {}, {}, {}
    for line in rows.splitlines():
        drv, output, mode, digest = line.split("\t")
        require(drv not in fixed and drv not in bootstrap, f"Repeated derivation: {drv}")
        if mode == "bootstrap":
            bootstrap[drv] = output
        else:
            require(output not in expected and mode in ("tree", "file"), f"Invalid Guix output: {output}")
            fixed[drv] = output
            expected[output] = mode, digest
    require(fixed and fixed == inventory["fixed"] and bootstrap == inventory["bootstrap"],
            "Guix sources or bootstrap exclusions differ from recipes")
    return expected


def https(url):
    parts = parse.urlsplit(url)
    require(parts.scheme == "https" and parts.hostname and parts.username is None
            and not parts.fragment and not re.search(r"[\s\\]", url), f"Invalid source URL: {url}")


def check_links(expected, links):
    # The public copy of the source comes without this list.
    listed = Path(__file__).with_name("private-fonts.sha256")
    private = {line.split()[0] for line in listed.read_text().splitlines()} if listed.exists() else set()
    for output, link in links.items():
        notices["check_public"](output)
        url = parse.unquote(link["url"])
        notices["check_public"](url)
        require(link["sha256"] not in private and private.isdisjoint(re.findall("[a-f0-9]{64}", url.lower())),
                "Private font digest in source links")
    require(expected.keys() == links.keys(),
            f"Guix links differ from fixed outputs: {sorted(expected.keys() ^ links.keys())}")
    urls = {}
    for output, (mode, digest) in expected.items():
        link = links[output]
        require(link.keys() == {"url", "sha256", "format"}, f"Invalid source link: {output}")
        url, sha, method = link["url"], link["sha256"], link["format"]
        https(url)
        require(re.fullmatch("[0-9a-f]{64}", sha) and urls.setdefault(url, sha) == sha,
                f"Invalid or conflicting download digest: {url}")
        if mode == "file":
            require(method == "file" and sha == digest, f"Wrong flat source: {output}")
        else:
            require(method in ("tar-directory", "nar-lzip", "nar-zstd"),
                    f"Expected a recursive source: {output}")


class Redirect(request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        try:
            https(newurl)
        except ValueError as exc:
            raise error.HTTPError(req.full_url, code, str(exc), headers, fp) from exc
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def download(url, expected, file, *, algorithm="sha256", limit=1024**3):
    """Return evidence even for a failed request or an incomplete response."""
    digest = hashlib.new(algorithm)
    result = dict(url=url, algorithm=algorithm, expected=expected, httpStatus=None,
                  contentLength=None, size=0)

    def record(block):
        result["size"] += len(block)
        digest.update(block)
        require(result["size"] <= limit, "Source exceeds download limit")

    try:
        https(url)
        opener = request.build_opener(request.ProxyHandler({}), Redirect())
        req = request.Request(url, headers={"Accept-Encoding": "identity"})
        try:
            response = opener.open(req)
        except error.HTTPError as exc:
            response = exc
        with response:
            result.update(httpStatus=response.status, contentLength=response.headers.get("Content-Length"),
                          host=parse.urlsplit(response.geturl()).hostname)
            if response.status != 200:
                result["error"] = f"HTTP {response.status}: {response.reason}"
            elif response.headers.get("Content-Encoding", "identity") != "identity":
                result["error"] = "Unexpected content encoding"
            while True:
                try:
                    block = response.read(min(256 * 1024, limit + 1 - result["size"]))
                except http.client.IncompleteRead as exc:
                    record(exc.partial)
                    raise
                if not block:
                    break
                record(block)
                if "error" not in result:
                    file.write(block)
            length = result["contentLength"]
            if length is not None and int(length) != result["size"]:
                result.setdefault("error", "Content-Length mismatch")
            if digest.hexdigest() != expected:
                result.setdefault("error", f"{algorithm} mismatch")
    except (OSError, ValueError, http.client.HTTPException) as exc:
        result["error"] = f"{type(exc).__name__}: {exc}"
    result.update(actual=digest.hexdigest(), checked=datetime.datetime.now(datetime.timezone.utc).isoformat())
    return result


def unpack(archive, method, digest):
    """Reproduce the Guix tree, including symlinks, executable bits and empty directories."""
    tree = archive.parent / "tree"
    if method == "tar-directory":
        tree.mkdir()
        with tarfile.open(archive, "r|gz") as tar:
            tar.extractall(tree, filter="data")
        tree, = tree.iterdir()
    else:
        commands = {"nar-lzip": ["xz", "-dc", "--format=lzip"], "nar-zstd": ["zstd", "-dcq"]}
        with tempfile.TemporaryFile(dir=archive.parent) as nar:
            subprocess.run([*commands[method], archive], stdout=nar, check=True)
            nar.seek(0)
            require(hashlib.file_digest(nar, "sha256").hexdigest() == digest, "Wrong source NAR")
            nar.seek(0)
            subprocess.run(["guix", "archive", f"--extract={tree}"], stdin=nar, check=True)
        require(tree.is_dir() and not tree.is_symlink(), "Expected a directory NAR")
        # Guix restores read-only directories. Moving a directory to a
        # different parent updates ".."; cleanup also needs write access.
        for directory, _, _ in os.walk(tree):
            Path(directory).chmod(0o755)
    require(tree.is_dir() and not tree.is_symlink(), "Expected a directory")
    actual = subprocess.check_output(["guix", "hash", "--serializer=nar", "-f", "hex", tree], text=True)
    require(actual.strip() == digest, "Wrong recursive Guix source hash")
    return tree


def fetch(output, expected, link, destination):
    with tempfile.TemporaryDirectory(dir=destination) as work:
        archive = Path(work) / "download"
        with archive.open("xb") as file:
            result = download(link["url"], link["sha256"], file)
        result["output"] = output
        if "error" not in result:
            mode, digest = expected
            try:
                source = archive if mode == "file" else unpack(archive, link["format"], digest)
                if destination is not None:
                    source.rename(destination / Path(output).name)
            except (OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as exc:
                result["error"] = str(exc)
        return result


def collect(expected, links, destination):
    failures = 0
    for output, spec in sorted(expected.items()):
        result = fetch(output, spec, links[output], destination)
        print(json.dumps(result, sort_keys=True), flush=True)
        failures += "error" in result
    if failures:
        raise SystemExit(f"{failures} Guix source checks failed")


def restore(plan, recipes, table, output=None):
    expected = sources(plan, recipes)
    links = read(table)
    check_links(expected, links)
    if output is None:
        collect(expected, links, None)
        return
    require(not output.exists() and not output.is_symlink(), "Use a new Guix source directory")
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        staging = Path(tmp)
        collect(expected, links, staging)
        staging.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path, help="guix.json")
    parser.add_argument("recipes", type=Path, help="directory containing the Guix recipe inputs")
    parser.add_argument("links", type=Path, help="reviewed Guix download table")
    parser.add_argument("--restore", type=Path, help="keep verified inputs in this new directory")
    args = parser.parse_args()
    restore(args.plan, args.recipes, args.links, args.restore)
