cmake_minimum_required(VERSION 3.14)
project(windows-probe CXX)
add_executable(windows-probe probe.cc)
target_compile_features(windows-probe PRIVATE cxx_std_17)
target_compile_definitions(windows-probe PRIVATE UNICODE _UNICODE NOMINMAX)
target_link_libraries(windows-probe PRIVATE
  d3d11 dxgi mfplat mfuuid ole32 runtimeobject user32 gdi32)
