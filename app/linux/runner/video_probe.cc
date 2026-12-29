// Offscreen sink benchmark. No window, audio, capture or network. Run only
// via tool/gpu-baseline.py in a quiet slot with permission to use EGL,
// or with --bars --software in tool/gpu-software-check's private display.
#include <dlfcn.h>
#include <epoxy/egl.h>
#include <epoxy/gl.h>
#include <gst/app/gstappsink.h>

#include <algorithm>
#include <atomic>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "video_chroma_test.h"
#include "video_draw.h"
#include "video_texture.h"

namespace {
struct Input {
  VideoTexture* texture;
  std::shared_ptr<video::FilmFrames> film = std::make_shared<video::FilmFrames>();
  std::atomic<uint64_t> delivered{0};

  static GstFlowReturn push(GstAppSink* sink, gpointer data) {
    auto& input = *static_cast<Input*>(data);
    g_autoptr(GstSample) sample =
        input.film->prepare(gst_app_sink_pull_sample(sink));
    if (!video_texture_push(input.texture, sample, input.film))
      return GST_FLOW_ERROR;
    ++input.delivered;
    return GST_FLOW_OK;
  }
};

EGLDisplay assigned_display() {
  // Run inside a namespace exposing only the assigned render node. Never
  // use the default display: it may be another GPU or a software renderer.
  const char* node = g_getenv("LALIA_RENDER_NODE");
  if (!node || !g_str_has_prefix(node, "/dev/dri/renderD"))
    g_error("A render node must be assigned for this run");
  const char* client = eglQueryString(EGL_NO_DISPLAY, EGL_EXTENSIONS);
  if (!client || !g_strstr_len(client, -1, "EGL_EXT_platform_device") ||
      (!g_strstr_len(client, -1, "EGL_EXT_device_base") &&
       !g_strstr_len(client, -1, "EGL_EXT_device_enumeration")))
    g_error("EGL cannot select a device");
  EGLint total = 0;
  g_assert_true(eglQueryDevicesEXT(0, nullptr, &total));
  std::vector<EGLDeviceEXT> devices(total);
  g_assert_true(eglQueryDevicesEXT(total, devices.data(), &total));
  EGLDisplay display = EGL_NO_DISPLAY;
  for (int i = 0; i < total; ++i) {
    const char* extensions = eglQueryDeviceStringEXT(devices[i], EGL_EXTENSIONS);
    if (!extensions ||
        !g_strstr_len(extensions, -1, "EGL_EXT_device_drm_render_node"))
      continue;
    // EGL_DRM_RENDER_NODE_FILE_EXT in EGL_EXT_device_drm_render_node.
    if (g_strcmp0(eglQueryDeviceStringEXT(devices[i], 0x3377), node) != 0)
      continue;
    display =
        eglGetPlatformDisplayEXT(EGL_PLATFORM_DEVICE_EXT, devices[i], nullptr);
    break;
  }
  if (display == EGL_NO_DISPLAY) g_error("No EGL display for %s", node);
  return display;
}

void context(bool software = false) {
  // Only the synthetic checks may use the isolated Mesa software context.
  EGLDisplay display = software ? eglGetDisplay(EGL_DEFAULT_DISPLAY)
                                : assigned_display();
  g_assert_true(eglInitialize(display, nullptr, nullptr));
  EGLint config[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE,
                     EGL_OPENGL_ES2_BIT, EGL_NONE};
  EGLConfig choice;
  EGLint count;
  g_assert_true(eglChooseConfig(display, config, &choice, 1, &count));
  g_assert_cmpint(count, ==, 1);
  // Same request as the pinned Flutter engine. Report what came back.
  EGLint options[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
  EGLContext render =
      eglCreateContext(display, choice, EGL_NO_CONTEXT, options);
  g_assert_true(render != EGL_NO_CONTEXT);
  g_assert_true(
      eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, render));
  const auto* renderer = reinterpret_cast<const char*>(glGetString(GL_RENDERER));
  g_assert_nonnull(renderer);
  const bool cpu = std::strstr(renderer, "llvmpipe") ||
                   std::strstr(renderer, "softpipe");
  if (cpu != software) g_error("Unexpected renderer: %s", renderer);
  fprintf(stderr, "%s: %s; %s\n",
          software ? "software" : g_getenv("LALIA_RENDER_NODE"), renderer,
          glGetString(GL_VERSION));
}

// Read back only these known bars. Never inspect the contents of a film or
// share to decide whether the graphics path works.
void bars() {
  video::Draw draw;
  GLuint read;
  glGenFramebuffers(1, &read);
  glBindFramebuffer(GL_READ_FRAMEBUFFER, read);
  for (auto format : {GST_VIDEO_FORMAT_NV12, GST_VIDEO_FORMAT_P010_10LE,
                      GST_VIDEO_FORMAT_I420, GST_VIDEO_FORMAT_I420_10LE}) {
    for (auto matrix :
         {GST_VIDEO_COLOR_MATRIX_BT601, GST_VIDEO_COLOR_MATRIX_BT709,
          GST_VIDEO_COLOR_MATRIX_BT2020}) {
      for (bool full : {true, false}) {
        GstVideoInfo info;
        g_assert_true(gst_video_info_set_format(&info, format, 54, 18));
        info.colorimetry.matrix = matrix;
        info.colorimetry.range =
            full ? GST_VIDEO_COLOR_RANGE_0_255 : GST_VIDEO_COLOR_RANGE_16_235;
        g_autoptr(GstCaps) caps = gst_video_info_to_caps(&info);
        g_autoptr(GstBuffer) buffer =
            gst_buffer_new_allocate(nullptr, info.size, nullptr);
        GstMapInfo data;
        g_assert_true(gst_buffer_map(buffer, &data, GST_MAP_WRITE));
        double kr, kb;
        g_assert_true(gst_video_color_matrix_get_Kr_Kb(matrix, &kr, &kb));
        const bool ten = GST_VIDEO_INFO_COMP_DEPTH(&info, 0) == 10;
        const int scale = ten ? 4 : 1, max = 256 * scale - 1;
        auto bar = [full](int x, int y) {
          return (x / 6 + y / 6 + int(full)) % 9;
        };
        for (int y = 0; y < 18; ++y) {
          for (int x = 0; x < 54; ++x) {
            const int n = bar(x, y);
            const double r = n == 8 ? .5 : (n & 1);
            const double g = n == 8 ? .5 : ((n >> 1) & 1);
            const double b = n == 8 ? .5 : ((n >> 2) & 1);
            const double luma = kr * r + (1 - kr - kb) * g + kb * b;
            const double range = full ? max : 224 * scale;
            const double codes[] = {
                full ? max * luma : (16 + 219 * luma) * scale,
                128 * scale + range * (b - luma) / (2 - 2 * kb),
                128 * scale + range * (r - luma) / (2 - 2 * kr)};
            for (int c = 0; c < 3; ++c) {
              const int plane =
                  std::min(c, int(GST_VIDEO_INFO_N_PLANES(&info)) - 1);
              const int column = !c                       ? x
                                 : (c == 2 && plane == 1) ? (x | 1)
                                 : GST_VIDEO_INFO_N_PLANES(&info) == 2
                                     ? (x & ~1)
                                     : x / 2;
              auto* pixel = data.data + info.offset[plane] +
                            info.stride[plane] * (c ? y / 2 : y) +
                            column * (ten ? 2 : 1);
              int value = std::clamp(int(codes[c] + .5), 0, max);
              if (format == GST_VIDEO_FORMAT_P010_10LE) value <<= 6;
              pixel[0] = value & 255;
              if (ten) pixel[1] = value >> 8;
            }
          }
        }
        gst_buffer_unmap(buffer, &data);
        g_autoptr(GstSample) sample =
            gst_sample_new(buffer, caps, nullptr, nullptr);
        video::Frame frame;
        frame.film = std::make_shared<video::FilmFrames>();
        g_autoptr(GstSample) first = frame.film->prepare(gst_sample_ref(sample));
        g_assert_true(first == sample);
        g_assert_true(frame.map(first));
        g_assert_true(draw.upload(&frame));
        g_assert_true(draw.used_planes);
        glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                               GL_TEXTURE_2D, draw.output, 0);
        uint8_t pixels[18][54][4];
        glReadPixels(0, 0, 54, 18, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
        g_assert_cmpint(glGetError(), ==, GL_NO_ERROR);
        // Test matrix and range inside each flat tile. check_chroma covers
        // the boundaries, where a filtered sample spans adjacent colours.
        for (int y = 0; y < 18; ++y)
          for (int x = 0; x < 54; ++x)
            for (int c = 0; c < 3; ++c) {
              if (x % 6 == 0 || x % 6 == 5 || y % 6 == 0 || y % 6 == 5)
                continue;
              const int n = bar(x, y);
              const int want = n == 8 ? 128 : ((n >> c) & 1) * 255;
              g_assert_cmpint(abs(pixels[y][x][c] - want), <=, 2);
            }
        if (full) continue;  // also exercise the next same-size subimage
        if (ten && matrix == GST_VIDEO_COLOR_MATRIX_BT2020)
          video::check_hdr(draw, info, buffer);
        // An inherited error belongs to another user of the shared context.
        const auto output = draw.output;
        glPixelStorei(GL_UNPACK_ALIGNMENT, 3);  // GL_INVALID_VALUE
        g_assert_true(draw.upload(&frame));
        g_assert_true(draw.used_planes);
        // An error inside our upload must fall back on the very same frame.
        g_test_expect_message(nullptr, G_LOG_LEVEL_MESSAGE,
                              "Video plane upload failed *using RGBA for this source");
        draw.inject_upload_error = true;
        g_assert_true(draw.upload(&frame));
        draw.inject_upload_error = false;
        g_assert_false(draw.used_planes);
        g_test_assert_expected_messages();
        g_assert_cmpuint(draw.output, ==, output);
        glReadPixels(0, 0, 54, 18, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
        g_assert_cmpint(glGetError(), ==, GL_NO_ERROR);
        auto rgba = frame.rgba();
        g_assert_nonnull(rgba);
        g_assert_cmpmem(pixels, sizeof pixels, rgba->pixels.data[0],
                        sizeof pixels);
        g_autoptr(GstSample) next = frame.film->prepare(gst_sample_ref(sample));
        video::Frame fallback;
        g_assert_true(fallback.map(next));
        g_assert_cmpint(GST_VIDEO_FRAME_FORMAT(&fallback.pixels), ==,
                        GST_VIDEO_FORMAT_RGBA);
        g_assert_true(draw.upload(&fallback));
        g_assert_false(draw.used_planes);
        draw.new_source();
        // Even if the old frame is still held, a new film starts with planes.
        video::FilmFrames reopened;
        g_autoptr(GstSample) fresh = reopened.prepare(gst_sample_ref(sample));
        g_assert_true(fresh == sample);
        video::Frame again;
        g_assert_true(again.map(fresh));
        g_assert_true(draw.upload(&again));
        g_assert_true(draw.used_planes);
      }
    }
  }
  glDeleteFramebuffers(1, &read);
}
}  // namespace

int main(int argc, char** argv) {
  const bool software = argc == 3 && g_str_equal(argv[2], "--software");
  if ((argc == 2 || software) && g_str_equal(argv[1], "--bars")) {
    if (software && (g_file_test("/dev/dri", G_FILE_TEST_EXISTS) ||
                     g_strcmp0(g_getenv("LIBGL_ALWAYS_SOFTWARE"), "1") ||
                     g_strcmp0(g_getenv("EGL_PLATFORM"), "surfaceless")))
      g_error("Run software checks inside the device-free sandbox");
    gst_init(nullptr, nullptr);
    context(software);
    bars();
    video::check_chroma();
    return 0;
  }
  if (argc != 6 || !g_str_equal(argv[1], "--offscreen")) return 2;
  const bool share = g_str_equal(argv[2], "share");
  const bool legacy = g_str_equal(argv[3], "rgba");
  const bool visible = g_str_equal(argv[4], "visible");
  gst_init(nullptr, nullptr);
  context();
  g_autoptr(VideoTexture) texture = video_texture_new();
  Input input{texture};
  g_autoptr(GstElement) pipeline = nullptr;
  g_autoptr(GstElement) sink = nullptr;
  const LaliaFeed* feed = nullptr;
  if (share) {
    auto* module = dlopen(argv[5], RTLD_NOW);
    if (!module) g_error("%s", dlerror());
    using Replay = const LaliaFeed* (*)(bool);
    auto replay = reinterpret_cast<Replay>(dlsym(module, "lalia_replay"));
    g_assert_nonnull(replay);
    feed = replay(legacy);
    video_texture_feed(texture, feed);
    feed->listen(
        feed, [](void* data) { ++static_cast<Input*>(data)->delivered; },
        &input);
  } else {
    std::string description =
        "filesrc name=file ! qtdemux ! multiqueue max-size-time=0 ! ";
    description +=
        g_str_has_prefix(argv[2], "avc") ? "avdec_h264" : "avdec_h265";
    description += " max-threads=2 ! ";
    if (legacy) description += "videoconvert ! video/x-raw,format=RGBA ! ";
    description +=
        "appsink name=frames sync=true qos=true max-lateness=100000000 "
        "max-buffers=1 enable-last-sample=false";
    g_autoptr(GError) error = nullptr;
    pipeline = gst_parse_launch(description.c_str(), &error);
    g_assert_no_error(error);
    g_autoptr(GstElement) file = gst_bin_get_by_name(GST_BIN(pipeline), "file");
    g_object_set(file, "location", argv[5], nullptr);
    sink = gst_bin_get_by_name(GST_BIN(pipeline), "frames");
    g_autoptr(GstBus) messages = gst_element_get_bus(pipeline);
    gst_bus_set_sync_handler(
        messages,
        [](GstBus*, GstMessage* message, gpointer) {
          if (GST_MESSAGE_TYPE(message) == GST_MESSAGE_ERROR) {
            g_autoptr(GError) reason = nullptr;
            gst_message_parse_error(message, &reason, nullptr);
            g_error("Film input failed: %s", reason->message);
          }
          if (GST_MESSAGE_TYPE(message) == GST_MESSAGE_EOS)
            g_error("Film ended before the measurement finished");
          gst_message_unref(message);
          return GST_BUS_DROP;
        },
        nullptr, nullptr);
    GstAppSinkCallbacks callbacks{};
    callbacks.new_sample = Input::push;
    gst_app_sink_set_callbacks(GST_APP_SINK(sink), &callbacks, &input, nullptr);
    g_assert_cmpint(gst_element_set_state(pipeline, GST_STATE_PLAYING), !=,
                    GST_STATE_CHANGE_FAILURE);
  }
  auto snapshot = [&]() {
    guint64 dropped = 0;
    if (sink) {
      g_autoptr(GstStructure) stats = nullptr;
      g_object_get(sink, "stats", &stats, nullptr);
      g_assert_true(gst_structure_get_uint64(stats, "dropped", &dropped));
    }
    const auto frame = video_texture_displayed(texture);
    printf("%" G_GUINT64_FORMAT " %" G_GUINT64_FORMAT " %" G_GUINT64_FORMAT
           " %" G_GUINT64_FORMAT "\n",
           input.delivered.load(), dropped, frame.uploads, frame.plane_draws);
    fflush(stdout);
  };
  // Model a 60 Hz consumer. When late, skip to the current refresh.
  g_autoptr(GstClock) clock = gst_system_clock_obtain();
  const auto start = gst_clock_get_time(clock);
  for (uint64_t tick = 1, sample = 10; sample <= 70;) {
    auto id =
        gst_clock_new_single_shot_id(clock, start + tick * GST_SECOND / 60);
    gst_clock_id_wait(id, nullptr);
    gst_clock_id_unref(id);
    if (visible) {
      uint32_t target, name, width, height;
      g_autoptr(GError) error = nullptr;
      auto* gl = FL_TEXTURE_GL(texture);
      if (!FL_TEXTURE_GL_GET_CLASS(gl)->populate(gl, &target, &name, &width,
                                                 &height, &error))
        g_error("%s", error->message);
      glFlush();
    }
    const auto elapsed = gst_clock_get_time(clock) - start;
    if (elapsed >= sample * GST_SECOND) {
      snapshot();
      sample += 10;  // Also sample DRM memory during the 60-second interval.
    }
    tick = std::max(tick + 1, elapsed * 60 / GST_SECOND + 1);
  }
  // Let the sampler read the process counters before teardown.
  if (getchar() != '\n') return 1;
  if (pipeline) gst_element_set_state(pipeline, GST_STATE_NULL);
  if (feed) {
    feed->listen(feed, nullptr, nullptr);
    video_texture_feed(texture, nullptr);
  }
}
