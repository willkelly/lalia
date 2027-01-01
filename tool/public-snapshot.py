#!/usr/bin/env python3
"""Make the source snapshot for the public repository, and check it.

    python3 tool/public-snapshot.py OUT [--from COMMIT] [--words FILE] [--on REPOSITORY]

OUT is a new folder: a Git repository with one commit that holds the files of
COMMIT (HEAD if left out) without their history. With --on it is one commit on
top of the branch main of REPOSITORY, which is only read; the files are the same,
and those that were only there are gone. Then OUT.diff has the difference, so that
only this has to be read again. Nothing is sent anywhere.
A file that looks private stops the script, and OUT is not made. Then clean
the file, or add it to LEFT_OUT or an example to the lists below. A new document
is refused until somebody has read it and adds it to DOCUMENTS.

Besides the fixed patterns, the name of the person who runs this, the name of
this computer and every line of tool/private-words.txt and of FILE are refused.
They are not listed here because this file is published too. In the published
documents, links to files that are left out become plain text.
"""
import argparse
import getpass
import io
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tarfile

# GitHub would show an address at users.noreply.github.com as the account of that name.
AUTHOR = "Lalia <noreply@lalia.invalid>"
ROOT = Path(__file__).resolve().parents[1]
PRIVATE_WORDS = ROOT / "tool/private-words.txt"

KEPT_PROFILE = "backend/api/tests/profiles/dedcae88c/"
LEFT_OUT = {
    "doc/design/": "working notes",
    "doc/protocol/": "working notes",
    "doc/history.md": "working notes",
    "doc/speed.": "working notes",
    "old-sync-tests/": "not in the build",
    KEPT_PROFILE: "NOT CHECKED in public builds: kept form 7 profiles",
    "bridge/IMPORT.md": "only for the owner's own import",
    "app/macos/FilmChecks/README.md": "private trial notes",
    "tool/private-words.txt": "the names to refuse",
    "tool/two-computer-trial.py": "only for the computers at home",
    "tool/toast-probe/README.md": "private desktop trial instructions",
    "deploy/bridge/": "only for the computers at home",
    "deploy/house/": "only for the computers at home",
    "deploy/peer/": "only for the computers at home",
    "tool/private-fonts.": "only for the private build",
    "tool/private-linux.py": "only for the private build",
    "tool/private-windows.py": "only for the private build",
    "tool/private-macos.py": "only for the private build",
    "tool/start/macos-image/": "only for the private disk image",
}
# Everything in doc/ and every Markdown file is refused until somebody has read it for the public and adds
# it here. A private note looks like any other text, so no pattern finds it.
DOCUMENTS = set("""
    README.md app/README.md app/fonts/README.md app/macos/FilmChecks/README.md app/ios/Runner/Assets.xcassets/LaunchImage.imageset/README.md
    app/tool/toolchain/README.md backend/release/vectors/README.md backend/vendor/moq-video/LALIA.md
    backend/vendor/iroh/LALIA.md backend/vendor/iroh/README.md backend/vendor/iroh/DEVELOPMENT.md
    backend/vendor/iroh/docs/local_relays.md backend/vendor/iroh/docs/relays.md
    backend/vendor/moq-video/README.md backend/vendor/netwatch/LALIA.md
    backend/vendor/netwatch/README.md backend/vendor/noq-proto/LALIA.md bridge/README.md
    cloudflare/README.md deploy/discord/README.md deploy/discord/home/README.md deploy/dns/README.md
    deploy/forward/README.md deploy/relay/README.md doc/blind-holder.md
    doc/calendar.md doc/catalog.md doc/contract.md doc/conversation-states.md doc/desktop-apps.md
    doc/direct-courier.md doc/extensions.md doc/files.md doc/first-network.md doc/library.md
    doc/linux-playback.md doc/local-segments.md
    doc/native-input.md doc/personal-history.md doc/platforms.md doc/recorder.md doc/recovery.md
    doc/safe-mode-ui.md doc/sim-account.md doc/sim-files.md doc/sim-watch.md doc/simplification.md
    doc/storage-sqlite.md doc/storage.md doc/trustees.md doc/vectors/account-fingerprint.py
    doc/vectors/general-seal.json doc/vectors/general-seal.py doc/vectors/general.json doc/vectors/general.py
    doc/vectors/links.json doc/vectors/notes.json doc/vectors/recovery-service.json doc/vectors/removal.json
    doc/vectors/removal.py doc/vectors/safe-event.json doc/vectors/safe-event.py doc/vectors/text.json
    doc/vectors/text.py doc/vectors/watch-retry.json doc/voice.md doc/watch.md
    experiments/highlights/README.md experiments/highlights/demo/README.md experiments/highlights/marks.md
    experiments/highlights/kit/README.md experiments/highlights/review.md
""".split())
# License texts must keep the addresses of their authors.
NOTICES = re.compile(r"(tool|cloudflare)/notice-supplements/|LICENSE")
# Files that are not text. Every kind here is looked at by a person first.
BINARY = re.compile(r"app/(android|ios|macos|web|windows)/.*\.(png|ico|jar)|app/fonts/[A-Za-z-]+\.ttf"
                    r"|app/linux/icon-(32|512)\.png"
                    r"|backend/node/tests/fixtures/[a-z-]+\.sqlite3|app/sounds/message\.wav"
                    r"|tool/parts/player/films/(H264|HEVC|HEVC10|MPEG4)-[A-Z0-9]+\.(mp4|mkv|avi)"
                    r"|backend/pictures/tests/camera/written/(progressive|restarts)\.jpg"
                    r"|backend/api/tests/profiles/(10ced4ccb|39e585570|7f7fb346c|904385303|ac243ee26|e531b3a7c|f0adb14e3)/(ada|bo)"
                    r"/(identity\.cbor|lalia\.sqlite3(-files/(blobs\.db|checks/[0-9a-f]{64}))?)")
