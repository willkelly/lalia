cmake_minimum_required(VERSION 3.13)
project(runner LANGUAGES CXX)

# Define the application target. To change its name, change BINARY_NAME in the
# top-level CMakeLists.txt, not the value here, or `flutter run` will no longer
# work.
#
# Any new source files that you add to the application should be added here.
add_executable(${BINARY_NAME}
  "app_menu.cc"
  "app_menu_channel.cc"
  "chime.cc"
  "main.cc"
  "my_application.cc"
  "notifier.cc"
  "notify.cc"
  "path_chooser.cc"
  "full_screen.cc"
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
find_package(Threads REQUIRED)
target_link_libraries(${BINARY_NAME} PRIVATE Threads::Threads ${CMAKE_DL_LIBS})
add_executable(notifier_check EXCLUDE_FROM_ALL
  notifier_test.cc notifier.cc chime.cc)
apply_standard_settings(notifier_check)
target_link_libraries(notifier_check PRIVATE PkgConfig::GTK Threads::Threads
  ${CMAKE_DL_LIBS})
# The sound library that the check loads instead of the computer's.
add_library(chime_test_pulse MODULE EXCLUDE_FROM_ALL chime_test_pulse.cc)
apply_standard_settings(chime_test_pulse)
target_link_libraries(chime_test_pulse PRIVATE Threads::Threads)
# It starts a message bus of its own and never talks to the session's.
add_custom_target(check_notifier
  COMMAND notifier_check $<TARGET_FILE:chime_test_pulse>
  DEPENDS notifier_check chime_test_pulse)
add_executable(app_menu_check EXCLUDE_FROM_ALL app_menu_test.cc app_menu.cc)
apply_standard_settings(app_menu_check)
target_link_libraries(app_menu_check PRIVATE PkgConfig::GTK)
add_custom_target(check_app_menu COMMAND app_menu_check DEPENDS app_menu_check)
# Only the private dbus-daemon and GIO; no desktop or voice engine.
add_executable(talk_portal_check EXCLUDE_FROM_ALL
  talk_portal_test.cc talk_portal.cc)
apply_standard_settings(talk_portal_check)
target_link_libraries(talk_portal_check PRIVATE PkgConfig::GTK)
add_custom_target(check_talk_portal
  COMMAND talk_portal_check DEPENDS talk_portal_check USES_TERMINAL)
if(LALIA_MEDIA)
  include(media.cmake)
endif()

target_include_directories(${BINARY_NAME} PRIVATE "${CMAKE_SOURCE_DIR}")
