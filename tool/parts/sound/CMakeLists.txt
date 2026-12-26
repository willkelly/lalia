# The tests of backend/voice without the app, as app/linux/runner/media.cmake
# builds them for Linux. Configure with PKG_CONFIG_PATH=PREFIX/lib/pkgconfig.
cmake_minimum_required(VERSION 3.22)
project(sound LANGUAGES C CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Fault copies need only the compiler and the Windows SDK.
option(WASAPI_ONLY "Configure only the synthetic Windows sound check" OFF)
if(WIN32 OR WASAPI_ONLY)
  if(NOT WIN32 OR NOT CMAKE_CXX_COMPILER_ID STREQUAL "MSVC" OR
     NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "wasapi_check requires 64-bit Windows and MSVC")
  endif()
  if(NOT TARGET wasapi_check)
    include("${CMAKE_CURRENT_SOURCE_DIR}/../../../app/windows/runner/wasapi_check.cmake")
  endif()
  if(WASAPI_ONLY)
    return()
  endif()
endif()

if(MSVC)
  # Its headers leave M_PI out otherwise.
  add_compile_definitions(_USE_MATH_DEFINES NOMINMAX)
else()
  add_compile_options(-Wall)
endif()

find_package(PkgConfig REQUIRED)
find_package(Threads REQUIRED)
pkg_check_modules(APM REQUIRED IMPORTED_TARGET webrtc-audio-processing-2>=2.1 absl_base)
pkg_check_modules(OPUS REQUIRED IMPORTED_TARGET opus>=1.5)
pkg_get_variable(PREFIX opus prefix)
find_library(RNNOISE rnnoise PATHS "${PREFIX}/lib" REQUIRED NO_DEFAULT_PATH)

set(voice "${CMAKE_CURRENT_SOURCE_DIR}/../../../backend/voice")
set(target "${CMAKE_CURRENT_BINARY_DIR}/voice")
set(archive "${target}/release/${CMAKE_STATIC_LIBRARY_PREFIX}lalia_voice${CMAKE_STATIC_LIBRARY_SUFFIX}")
add_custom_target(rust
  COMMAND cargo build --release --locked --lib --features opus,strong --target-dir "${target}"
  WORKING_DIRECTORY "${voice}"
  BYPRODUCTS "${archive}"
  VERBATIM)

add_library(engine INTERFACE)
add_dependencies(engine rust)
target_link_libraries(engine INTERFACE "${archive}" PkgConfig::APM PkgConfig::OPUS "${RNNOISE}"
                      ${CMAKE_DL_LIBS} Threads::Threads)
if(WIN32)
  # What `rustc --print native-static-libs` names.
  target_link_libraries(engine INTERFACE kernel32 advapi32 bcrypt ntdll userenv ws2_32 dbghelp)
elseif(NOT APPLE)
  target_link_libraries(engine INTERFACE m)
  target_link_options(engine INTERFACE LINKER:-z,noexecstack)
endif()
add_library(apm OBJECT "${voice}/apm.cc" "${voice}/noise.cc")
target_include_directories(apm PRIVATE "${PREFIX}/include")
target_link_libraries(apm PRIVATE PkgConfig::APM)
include(worker.cmake)
foreach(test apm_test engine_test)
  add_executable(${test} "${voice}/${test}.cc")
  target_link_libraries(${test} PRIVATE apm engine)
endforeach()
