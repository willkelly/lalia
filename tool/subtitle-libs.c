// Check the actual renderer and decoders, before putting them in a player.
#include <ass/ass.h>
#include <libavcodec/avcodec.h>
#include <libavutil/mem.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// ASS/SSA normally go straight from Matroska to libass. Check the SDK's
// decoder contract too: keep the event format and the entire dialogue.
// A WebVTT cue may carry settings separately; those aren't dialogue.
static int check_dialogue(const AVCodec *codec) {
  static const char header[] =
      "[Script Info]\nScriptType: v4.00+\n[Events]\n"
      "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
  static const char dialogue[] = "42,1,Sign,,0,0,0,,First, second";
  static const char settings[] = "line:80%";
  const int vtt = codec->id == AV_CODEC_ID_WEBVTT;
  const char *line = vtt ? "A short cue" : dialogue;
  AVCodecContext *context = avcodec_alloc_context3(codec);
  AVPacket *packet = av_packet_alloc();
  AVSubtitle sub = {0};
  int ok = 0, got = 0;
  if (!context || !packet || av_new_packet(packet, (int)strlen(line)) < 0)
    goto done;
  memcpy(packet->data, line, packet->size);
  if (vtt) {
    uint8_t *data = av_packet_new_side_data(
        packet, AV_PKT_DATA_WEBVTT_SETTINGS, sizeof(settings) - 1);
    if (!data) goto done;
    memcpy(data, settings, sizeof(settings) - 1);
  } else {
    context->extradata_size = sizeof(header) - 1;
    context->extradata = av_mallocz(context->extradata_size + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!context->extradata) goto done;
    memcpy(context->extradata, header, context->extradata_size);
  }
  if (avcodec_open2(context, codec, NULL) < 0 ||
      avcodec_decode_subtitle2(context, &sub, &got, packet) < 0 || !got ||
      sub.num_rects != 1 || !sub.rects[0]->ass)
    goto done;
  if (vtt) {
    size_t size = 0;
    const uint8_t *data = av_packet_get_side_data(packet, AV_PKT_DATA_WEBVTT_SETTINGS, &size);
    ok = data && size == sizeof(settings) - 1 && !memcmp(data, settings, size) &&
         strstr(sub.rects[0]->ass, line) && !strstr(sub.rects[0]->ass, settings);
  } else {
    ok = context->subtitle_header && context->subtitle_header_size == sizeof(header) - 1 &&
         !memcmp(context->subtitle_header, header, sizeof(header) - 1) &&
         !strcmp(sub.rects[0]->ass, dialogue);
  }
done:
  avsubtitle_free(&sub);
  av_packet_free(&packet);
  avcodec_free_context(&context);
  return ok;
}

// A truncated sequence header cannot describe a VC-1 picture.
static int check_vc1(void) {
  const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_VC1);
  if (!codec || strcmp(codec->name, "vc1")) return 0;
  AVCodecContext *context = avcodec_alloc_context3(codec);
  if (!context) return 0;
  const uint8_t header[] = {0, 0, 1, 0x0f};
  context->extradata = av_mallocz(sizeof(header) + AV_INPUT_BUFFER_PADDING_SIZE);
  int rejected = 0;
  if (context->extradata) {
    memcpy(context->extradata, header, sizeof(header));
    context->extradata_size = sizeof(header);
    rejected = avcodec_open2(context, codec, NULL) == AVERROR_INVALIDDATA;
  }
  avcodec_free_context(&context);
  return rejected;
}

int main(void) {
#if defined(_WIN32) || defined(__APPLE__)
  // The SDK's gst-libav already uses this shared Meson build. No libavformat
  // input, URL or network protocol passes through the subtitle renderer.
  const int expected = avcodec_version() == AV_VERSION_INT(61, 19, 100);
#else
  const int expected = strstr(avcodec_configuration(), "--disable-network") != NULL;
#endif
  if (ass_library_version() != 0x01705000 || !expected) {
    fputs("Unexpected libass or FFmpeg build\n", stderr);
    return 1;
  }
  ASS_Library *library = ass_library_init();
  if (!library) return 1;
  ASS_DefaultFontProvider *providers = NULL;
  size_t count;
  ass_get_available_font_providers(library, &providers, &count);
  // NONE, AUTODETECT and exactly one system provider.
#ifdef _WIN32
  const ASS_DefaultFontProvider provider = ASS_FONTPROVIDER_DIRECTWRITE;
#elif defined(__APPLE__)
  const ASS_DefaultFontProvider provider = ASS_FONTPROVIDER_CORETEXT;
#else
  const ASS_DefaultFontProvider provider = ASS_FONTPROVIDER_FONTCONFIG;
#endif
  int ok = count == 3 && providers[2] == provider;
  free(providers);
  ASS_Track *track = ass_new_track(library);
  if (!track || ass_track_set_feature(track, ASS_FEATURE_WRAP_UNICODE, 1)) {
    fputs("Missing Unicode line breaks\n", stderr);
    ok = 0;
  }
  if (track) ass_free_track(track);
  ass_library_done(library);
  if (!ok) {
    fputs("Expected the desktop font provider and Unicode line breaks\n", stderr);
    return 1;
  }
  // FFmpeg's configure calls the mov_text decoder movtext.
  const char *names[] = {"subrip", "ass", "ssa", "webvtt", "mov_text",
                         "pgssub", "dvdsub", NULL};
  for (const char **name = names; *name; ++name) {
    const AVCodec *codec = avcodec_find_decoder_by_name(*name);
    if (!codec || codec->type != AVMEDIA_TYPE_SUBTITLE) {
      fprintf(stderr, "Missing subtitle decoder: %s\n", *name);
      return 1;
    }
    if ((!strcmp(*name, "ass") || !strcmp(*name, "ssa") || !strcmp(*name, "webvtt")) &&
        !check_dialogue(codec)) {
      fprintf(stderr, "Unexpected dialogue, header or side data: %s\n", *name);
      return 1;
    }
    printf("Subtitle decoder: %s\n", *name);
  }
  if (!check_vc1()) {
    fputs("Missing VC-1 decoder or unexpected damaged-header result\n", stderr);
    return 1;
  }
  puts("VC-1 decoder rejected the truncated sequence header");
  return 0;
}
