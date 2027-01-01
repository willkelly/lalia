cmake_minimum_required(VERSION 3.14)
project(runner LANGUAGES CXX)

include(wasapi_check.cmake)
if(LALIA_WINDOWS_VOICE)
  include(voice.cmake)
endif()

# Define the application target. To change its name, change BINARY_NAME in the
# top-level CMakeLists.txt, not the value here, or `flutter run` will no longer
# work.
#
# Any new source files that you add to the application should be added here.
add_executable(${BINARY_NAME} WIN32
  "desktop_data.cpp"
  "desktop_files.cpp"
  "flutter_window.cpp"
  "main.cpp"
  "notify_channel.cpp"
  "pictures.cpp"
  "taskbar.cpp"
  "utils.cpp"
  "win32_window.cpp"
  "${FLUTTER_MANAGED_DIR}/generated_plugin_registrant.cc"
  "Runner.rc"
  "runner.exe.manifest"
)

# Apply the standard set of build settings. This can be removed for applications
# that need different build settings.
apply_standard_settings(${BINARY_NAME})

# Add preprocessor definitions for the build version.
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION=\"${FLUTTER_VERSION}\"")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_MAJOR=${FLUTTER_VERSION_MAJOR}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_MINOR=${FLUTTER_VERSION_MINOR}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_PATCH=${FLUTTER_VERSION_PATCH}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_BUILD=${FLUTTER_VERSION_BUILD}")

# Disable Windows macros that collide with C++ standard library functions.
target_compile_definitions(${BINARY_NAME} PRIVATE "NOMINMAX")

# Add dependency libraries and include directories. Add any application-specific
# dependencies here.
target_link_libraries(${BINARY_NAME} PRIVATE flutter flutter_wrapper_app)
target_link_libraries(${BINARY_NAME} PRIVATE "dwmapi.lib")
target_include_directories(${BINARY_NAME} PRIVATE "${CMAKE_SOURCE_DIR}")

# Only the SDK adapters need C++/WinRT and C++20. Keep Flutter's settings
# (including its choice of C++ standard) on the rest of the runner.
add_library(notifications STATIC notify_activation.cpp notify_setup.cpp
  notify_toast.cpp)
target_compile_features(notifications PRIVATE cxx_std_20)
target_compile_options(notifications PRIVATE /W4 /WX /EHsc /permissive-)
target_compile_definitions(notifications PRIVATE NOMINMAX
  WINVER=0x0A00 _WIN32_WINNT=0x0A00)
target_link_libraries(notifications PRIVATE advapi32 ole32 propsys shell32
  shlwapi uuid windowsapp)
target_link_libraries(${BINARY_NAME} PRIVATE notifications)

# Recording desktop and real Flutter messages. No registration or OS alerts.
add_executable(notify_check EXCLUDE_FROM_ALL notify_channel.cpp
  notify_channel_test.cpp notify_setup_test.cpp notify_click_test.cpp)
