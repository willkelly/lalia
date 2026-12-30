# Only the two builds using the extracted 1.28.9 SDK. No search on the host.
enable_language(C)
function(lalia_subtitles player sdk)
  set(src "${CMAKE_CURRENT_FUNCTION_LIST_DIR}")
  set(tool "${src}/../../tool")
  set(renderer "${LIBS}/renderer")
  set(ass "${renderer}/ass")
  set(ub "${renderer}/unibreak")
  set(conf "${CMAKE_CURRENT_BINARY_DIR}/libass")
  file(MAKE_DIRECTORY "${conf}")

  # libunibreak src/Makefile.am and libass/meson.build, portable C sources.
  # The release archive already contains the Unicode tables.
  set(breaks unibreakbase unibreakdef linebreak linebreakdata linebreakdef
      eastasianwidthdef emojidef graphemebreak wordbreak)
  list(TRANSFORM breaks PREPEND "${ub}/")
  list(TRANSFORM breaks APPEND ".c")
  add_library(unibreak STATIC ${breaks})
  target_include_directories(unibreak PUBLIC "${ub}")

  set(files ass ass_arabic_charmap ass_bitmap ass_bitmap_engine ass_blur ass_cache
      ass_drawing ass_filesystem ass_font ass_fontselect ass_library ass_outline
      ass_parse ass_rasterizer ass_render ass_render_api ass_shaper ass_string
      ass_strtod ass_utils c/c_be_blur c/c_blend_bitmaps c/c_blur c/c_rasterizer)
  if(APPLE)
    list(APPEND files ass_coretext)
    set(provider "#define CONFIG_CORETEXT 1\n#define HAVE_STRNDUP 1")
    set(platform "-framework ApplicationServices" "-framework CoreFoundation")
  else()
    list(APPEND files ass_directwrite)
    set(provider "#define CONFIG_DIRECTWRITE 1")
    set(platform gdi32)
  endif()
  file(WRITE "${conf}/config.h" "${provider}
#define HAVE_STRDUP 1
#define CONFIG_UNIBREAK 1
#define CONFIG_LARGE_TILES 0
#define CONFIG_SOURCEVERSION \"0.17.5\"
")
  list(TRANSFORM files PREPEND "${ass}/")
  list(TRANSFORM files APPEND ".c")
  add_library(ass STATIC ${files})
  target_include_directories(ass PRIVATE "${ass}" "${conf}"
    "${LIBS}/include/harfbuzz" "${LIBS}/include/fribidi"
    PUBLIC "${renderer}" "${LIBS}/include" "${LIBS}/include/freetype2")
  target_link_libraries(ass PRIVATE unibreak ${platform})
  foreach(name freetype harfbuzz fribidi avcodec avutil)
    if(APPLE)
      target_link_libraries(ass PUBLIC "${LIBS}/lib/lib${name}.dylib")
    else()
      target_link_libraries(ass PUBLIC "${LIBS}/lib/${name}.lib")
    endif()
  endforeach()

  add_library(subtitle_drawing STATIC "${src}/subtitles.cc" "${src}/subtitle_text.cc"
    "${src}/subtitle_bitmaps.cc")
  target_link_libraries(subtitle_drawing PUBLIC ass ${sdk})
  add_library(lalia_subtitles SHARED "${src}/subtitle_module.cc")
  target_link_libraries(lalia_subtitles PRIVATE subtitle_drawing)
  add_dependencies(${player} lalia_subtitles)
  target_sources(${player} PRIVATE "${src}/subtitle_loader.cc")
  target_compile_definitions(${player} PUBLIC LALIA_SUBTITLES LALIA_SUBTITLE_MODULE)

  add_executable(picture_libs "${tool}/picture-libs.cc")
  target_link_libraries(picture_libs PRIVATE ${sdk})
  add_executable(subtitle_libs "${tool}/subtitle-libs.c")
  target_link_libraries(subtitle_libs PRIVATE ass)
  add_executable(subtitle_text_check "${src}/subtitle_text_test.cc")
  add_executable(subtitle_layer_check "${src}/subtitles_test.cc")
  target_link_libraries(subtitle_text_check PRIVATE subtitle_drawing)
  target_link_libraries(subtitle_layer_check PRIVATE subtitle_drawing)

  set(checks picture_libs subtitle_libs subtitle_text_check subtitle_layer_check)
  foreach(target ass unibreak subtitle_drawing lalia_subtitles ${checks})
    set_target_properties(${target} PROPERTIES C_STANDARD 11 CXX_STANDARD 17
      C_VISIBILITY_PRESET hidden CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
    if(WIN32)
      target_compile_definitions(${target} PRIVATE NOMINMAX _USE_MATH_DEFINES)
      target_compile_options(${target} PRIVATE /utf-8)
      set_target_properties(${target} PROPERTIES
        MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>DLL")
    endif()
  endforeach()
  if(APPLE)
    foreach(target lalia_subtitles ${checks})
      target_link_options(${target} PRIVATE -Wl,-headerpad_max_install_names -Wl,-dead_strip)
    endforeach()
  endif()
endfunction()
