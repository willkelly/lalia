#pragma once

#include <fcntl.h>
#include <gst/app/gstappsrc.h>
#include <sys/socket.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <mutex>

// The film's bytes: the core answers "offset, length" on this socket with
// exactly that many. One for the whole open, including the container probe.
// Only appsrc's serialized byte pulls use it after the probe. GTK can
// interrupt either operation with shutdown; close waits for the last user.
// While a film loads, an answer can take as long as it likes. A seek flushes
// the pull that waits: a question of length 0 gives it up, and the core
// answers it at once with as many bytes, which mean nothing.
class StreamInput {
 public:
  // The socket is ours from here on.
  StreamInput(int socket, guint64 size) : fd(socket), size(size) {}
  StreamInput(const StreamInput&) = delete;
  StreamInput& operator=(const StreamInput&) = delete;
  ~StreamInput() { close(fd); }

  const char* start() {
    if (size < sizeof(header)) return "unsupported";
    // The core reads at its own pace, which must not block the GTK thread.
    if (fcntl(fd, F_SETFL, O_NONBLOCK) != 0 || !request(0, sizeof(header)))
      return "unreadable";
    return nullptr;
  }

  int descriptor() const { return fd; }
  void interrupt() { shutdown(fd, SHUT_RDWR); }

  unsigned char header[12];
  // Called by the GTK fd watch. Only switch to blocking reads when the
  // probe is complete and the connection can pass to the streaming task.
  GIOStatus probe() {
    ssize_t n = recv(fd, header + received, sizeof(header) - received, 0);
    if (n < 0 && (errno == EAGAIN || errno == EINTR)) return G_IO_STATUS_AGAIN;
    if (n <= 0) return G_IO_STATUS_ERROR;
    received += n;
    if (received < sizeof(header)) return G_IO_STATUS_AGAIN;
    return fcntl(fd, F_SETFL, 0) == 0 ? G_IO_STATUS_NORMAL : G_IO_STATUS_ERROR;
  }

  void attach(GstAppSrc* src) {
    gst_app_src_set_stream_type(src, GST_APP_STREAM_TYPE_RANDOM_ACCESS);
    gst_app_src_set_size(src, size);
    GstAppSrcCallbacks callbacks{};
    callbacks.seek_data = [](GstAppSrc*, guint64 offset,
                             gpointer data) -> gboolean {
      auto* input = static_cast<StreamInput*>(data);
      if (offset > input->size) return FALSE;
      input->position = offset;
      return TRUE;
    };
    callbacks.need_data = [](GstAppSrc* src, guint length, gpointer data) {
      static_cast<StreamInput*>(data)->pull(src, length);
    };
    gst_app_src_set_callbacks(src, &callbacks, this, nullptr);
    g_autoptr(GstPad) pad = gst_element_get_static_pad(GST_ELEMENT(src), "src");
    gst_pad_add_probe(
        pad, GST_PAD_PROBE_TYPE_EVENT_FLUSH,
        [](GstPad*, GstPadProbeInfo* info, gpointer data) {
          auto type = GST_EVENT_TYPE(GST_PAD_PROBE_INFO_EVENT(info));
          static_cast<StreamInput*>(data)->flush(type == GST_EVENT_FLUSH_START);
          return GST_PAD_PROBE_OK;
        },
        this, nullptr);
  }

 private:
  const int fd;
  const guint64 size;
  size_t received = 0;
  guint64 position = 0;
  static constexpr guint max_request = 1024 * 1024;
  std::mutex turn;
  // Both under `turn`.
  bool waits = false;
  bool flushing = false;

  void flush(bool starts) {
    std::lock_guard<std::mutex> lock(turn);
    if (starts && !flushing && waits) request(0, 0);
    flushing = starts;
  }

  // False once a flush has begun: nobody wants the answer.
  bool ask(guint32 length) {
    std::lock_guard<std::mutex> lock(turn);
    waits = !flushing && request(position, length);
    return waits;
  }

  bool answered() {
    std::lock_guard<std::mutex> lock(turn);
    waits = false;
    return !flushing;
  }

  bool gave_up() {
    std::lock_guard<std::mutex> lock(turn);
    return flushing;
  }

  bool request(guint64 offset, guint32 length) {
    guint8 message[12];
    GST_WRITE_UINT64_LE(message, offset);
    GST_WRITE_UINT32_LE(message + 8, length);
    size_t sent = 0;
    while (sent < sizeof(message)) {
      auto n = send(fd, message + sent, sizeof(message) - sent, MSG_NOSIGNAL);
      if (n < 0 && errno == EINTR) continue;
      if (n <= 0) return false;
      sent += n;
    }
    return true;
  }

  bool read(guint8* out, guint length) {
    // A random-access pull needs one complete buffer, even when a demuxer
    // asks for a sample larger than one protocol request.
    while (length) {
      guint chunk = std::min(length, guint(max_request));
      if (!ask(chunk)) return false;
      while (chunk) {
        auto n = recv(fd, out, chunk, 0);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        out += n;
        position += n;
        length -= n;
        chunk -= n;
      }
      if (!answered()) return false;
    }
    return true;
  }

  void pull(GstAppSrc* src, guint length) {
    if (position == size) {
      gst_app_src_end_of_stream(src);
      return;
    }
    if (length == G_MAXUINT) length = max_request;
    length = std::min<guint64>(length, size - position);
    // Don't let a container-controlled sample length allocate gigabytes.
    g_autoptr(GstBuffer) buffer =
        length && length <= 32 * max_request
            ? gst_buffer_new_allocate(nullptr, length, nullptr)
            : nullptr;
    GstMapInfo map;
    if (buffer && gst_buffer_map(buffer, &map, GST_MAP_WRITE)) {
      GST_BUFFER_OFFSET(buffer) = position;
      const guint64 start = position;
      const bool ok = read(map.data, length);
      gst_buffer_unmap(buffer, &map);
      if (ok) {
        GST_BUFFER_OFFSET_END(buffer) = position;
        gst_app_src_push_buffer(src, g_steal_pointer(&buffer));
        return;
      }
      if (gave_up()) {
        position = start;
        return;
      }
    }
    GST_ELEMENT_ERROR(src, RESOURCE, READ, ("Stream read failed"), (nullptr));
    gst_app_src_end_of_stream(src);
  }
};
