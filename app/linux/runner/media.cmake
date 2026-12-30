# The local player and the voice engine, with their checks.
target_compile_definitions(${BINARY_NAME} PRIVATE LALIA_MEDIA LALIA_SUBTITLES)
target_sources(${BINARY_NAME} PRIVATE
  "voice_channel.cc"
  "talk_portal.cc"
  "talk_portal_channel.cc"
  "app_sound_channel.cc"
  "../../player/player.cc"
  "../../player/subtitles.cc"
  "../../player/subtitle_bitmaps.cc"
  "../../player/subtitle_text.cc"
  "player_channel.cc"
  "video_frame.cc"
  "video_draw.cc"
  "video_texture.cc"
  "picture_channel.cc"
  "screen_awake.cc"
  $<TARGET_OBJECTS:idle_inhibit>)
# How Wayland is asked to leave the screen on.
enable_language(C)
pkg_check_modules(WAYLAND REQUIRED IMPORTED_TARGET wayland-client)
pkg_get_variable(wayland_protocols wayland-protocols pkgdatadir)
find_program(wayland_scanner wayland-scanner REQUIRED)
set(idle_xml "${wayland_protocols}/unstable/idle-inhibit/idle-inhibit-unstable-v1.xml")
set(idle_dir "${CMAKE_CURRENT_BINARY_DIR}/wayland")
file(MAKE_DIRECTORY "${idle_dir}")
add_custom_command(
  OUTPUT "${idle_dir}/idle-inhibit-client.h" "${idle_dir}/idle-inhibit.c"
  COMMAND ${wayland_scanner} client-header "${idle_xml}" "${idle_dir}/idle-inhibit-client.h"
  COMMAND ${wayland_scanner} private-code "${idle_xml}" "${idle_dir}/idle-inhibit.c"
  DEPENDS "${idle_xml}" VERBATIM)
add_library(idle_inhibit OBJECT "${idle_dir}/idle-inhibit.c" "${idle_dir}/idle-inhibit-client.h")
target_link_libraries(idle_inhibit PRIVATE PkgConfig::WAYLAND)
target_include_directories(${BINARY_NAME} PRIVATE "${idle_dir}")
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::WAYLAND)
add_dependencies(${BINARY_NAME} idle_inhibit)

pkg_check_modules(GST REQUIRED IMPORTED_TARGET gstreamer-app-1.0 gstreamer-video-1.0 gstreamer-audio-1.0
  gstreamer-pbutils-1.0 gstreamer-tag-1.0)
pkg_check_modules(EPOXY REQUIRED IMPORTED_TARGET epoxy)
pkg_check_modules(TEXT REQUIRED IMPORTED_TARGET libass=0.17.5 libunibreak=8.0.1 libavcodec libavutil
  fontconfig freetype2 fribidi harfbuzz)
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::TEXT)
add_executable(subtitle_text_check EXCLUDE_FROM_ALL
  ../../player/subtitle_text_test.cc ../../player/subtitle_text.cc)
apply_standard_settings(subtitle_text_check)
target_link_libraries(subtitle_text_check PRIVATE PkgConfig::GST PkgConfig::TEXT)
add_executable(subtitle_layer_check EXCLUDE_FROM_ALL
  ../../player/subtitles_test.cc ../../player/subtitles.cc
  ../../player/subtitle_text.cc ../../player/subtitle_bitmaps.cc)
apply_standard_settings(subtitle_layer_check)
target_link_libraries(subtitle_layer_check PRIVATE PkgConfig::GST PkgConfig::TEXT)
add_custom_target(check_subtitle_text
  COMMAND subtitle_text_check "${CMAKE_CURRENT_SOURCE_DIR}/../../fonts"
  COMMAND subtitle_layer_check "${CMAKE_CURRENT_SOURCE_DIR}/../../fonts"
  DEPENDS subtitle_text_check subtitle_layer_check)
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::GST PkgConfig::EPOXY)
add_executable(video_frame_check EXCLUDE_FROM_ALL video_frame_test.cc video_frame.cc)
apply_standard_settings(video_frame_check)
target_link_libraries(video_frame_check PRIVATE PkgConfig::GST)
add_executable(video_texture_check EXCLUDE_FROM_ALL video_texture_test.cc
  video_texture.cc video_frame.cc)
