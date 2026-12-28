"""Prepare the two trial-only copies in the build directory."""
from hashlib import sha256
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[3]


def copy(source, destination, changes):
    text = (ROOT / source).read_text(encoding="utf-8")
    for before, after in changes:
        if text.count(before) != 1:
            raise SystemExit(f"{source}: expected one occurrence of {before!r}")
        text = text.replace(before, after)
    destination.write_bytes(text.encode())
    print(sha256(destination.read_bytes()).hexdigest(), destination)


if __name__ == "__main__":
    folder = Path(sys.argv[1]).resolve()
    copy("app/linux/runner/voice_worker.cc", folder / "wait_for_output.cc", [
        ("    if (!capture()) return false;",
         "    if ((!output_.ready() || output_.stream.room().value_or(0) >= samples) &&\n"
         "        !capture()) return false;"),
    ])
    copy("app/windows/runner/wasapi_sound.cpp", folder / "trial_output.cpp", [
        ("namespace wasapi {\nnamespace {",
         """namespace wasapi {
void trial_render(IAudioClient&, bool&);
void trial_write(IAudioClient&);
bool trial_defer();
void trial_started();
namespace {"""),
        ("  std::optional<size_t> room() override {",
         "  std::optional<size_t> room() override {\n"
         "    if (ready()) trial_render(*current_->client.Get(), current_->started);"),
        ("    out.count.written += kBlock;",
         "    out.count.written += kBlock;\n    trial_write(*out.client.Get());"),
        ("      if (!check(out.client->Start())) return false;",
         "      if (trial_defer()) return true;\n"
         "      if (!check(out.client->Start())) return false;\n"
         "      trial_started();"),
    ])