FONTS = {"DejaVuSans", "DejaVuSansMono", "DejaVuSansMono-Bold", "NotoColorEmoji", "Roboto-Bold", "Roboto-Regular"}
EXAMPLE_ADDRESSES = set("""192.168.1.20 10.0.0.20 192.168.1.5 192.168.2.1 10.1.2.3 172.16.3.4 10.0.0.1 10.0.0.2
    192.168.0.1 172.16.0.1 172.31.255.255 192.168.1.2 192.168.1.9 10.0.22000.0
    169.254.1.1 169.254.4.5 10.0.0.0 172.16.0.0 192.168.0.0 10.0.2.2
    192.168.1.3 10.2.3.4 172.31.1.2 169.254.1.2 100.64.0.1 100.127.255.254""".split())
EXAMPLE_FOLDERS = {"a", "x", "me", "you", "alice", "anna", "ada", "Ada",
                   "/media/Calibre", "/media/Movies", "/media/TV", "/media/My",
                   "/media/backup", "/media/Backup", "/media/keys", "/mnt/big", "/mnt/disk", "/mnt/films",
                   "/mnt/gone", "/mnt/other"}
# Made-up IDs, the edges of what a number can hold, and iroh's public chat badge.
EXAMPLE_IDS = set("""123456789012345678 223456789012345678 323456789012345678 423456789012345678
    9223372036854775802 9223372036854775803 1161119546170687619
    523456789012345678 623456789012345678 987654321098765432 9007199254740993 9223372036854775807 9223372036854775808
    9223372036249975808 9223372032016375808 9223372036854775806 18446744073709551615 18446744073709551616""".split())
# Made-up keys for the tests, and the addresses of authors of parts.
TEST_KEYS = {"app/test/discord_channels_test.dart", "app/test/trust_roots_test.dart", "doc/vectors/general-seal.json"}
CREDITS = {"john@whatisaph.one", "kixelated@gmail.com", "me@dignifiedquire.com"}

