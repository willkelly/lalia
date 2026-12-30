// No window, plug-ins or main-loop workers. A private context owns the probe.
#include "linux/runner/film_socket.h"
#include "player/stream_input.h"

#include <cassert>
#include <cstring>
#include <thread>
#include <vector>

namespace {
void transport() {
  guint8 bytes[392]{};
  for (auto i : {4, 196, 388}) {
    bytes[i] = 0x47;
    bytes[i + 3] = 0x10;
  }
  assert(FilmStream::m2ts(bytes, sizeof(bytes)));
  assert(!FilmStream::m2ts(bytes, sizeof(bytes) - 1));
  for (auto i : {4, 196, 388}) {
    bytes[i] = 0;
    assert(!FilmStream::m2ts(bytes, sizeof(bytes)));
    bytes[i] = 0x47;
    bytes[i + 3] = 0xc0;
    assert(!FilmStream::m2ts(bytes, sizeof(bytes)));
    bytes[i + 3] = 0x30;
  }
  assert(FilmStream::m2ts(bytes, sizeof(bytes)));
}

void question(int core, guint64 offset, guint32 length) {
  guint8 bytes[12];
  // The cancellation is sent synchronously from the flush callback.
  assert(recv(core, bytes, sizeof(bytes), length ? MSG_WAITALL : MSG_DONTWAIT) ==
         sizeof(bytes));
  assert(GST_READ_UINT64_LE(bytes) == offset);
  assert(GST_READ_UINT32_LE(bytes + 8) == length);
}

void give(int core, const void* data, size_t length) {
  auto* bytes = static_cast<const guint8*>(data);
  while (length) {
    auto n = write(core, bytes, length);
    assert(n > 0);
    length -= n;
    bytes += n;
  }
}

void pulls(int core, std::unique_ptr<FilmStream> socket) {
  constexpr guint chunk = 1024 * 1024;
  StreamInput input(std::move(socket), 3 * chunk);
  g_autoptr(GstAppSrc) src =
      GST_APP_SRC(g_object_new(GST_TYPE_APP_SRC, nullptr));
  input.attach(src);
  g_autoptr(GstPad) pad = gst_element_get_static_pad(GST_ELEMENT(src), "src");
  assert(gst_pad_activate_mode(pad, GST_PAD_MODE_PULL, TRUE));
  // The first part of the sample has arrived. Give up the second twice.
  std::thread player([&] {
    GstBuffer* buffer = nullptr;
    assert(gst_pad_get_range(pad, 17, chunk + 23, &buffer) == GST_FLOW_FLUSHING);
    assert(!buffer);
  });
  question(core, 17, chunk);
  std::vector<guint8> part(chunk, 42);
  give(core, part.data(), chunk);
  question(core, 17 + chunk, 23);
  gst_pad_send_event(pad, gst_event_new_flush_start());
  gst_pad_send_event(pad, gst_event_new_flush_start());
  question(core, 0, 0);
  give(core, part.data(), 23);
  player.join();
  gst_pad_send_event(pad, gst_event_new_flush_stop(TRUE));

  // No old buffer, spurious EOS, leftover cancel or undrained reply.
  std::thread next([&] {
    g_autoptr(GstBuffer) buffer = nullptr;
    assert(gst_pad_get_range(pad, 5, chunk + 3, &buffer) == GST_FLOW_OK);
    assert(GST_BUFFER_OFFSET(buffer) == 5);
    assert(GST_BUFFER_OFFSET_END(buffer) == 5 + chunk + 3);
    assert(gst_buffer_get_size(buffer) == chunk + 3);
    assert(gst_buffer_memcmp(buffer, 0, part.data(), chunk) == 0);
    assert(gst_buffer_memcmp(buffer, chunk, "end", 3) == 0);
  });
  question(core, 5, chunk);
  give(core, part.data(), chunk);
  question(core, 5 + chunk, 3);
  give(core, "end", 3);
  next.join();
  input.interrupt();
  assert(gst_pad_activate_mode(pad, GST_PAD_MODE_PULL, FALSE));
}
}  // namespace

int main() {
  transport();
  gst_init(nullptr, nullptr);
  g_autoptr(GMainContext) context = g_main_context_new();
  g_main_context_push_thread_default(context);
  for (bool cancel : {true, false}) {
    int pair[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    const int core = pair[0];
    auto film = std::make_unique<FilmSocket>(pair[1]);
    int calls = 0;
    auto* source = film->probe([&](bool ok) {
      assert(ok);
      ++calls;
    });
    assert(source && g_source_get_context(source) == context);
    std::vector<guint8> header(sizeof(film->header), 42);
    header.back() = 17;
    question(core, 0, header.size());
    give(core, header.data(), 4);
    assert(g_main_context_iteration(context, FALSE));
    assert(!calls && (fcntl(pair[1], F_GETFL) & O_NONBLOCK));
    give(core, header.data() + 4, header.size() - 4);
    if (cancel) {
      g_source_destroy(source);
      film->interrupt();
      film.reset();
      g_main_context_iteration(context, FALSE);
      assert(!calls);
    } else {
      assert(g_main_context_iteration(context, FALSE));
      assert(calls == 1 && !std::memcmp(film->header, header.data(), header.size()));
      assert(!(fcntl(pair[1], F_GETFL) & O_NONBLOCK));
      pulls(core, std::move(film));
    }
    close(core);
  }
  g_main_context_pop_thread_default(context);
}