target_compile_features(notify_check PRIVATE cxx_std_20)
target_compile_options(notify_check PRIVATE /W4 /WX /EHsc /permissive-)
target_compile_definitions(notify_check PRIVATE NOMINMAX)
target_link_libraries(notify_check PRIVATE flutter_wrapper_app)
set_target_properties(notify_check PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/notify_check")
add_custom_command(TARGET notify_check POST_BUILD
  COMMAND ${CMAKE_COMMAND} -E copy_if_different "${FLUTTER_LIBRARY}"
          "$<TARGET_FILE_DIR:notify_check>" VERBATIM)

# Only the build with the shared queue worker, media bus and WASAPI backend
# can offer a worker to Dart. The ordinary runner has none of these.
set(voice_sources "${CMAKE_CURRENT_SOURCE_DIR}/../../linux/runner")
set(voice_headers "${CMAKE_CURRENT_SOURCE_DIR}/../../../backend/voice")
if(TARGET voice_worker)
  # The worker links the recorder and Opus for both channels.
  target_sources(${BINARY_NAME} PRIVATE voice_channel.cpp voice_settings.cpp
    app_sound.cpp app_sound_sources.cpp app_loopback.cpp)
  target_compile_definitions(${BINARY_NAME} PRIVATE LALIA_VOICE LALIA_APP_SOUND
    WINVER=0x0A00 _WIN32_WINNT=0x0A00)
  target_compile_options(${BINARY_NAME} PRIVATE /utf-8)
  target_include_directories(${BINARY_NAME} PRIVATE "${voice_sources}" "${voice_headers}")
  target_link_libraries(${BINARY_NAME} PRIVATE voice_worker)
endif()

# The player DLL is optional at run time. Its control loop borrows the same
# bus as the voice worker, even when no call is in progress.
if(LALIA_WINDOWS_FILMS)
  if(NOT TARGET voice_worker)
    message(FATAL_ERROR "LALIA_WINDOWS_FILMS requires LALIA_WINDOWS_VOICE")
  endif()
  target_sources(${BINARY_NAME} PRIVATE player_channel.cpp player_library.cpp)
  target_compile_definitions(${BINARY_NAME} PRIVATE LALIA_WINDOWS_FILMS)
endif()

include(../symbols.cmake)
lalia_symbols(${BINARY_NAME} notifications voice_worker apm)

# Only the settings test loads the core, to create a private directory.
# No Flutter engine or device code.
if(EXISTS "${voice_headers}/line.h")
  add_executable(voice_channel_check EXCLUDE_FROM_ALL
    "voice_channel.cpp" "voice_channel_test.cpp"
    "voice_settings.cpp" "voice_settings_test.cpp" "utils.cpp"
    "${voice_sources}/voice_devices.cc" "${voice_sources}/voice_runner.cc")
  apply_standard_settings(voice_channel_check)
  target_compile_definitions(voice_channel_check PRIVATE NOMINMAX)
  target_compile_options(voice_channel_check PRIVATE /utf-8)
  target_include_directories(voice_channel_check PRIVATE "${voice_sources}" "${voice_headers}")
  target_link_libraries(voice_channel_check PRIVATE flutter_wrapper_app)
  set_target_properties(voice_channel_check PROPERTIES
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/voice_channel_check")
  add_custom_command(TARGET voice_channel_check POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different "${FLUTTER_LIBRARY}"
            "$<TARGET_FILE_DIR:voice_channel_check>" VERBATIM)
endif()

# Synthetic library replies and Flutter messages. No engine, player or core.
add_executable(player_channel_check EXCLUDE_FROM_ALL
  "player_channel.cpp" "player_channel_test.cpp")
apply_standard_settings(player_channel_check)
target_compile_definitions(player_channel_check PRIVATE NOMINMAX)
target_link_libraries(player_channel_check PRIVATE flutter_wrapper_app)
set_target_properties(player_channel_check PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/player_channel_check")
add_custom_command(TARGET player_channel_check POST_BUILD
  COMMAND ${CMAKE_COMMAND} -E copy_if_different "${FLUTTER_LIBRARY}"
          "$<TARGET_FILE_DIR:player_channel_check>" VERBATIM)

# Run the Flutter tool portions of the build. This must not be removed.
add_dependencies(${BINARY_NAME} flutter_assemble)

# Synthetic broadcasts on the path channel, without creating a window.
add_executable(time_zone_check EXCLUDE_FROM_ALL time_zone_test.cpp)
apply_standard_settings(time_zone_check)
target_compile_definitions(time_zone_check PRIVATE NOMINMAX)
target_link_libraries(time_zone_check PRIVATE flutter_wrapper_app)
set_target_properties(time_zone_check PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/time_zone_check")
add_custom_command(TARGET time_zone_check POST_BUILD
  COMMAND ${CMAKE_COMMAND} -E copy_if_different "${FLUTTER_LIBRARY}"
          "$<TARGET_FILE_DIR:time_zone_check>" VERBATIM)

# Compile the Windows adapter too, but run only synthetic processes, events
# and samples. This check does not open an endpoint or load Flutter.
add_executable(app_sound_check EXCLUDE_FROM_ALL app_sound_test.cpp
  app_sound_sources.cpp app_loopback.cpp)
target_compile_features(app_sound_check PRIVATE cxx_std_17)
target_compile_definitions(app_sound_check PRIVATE NOMINMAX UNICODE _UNICODE
  WINVER=0x0A00 _WIN32_WINNT=0x0A00)
target_compile_options(app_sound_check PRIVATE /W4 /WX /EHsc)
target_link_libraries(app_sound_check PRIVATE ole32 uuid)
set_target_properties(app_sound_check PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/app_sound_check")

# Clipboard, drops, closing the window and the pixels of a texture. Built
# only by its name, beside the app and never in it.
add_executable(desktop_data_test EXCLUDE_FROM_ALL "desktop_data.cpp" "desktop_data_test.cpp"
  "picture_buffer_test.cpp")
target_compile_features(desktop_data_test PRIVATE cxx_std_17)
target_compile_definitions(desktop_data_test PRIVATE "NOMINMAX" "UNICODE" "_UNICODE")
target_link_libraries(desktop_data_test PRIVATE "ole32.lib" "shell32.lib" "uuid.lib")
set_target_properties(desktop_data_test PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/desktop_data_test")

set_target_properties(wasapi_check PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/wasapi_check")
