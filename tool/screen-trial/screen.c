/* An invented screen of one colour for desktop.py. As a real desktop does, it
 * draws only when something on it changes, and then exactly once: when a
 * capture starts, after a new colour, and after a new size as soon as there are
 * buffers for it. That one
 * picture is sent as soon as a buffer is free.
 *
 *     screen WIDTH HEIGHT RED GREEN BLUE
 *
 * It prints the number of its PipeWire node, and then reads lines such as
 * "paint 200 40 40" and "resize 800 600". */
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>

struct screen {
  struct pw_main_loop *loop;
  struct pw_stream *stream;
  /* Of the last format that both sides agreed on. */
  uint32_t width, height;
  uint8_t colour[4];
  bool told;
  struct spa_source *buffers, *refresh;
  /* Something changed that no picture shows yet. */
  bool due;
};

static const struct spa_pod *format(struct spa_pod_builder *b, uint32_t width,
                                    uint32_t height) {
  return spa_pod_builder_add_object(
      b, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat, SPA_FORMAT_mediaType,
      SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype,
      SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), SPA_FORMAT_VIDEO_format,
      SPA_POD_Id(SPA_VIDEO_FORMAT_BGRx), SPA_FORMAT_VIDEO_size,
      SPA_POD_Rectangle(&SPA_RECTANGLE(width, height)),
      SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
      SPA_FORMAT_VIDEO_maxFramerate,
      SPA_POD_CHOICE_RANGE_Fraction(&SPA_FRACTION(60, 1), &SPA_FRACTION(1, 1),
                                    &SPA_FRACTION(60, 1)));
}

static void process(void *data) {
  struct screen *s = data;
  if (!s->due) return;
  struct pw_buffer *b = pw_stream_dequeue_buffer(s->stream);
  if (b == NULL) {
    /* None is free. The display draws again after 16 ms. */
    struct timespec next = {.tv_nsec = 16 * SPA_NSEC_PER_MSEC};
    pw_loop_update_timer(pw_main_loop_get_loop(s->loop), s->refresh, &next,
                         NULL, false);
    return;
  }
  struct spa_data *d = &b->buffer->datas[0];
  uint32_t size = s->width * s->height * 4;
  if (d->data != NULL && d->maxsize >= size) {
    for (uint32_t i = 0; i < size; i += 4)
      memcpy((uint8_t *)d->data + i, s->colour, 4);
    d->chunk->offset = 0;
    d->chunk->stride = (int32_t)(s->width * 4);
    d->chunk->size = size;
    s->due = false;
  }
  pw_stream_queue_buffer(s->stream, b);
}

static void state_changed(void *data, enum pw_stream_state old,
                          enum pw_stream_state state, const char *error) {
  struct screen *s = data;
  (void)old;
  if (state == PW_STREAM_STATE_ERROR) {
    fprintf(stderr, "screen: %s\n", error);
    pw_main_loop_quit(s->loop);
  }
  if (state == PW_STREAM_STATE_PAUSED && !s->told) {
    s->told = true;
    printf("%u\n", pw_stream_get_node_id(s->stream));
    fflush(stdout);
  }
  if (state == PW_STREAM_STATE_STREAMING) {
    s->due = true;
    pw_stream_trigger_process(s->stream);
  }
}

static void param_changed(void *data, uint32_t id, const struct spa_pod *param) {
  struct screen *s = data;
  struct spa_video_info_raw info = {0};
  if (param == NULL || id != SPA_PARAM_Format ||
      spa_format_video_raw_parse(param, &info) < 0)
    return;
  s->width = info.size.width;
  s->height = info.size.height;
  s->due = true;
  uint8_t room[512];
  struct spa_pod_builder b = SPA_POD_BUILDER_INIT(room, sizeof(room));
  const struct spa_pod *params[1] = {spa_pod_builder_add_object(
      &b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
      SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 8),
      SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1), SPA_PARAM_BUFFERS_size,
      SPA_POD_Int((int32_t)(s->width * s->height * 4)),
      SPA_PARAM_BUFFERS_stride, SPA_POD_Int((int32_t)(s->width * 4)))};
  pw_stream_update_params(s->stream, params, 1);
}

