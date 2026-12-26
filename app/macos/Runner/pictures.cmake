# Opt in by including this fragment in a macOS build with OBJC enabled.
# FLUTTER_MACOS is the full path to the SDK's FlutterMacOS.framework.
# Films need only lalia_texture. Neither library installs a channel itself.
if(NOT EXISTS "${FLUTTER_MACOS}/Headers/FlutterMacOS.h")
  message(FATAL_ERROR "Set FLUTTER_MACOS to the path of FlutterMacOS.framework")
endif()

add_library(lalia_texture STATIC EXCLUDE_FROM_ALL "${CMAKE_CURRENT_LIST_DIR}/LaliaTexture.m")
target_include_directories(lalia_texture PUBLIC "${CMAKE_CURRENT_LIST_DIR}")
target_link_libraries(lalia_texture PUBLIC "${FLUTTER_MACOS}"
  "-framework CoreVideo" "-framework Foundation")

add_library(lalia_pictures STATIC EXCLUDE_FROM_ALL "${CMAKE_CURRENT_LIST_DIR}/LaliaPictures.m")
target_link_libraries(lalia_pictures PUBLIC lalia_texture "-framework CoreFoundation")
foreach(target lalia_texture lalia_pictures)
  target_compile_options(${target} PRIVATE -fobjc-arc -fblocks -Wall -Wextra)
endforeach()
