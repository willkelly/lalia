"""Generate silent bars, record Linux RGBA and compare Mac BGRA. See README.md."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys


# Non-clipping chromatic bars distinguish matrices. Black and white catch
# range errors. Values are nonlinear R'G'B' codes, including for the PQ case.
BARS = ((0, 0, 0), (210, 210, 32), (32, 210, 210), (32, 210, 32),
        (210, 32, 210), (210, 32, 32), (32, 32, 210), (255, 255, 255))
# Kr, Kb, matrix, primaries, transfer
COLOUR = {
    "601": (0.299, 0.114, "smpte170m", "smpte170m", "smpte170m"),
    "709": (0.2126, 0.0722, "bt709", "bt709", "bt709"),
    "2020-PQ": (0.2627, 0.0593, "bt2020nc", "bt2020", "smpte2084"),
}


def cases(folder):
    for codec in ("h264", "hevc", "main10"):
        for matrix in ("601", "709"):
            for levels in ("limited", "full"):
                yield folder / f"{codec}-{matrix}-{levels}.mp4", codec, matrix, levels
    yield folder / "main10-2020-PQ-limited.mp4", "main10", "2020-PQ", "limited"


def frame(matrix, full, ten):
    kr, kb, *_ = COLOUR[matrix]
    scale = 4 if ten else 1
    maximum = 256 * scale - 1
    luma = maximum if full else 219 * scale
    chroma = maximum if full else 224 * scale
    values = []
    for rgb in BARS:
        r, g, b = (v / 255 for v in rgb)
        y = kr * r + (1 - kr - kb) * g + kb * b
        values.append(((0 if full else 16 * scale) + luma * y,
                       128 * scale + chroma * (b - y) / (2 * (1 - kb)),
                       128 * scale + chroma * (r - y) / (2 * (1 - kr))))
    planes = []
    for plane, width in enumerate((64, 32, 32)):
        row = b"".join(round(bar[plane]).to_bytes(2 if ten else 1, "little") * width
                       for bar in values)
        planes.append(row * (4 * width))
    return b"".join(planes)


def encode(path, codec, matrix, levels):
    ten = codec == "main10"
    full = levels == "full"
    _, _, space, primaries, trc = COLOUR[matrix]
    fmt = "yuv420p10le" if ten else "yuv420p"
    tags = dict(color_range="pc" if full else "tv", color_space=space,
                color_primaries=primaries, color_transfer=trc)
    colour = ["-color_range", tags["color_range"], "-colorspace", space,
              "-color_primaries", primaries, "-color_trc", trc]
    encoder = ["-c:v", "libx264", "-profile:v", "high"]
    if codec != "h264":
        encoder = ["-c:v", "libx265", "-profile:v", "main10" if ten else "main",
                   "-tag:v", "hvc1", "-x265-params",
                   f"pools=none:frame-threads=1:log-level=error:range={levels}"]
    subprocess.run([
        "ffmpeg", "-nostdin", "-v", "error", "-n", "-f", "rawvideo",
        "-pixel_format", fmt, "-video_size", "512x256", "-framerate", "12",
        *colour, "-i", "pipe:0", "-an", *encoder, "-pix_fmt", fmt, *colour,
        "-threads", "1", "-bf", "0", "-crf", "8", path,
    ], input=frame(matrix, full, ten) * 12, check=True)
    probe = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-show_streams", "-show_frames", "-of", "json", path]))
    stream, = probe["streams"]
    expected = "h264" if codec == "h264" else "hevc"
    profile = {"h264": "High", "hevc": "Main", "main10": "Main 10"}[codec]
    if (stream["codec_name"] != expected or len(probe["frames"]) != 12 or
            stream["profile"] != profile):
        raise ValueError(f"wrong codec, profile or length: {path.name}")
    # FFmpeg also calls full-range 8-bit 4:2:0 yuvj420p.
    formats = {fmt, "yuvj420p"} if full and not ten else {fmt}
    for picture in [stream, *probe["frames"]]:
        if picture["pix_fmt"] not in formats or any(picture.get(k) != v for k, v in tags.items()):
            raise ValueError(f"{path.name}: expected {fmt} {tags}, got {picture}")
    print(path.name, stream["profile"], stream["pix_fmt"], tags)


def sample(*command):
    result = subprocess.run(command, text=True, stdout=subprocess.PIPE)
    lines = result.stdout.splitlines()
    for line in lines:
        if not line.startswith("rgb="):
            print(" ", line)
    result.check_returncode()
    rgb, = (bytes.fromhex(line[4:]) for line in lines if line.startswith("rgb="))
    if len(rgb) != 8 * 9 * 3:
        raise ValueError("incomplete bar samples")
    fields = dict(word.split("=", 1) for line in lines for word in line.split()
                  if word.startswith(("decoder=", "path=")))
    return rgb, fields


def compare(label, actual, reference):
    if len(actual) != len(reference):
        raise ValueError("incomplete reference")
    delta = [abs(a - b) for a, b in zip(actual, reference)]
    errors = tuple(max(delta[c::3]) for c in range(3))
    print(f"  {label} max |R,G,B| = {errors}")
    return max(errors) <= 6


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def linux(folder, reader, plugins):
    records = {}
    known = b"".join(bytes(rgb) * 9 for rgb in BARS)
    for path, _, matrix, _ in cases(folder):
        print(path.name)
        rgb, _ = sample(reader, plugins, path)
        if matrix != "2020-PQ" and not compare("Linux/source", rgb, known):
            raise ValueError(f"unexpected Linux SDR reference: {path.name}")
        records[path.name] = {"sha256": digest(path), "rgb": rgb.hex()}
    (folder / "linux.json").write_text(json.dumps(records, indent=2) + "\n")


def mac(folder, build, plugins):
    records = json.loads((folder / "linux.json").read_text())
    failed = []
    for path, codec, _, _ in cases(folder):
        record = records[path.name]
        if record["sha256"] != digest(path):
            raise ValueError(f"different film: {path.name}")
        reference = bytes.fromhex(record["rgb"])
        print(path.name, "software")
        soft, sw = sample(build / "films-ON/film_check", plugins, "--bars", path)
        ok = sw["path"] == "converted" and sw["decoder"] != "BGRA"
        print(path.name, "native enabled")
        native, vt = sample(build / "films-OFF/film_check", plugins, "--bars", path)
        if vt["path"] == "direct":
            ok &= vt["decoder"] == "BGRA"
        else:
            # A copied BGRA surface doesn't demonstrate software fallback.
            print("  no direct surface")
            ok &= codec == "main10" and vt == sw
        ok &= compare("software/Linux", soft, reference)
        ok &= compare("native-enabled/Linux", native, reference)
        ok &= compare("native-enabled/software", native, soft)
        if not ok:
            failed.append(path.name)
    if failed:
        sys.exit("FAILED: " + ", ".join(failed))


if __name__ == "__main__":
    mode, directory, *args = sys.argv[1:]
    root = Path(directory).resolve()
    if mode == "make":
        root.mkdir()
        for case in cases(root):
            encode(*case)
    elif mode == "linux":
        linux(root, *args)
    elif mode == "mac":
        mac(root, *map(Path, args))
    else:
        sys.exit("expected make, linux or mac")
