"""Pinned source notices shared by collection and release verification."""
import hashlib
import json
import re
from pathlib import Path
from typing import NamedTuple


# The complete leading comment in futures-channel's src/mpsc/queue.rs,
# including the views paragraph and final newline.
QUEUE_NOTICE = "9e752188d388918985f0d152d553c7d237d858a9dc2e51b97cb1b20e6c15ec7a"


# Archive and additional notice SHA-256s. The package license alone does
# not describe the code and documentation adapted from other projects.
ADAPTATIONS = {
    "cargo/sha2-0.11.3.crate": (
        "820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c",
        "c2c564acfe6e2aa3d9f72e086490bf791a135ad8ddb872f56c4cbe149f22f604"),
    "cargo/tower-0.5.3.crate": (
        "ebe5ef63511595f1344e2d5cfa636d973292adc0eec1f0ad45fae9f0851ab1d4",
        "dfbe26c7268063545aff09dc1836158a2cc85bf7cc76b5b8cde2766479545a82"),
    "cargo/zlib-rs-0.6.9.crate": (
        "aa76918995d776d9dd34d371030be228d021137449771493d56e29f77e4148ac",
        "6c5ed6c32a8aad01cf98b221abf469e36f88ddc57d43e255e9bd8e7ade656539"),
}


def adaptations(key, digest):
    archive, credit = ADAPTATIONS[key]
    require(digest == archive, f"Review changed Cargo source: {key}")
    return {"ATTRIBUTION.txt": credit, "adaptations/LICENSE-APACHE":
            "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"}


class PubNotice(NamedTuple):
    archive: str
    credit: str
    members: dict


# The BSD notices at the roots of these packages do not cover all the data
# and documentation in the source archives.
PUB = {
    "pub/characters-1.4.1.tar.gz": PubNotice(
        "faf38497bda5ead2a8c7615f4f7939df04333478bf32e4173fcb06d428b5716b",
        """Keep the Unicode License v3 with the Unicode data and derived tables.

The following credits apply to the test samples, not to the Dart code.
Korean Wikipedia contributors, 한글 (Hangul), converted to Unicode NFD:
https://ko.wikipedia.org/wiki/%ED%95%9C%EA%B8%80
Retain the end credit to Daum Communications (now Kakao) and the Global
World Encyclopedia in the original and converted texts.
English Wiktionary contributors, Appendix:English words with diacritics:
https://en.wiktionary.org/wiki/Appendix:English_words_with_diacritics
The package identifies these samples as CC BY-SA 3.0:
https://creativecommons.org/licenses/by-sa/3.0/
Keep these credits with the Wikimedia samples in characters 1.4.1.
Identify the separate Genesis sample as King James Bible text.
""",
        {"third_party/Unicode_Consortium/UNICODE_LICENSE.txt":
             "f5062c9a188d81dfe66b56db4182dcf9e4b17c0d9b0d311a8e20b3a1b075c443",
         "third_party/Wikipedia/License CC BY-SA 3.0.txt":
             "b200d4db21b09e5b006f201c6e1069ce70134c1f21e05b8e975b44fd53612ba6"}),
    "pub/web-1.1.1.tar.gz": PubNotice(
        "868d88a33d8a87b18ffc05f9f030ba328ffefba92d6c127917a2ba740f9cfe4a",
        """API documentation adapted for generated Dart bindings from MDN Web Docs
by Mozilla Contributors, CC BY-SA 2.5. Retain the specific article titles
and links in the comments. This credit applies to the documentation.
https://developer.mozilla.org/en-US/docs/Web
https://creativecommons.org/licenses/by-sa/2.5/
""", {}),
}


def check_pub_notices(notices, registry):
    for key, spec in PUB.items():
        if key not in registry:
            continue
        require(registry[key]["sha256"] == spec.archive, f"Changed pub archive: {key}")
        credit = hashlib.sha256(spec.credit.encode()).hexdigest()
        for name, digest in {"ATTRIBUTION.txt": credit, **spec.members}.items():
            require(notices.get(f"notices/{key}/{name}") == digest,
                    f"Missing or wrong pub notice: {key}/{name}")


