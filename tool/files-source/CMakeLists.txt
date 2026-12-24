# The program for tool/desktop-files.py on Windows. macOS only needs swiftc.
cmake_minimum_required(VERSION 3.14)
project(files-source CXX)
add_executable(files-source windows.cc)
target_compile_features(files-source PRIVATE cxx_std_17)
target_compile_definitions(files-source PRIVATE UNICODE _UNICODE)
target_link_libraries(files-source PRIVATE gdi32 ole32 shell32 user32 uuid)
