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
set(runner "${CMAKE_CURRENT_SOURCE_DIR}/../../../app/linux/runner")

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
add_executable(tempo_check "${runner}/tempo_test.cc" "${runner}/tempo.cc")
target_link_libraries(tempo_check PRIVATE PkgConfig::GST rubberband)
if(WIN32)
  foreach(target rubberband player_probe tempo_check)
    target_compile_definitions(${target} PRIVATE NOMINMAX _USE_MATH_DEFINES)
  endforeach()
endif()
