# Asks each library of tool/voice-libs.sh to do its work once, with invented
# sound. Configure with PKG_CONFIG_PATH=PREFIX/lib/pkgconfig.
cmake_minimum_required(VERSION 3.25)
project(voice_probe LANGUAGES CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(PkgConfig REQUIRED)
pkg_check_modules(OPUS REQUIRED IMPORTED_TARGET opus)
pkg_check_modules(APM REQUIRED IMPORTED_TARGET webrtc-audio-processing-2 absl_base)
pkg_get_variable(PREFIX opus prefix)
find_library(RNNOISE rnnoise PATHS "${PREFIX}/lib" REQUIRED NO_DEFAULT_PATH)

add_executable(codec codec.cc)
target_link_libraries(codec PRIVATE PkgConfig::OPUS)
add_executable(echo echo.cc)
target_include_directories(echo PRIVATE ../../backend/voice)
target_link_libraries(echo PRIVATE PkgConfig::APM)
add_executable(noise noise.cc)
target_include_directories(noise PRIVATE "${PREFIX}/include")
target_link_libraries(noise PRIVATE "${RNNOISE}")
