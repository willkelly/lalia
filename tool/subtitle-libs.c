// Check the actual renderer and decoders, before putting them in a player.
#include <ass/ass.h>
#include <libavcodec/avcodec.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
  if (ass_library_version() != 0x01705000 ||
      !strstr(avcodec_configuration(), "--disable-network")) {
    fputs("Unexpected libass version or FFmpeg network configuration\n", stderr);
    return 1;
  }
  ASS_Library *library = ass_library_init();
  if (!library) return 1;
  ASS_DefaultFontProvider *providers = NULL;
  size_t count;
  ass_get_available_font_providers(library, &providers, &count);
  // NONE, AUTODETECT and exactly one system provider.
  int ok = count == 3 && providers[2] == ASS_FONTPROVIDER_FONTCONFIG;
  free(providers);
  ASS_Track *track = ass_new_track(library);
  if (!track || ass_track_set_feature(track, ASS_FEATURE_WRAP_UNICODE, 1)) {
    fputs("Missing Unicode line breaks\n", stderr);
    ok = 0;
  }
  if (track) ass_free_track(track);
  ass_library_done(library);
  if (!ok) {
    fputs("Expected Fontconfig and Unicode line breaks\n", stderr);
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
    printf("Subtitle decoder: %s\n", *name);
  }
  return 0;
}