SECRET = re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----\s*\w|\bgh[pousr]_\w{30}|\bgithub_pat_\w{20}"
                    r"|\bAKIA[0-9A-Z]{16}\b|\bxox[abpr]-\w{10}|\bsk-[\w-]{30}|AGE-SECRET-KEY-1\w{20}"
                    r"|\bAIza[\w-]{35}|\beyJ[\w-]{10,}\.eyJ[\w-]{10,}\.[\w-]{10,}"
                    r"|\b[MNO][\w-]{23,25}\.[\w-]{6}\.[\w-]{27,}"
                    r"|(?i:secret|token|passw(or)?d|api_?key)[\"']?\s*[:=]\s*[\"'][A-Za-z0-9+/_=-]{24,}[\"']")
# Only from the beginning of a name, or a long line without an @ takes hours.
EMAIL = re.compile(r"(?<![\w.%+-])[\w.%+-]+@(?:[\w-]+\.)+[A-Za-z]{2,}")
# Names reserved for examples, and names that only look like addresses.
NOT_EMAIL = re.compile(r".*@(.*\.)?(example(\.(org|com|net|invalid))?|invalid|test)|.*@users\.noreply\.github\.com"
                       r"|(noreply|git)@.*|sk-ssh-ed25519@openssh\.com"
                       r"|.*\.(png|txt|service|mjs|js|json)|.*@[\d.]+", re.I)
PRIVATE_IP = re.compile(r"\b(?:10\.\d+|192\.168|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])"
                        r"|169\.254)\.\d+\.\d+(?:\.\d+)?\b")
FOLDER = re.compile(r"(?:(?<!\w)/home/|/Users/|[A-Z]:\\+Users\\+)([\w.-]+)|(?<!\w)(/mnt/\w+|/media/\w+)")

DISCORD_ID = re.compile(r"(?<![\w.])[1-9]\d{16,19}(?![\w.])")
# As our agents are called.
AGENT = re.compile(r"\ba[0-9a-f]{16}\b", re.ASCII)


def problems(name, data, words):
    if name.startswith("doc/") or name.lower().endswith(".md"):
        if name not in DOCUMENTS:
            yield "a document that nobody has read for the public yet, see DOCUMENTS"
    if name.startswith("app/fonts/") and name.endswith((".ttf", ".otf", ".pack")) and Path(name).stem not in FONTS:
        yield "a font that is not known as free"
    try:
        text = data.decode()
    except UnicodeDecodeError:
        if not BINARY.fullmatch(name):
            yield "an unknown binary file"
        # Names and texts inside a database or picture are found all the same.
        text = data.decode("latin-1")
        kinds = [("a secret", SECRET)]
    else:
        kinds = [("a secret", SECRET), ("a private address", PRIVATE_IP), ("a local folder", FOLDER),
                 ("a number like a Discord ID", DISCORD_ID)]
        if not NOTICES.match(name):
            kinds.append(("an email address", EMAIL))
    if name != "Cargo.lock" and not name.startswith("backend/vendor/"):
        kinds.append(("a name like an agent's", AGENT))
    for what, pattern in kinds:
        for found in pattern.finditer(text):
            value = found[0]
            if (what == "a private address" and value in EXAMPLE_ADDRESSES
                    or what == "a local folder" and (found[1] or found[2]) in EXAMPLE_FOLDERS
                    or what == "a number like a Discord ID" and value in EXAMPLE_IDS
                    or what == "a secret" and name in TEST_KEYS
                    or what == "an email address" and (value in CREDITS or NOT_EMAIL.fullmatch(value))):
                continue
            line = text.count("\n", 0, found.start()) + 1
            yield f"line {line}: {what}" + ("" if what == "a secret" else f": {value}")
    text = name + "\n" + text
    any_of = "|".join(map(re.escape, words))
    if words and (found := re.search(rf"(?<![A-Za-z])({any_of})(?![A-Za-z])", text, re.I)):
        yield f"line {text.count(chr(10), 0, found.start())}: the name {found[0].lower()}"


def left_out(name):
    return next((reason for path, reason in LEFT_OUT.items() if (name + "/").startswith(path)), None)