CREDITS = """This product includes software developed by the University of California, Berkeley.
See the libtiff notices for the LZW codec and the full Regents, Leffler and SGI terms.

This software is based in part on the work of the FreeType Team.
Portions of this software are copyright © 2024 The FreeType Project (www.freetype.org). All rights reserved.
We use the FreeType License for the FreeType 2.13.3 engine.

libmpg123
Copyright (c) 1995-2020 by Michael Hipp and others,
free software under the terms of the LGPL v2.1

Lalia includes the LAME MP3 encoder (libmp3lame), www.mp3dev.org.
See also https://lame.sourceforge.net/.

this software is based in part on the work of the Independent JPEG Group
See the librsvg supplement for the image crate's Rust translation.

LLVM uses a modified version of Henry Spencer's regular expression software
from OpenBSD, with contributions from the University of California, and a
modified version of Unicode, Inc.'s UTF conversion software. See the LLVM
notices for COPYRIGHT.regex and the ConvertUTF copyright and permission notices.

Mesa 26.2.6 was modified for Lalia on 2026-12-14. We removed the AMD VPE
video post-processor from RadeonSI and disabled the Vulkan debugging overlay.
The Cache.List test checks for permission to watch files in the build
sandbox. See tool/mesa-no-vpe.patch, tool/mesa-cache-list.patch and
tool/linux-runtime.scm in lalia.tar.gz.

On 2026-12-14 Lalia extended the Guix relocation launchers to preserve
host CA certificates. See tool/linux-pack.scm and tool/linux-trust.h in
lalia.tar.gz. The Guix code remains under GPLv3 or later and Lalia's
extension under AGPLv3 or later, combined under section 13 of each license.

We distribute the static PRoot executable under GPLv3, using PRoot's
GPL-2.0-or-later grant. It includes talloc and lib/replace, originally
LGPL-3.0-or-later. Under GPLv3 section 7 we remove the additional LGPL
permissions for their copies in this executable only. See guix/relocation/COPYING
for GPLv3 and the proot-static notices for the original grants and credits.

To relink the static Guix launchers, Bash or PRoot with modified glibc
(LGPL 2.1 section 6(a)), use the source companion. Follow guix.json to
each executable's recipes and rebuild the matching libc.a and startup
objects. For PRoot you can also rebuild libtalloc.a from talloc and
lib/replace. Use recipes/ and restore the sources from guix-links.json
and the pinned channel from upstream.json. The binary download omits
the static archives.
See “Relinking static executables” in materials/BUILD.md for the commands.

The util-linux libraries libmount, libblkid, libfdisk and libsmartcols include
ul_default_shell (lib/default_shell.c), licensed under GPL-2.0-or-later.
We use the GPLv3 option for this helper. See the util-linux notices for the
GPL and the libraries' own terms."""


class Text(NamedTuple):
    digest: str
    ranges: tuple[slice, ...]


class Supplement(NamedTuple):
    label: str
    review: str
    pin: bytes
    sources: dict
    archives: dict
    checkouts: dict
    supplied: dict
    crates: dict

    def notices(self):
        for name, data in self.supplied.items():
            yield Path("supplement") / name, hashlib.sha256(data).hexdigest()
        for entries in (*self.archives.values(), *self.checkouts.values()):
            for name, text in entries.items():
                path = Path(name)
                yield Path("upstream") / path.parent / f"LICENSE.{path.name}.txt", text.digest


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def channel():
    """Original channel path, notice path and optional local-file store input."""
    pin = Path(__file__).with_name("notice-supplements") / "guix-channel.sha256"
    for line in pin.read_text().splitlines():
        digest, name, *local = line.split()
        require(re.fullmatch("[0-9a-f]{64}", digest) and len(local) <= 1,
                f"Invalid channel source pin: {line}")
        notice = name.removeprefix("gnu/packages/aux-files/")
        yield digest, name, notice, local[0] if local else None


