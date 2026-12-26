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
