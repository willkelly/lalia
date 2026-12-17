#pragma once

#include <fcntl.h>
#include <gst/app/gstappsrc.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <cstddef>
#include <cstring>

// One local connection for the whole open, including the container probe.
// Only appsrc's serialized byte pulls use it after the probe. GTK can
// interrupt either operation with shutdown; close waits for the last user.
class StreamInput {
 public:
  StreamInput() = default;
  StreamInput(const StreamInput&) = delete;
  StreamInput& operator=(const StreamInput&) = delete;
  ~StreamInput() {
    if (fd >= 0) close(fd);
  }

  const char* open(const char* path, const char* stamp) {
    constexpr char prefix[] = "lalia-stream:";
    constexpr size_t length = sizeof(prefix) - 1 + 64;
    if (!g_str_has_prefix(path, prefix) || std::strlen(path) != length ||
        std::strspn(path + sizeof(prefix) - 1, "0123456789abcdef") != 64 ||
        !stamp || !g_str_has_prefix(stamp, "stream:") ||
        !g_ascii_string_to_unsigned(stamp + 7, 10, 1, G_MAXINT64, &size,
                                    nullptr))
      return "invalid";
    if (size < sizeof(header)) return "unsupported";

    sockaddr_un address{};
    address.sun_family = AF_UNIX;
    static_assert(length < sizeof(address.sun_path), "Invalid stream name");
    std::memcpy(address.sun_path + 1, path, length);
    // Linux abstract names have a leading NUL and no trailing terminator.
    // A full accept queue must not block the GTK thread.
    fd = socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    ucred peer{};
    socklen_t bytes = sizeof(peer);
    if (fd < 0 ||
        connect(fd, reinterpret_cast<sockaddr*>(&address),
                offsetof(sockaddr_un, sun_path) + 1 + length) != 0 ||
        getsockopt(fd, SOL_SOCKET, SO_PEERCRED, &peer, &bytes) != 0 ||
        bytes != sizeof(peer) || peer.uid != geteuid() ||
        !request(0, sizeof(header)))
      return "unreadable";
    return nullptr;
  }

  int descriptor() const { return fd; }
  void interrupt() {
    if (fd >= 0) shutdown(fd, SHUT_RDWR);
  }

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
  }

 private:
  int fd = -1;
  size_t received = 0;
  guint64 size = 0;
  guint64 position = 0;
  static constexpr guint max_request = 1024 * 1024;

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
      if (!request(position, chunk)) return false;
      while (chunk) {
        auto n = recv(fd, out, chunk, 0);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        out += n;
        position += n;
        length -= n;
        chunk -= n;
      }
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
      const bool ok = read(map.data, length);
      gst_buffer_unmap(buffer, &map);
      if (ok) {
        GST_BUFFER_OFFSET_END(buffer) = position;
        gst_app_src_push_buffer(src, g_steal_pointer(&buffer));
        return;
      }
    }
    GST_ELEMENT_ERROR(src, RESOURCE, READ, ("Stream read failed"), (nullptr));
    gst_app_src_end_of_stream(src);
  }
};