apply_standard_settings(video_texture_check)
target_compile_definitions(video_texture_check PRIVATE LALIA_PLAYER_CHECK)
target_link_libraries(video_texture_check PRIVATE flutter PkgConfig::GST
  PkgConfig::GTK PkgConfig::EPOXY ${CMAKE_DL_LIBS})
# Only for an explicitly scheduled offscreen measurement. Never run in check_voice.
add_executable(video_probe EXCLUDE_FROM_ALL video_probe.cc video_texture.cc
  video_draw.cc video_frame.cc)
apply_standard_settings(video_probe)
target_compile_definitions(video_probe PRIVATE LALIA_PLAYER_CHECK)
target_link_libraries(video_probe PRIVATE flutter PkgConfig::GST PkgConfig::GTK
  PkgConfig::EPOXY ${CMAKE_DL_LIBS})

pkg_check_modules(APM REQUIRED IMPORTED_TARGET webrtc-audio-processing-2>=2.1 absl_base)
pkg_check_modules(RNNOISE REQUIRED IMPORTED_TARGET rnnoise>=0.2)
pkg_check_modules(OPUS REQUIRED IMPORTED_TARGET opus>=1.5)
pkg_check_modules(PULSE REQUIRED IMPORTED_TARGET libpulse)
pkg_check_modules(BAND REQUIRED IMPORTED_TARGET rubberband>=3)
set(voice_dir "${CMAKE_CURRENT_SOURCE_DIR}/../../../backend/voice")
add_library(voice_apm OBJECT "${voice_dir}/apm.cc" "${voice_dir}/noise.cc")
target_compile_features(voice_apm PRIVATE cxx_std_17)
target_compile_options(voice_apm PRIVATE -Wall -Werror)
target_link_libraries(voice_apm PRIVATE PkgConfig::APM PkgConfig::RNNOISE)

set(voice_target "${CMAKE_CURRENT_BINARY_DIR}/voice-target")
set(voice_archive "${voice_target}/release/liblalia_voice.a")
# Cargo tracks its own sources, features and compiler inputs. Build the
# same optimized DSP for both debug and release runners.
add_custom_target(voice_rust
  COMMAND cargo build --release --frozen --lib --features opus,strong
          --target-dir "${voice_target}"
  WORKING_DIRECTORY "${voice_dir}"
  BYPRODUCTS "${voice_archive}"
  VERBATIM)
add_library(voice_engine INTERFACE)
add_dependencies(voice_engine voice_rust)
target_include_directories(voice_engine INTERFACE "${voice_dir}")
target_link_libraries(voice_engine INTERFACE "${voice_archive}" PkgConfig::OPUS
                      ${CMAKE_DL_LIBS} pthread m)
