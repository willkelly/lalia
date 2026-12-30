# Can GStreamer's own packages carry Lalia's player on this system, and does
# our code compile here? See tool/parts/player.sh. With Clang on every system:
# Microsoft's compiler does not know GLib's g_autoptr.
# pkg-config must find GStreamer. LIBS also holds the source of Rubber Band.
cmake_minimum_required(VERSION 3.19)
project(player-probe CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
find_package(PkgConfig REQUIRED)
pkg_check_modules(GST REQUIRED IMPORTED_TARGET gstreamer-1.0 gstreamer-app-1.0 gstreamer-audio-1.0
  gstreamer-video-1.0)
find_package(Threads REQUIRED)
set(player "${CMAKE_CURRENT_SOURCE_DIR}/../../../app/player")

# The whole library in one file, with its own Fourier transform and resampler.
add_library(rubberband STATIC "${LIBS}/rubberband/single/RubberBandSingle.cpp")
target_include_directories(rubberband PUBLIC "${LIBS}/rubberband")
target_link_libraries(rubberband PUBLIC Threads::Threads)
if(APPLE)
  # There it takes Apple's Fourier transform.
  target_link_libraries(rubberband PUBLIC "-framework Accelerate")
endif()

add_executable(player_probe probe.cc)
target_link_libraries(player_probe PRIVATE PkgConfig::GST)
# The element that keeps the pitch at another speed, with its own check.
add_executable(tempo_check "${player}/tempo_test.cc" "${player}/tempo.cc")
target_link_libraries(tempo_check PRIVATE PkgConfig::GST rubberband)
if(WIN32)
  foreach(target rubberband player_probe tempo_check)
    target_compile_definitions(${target} PRIVATE NOMINMAX _USE_MATH_DEFINES)
  endforeach()
endif()

option(LALIA_WINDOWS_FILMS "Build the Windows film player DLL" OFF)
if(LALIA_WINDOWS_FILMS)
  if(NOT WIN32 OR NOT MSVC OR NOT CMAKE_CXX_COMPILER_ID STREQUAL "Clang"
      OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "Windows films need the 64-bit ClangCL toolset")
  endif()
  pkg_check_modules(FILM REQUIRED IMPORTED_TARGET
    gstreamer-1.0=1.28.9 gstreamer-pbutils-1.0=1.28.9 gstreamer-tag-1.0=1.28.9)

  # Same files as probe.cc, relative to the directory of the executable.
  set(runner "${player}/../linux/runner")
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
    "${runner}/gst-plugins.txt")
  file(STRINGS "${runner}/gst-plugins.txt" plugins)
  list(TRANSFORM plugins REPLACE "^libgst" "gstreamer-1.0/gst")
  list(TRANSFORM plugins REPLACE "pulseaudio" "wasapi2")
  list(TRANSFORM plugins REPLACE "\\.so$" ".dll")
  list(JOIN plugins ":" modules)

  add_library(lalia_player SHARED
    "${player}/library.cc" "${player}/film_screen.cc"
    "${player}/player.cc" "${player}/tempo.cc"
    "${runner}/media_bus.cc" "${runner}/media_sink.cc")
  set_target_properties(lalia_player PROPERTIES PREFIX "")
  target_compile_definitions(lalia_player PRIVATE NOMINMAX _USE_MATH_DEFINES
    LALIA_WINDOWS_FILMS LALIA_GST_PLUGINS="${modules}")
  target_link_libraries(lalia_player PRIVATE PkgConfig::GST PkgConfig::FILM rubberband)
  add_library(film_sdk INTERFACE)
  target_link_libraries(film_sdk INTERFACE PkgConfig::GST PkgConfig::FILM)
  include("${player}/subtitles.cmake")
  lalia_subtitles(lalia_player film_sdk)
  include("${player}/../windows/symbols.cmake")
  lalia_symbols(lalia_player rubberband)
  lalia_symbols(lalia_subtitles subtitle_drawing ass unibreak)

  # Exercise the exported functions and feed with the bus on the EXE side.
  add_executable(player_dll_check dll_check.cc "${runner}/media_bus.cc")
  target_compile_definitions(player_dll_check PRIVATE NOMINMAX)
  target_include_directories(player_dll_check PRIVATE "${player}" ${GST_INCLUDE_DIRS})
  target_link_libraries(player_dll_check PRIVATE lalia_player)

  # MediaBus contains MSVC STL objects shared with the runner's voice_worker.
  # Use the same dynamic CRT and matching configuration on both sides.
  set_target_properties(lalia_player player_dll_check rubberband PROPERTIES
    MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>DLL")
endif()
