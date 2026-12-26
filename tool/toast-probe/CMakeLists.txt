cmake_minimum_required(VERSION 3.15)
project(toast-probe LANGUAGES CXX)
add_executable(toast-probe probe.cc)
target_compile_features(toast-probe PRIVATE cxx_std_17)
target_compile_options(toast-probe PRIVATE /permissive-)
target_compile_definitions(toast-probe PRIVATE
  UNICODE _UNICODE NOMINMAX _WIN32_WINNT=0x0A00)
set_property(TARGET toast-probe PROPERTY MSVC_RUNTIME_LIBRARY MultiThreaded)
target_link_libraries(toast-probe PRIVATE
  advapi32 bcrypt ole32 propsys shell32 shlwapi user32 windowsapp)
