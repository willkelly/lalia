// The recording of a shared app against a real sound server, for
// tool/linux-sound.py. It writes down what each stream brings.
#include "app_sound.h"

#include <gio/gio.h>
#include <pulse/pulseaudio.h>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cmath>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <string>
#include <vector>

#include "recording.h"

namespace {
int recording;

bool put(uint32_t kind, uint32_t stream, uint32_t count, uint64_t now) {
  const struct {
    uint32_t kind, stream, count, none;
    uint64_t now;
  } head{kind, stream, count, 0, now};
  return fwrite(&head, sizeof(head), 1, stdout) == 1;
}
}  // namespace

extern "C" {
LaliaRecording* __wrap_lalia_recording_create(const LaliaLine*, uint64_t) {
  return reinterpret_cast<LaliaRecording*>(&recording);
}
void __wrap_lalia_recording_destroy(LaliaRecording*) {}
bool __wrap_lalia_recording_pump(LaliaRecording*) { return true; }
bool __wrap_lalia_recording_hear(LaliaRecording*, uint32_t stream,
                                 const float (*sound)[2], size_t count,
                                 uint64_t now) {
  return put(0, stream, count, now) &&
         fwrite(sound, sizeof(*sound), count, stdout) == count &&
         fflush(stdout) == 0;
}
bool __wrap_lalia_recording_rest(LaliaRecording*, uint32_t stream,
                                 uint64_t now) {
  return put(1, stream, 0, now) && fflush(stdout) == 0;
}
bool __wrap_lalia_recording_plays(LaliaRecording*, bool plays) {
  return put(2, plays, 0, 0) && fflush(stdout) == 0;
}
}

// A browser in a box: its process has a number of its own there, and each page
// has a stream. "+" opens a paused one, and a number changes the pause of one.
// "x" and its number ends a recording, whoever has it.
static int pages(const char* name, const std::string& process) {
  constexpr pa_sample_spec format{PA_SAMPLE_FLOAT32NE, 48000, 2};
  auto* loop = pa_threaded_mainloop_new();
  auto* list = pa_proplist_new();
  pa_proplist_sets(list, PA_PROP_APPLICATION_PROCESS_ID, process.c_str());
  pa_proplist_sets(list, PA_PROP_APPLICATION_PROCESS_BINARY, "browser");
  auto* context = pa_context_new_with_proplist(
      pa_threaded_mainloop_get_api(loop), name, list);
  pa_proplist_free(list);
  pa_context_set_state_callback(
      context,
      [](pa_context*, void* data) {
        pa_threaded_mainloop_signal(static_cast<pa_threaded_mainloop*>(data),
                                    0);
      },
      loop);
  pa_threaded_mainloop_lock(loop);
  pa_context_connect(context, nullptr, PA_CONTEXT_NOAUTOSPAWN, nullptr);
  pa_threaded_mainloop_start(loop);
  while (pa_context_get_state(context) != PA_CONTEXT_READY) {
    if (!PA_CONTEXT_IS_GOOD(pa_context_get_state(context))) return 3;
    pa_threaded_mainloop_wait(loop);
  }
  pa_threaded_mainloop_unlock(loop);
  // The place in the tone, which each stream keeps in a pause.
  struct Page {
    pa_stream* stream;
    uint64_t at = 0;
    bool paused = true;
  };
  std::deque<Page> all;
  char word[16];
  while (scanf("%15s", word) == 1) {
    pa_threaded_mainloop_lock(loop);
    if (*word == '+') {
      auto& page = all.emplace_back();
      page.stream = pa_stream_new(context, "sound", &format, nullptr);
      pa_stream_set_write_callback(
          page.stream,
          [](pa_stream* stream, size_t size, void* data) {
            auto& at = static_cast<Page*>(data)->at;
            std::vector<float> sound(size / sizeof(float));
            for (size_t i = 0; i + 1 < sound.size(); i += 2, ++at)
              sound[i] = sound[i + 1] =
                  .25 * std::sin(2 * M_PI * 440 * at / 48000);
            pa_stream_write(stream, sound.data(), sound.size() * sizeof(float),
                            nullptr, 0, PA_SEEK_RELATIVE);
          },
          &page);
      pa_stream_connect_playback(page.stream, nullptr, nullptr,
                                 PA_STREAM_START_CORKED, nullptr, nullptr);
      // The server may tell others of it before its own app can change it.
      pa_stream_set_state_callback(
          page.stream,
          [](pa_stream*, void* data) {
            pa_threaded_mainloop_signal(
                static_cast<pa_threaded_mainloop*>(data), 0);
          },
          loop);
      while (pa_stream_get_state(page.stream) != PA_STREAM_READY) {
        if (!PA_STREAM_IS_GOOD(pa_stream_get_state(page.stream))) return 3;
        pa_threaded_mainloop_wait(loop);
      }
    } else if (*word == 'x') {
      pa_operation_unref(pa_context_kill_source_output(context, atoi(word + 1),
                                                       nullptr, nullptr));
    } else {
      auto& page = all.at(atoi(word));
      page.paused = !page.paused;
      pa_operation_unref(
          pa_stream_cork(page.stream, page.paused, nullptr, nullptr));
    }
    pa_threaded_mainloop_unlock(loop);
  }
  return 0;
}