/* It comes once for each buffer of a new size. */
static void buffer_added(void *data, struct pw_buffer *buffer) {
  struct screen *s = data;
  (void)buffer;
  pw_loop_signal_event(pw_main_loop_get_loop(s->loop), s->buffers);
}

static void draw(void *data, uint64_t count) {
  struct screen *s = data;
  (void)count;
  /* A desktop does not draw for a capture that is not running yet. */
  if (s->due && pw_stream_get_state(s->stream, NULL) == PW_STREAM_STATE_STREAMING)
    pw_stream_trigger_process(s->stream);
}

static const struct pw_stream_events events = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = state_changed,
    .param_changed = param_changed,
    .add_buffer = buffer_added,
    .process = process,
};

static void obey(struct screen *s, const char *line) {
  uint32_t width, height;
  uint8_t r, g, b;
  if (sscanf(line, "paint %hhu %hhu %hhu", &r, &g, &b) == 3) {
    memcpy(s->colour, (uint8_t[]){b, g, r, 0}, 4);
    s->due = true;
    draw(s, 1);
  } else if (sscanf(line, "resize %u %u", &width, &height) == 2) {
    uint8_t room[512];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(room, sizeof(room));
    const struct spa_pod *params[1] = {format(&builder, width, height)};
    pw_stream_update_params(s->stream, params, 1);
  }
}

static void heard(void *data, int fd, uint32_t mask) {
  struct screen *s = data;
  static char room[80];
  static size_t held;
  (void)mask;
  ssize_t n = read(fd, room + held, sizeof(room) - 1 - held);
  if (n <= 0) {
    pw_main_loop_quit(s->loop);
    return;
  }
  held += (size_t)n;
  room[held] = 0;
  /* The rest of a line that is cut here comes with the next read. */
  char *line = room, *end;
  while ((end = strchr(line, '\n')) != NULL) {
    *end = 0;
    obey(s, line);
    line = end + 1;
  }
  held -= (size_t)(line - room);
  memmove(room, line, held);
}

int main(int argc, char **argv) {
  struct screen s = {0};
  uint32_t width, height;
  if (argc != 6 || sscanf(argv[1], "%u", &width) != 1 ||
      sscanf(argv[2], "%u", &height) != 1 ||
      sscanf(argv[3], "%hhu", &s.colour[2]) != 1 ||
      sscanf(argv[4], "%hhu", &s.colour[1]) != 1 ||
      sscanf(argv[5], "%hhu", &s.colour[0]) != 1)
    return 2;
  pw_init(&argc, &argv);
  s.loop = pw_main_loop_new(NULL);
  s.stream = pw_stream_new_simple(
      pw_main_loop_get_loop(s.loop), "lalia-invented-screen",
      pw_properties_new(PW_KEY_MEDIA_CLASS, "Video/Source", NULL), &events, &s);
  uint8_t room[512];
  struct spa_pod_builder b = SPA_POD_BUILDER_INIT(room, sizeof(room));
  const struct spa_pod *params[1] = {format(&b, width, height)};
  if (pw_stream_connect(s.stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
                        PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS,
                        params, 1) < 0)
    return 1;
  pw_loop_add_io(pw_main_loop_get_loop(s.loop), STDIN_FILENO, SPA_IO_IN, false,
                 heard, &s);
  s.buffers = pw_loop_add_event(pw_main_loop_get_loop(s.loop), draw, &s);
  s.refresh = pw_loop_add_timer(pw_main_loop_get_loop(s.loop), draw, &s);
  pw_main_loop_run(s.loop);
  pw_stream_destroy(s.stream);
  pw_main_loop_destroy(s.loop);
  return 0;
}
