cmake_minimum_required(VERSION 3.19)
project(film_runner LANGUAGES CXX OBJC OBJCXX)

include(../Films.cmake)
if(NOT LALIA_MAC_FILMS OR LALIA_FILM_CHECKS OR LALIA_FILM_CHECK_SOFTWARE)
  message(FATAL_ERROR "The trial needs the window player and the full plugin list")
endif()
include(../Runner/pictures.cmake)
get_filename_component(frameworks "${FLUTTER_MACOS}" DIRECTORY)
add_library(film_channel STATIC)
lalia_add_films(film_channel)
target_compile_options(film_channel PRIVATE "-F${frameworks}")
target_link_libraries(film_channel PRIVATE lalia_pictures)

# Link the same player as the window. The synthetic film uses the in-memory
# mix and no device; packaging checks both slices after relocation.
add_executable(film_check ../FilmChecks/FilmCheck.mm "${runner}/media_bus.cc")
set_target_properties(film_check PROPERTIES OBJCXX_STANDARD 17 OBJCXX_STANDARD_REQUIRED ON)
target_compile_definitions(film_check PRIVATE LALIA_PACKED_CHECK)
target_compile_options(film_check PRIVATE "$<$<COMPILE_LANGUAGE:OBJCXX>:-fobjc-arc>")
target_link_options(film_check PRIVATE -Wl,-headerpad_max_install_names)
target_link_libraries(film_check PRIVATE film_player)

# Xcode owns the executable and its one media_bus.cc. Give its link step
# the same libraries as the native checks and its copy step the same modules
# as the player. All intermediate files belong to this invocation.
list(JOIN plugins "\n" lines)
file(WRITE "${CMAKE_BINARY_DIR}/modules.txt" "${lines}\n")
get_target_property(sdk film_sdk INTERFACE_LINK_LIBRARIES)
set(inputs "$<TARGET_FILE:film_channel>" "$<TARGET_FILE:lalia_pictures>"
    "$<TARGET_FILE:lalia_texture>" "$<TARGET_FILE:film_player>"
    "$<TARGET_FILE:film_tempo>" ${sdk})
list(JOIN inputs "\" \"" flags)
file(GENERATE OUTPUT "${CMAKE_BINARY_DIR}/Film.xcconfig"
  CONTENT "LALIA_FILM_MODULES = ${CMAKE_BINARY_DIR}/modules.txt
LALIA_FILM_LINK = \"${flags}\" -framework Accelerate -framework CoreVideo -Wl,-headerpad_max_install_names
")
