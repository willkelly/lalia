cmake_minimum_required(VERSION 3.13)
project(runner LANGUAGES CXX)

# Define the application target. To change its name, change BINARY_NAME in the
# top-level CMakeLists.txt, not the value here, or `flutter run` will no longer
# work.
#
# Any new source files that you add to the application should be added here.
add_executable(${BINARY_NAME}
  "main.cc"
  "my_application.cc"
  "voice_channel.cc"
  "path_chooser.cc"
  "player.cc"
  "video_texture.cc"
  "${FLUTTER_MANAGED_DIR}/generated_plugin_registrant.cc"
)

# Apply the standard set of build settings. This can be removed for applications
# that need different build settings.
apply_standard_settings(${BINARY_NAME})

# Add preprocessor definitions for the application ID.
add_definitions(-DAPPLICATION_ID="${APPLICATION_ID}")

# The launch probe reads the same list. The packer checks the compiled
# list against the variables its wrapper overrides.
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS launch-keys.txt)
file(STRINGS launch-keys.txt launch_keys)
list(JOIN launch_keys ":" launch_keys)
target_compile_definitions(${BINARY_NAME} PRIVATE LALIA_LAUNCH_KEYS="${launch_keys}")

# Add dependency libraries. Add any application-specific dependencies here.
target_link_libraries(${BINARY_NAME} PRIVATE flutter)
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::GTK)
pkg_check_modules(GST REQUIRED IMPORTED_TARGET gstreamer-app-1.0 gstreamer-video-1.0 gstreamer-audio-1.0)
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::GST)

pkg_check_modules(APM REQUIRED IMPORTED_TARGET webrtc-audio-processing-2>=2.1 absl_base)
pkg_check_modules(OPUS REQUIRED IMPORTED_TARGET opus>=1.5)
pkg_check_modules(PULSE REQUIRED IMPORTED_TARGET libpulse)
set(voice_dir "${CMAKE_CURRENT_SOURCE_DIR}/../../../backend/voice")
add_library(voice_apm OBJECT "${voice_dir}/apm.cc")
target_compile_features(voice_apm PRIVATE cxx_std_17)
target_compile_options(voice_apm PRIVATE -Wall -Werror)
target_link_libraries(voice_apm PRIVATE PkgConfig::APM)

set(voice_target "${CMAKE_CURRENT_BINARY_DIR}/voice-target")
set(voice_archive "${voice_target}/release/liblalia_voice.a")
# Cargo tracks its own sources, features and compiler inputs. Build the
# same optimized DSP for both debug and release runners.
add_custom_target(voice_rust
  COMMAND cargo build --release --frozen --lib --features opus
          --target-dir "${voice_target}"
  WORKING_DIRECTORY "${voice_dir}"
  BYPRODUCTS "${voice_archive}"
  VERBATIM)
add_library(voice_engine INTERFACE)
add_dependencies(voice_engine voice_rust)
target_include_directories(voice_engine INTERFACE "${voice_dir}")
target_link_libraries(voice_engine INTERFACE "${voice_archive}" PkgConfig::OPUS
                      ${CMAKE_DL_LIBS} pthread m)
add_library(media_bus STATIC media_bus.cc)
apply_standard_settings(media_bus)
target_link_libraries(media_bus PUBLIC PkgConfig::GST PRIVATE voice_engine)
add_library(voice_worker STATIC voice_worker.cc voice_devices.cc)
apply_standard_settings(voice_worker)
target_link_libraries(voice_worker PRIVATE voice_apm voice_engine PkgConfig::PULSE media_bus)
target_link_libraries(${BINARY_NAME} PRIVATE voice_worker PkgConfig::PULSE)
add_executable(worker_check EXCLUDE_FROM_ALL voice_worker_test.cc voice_worker.cc voice_devices.cc)
target_compile_definitions(worker_check PRIVATE LALIA_VOICE_CHECK)
apply_standard_settings(worker_check)
target_link_libraries(worker_check PRIVATE voice_apm voice_engine PkgConfig::PULSE media_bus)

add_executable(voice_check EXCLUDE_FROM_ALL "${voice_dir}/apm_test.cc")
target_link_libraries(voice_check PRIVATE voice_apm)
add_executable(engine_check EXCLUDE_FROM_ALL "${voice_dir}/engine_test.cc")
apply_standard_settings(engine_check)
target_link_libraries(engine_check PRIVATE voice_engine voice_apm)
add_library(voice_link OBJECT voice_link.cc)
apply_standard_settings(voice_link)
target_link_libraries(voice_link PRIVATE PkgConfig::GTK)
target_link_libraries(${BINARY_NAME} PRIVATE voice_link)
add_executable(link_check EXCLUDE_FROM_ALL voice_link_test.cc)
apply_standard_settings(link_check)
target_link_libraries(link_check PRIVATE voice_link PkgConfig::GTK)
add_custom_target(check_voice COMMAND voice_check COMMAND engine_check COMMAND link_check
                  COMMAND worker_check --handoff
                  DEPENDS voice_check engine_check link_check worker_check)

# Outside the Guix build shell the temporary profile no longer supplies
# GST_PLUGIN_SYSTEM_PATH. Load just the modules the player uses.
set(plugin_dir "$ENV{GUIX_ENVIRONMENT}/lib/gstreamer-1.0")
set(plugins coreelements app videoconvertscale audioconvert audioresample volume
            autodetect pulseaudio alsa matroska ogg isomp4 vpx theora
            vorbis opus avi libav)
if(DEFINED ENV{GUIX_ENVIRONMENT})
  # CMake drops the build RPATH at install time. The Guix linker does
  # not infer a runtime directory from imported targets' absolute paths.
  set_property(TARGET ${BINARY_NAME} APPEND PROPERTY INSTALL_RPATH
               ${GST_LIBRARY_DIRS} ${APM_LIBRARY_DIRS}
               ${OPUS_LIBRARY_DIRS} ${PULSE_LIBRARY_DIRS})
  foreach(plugin IN LISTS plugins)
    set(module "${plugin_dir}/libgst${plugin}.so")
    if(NOT EXISTS "${module}")
      message(FATAL_ERROR "Missing GStreamer module ${module}")
    endif()
    get_filename_component(real_module "${module}" REALPATH)
    list(APPEND plugin_files "${real_module}")
  endforeach()
  string(REPLACE ";" ":" plugin_path "${plugin_files}")
  target_compile_definitions(${BINARY_NAME} PRIVATE LALIA_GST_PLUGINS="${plugin_path}")
endif()

target_include_directories(${BINARY_NAME} PRIVATE "${CMAKE_SOURCE_DIR}")
