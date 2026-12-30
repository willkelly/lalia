#pragma once

#include <gst/app/gstappsrc.h>

#include <algorithm>
#include <mutex>
#include <utility>

#include "player.h"

// The core answers "offset, length" with exactly that many bytes.
// While a film loads, an answer can take as long as it likes. A seek flushes
// the pull that waits: a question of length 0 gives it up, and the core
// answers it at once with as many bytes, which mean nothing.
class StreamInput {
 public:
  StreamInput(std::unique_ptr<FilmStream> stream, guint64 size)
      : stream(std::move(stream)), size(size) {}
  void interrupt() { stream->interrupt(); }

#ifdef LALIA_MAC_FILMS
  // A decoder failed during opening. Drain a pending answer and prevent
  // further questions, even if the old demuxer flushes again on its way out.
  void retire() {
    std::lock_guard<std::mutex> lock(turn);
    retired = true;
    if (!flushing && waits && !stream->request(0, 0)) stream->interrupt();
    flushing = true;
  }

  // Only after the old pipeline has stopped, on the player's thread.
  std::unique_ptr<StreamInput> reopen() {
    return std::make_unique<StreamInput>(std::move(stream), size);
  }
  const guint8* header() const { return stream->header; }
  guint32 header_size() const { return stream->header_size; }
#endif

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
    // FLUSH_STOP is serialized. Ask for upstream events as well as flushes
    // so the next pull can ask again, even after repeated FLUSH_START.
    gst_pad_add_probe(
        pad, static_cast<GstPadProbeType>(GST_PAD_PROBE_TYPE_EVENT_UPSTREAM |
                                          GST_PAD_PROBE_TYPE_EVENT_FLUSH),
        [](GstPad*, GstPadProbeInfo* info, gpointer data) {
          auto type = GST_EVENT_TYPE(GST_PAD_PROBE_INFO_EVENT(info));
          if (type == GST_EVENT_FLUSH_START || type == GST_EVENT_FLUSH_STOP)
            static_cast<StreamInput*>(data)->flush(type == GST_EVENT_FLUSH_START);
          return GST_PAD_PROBE_OK;
        },
        this, nullptr);
  }

 private:
  std::unique_ptr<FilmStream> stream;
  const guint64 size;
  guint64 position = 0;
  static constexpr guint max_request = 1024 * 1024;
  std::mutex turn;
  // Both under `turn`.
  bool waits = false;
  bool flushing = false;
#ifdef LALIA_MAC_FILMS
  bool retired = false;
#endif

  void flush(bool starts) {
    std::lock_guard<std::mutex> lock(turn);
#ifdef LALIA_MAC_FILMS
    if (retired) return;
#endif
    if (starts && !flushing && waits && !stream->request(0, 0))
      stream->interrupt();
    flushing = starts;
  }

  // False once a flush has begun: nobody wants the answer.
  bool ask(guint32 length) {
    std::lock_guard<std::mutex> lock(turn);
    waits = !flushing && stream->request(position, length);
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

  bool read(guint8* out, guint length) {
    // A random-access pull needs one complete buffer, even when a demuxer
    // asks for a sample larger than one protocol request.
    while (length) {
      guint chunk = std::min(length, guint(max_request));
      if (!ask(chunk)) return false;
      if (!stream->receive_exact(out, chunk)) return false;
      out += chunk;
      position += chunk;
      length -= chunk;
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