# The assembler files of tract do not say that they need no executable stack.
target_link_options(voice_engine INTERFACE LINKER:-z,noexecstack)
add_library(media_bus STATIC media_bus.cc media_sink.cc)
apply_standard_settings(media_bus)
target_link_libraries(media_bus PUBLIC PkgConfig::GST)
add_library(voice_worker STATIC voice_worker.cc voice_devices.cc voice_settings.cc pulse_sound.cc)
target_include_directories(voice_worker PUBLIC "${voice_dir}")
apply_standard_settings(voice_worker)
target_compile_definitions(voice_worker PRIVATE LALIA_VOICE_GLIB)
target_link_libraries(voice_worker PRIVATE voice_apm voice_engine PkgConfig::PULSE media_bus)
add_library(app_sound STATIC app_sound.cc)
target_include_directories(app_sound PUBLIC "${voice_dir}")
apply_standard_settings(app_sound)
target_link_libraries(app_sound PRIVATE voice_engine PkgConfig::PULSE PkgConfig::GST)
target_link_libraries(${BINARY_NAME} PRIVATE voice_worker app_sound PkgConfig::PULSE)
# GTK's flags show every name of the program to the libraries it loads. The
# Opus in here is not for the one inside a plug-in.
target_link_options(${BINARY_NAME} PRIVATE LINKER:--exclude-libs,ALL)
add_executable(worker_check EXCLUDE_FROM_ALL voice_worker_test.cc voice_worker.cc voice_devices.cc voice_settings.cc pulse_sound.cc)
target_compile_definitions(worker_check PRIVATE LALIA_VOICE_CHECK LALIA_VOICE_GLIB)
apply_standard_settings(worker_check)
target_link_libraries(worker_check PRIVATE voice_apm voice_engine PkgConfig::PULSE media_bus)
target_link_options(worker_check PRIVATE LINKER:--wrap=lalia_apm_create,--wrap=lalia_apm_pause,--wrap=lalia_apm_capture
  LINKER:--wrap=lalia_device_echoes,--wrap=lalia_device_played
  LINKER:--wrap=pa_stream_write,--wrap=pa_stream_peek,--wrap=pa_stream_connect_playback
  LINKER:--wrap=pa_stream_flush,--wrap=pa_stream_drop,--wrap=pa_stream_readable_size
  LINKER:--wrap=pa_stream_writable_size,--wrap=pa_stream_cork,--wrap=pa_stream_get_timing_info
  LINKER:--wrap=pa_stream_set_underflow_callback,--wrap=pa_stream_set_overflow_callback
  LINKER:--wrap=lalia_device_capture)

# The same worker against a sound system that does not exist.
add_executable(rules_check EXCLUDE_FROM_ALL voice_rules_test.cc made_sound.cc
  voice_worker.cc voice_devices.cc)
apply_standard_settings(rules_check)
# The engine archive also contains the real suppressor. Give the doubles
# their own names even when Rust puts both in the same object file.
foreach(operation create destroy turn state slowest)
  target_compile_definitions(rules_check PRIVATE
    lalia_noise_${operation}=made_noise_${operation})
endforeach()
target_link_libraries(rules_check PRIVATE voice_engine PkgConfig::PULSE media_bus)

# For tool/linux-sound.py. What a recording brings stays in the program.
add_executable(sound_check EXCLUDE_FROM_ALL app_sound_test.cc app_sound.cc)
target_compile_definitions(sound_check PRIVATE LALIA_VOICE_CHECK)
apply_standard_settings(sound_check)
# GTK for GIO, with which it opens a link. Not every GStreamer brings that along.
target_link_libraries(sound_check PRIVATE voice_engine PkgConfig::PULSE PkgConfig::GST PkgConfig::GTK)
target_link_options(sound_check PRIVATE
  LINKER:--wrap=lalia_recording_create,--wrap=lalia_recording_destroy
  LINKER:--wrap=lalia_recording_pump
  LINKER:--wrap=lalia_recording_hear,--wrap=lalia_recording_rest
  LINKER:--wrap=lalia_recording_plays)

