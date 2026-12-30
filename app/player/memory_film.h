#pragma once

#include <atomic>
#include <cstring>
#include <utility>

#include "../../backend/api/film.h"
#include "player.h"

// The owner interrupts before dropping the stream. A header read can still
// be returning on another thread. It keeps the endpoint, never the player.
class MemoryFilm final : public FilmStream {
 public:
  static std::unique_ptr<FilmStream> take(LaliaTakeFilmStream take,
                                          int64_t session, int64_t film) {
    if (!take || film < 0 || film > UINT32_MAX) return nullptr;
    auto stream = take(session, static_cast<uint32_t>(film));
    if (!stream.state) return nullptr;
    return std::unique_ptr<FilmStream>(new MemoryFilm(stream));
  }

  ~MemoryFilm() override { interrupt(); }

  bool request(guint64 offset, guint32 length) override {
    const auto& api = endpoint_->api;
    return api.request(api.state, offset, length);
  }

  bool receive_exact(guint8* out, guint32 length) override {
    const auto& api = endpoint_->api;
    return api.receive_exact(api.state, out, length);
  }

  void interrupt() override {
    const auto& api = endpoint_->api;
    if (!interrupted_.exchange(true)) api.interrupt(api.state);
  }

  GSource* probe(std::function<void(bool)> done) override {
    if (!request(0, header_size)) return nullptr;
    // Only the owning context can dispatch this source or destroy it on
    // close. The reader can only make it ready, including after destruction.
    static GSourceFuncs functions = {
        nullptr, nullptr,
        [](GSource*, GSourceFunc run, gpointer data) { return run(data); },
        nullptr, nullptr, nullptr};
    g_autoptr(GSource) source = g_source_new(&functions, sizeof(GSource));
    done_ = std::move(done);
    g_source_set_callback(
        source,
        [](gpointer data) -> gboolean {
          auto& film = *static_cast<MemoryFilm*>(data);
          auto done = std::move(film.done_);
          const bool ok = film.endpoint_->received.load();
          if (ok)
            std::memcpy(film.header, film.endpoint_->bytes, film.header_size);
          done(ok);  // May destroy the film.
          return G_SOURCE_REMOVE;
        },
        this, nullptr);
    g_source_attach(source, g_main_context_get_thread_default());

    struct Read {
      std::shared_ptr<Endpoint> endpoint;
      GSource* source;
      guint32 size;
      ~Read() { g_source_unref(source); }
    };
    auto* read = new Read{endpoint_, g_source_ref(source), header_size};
    g_autoptr(GThread) worker = g_thread_try_new(
        "film-header",
        [](gpointer data) -> gpointer {
          std::unique_ptr<Read> read(static_cast<Read*>(data));
          auto& e = *read->endpoint;
          e.received.store(e.api.receive_exact(e.api.state, e.bytes,
                                               read->size));
          g_source_set_ready_time(read->source, 0);
          return nullptr;
        },
        read, nullptr);
    if (!worker) {
      delete read;
      g_source_destroy(source);
      return nullptr;
    }
    return source;
  }

 private:
  struct Endpoint {
    explicit Endpoint(LaliaFilmStream stream) : api(stream) {}
    ~Endpoint() { api.release(api.state); }
    const LaliaFilmStream api;
    guint8 bytes[sizeof(FilmStream::header)];
    std::atomic<bool> received{false};
  };
  explicit MemoryFilm(LaliaFilmStream stream)
      : endpoint_(std::make_shared<Endpoint>(stream)) {}
  const std::shared_ptr<Endpoint> endpoint_;
  std::atomic<bool> interrupted_{false};
  std::function<void(bool)> done_;
};