def unlink(name, text):
    """The Markdown text of a file without links to files that are left out."""
    def link(match):
        target = os.path.normpath(os.path.join(os.path.dirname(name), match[2].split("#")[0]))
        return match[1] if left_out(target) else match[0]
    return re.sub(r"\[([^][]*)\]\(([^()\s:]+)\)", link, text)


def git(*command, **more):
    # Nor does the commit tell the time zone.
    return subprocess.run(["git", *command], check=True, stdout=subprocess.PIPE,
                          env={**os.environ, "TZ": "UTC"}, **more).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=lambda p: Path(p).resolve())
    parser.add_argument("--from", dest="commit", default="HEAD")
    parser.add_argument("--words", type=Path)
    parser.add_argument("--on", metavar="REPOSITORY")
    args = parser.parse_args()
    if args.out.exists():
        parser.error(f"{args.out} exists")
    private = [line.strip() for path in (PRIVATE_WORDS, args.words) if path
               for line in path.read_text("utf-8").splitlines() if line.strip()]
    words = {getpass.getuser(), socket.gethostname().split(".")[0], *private} - {"root", "localhost"}

    archive = tarfile.open(fileobj=io.BytesIO(git("-C", str(ROOT), "archive", "--format=tar", args.commit)))
    keep, refused = [], 0
    omitted = False
    for member in archive:
        if reason := left_out(member.name):
            if member.isfile():
                omitted |= member.name.startswith(KEPT_PROFILE)
                print(f"left out  {member.name} ({reason})")
            continue
        keep.append(member)
        if member.issym():
            found = ["a link out of the folder"] if member.linkname.startswith(("/", "..")) else []
        else:
            found = problems(member.name, archive.extractfile(member).read(), words) if member.isfile() else []
        for problem in found:
            refused += 1
            print(f"REFUSED   {member.name}: {problem}")
    if refused:
        sys.exit(f"{refused} private details. Nothing was made.")
    if not args.on:
        for member in keep:
            if not member.isdir():
                print(f"publish   {member.name}")
    archive.extractall(args.out, keep, filter="data")
    # A missing fixture in a private checkout must fail the upgrade test.
    # Only this export deliberately omits it.
    if omitted:
        marker = Path(KEPT_PROFILE).parents[1] / "omitted-profiles.txt"
        (args.out / marker).write_text(Path(KEPT_PROFILE).name + "\n", "utf-8")
        if not args.on:
            print(f"publish   {marker}")
    for path in args.out.rglob("*.md"):
        text = path.read_text("utf-8")
        plain = unlink(path.relative_to(args.out).as_posix(), text)
        if plain != text:
            path.write_text(plain, "utf-8")
            print(f"unlinked  {path.relative_to(args.out)}")
    name, mail = AUTHOR[:-1].split(" <")
    here = ["-C", str(args.out), "-c", f"user.name={name}", "-c", f"user.email={mail}",
            "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "-c", "core.excludesFile=/dev/null"]
    git(*here, "init", "--quiet", "--initial-branch=main")
    if args.on:
        git(*here, "fetch", "--quiet", "--no-tags", args.on, "main")
        git(*here, "update-ref", "refs/heads/main", "FETCH_HEAD")
    git(*here, "add", "--all", "--force")
    git(*here, "commit", "--quiet", "--message", "Import the Lalia source snapshot")
    if args.on:
        kinds = {"A": "new       ", "M": "changed   ", "D": "gone      ", "T": "changed   "}
        for line in git(*here, "diff", "--no-renames", "--name-status", "HEAD^", text=True).splitlines():
            kind, name = line.split("\t", 1)
            print(kinds[kind] + name)
        diff = Path(f"{args.out}.diff")
        diff.write_bytes(git(*here, "diff", "--no-renames", "HEAD^"))
        print(git(*here, "diff", "--shortstat", "HEAD^", text=True).strip() + f", see {diff}")
    count = sum(not m.isdir() for m in keep) + int(omitted)
    print(f"{count} files, commit {git(*here, 'rev-parse', 'HEAD', text=True).strip()}")


if __name__ == "__main__":
    main()
