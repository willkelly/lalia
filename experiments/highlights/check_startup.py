"""Require the installed example's exact success transcript, including one timing."""
import re
import subprocess
import sys


def timed_start(launcher, cwd, env):
    result = subprocess.run([launcher, "timed"], cwd=cwd, env=env, input=b"!",
                            capture_output=True, check=True, timeout=15)
    check_timed(result.stdout)
    assert not result.stderr, result.stderr


def check_timed(output):
    for line in output.splitlines():
        if line.startswith(b"Startup "):
            print(sys.platform, line.decode("ascii"), flush=True)
    match = re.fullmatch(
        rb"Trial ready\.\nWorker verified\.\n"
        rb"Startup digest_us=(\d+) spawn_to_A_us=(\d+) A_to_R_us=(\d+) total_us=(\d+)\n"
        rb"Highlight received\.\nTrial finished\.\n", output)
    if not match:
        raise AssertionError(output)
    digest, spawn, compile_time, total = map(int, match.groups())
    if not (0 < digest + spawn + compile_time <= total):
        raise AssertionError(output)
