cmake_minimum_required(VERSION 3.14)
project(runner LANGUAGES CXX)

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
  "pictures.cpp"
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

# Run the Flutter tool portions of the build. This must not be removed.
add_dependencies(${BINARY_NAME} flutter_assemble)

# The W2 runner supplies the same recorder and Opus as the voice worker.
# A runner without it keeps the missing-channel response.
function(target_app_sound runner recorder)
  target_sources(${runner} PRIVATE app_sound.cpp app_sound_sources.cpp
    app_loopback.cpp)
  target_compile_definitions(${runner} PRIVATE LALIA_APP_SOUND
    WINVER=0x0A00 _WIN32_WINNT=0x0A00)
  target_link_libraries(${runner} PRIVATE ${recorder} ole32 uuid)
endfunction()
if(TARGET voice_engine)
  target_app_sound(${BINARY_NAME} voice_engine)
endif()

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
