#pragma once

#include <fcntl.h>
#include <glib-unix.h>
#include <sys/socket.h>
#include <unistd.h>

#include <cerrno>
#include <utility>

#include "../../player/player.h"

class FilmSocket final : public FilmStream {
 public:
  explicit FilmSocket(int socket) : fd(socket) {}
  FilmSocket(const FilmSocket&) = delete;
  FilmSocket& operator=(const FilmSocket&) = delete;
  ~FilmSocket() override { close(fd); }
  void interrupt() override { shutdown(fd, SHUT_RDWR); }

  GSource* probe(std::function<void(bool)> done) override {
    // The core reads at its own pace. A stalled header must leave both
    // the main loop and the seek workers free.
    if (fcntl(fd, F_SETFL, O_NONBLOCK) != 0 || !request(0, sizeof(header)))
      return nullptr;
    ready = std::move(done);
    g_autoptr(GSource) source = g_unix_fd_source_new(fd, G_IO_IN);
    GUnixFDSourceFunc read = [](int, GIOCondition, gpointer data) -> gboolean {
      auto* socket = static_cast<FilmSocket*>(data);
      auto status = socket->read_header();
      if (status == G_IO_STATUS_AGAIN) return G_SOURCE_CONTINUE;
      // Completion can close the player and destroy this socket.
      auto done = std::move(socket->ready);
      done(status == G_IO_STATUS_NORMAL);
      return G_SOURCE_REMOVE;
    };
    g_source_set_callback(source, G_SOURCE_FUNC(read), this, nullptr);
    g_source_attach(source, g_main_context_get_thread_default());
    return source;
  }

  bool request(guint64 offset, guint32 length) override {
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

  bool receive_exact(guint8* out, guint32 length) override {
    while (length) {
      auto n = recv(fd, out, length, 0);
      if (n < 0 && errno == EINTR) continue;
      if (n <= 0) return false;
      out += n;
      length -= n;
    }
    return true;
  }

 private:
  const int fd;
  size_t received = 0;
  std::function<void(bool)> ready;

  GIOStatus read_header() {
    auto n = recv(fd, header + received, sizeof(header) - received, 0);
    if (n < 0 && (errno == EAGAIN || errno == EINTR)) return G_IO_STATUS_AGAIN;
    if (n <= 0) return G_IO_STATUS_ERROR;
    received += n;
    if (received < sizeof(header)) return G_IO_STATUS_AGAIN;
    return fcntl(fd, F_SETFL, 0) == 0 ? G_IO_STATUS_NORMAL : G_IO_STATUS_ERROR;
  }
};
