# Builds RNNoise with every compiler; its own build is for autotools only.
# tool/voice-libs.sh puts this into the source.
cmake_minimum_required(VERSION 3.16)
project(rnnoise LANGUAGES C)

add_library(rnnoise STATIC
  src/denoise.c src/rnn.c src/pitch.c src/kiss_fft.c src/celt_lpc.c src/nnet.c
  src/nnet_default.c src/parse_lpcnet_weights.c src/rnnoise_data.c
  src/rnnoise_tables.c)
target_include_directories(rnnoise PRIVATE include src)
set_target_properties(rnnoise PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)

# For processors of ARM the release asks for a header of Opus that it does not
# bring along, and uses only this of it.
file(WRITE "${CMAKE_BINARY_DIR}/arm/os_support.h"
  "#include <string.h>\n#define OPUS_CLEAR(to, n) memset((to), 0, (n) * sizeof(*(to)))\n")
target_include_directories(rnnoise PRIVATE "${CMAKE_BINARY_DIR}/arm")

# It chooses the fastest code for the processor when it starts.
if(CMAKE_SYSTEM_PROCESSOR MATCHES "x86_64|AMD64")
  target_sources(rnnoise PRIVATE src/x86/x86_dnn_map.c src/x86/x86cpu.c
                 src/x86/nnet_sse4_1.c src/x86/nnet_avx2.c)
  target_compile_definitions(rnnoise PRIVATE RNN_ENABLE_X86_RTCD)
  if(MSVC)
    # This compiler does not tell the code that every such processor has SSE2.
    target_compile_definitions(rnnoise PRIVATE __SSE__ __SSE2__)
    set(sse4_1 -D__SSE4_1__)
    set(avx2 /arch:AVX2)
  else()
    target_compile_definitions(rnnoise PRIVATE CPU_INFO_BY_C)
    set(sse4_1 -msse4.1)
    set(avx2 -mavx -mfma -mavx2)
  endif()
  set_source_files_properties(src/x86/nnet_sse4_1.c PROPERTIES COMPILE_OPTIONS "${sse4_1}")
  set_source_files_properties(src/x86/nnet_avx2.c PROPERTIES COMPILE_OPTIONS "${avx2}")
endif()

install(TARGETS rnnoise ARCHIVE DESTINATION lib)
install(FILES include/rnnoise.h DESTINATION include)

# The app finds it as it finds the one of Guix.
file(WRITE "${CMAKE_BINARY_DIR}/rnnoise.pc" "prefix=${CMAKE_INSTALL_PREFIX}

Name: rnnoise
Description: RNN-based noise suppression
Version: 0.2
Libs: -L\${prefix}/lib -lrnnoise
Libs.private: -lm
Cflags: -I\${prefix}/include
")
install(FILES "${CMAKE_BINARY_DIR}/rnnoise.pc" DESTINATION lib/pkgconfig)