// The stream ends at this moment of its opening, once.
bool check_opening(pa_context* context, uint32_t input, const char* when) {
  static const char* const kill = getenv("LALIA_TEST_END");
  static bool done = false;
  const bool refused = kill && strcmp(kill, "refused") == 0;
  if (done || !kill || strcmp(refused ? "before" : kill, when) != 0)
    return true;
  done = true;
  if (refused) return false;
  pa_operation_unref(
      pa_context_kill_sink_input(context, input, nullptr, nullptr));
  fprintf(stderr, "ended %s\n", when);
  return true;
}

int main(int count, char** words) {
  if (count == 3 && strcmp(words[1], "--pages") == 0)
    return pages(words[2], "1");
  // A program whose sound comes from a process that it started.
  if (count == 3 && strcmp(words[1], "--forks") == 0) {
    const auto child = fork();
    if (child == 0) {
      prctl(PR_SET_PDEATHSIG, SIGKILL);
      return pages(words[2], std::to_string(getpid()));
    }
    return waitpid(child, nullptr, 0) == child ? 0 : 4;
  }
  const bool asks = count == 3 && strcmp(words[1], "--window") == 0;
  // With a program that this one starts, which belongs to it then. It lists
  // once it is told that it plays.
  // A link is opened as the app does it.
  if (count == 2 && strncmp(words[1], "https:", 6) == 0) {
    if (!g_app_info_launch_default_for_uri(words[1], nullptr, nullptr))
      return 4;
  } else if (count == 2 && !popen(words[1], "r")) {
    return 4;
  }
  if (count <= 2 || asks) {
    if (count == 2) getchar();
    const auto apps = sound_apps(asks ? atoi(words[2]) : 0);
    if (!apps) return 3;
    for (const auto& [app, plays, window] : *apps)
      printf("%s\t%s\t%s%s\n", app.name.c_str(), app.program.c_str(),
             plays ? "plays" : "paused", window ? "\twindow" : "");
    // The pipe goes with this program.
    return 0;
  }
  if (count != 3) return 2;
  LaliaLine lines[2];
  lalia_line_pair(lines);
  // Whoever reads this decides when it ends.
  std::thread end([core = lines[0]] {
    char byte;
    while (read(STDIN_FILENO, &byte, 1) > 0) {
    }
    core.drop(core.end);
  });
  record_app(lines[1], 7, {words[1], words[2]});
  lines[1].drop(lines[1].end);
  fclose(stdout);
  end.join();
  return 0;
}
