// Opus: a voice goes in and comes out much alike, in few bytes.
#include <opus.h>

#include "sound.h"

int main() {
  constexpr int kFrame = 2 * kBlock;
  int error = 0;
  OpusEncoder* encoder =
      opus_encoder_create(kSecond, 1, OPUS_APPLICATION_VOIP, &error);
  check(encoder && error == OPUS_OK, "no encoder");
  OpusDecoder* decoder = opus_decoder_create(kSecond, 1, &error);
  check(decoder && error == OPUS_OK, "no decoder");
  check(opus_encoder_ctl(encoder, OPUS_SET_BITRATE(32000)) == OPUS_OK,
        "the bit rate is refused");

  const Sound in = voice(130, 0.1, 3);
  Sound out(in.size());
  int bytes = 0;
  for (size_t at = 0; at < in.size(); at += kFrame) {
    unsigned char packet[1500];
    const int size =
        opus_encode_float(encoder, &in[at], kFrame, packet, sizeof packet);
    check(size > 0, "a frame is not encoded");
    bytes += size;
    check(opus_decode_float(decoder, packet, size, &out[at], kFrame, 0) ==
              kFrame,
          "a frame is not decoded");
  }
  const double same = alike(in, out, 1, 2.9);
  std::printf("%s: %d bytes a second, alike %.3f\n", opus_get_version_string(),
              bytes / 3, same);
  check(bytes / 3 < 5000, "too many bytes");
  check(same > 0.95, "another sound comes out");
  opus_encoder_destroy(encoder);
  opus_decoder_destroy(decoder);
}