add_executable(delay_check EXCLUDE_FROM_ALL voice_delay_test.cc)
apply_standard_settings(delay_check)
target_link_libraries(delay_check PRIVATE PkgConfig::PULSE)
add_executable(voice_check EXCLUDE_FROM_ALL "${voice_dir}/apm_test.cc")
target_compile_features(voice_check PRIVATE cxx_std_17)
# It compares our echo control with the one of WebRTC itself.
target_link_libraries(voice_check PRIVATE voice_apm voice_engine PkgConfig::APM)
add_executable(engine_check EXCLUDE_FROM_ALL "${voice_dir}/engine_test.cc")
apply_standard_settings(engine_check)
target_link_libraries(engine_check PRIVATE voice_engine voice_apm)
add_library(voice_runner OBJECT voice_runner.cc)
target_include_directories(voice_runner PUBLIC "${voice_dir}")
apply_standard_settings(voice_runner)
add_library(sleep_lock OBJECT sleep_lock.cc)
apply_standard_settings(sleep_lock)
target_link_libraries(sleep_lock PRIVATE PkgConfig::GTK)
add_library(tempo OBJECT ../../player/tempo.cc)
apply_standard_settings(tempo)
target_link_libraries(tempo PUBLIC PkgConfig::GST PRIVATE PkgConfig::BAND)
target_link_libraries(${BINARY_NAME} PRIVATE voice_runner sleep_lock tempo PkgConfig::BAND)
add_executable(tempo_check EXCLUDE_FROM_ALL ../../player/tempo_test.cc)
apply_standard_settings(tempo_check)
target_link_libraries(tempo_check PRIVATE tempo PkgConfig::BAND)
add_executable(runner_check EXCLUDE_FROM_ALL voice_runner_test.cc)
apply_standard_settings(runner_check)
target_link_libraries(runner_check PRIVATE voice_runner pthread)
# Needs dbus-daemon for its private bus.
add_executable(sleep_check EXCLUDE_FROM_ALL sleep_lock_test.cc)
apply_standard_settings(sleep_check)
target_link_libraries(sleep_check PRIVATE sleep_lock PkgConfig::GTK)
add_custom_target(check_voice
                  COMMAND ${CMAKE_COMMAND} -E env "LALIA_NOISE_MODEL=${LALIA_NOISE_MODEL}" $<TARGET_FILE:voice_check>
                  COMMAND engine_check COMMAND runner_check COMMAND delay_check
                  COMMAND worker_check --handoff COMMAND rules_check 1 300
                  COMMAND tempo_check
                  DEPENDS voice_check engine_check runner_check delay_check worker_check
                          rules_check tempo_check sound_check)

# A package brings the modules that the player uses, and loads nothing else.
# With LALIA_PLUGINS_BESIDE=1 the packer puts them into lib/gstreamer-1.0
# beside the program. The Guix pack names them by their place in the store.
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS gst-plugins.txt)
file(STRINGS gst-plugins.txt plugins)
if("$ENV{LALIA_PLUGINS_BESIDE}")
  list(TRANSFORM plugins PREPEND "lib/gstreamer-1.0/" OUTPUT_VARIABLE plugin_files)
endif()
if(DEFINED ENV{GUIX_ENVIRONMENT})
  # CMake drops the build RPATH at install time. The Guix linker does
  # not infer a runtime directory from imported targets' absolute paths.
  set_property(TARGET ${BINARY_NAME} APPEND PROPERTY INSTALL_RPATH
               ${GST_LIBRARY_DIRS} ${EPOXY_LIBRARY_DIRS} ${APM_LIBRARY_DIRS} ${RNNOISE_LIBRARY_DIRS}
               ${OPUS_LIBRARY_DIRS} ${PULSE_LIBRARY_DIRS}
               ${WAYLAND_LIBRARY_DIRS} ${BAND_LIBRARY_DIRS} ${TEXT_LIBRARY_DIRS})
  if(NOT plugin_files)
    # The Guix profile lacks our transport modules with Blu-ray DTS.
    list(REMOVE_ITEM plugins libgstmpegtsdemux.so libgstvideoparsersbad.so)
    foreach(plugin IN LISTS plugins)
      set(module "$ENV{GUIX_ENVIRONMENT}/lib/gstreamer-1.0/${plugin}")
      if(NOT EXISTS "${module}")
        message(FATAL_ERROR "Missing GStreamer module ${module}")
      endif()
      get_filename_component(real_module "${module}" REALPATH)
      list(APPEND plugin_files "${real_module}")
    endforeach()
  endif()
endif()
if(plugin_files)
  string(REPLACE ";" ":" plugin_path "${plugin_files}")
  target_compile_definitions(${BINARY_NAME} PRIVATE LALIA_GST_PLUGINS="${plugin_path}")
endif()
