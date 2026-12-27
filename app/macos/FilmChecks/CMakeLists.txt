cmake_minimum_required(VERSION 3.19)
project(film_checks LANGUAGES CXX OBJCXX)
set(LALIA_FILM_CHECKS ON)
option(LALIA_FILM_CHECK_SOFTWARE "Exclude VideoToolbox from the registry" OFF)
include(../Films.cmake)
if(NOT LALIA_MAC_FILMS)
  message(FATAL_ERROR "Use -DLALIA_MAC_FILMS=ON for this private check")
endif()

add_executable(film_check FilmCheck.mm "${runner}/media_bus.cc")
set_target_properties(film_check PROPERTIES OBJCXX_STANDARD 17 OBJCXX_STANDARD_REQUIRED ON)
target_compile_options(film_check PRIVATE "$<$<COMPILE_LANGUAGE:OBJCXX>:-fobjc-arc>")
target_link_libraries(film_check PRIVATE film_player)
if(LALIA_FILM_CHECK_SOFTWARE)
  target_compile_definitions(film_check PRIVATE LALIA_FILM_CHECK_SOFTWARE)
endif()

# Existing deterministic check of the same memory reader under blocked
# probes, overlapping flushes, sleep, cancellation and terminal close.
add_executable(stream_check "${shared}/library_check.cc" "${shared}/library.cc"
  "${shared}/player.cc" "${runner}/media_sink.cc" "${runner}/media_bus.cc")
target_compile_definitions(stream_check PRIVATE LALIA_PLAYER_LIBRARY_CHECK LALIA_MAC_FILMS)
target_link_libraries(stream_check PRIVATE film_tempo)
add_executable(tempo_check "${shared}/tempo_test.cc")
target_link_libraries(tempo_check PRIVATE film_tempo)

add_executable(picked_sound_check PickedSoundCheck.mm)
set_target_properties(picked_sound_check PROPERTIES OBJCXX_STANDARD 17 OBJCXX_STANDARD_REQUIRED ON)
target_compile_options(picked_sound_check PRIVATE -fobjc-arc -Wall -Wextra -Werror)
target_link_libraries(picked_sound_check PRIVATE "-framework Foundation")

# Optional compile of the real Flutter boundary without starting an engine.
# Use M3's actual header from the integrated sources.
if(FLUTTER_FRAMEWORKS)
  enable_language(OBJC)
  add_library(film_channel STATIC)
  lalia_add_films(film_channel)
  target_compile_options(film_channel PRIVATE "-F${FLUTTER_FRAMEWORKS}")
  target_sources(film_check PRIVATE "${mac}/Runner/LaliaTexture.m")
  set_source_files_properties("${mac}/Runner/LaliaTexture.m" PROPERTIES COMPILE_OPTIONS "-fobjc-arc")
  target_compile_options(film_check PRIVATE "-F${FLUTTER_FRAMEWORKS}")
  target_compile_definitions(film_check PRIVATE LALIA_FILM_CHECK_TEXTURE)
endif()