def channel_commit():
    commit, = re.findall(r'\(commit "([a-f0-9]{40})"\)', Path("channels.scm").read_text())
    return commit


def parse(path):
    pin = path.read_bytes()
    heading, body = pin.decode().strip().split("\n", 1)
    label, review = heading.split(": ", 1)
    sources, archives, checkouts, supplied = {}, {}, {}, {}
    seen = set()
    for section in body.split("\n\n"):
        header, *lines = section.splitlines()
        if header == "supplied":
            # Separate grants for generated data and changes by Lalia.
            # These are not files in the package's upstream archive.
            require(lines and not supplied, f"Invalid supplied notices: {path}")
            for line in lines:
                digest, name = line.split()
                file = path.with_suffix("") / name
                require(Path(name).name == name and name not in supplied and file.is_file()
                        and not file.is_symlink(), f"Invalid supplied notice: {name}")
                data = file.read_bytes()
                require(data and hashlib.sha256(data).hexdigest() == digest,
                        f"Wrong supplied notice: {name}")
                supplied[name] = data
            continue
        kind, source = header.split()
        require(lines and re.fullmatch(r"[a-z0-9]{32}-[^/]+", source)
                and source not in archives and source not in checkouts, f"Invalid source: {header}")
        entries = {}
        if kind == "checkout":
            checkouts[source] = entries
        else:
            require(re.fullmatch("[0-9a-f]{64}", kind), f"Invalid archive digest: {header}")
            archives[source] = entries
            sources[source] = kind
        for line in lines:
            digest, member, *fields = line.split()
            name = Path(member)
            require(not name.is_absolute() and ".." not in name.parts and name.as_posix() == member
                    and name.name and member not in seen and re.fullmatch("[0-9a-f]{64}", digest),
                    f"Invalid notice: {line}")
            seen.add(member)
            ranges = []
            if fields:
                for span in fields.pop(0).split(","):
                    left, _, right = span.rpartition(":")
                    start, end = int(left or 0), int(right)
                    require((ranges[-1].stop if ranges else 0) <= start < end,
                            f"Invalid notice range: {line}")
                    ranges.append(slice(start, end))
            if kind == "checkout":
                require(not ranges or fields, f"Missing checkout digest: {line}")
                original = fields.pop(0) if ranges else digest
                require(re.fullmatch("[0-9a-f]{64}", original), f"Invalid checkout digest: {line}")
                sources[f"{source}/{member}"] = original
            require(not fields, f"Unexpected notice fields: {line}")
            entries[member] = Text(digest, tuple(ranges))
    require(sources, f"Missing upstream source: {path}")
    crates = {}
    if "RUST-SOURCES.json" in supplied:
        index = json.loads(supplied["RUST-SOURCES.json"])
        require(index["component"] == path.stem and index["packages"] and
                hashlib.sha256(supplied["RUST-NOTICES.txt"]).hexdigest() == index["noticeSHA256"],
                f"Wrong Rust notices: {path}")
        for package in index["packages"]:
            output, digest = package["fixedOutput"], package["crateSHA256"]
            name = Path(output).name
            require(output == f"/gnu/store/{name}" and name not in sources and
                    re.fullmatch("[0-9a-f]{64}", digest), f"Invalid Rust archive: {output}")
            sources[name] = digest
            crates[output] = (digest, package.get("repack", "-"))
    return Supplement(label, review, pin, sources, archives, checkouts, supplied, crates)


def pins():
    result = {pin.stem: parse(pin)
              for pin in sorted(Path(__file__).with_name("notice-supplements").glob("guix/*.sha256"))}
    require(result, "Missing Guix notice pins")
    return result


