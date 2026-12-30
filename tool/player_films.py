"""The table "Formats that every system must play", as small films. The checks
of the player on each system use the same ones.

    python3 tool/player_films.py FOLDER

makes them with a tone, as they lie in tool/parts/player/films: GitHub's machines
have no FFmpeg. It needs one with x264 and x265.
"""
from pathlib import Path
import subprocess
import sys

# For few threads, and nothing on the screen.
X265 = ["-x265-params", "pools=none:frame-threads=1:log-level=error"]
FORMATS = (
    ("H264-AAC.mp4", "libx264", "aac", []),
    ("HEVC-AC3.mkv", "libx265", "ac3", X265),
    ("H264-EAC3.mkv", "libx264", "eac3", []),
    ("H264-FLAC.mkv", "libx264", "flac", []),
    ("MPEG4-MP3.avi", "mpeg4", "libmp3lame", []),
    ("HEVC10-AAC.mp4", "libx265", "aac", ["-pix_fmt", "yuv420p10le", "-tag:v", "hvc1", *X265]),
)

# FFmpeg calls its own encoders of DTS and TrueHD experimental.
TRY = ["-strict", "experimental"]
# On Linux only so far. The player of Windows and macOS needs them too.
LINUX = (
    ("H264-DTS.mkv", "libx264", "dca", TRY),
    ("H264-DTS.mp4", "libx264", "dca", TRY),
    ("MPEG4-DTS.avi", "mpeg4", "dca", TRY),
    ("H264-TrueHD.mkv", "libx264", "truehd", TRY),
    # As on a DVD: fewer pixels than it has width.
    ("MPEG2-MP2.mkv", "mpeg2video", "mp2", ["-vf", "scale=120:90,setsar=4/3"]),
    ("H264-PCM16.mkv", "libx264", "pcm_s16le", []),
    ("H264-PCM24.mkv", "libx264", "pcm_s24le", []),
    ("H264-PCM.mov", "libx264", "pcm_s16le", []),
    ("MPEG4-PCM.avi", "mpeg4", "pcm_s16le", []),
)


def command(path, video, audio, extra, sound, seconds=4):
    """Colour bars with a sound."""
    return [
        "ffmpeg", "-nostdin", "-loglevel", "error",
        "-f", "lavfi", "-i", f"smptebars=size=160x90:rate=25:duration={seconds}",
        "-f", "lavfi", "-i", f"{sound}:d={seconds}",
        "-c:v", video, "-threads", "2", *extra, "-c:a", audio, "-ac", "2", str(path),
    ]


def dolby(folder):
    """MKV with a gap before sound, a short second track or a change of codec."""
    ff = ["ffmpeg", "-nostdin", "-loglevel", "error"]
    video = [*ff, "-f", "lavfi", "-i", "smptebars=size=160x90:rate=25:duration=6"]
    picture = ["-c:v", "libx264", "-threads", "2", "-g", "25", "-bf", "0"]

    def tone(seconds, hz=440):
        return ["-f", "lavfi", "-i", f"sine=frequency={hz}:sample_rate=48000:d={seconds}"]

    for codec in ("ac3", "eac3"):
        yield [*video, "-itsoffset", "4", *tone(2), *picture, "-c:a", codec, "-ac", "2",
               str(folder / f"late-{codec}.mkv")]
    yield [*video, *tone(6), *tone(1, 660), "-map", "0", "-map", "1", "-map", "2",
           *picture, "-c:a:0", "ac3", "-c:a:1", "eac3", "-ac", "2", str(folder / "short.mkv")]
    # Change from AC-3 to E-AC-3 on a frame boundary in the same track.
    first, second = folder / "first.ac3", folder / "second.eac3"
    yield [*ff, *tone(3), "-ac", "2", "-c:a", "ac3", str(first)]
    yield [*ff, *tone(3, 660), "-ac", "2", "-c:a", "eac3", str(second)]
    yield [*video, "-f", "ac3", "-i", f"concat:{first}|{second}", *picture, "-c:a", "copy",
           str(folder / "change.mkv")]


def bluray(path, *sounds):
    """Make a 192-byte transport stream with a different tone on each track."""
    # Give the demuxer enough clock samples to estimate the duration even
    # when the colour bars compress to a few bytes between key frames.
    seconds = 16
    return [
        "ffmpeg", "-nostdin", "-loglevel", "error",
        "-f", "lavfi", "-i", f"smptebars=size=160x90:rate=25:duration={seconds}",
        *(arg for i in range(len(sounds)) for arg in
          ("-f", "lavfi", "-i", f"sine=frequency={440 + 220*i}:sample_rate=48000:duration={seconds}")),
        *(arg for i in range(len(sounds) + 1) for arg in ("-map", str(i))),
        "-c:v", "libx264", "-g", "25", "-bf", "0", "-threads", "2", *TRY, "-ac", "2",
        *(arg for i, codec in enumerate(sounds) for arg in (f"-c:a:{i}", codec)),
        "-muxrate", "3M", "-pcr_period", "20", "-mpegts_m2ts_mode", "1", "-f", "mpegts", str(path),
    ]


def _program_map(path, target, stream_type, edit):
    """Change one stream in every copy of FFmpeg's small program map."""
    data = bytearray(path.read_bytes())
    changed = 0
    for start in range(0, len(data), 192):
        packet = data[start:start + 192]
        assert len(packet) == 192 and packet[4] == 0x47
        if int.from_bytes(packet[5:7], "big") & 8191 != 0x100:
            continue
        assert packet[5] & 0x40 and packet[7] & 0x30 == 0x10 and packet[8:10] == b"\0\2"
        size = 3 + (int.from_bytes(packet[10:12], "big") & 4095)
        section = packet[9:9 + size - 4]
        assert b"HDMV" in section
        pos = 12 + (int.from_bytes(section[10:12], "big") & 4095)
        while pos < len(section) and section[pos] != stream_type:
            pos += 5 + (int.from_bytes(section[pos + 3:pos + 5], "big") & 4095)
        assert pos + 5 <= len(section)
        edit(section, pos)
        assert len(section) + 4 <= 183
        section[2] = len(section) + 1  # Four CRC bytes, less the first three bytes.
        crc = 0xffffffff
        for byte in section:
            crc ^= byte << 24
            for _ in range(8):
                crc = ((crc << 1) & 0xffffffff) ^ (0x04c11db7 if crc >> 31 else 0)
        section.extend(crc.to_bytes(4, "big"))
        data[start + 9:start + 9 + len(section)] = section
        changed += 1
    assert changed
    target.write_bytes(data)


def with_descriptor(path, target):
    """Add the ATSC AC-3 descriptor."""
    def describe(section, pos):
        # 48 kHz, bsid 8, 192 kbit/s, stereo. The registration alone
        # leaves tsdemux guessing E-AC-3 even though the frames are AC-3.
        section[pos + 5:pos + 5] = b"\x81\x03\x08\x28\x04"
        section[pos + 4] += 5
    _program_map(path, target, 0x81, describe)


def announce_vc1(path, target):
    """The player should refuse the advertised type before reading any pictures."""
    def announce(section, pos):
        section[pos] = 0xea
    _program_map(path, target, 0x1b, announce)


if __name__ == "__main__":
    folder = Path(sys.argv[1])
    folder.mkdir()
    for name, *kind in FORMATS:
        subprocess.run(
            command(folder / name, *kind, "sine=frequency=440:sample_rate=48000", seconds=1),
            check=True)
        print(name)
