# From the repository root on a Mac with the pinned Flutter SDK cached:
# cmake -S tool/parts/mac-pictures -B "$OUT" -DCMAKE_OSX_DEPLOYMENT_TARGET=14.0 \
#   -DFLUTTER_MACOS="$FRAMEWORKS/FlutterMacOS.framework"
# cmake --build "$OUT" --target pictures_check
# "$OUT/pictures_check"
cmake_minimum_required(VERSION 3.19)
project(mac-pictures-check LANGUAGES OBJC)

include(../../../app/macos/Runner/pictures.cmake)
add_executable(pictures_check pictures_check.m)
target_compile_options(pictures_check PRIVATE -fobjc-arc -fblocks -Wall -Wextra)
target_link_libraries(pictures_check PRIVATE lalia_pictures)
get_filename_component(frameworks "${FLUTTER_MACOS}" DIRECTORY)
set_target_properties(pictures_check PROPERTIES BUILD_RPATH "${frameworks}")
