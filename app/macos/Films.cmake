# Include from the native runner build. LIBS is the extracted prefix from
# tool/parts/player-libs.sh. The window supplies media_bus.cc exactly once.
option(LALIA_MAC_FILMS "Build the macOS film channel" OFF)
if(NOT LALIA_MAC_FILMS)
  return()
endif()
if(NOT APPLE OR NOT IS_ABSOLUTE "${LIBS}")
  message(FATAL_ERROR "macOS films need an absolute pinned SDK prefix (LIBS)")
endif()

enable_language(OBJCXX)
set(mac "${CMAKE_CURRENT_LIST_DIR}")
set(shared "${mac}/../player")
set(runner "${mac}/../linux/runner")

# Do not let a .pc file pointing at /Library or a host installation select
# another SDK. Runtime deployment must also relocate the dylib dependencies.
add_library(film_sdk INTERFACE)
target_include_directories(film_sdk SYSTEM INTERFACE
  "${LIBS}/include/gstreamer-1.0" "${LIBS}/include/glib-2.0"
  "${LIBS}/lib/glib-2.0/include")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${mac}/film-libs.txt")
file(STRINGS "${mac}/film-libs.txt" film_libs)
foreach(name IN LISTS film_libs)
  set(dylib "${LIBS}/lib/lib${name}.dylib")
  if(NOT EXISTS "${dylib}")
    message(FATAL_ERROR "Missing ${dylib} in the extracted runtime + devel SDK")
  endif()
  target_link_libraries(film_sdk INTERFACE "${dylib}")
endforeach()

add_library(film_tempo STATIC "${LIBS}/rubberband/single/RubberBandSingle.cpp"
  "${shared}/tempo.cc")
target_include_directories(film_tempo PRIVATE "${LIBS}/rubberband")
target_compile_features(film_tempo PUBLIC cxx_std_17)
target_link_libraries(film_tempo PUBLIC film_sdk "-framework Accelerate")

set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${runner}/gst-plugins.txt")
file(STRINGS "${runner}/gst-plugins.txt" plugins)
list(TRANSFORM plugins REPLACE "\\.so$" ".dylib")
list(TRANSFORM plugins REPLACE "pulseaudio" "osxaudio")
if(LALIA_FILM_CHECKS)
  # No hardware sink in the registry at all, even on a failed handoff.
  list(REMOVE_ITEM plugins libgstosxaudio.dylib)
endif()
if(NOT LALIA_FILM_CHECK_SOFTWARE)
  list(APPEND plugins libgstapplemedia.dylib)
endif()
list(JOIN plugins ":" modules)

add_library(film_player STATIC "${shared}/player.cc" "${runner}/media_sink.cc"
  "${mac}/Runner/FilmPixels.mm")
target_compile_definitions(film_player PUBLIC LALIA_MAC_FILMS=1
  PRIVATE LALIA_GST_PLUGINS="${modules}")
target_compile_options(film_player PRIVATE "$<$<COMPILE_LANGUAGE:OBJCXX>:-fobjc-arc>")
set_target_properties(film_player PROPERTIES OBJCXX_STANDARD 17 OBJCXX_STANDARD_REQUIRED ON)
target_link_libraries(film_player PUBLIC film_tempo "-framework Foundation" "-framework CoreVideo")
include("${shared}/subtitles.cmake")
lalia_subtitles(film_player film_sdk)

# The caller supplies FlutterMacOS and Runner/LaliaTexture.h and links
# LaliaTexture's implementation alongside its voice/pictures adapter.
function(lalia_add_films target)
  target_sources(${target} PRIVATE "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/Runner/LaliaFilms.mm")
  set_source_files_properties("${CMAKE_CURRENT_FUNCTION_LIST_DIR}/Runner/LaliaFilms.mm"
    PROPERTIES COMPILE_OPTIONS "-fobjc-arc")
  set_target_properties(${target} PROPERTIES OBJCXX_STANDARD 17 OBJCXX_STANDARD_REQUIRED ON)
  target_link_libraries(${target} PRIVATE film_player "-framework AppKit")
endfunction()