def check_public(name):
    # The private desktop staging tree is never an input to a Guix pack.
    # Don't repeat a private path or source URL in the release log.
    require(not re.search(r"private[-_ .]*fonts?|mb[-_ .]*type|triplicate|heliotrope|concourse",
                          str(name), re.I), "Private font input in Linux release")


def check_outputs(outputs):
    for key in outputs:
        check_public(key)
        package = re.sub(r"^[a-z0-9]{32}-", "", Path(key).name)
        require(not package.startswith("font-") or
                re.fullmatch(r"font-(dejavu|google-noto-emoji)-[0-9.]+", package),
                "Unexpected Linux font root")
        require(not re.match(r"[a-z0-9]{32}-(?:lib)?cups(?:[-.]|$)", Path(key).name, re.I),
                f"Unexpected CUPS output: {key}")


def check_plan(plan):
    check_outputs(plan["root"])
    for path in plan["input"]:
        check_public(path)
    for key in ("root", "fixed", "bootstrap"):
        for path in plan[key].values():
            check_public(path)


class CryptoFiles:
    """Only SQLCipher's provider and its licence may enter this output."""

    files = {"lib/libcrypto.so.3", "share/doc/openssl/LICENSE.txt"}

    def __init__(self):
        self.root = None
        self.seen = set()

    def visit(self, path, member):
        root = path.parts[2]
        if not re.fullmatch(r"[a-z0-9]{32}-crypto3-.*", root):
            return
        require(self.root in (None, root) and re.fullmatch(r"[a-z0-9]{32}-crypto3-3\.\d+\.\d+", root),
                f"Unexpected libcrypto output: {root}")
        self.root = root
        relative = "/".join(path.parts[3:])
        if member.isdir():
            require(relative in ("", "lib", "share", "share/doc", "share/doc/openssl"),
                    f"Unexpected libcrypto directory: {path}")
            return
        require(member.isfile() and member.size > 0 and relative in self.files and relative not in self.seen,
                f"Unexpected libcrypto file: {path}")
        self.seen.add(relative)

    def check(self, outputs):
        cipher = any(re.fullmatch(r"[a-z0-9]{32}-sqlcipher-.*", Path(key).name) for key in outputs)
        require(cipher == bool(self.root) and (not cipher or self.seen == self.files),
                "Expected SQLCipher with exactly libcrypto.so.3 and its licence")


def check_runtime(outputs, crypto):
    """Only the binary archive: the source plan also includes the Rust compiler."""
    check_outputs(outputs)
    crypto.check(outputs)
    for key in outputs:
        name = Path(key).name
        require(not name.endswith(("-pack-audit.so", "-libfakechroot.so")),
                f"Unexpected Linux relocation engine: {key}")
        require(not re.fullmatch(r"[a-z0-9]{32}-(?:gnome-backgrounds|adwaita-icon-theme|"
                                  r"hicolor-icon-theme|elogind|kexec-tools|libgc|cdparanoia|libcdio|"
                                  r"avahi|bluez|sbc|tdb|googletest|"
                                  r"libcloudproviders|icu4c|gnutls|srt|nettle|p11-kit|libtasn1|libidn2|libunistring|gmp|"
                                  r"openssl|nss-certs|"
                                  r"libcaca|libgme|libwebp|openal|sdl2|ftgl|glu|freeglut|imlib2|"
                                  r"mesa-[0-9.]+|python|rust|gcc)-.*",
                                  name) or re.fullmatch(r"[a-z0-9]{32}-gcc-[0-9.]+-lib", name),
                f"Unexpected Linux runtime dependency: {key}")


def supplements(outputs):
    """Map versioned output names to their actual architecture-specific store keys."""
    check_outputs(outputs)
    result = {}
    for output, spec in pins().items():
        matches = [key for key in outputs if re.fullmatch(r"[a-z0-9]{32}-" + re.escape(output),
                                                          Path(key).name)]
        require(len(matches) == 1, f"Expected a single {spec.label} output and review for {output}")
        result[matches[0]] = spec
    return result
