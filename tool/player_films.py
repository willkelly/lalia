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


if __name__ == "__main__":
    folder = Path(sys.argv[1])
    folder.mkdir()
    for name, *kind in FORMATS:
        subprocess.run(
            command(folder / name, *kind, "sine=frequency=440:sample_rate=48000", seconds=1),
            check=True)
        print(name)
