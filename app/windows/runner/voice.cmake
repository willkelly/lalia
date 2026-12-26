# Only the experimental build includes this file. Reuse the sound check's
# static engine and its exact link dependencies. No player or Linux SDK.
set(common "${CMAKE_CURRENT_SOURCE_DIR}/../../linux/runner")
add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/../../../tool/parts/sound"
                 "${CMAKE_CURRENT_BINARY_DIR}/sound" EXCLUDE_FROM_ALL)

# The window registers its channel only when this target exists.
add_library(voice_worker STATIC wasapi_sound.cpp
  "${common}/voice_worker.cc" "${common}/voice_runner.cc"
  "${common}/voice_devices.cc" "${common}/media_bus.cc")
target_compile_features(voice_worker PRIVATE cxx_std_17)
target_compile_options(voice_worker PRIVATE /utf-8 /EHsc)
target_compile_definitions(voice_worker PRIVATE NOMINMAX WINVER=0x0A00
  _WIN32_WINNT=0x0A00)
target_include_directories(voice_worker PUBLIC "${common}"
  "${CMAKE_CURRENT_SOURCE_DIR}/../../../backend/voice")
target_link_libraries(voice_worker PRIVATE apm engine ole32 runtimeobject uuid)
