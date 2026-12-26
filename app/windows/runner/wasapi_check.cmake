# One target for the runner and tool/parts/sound. It never joins the app.
add_executable(wasapi_check EXCLUDE_FROM_ALL
  "${CMAKE_CURRENT_LIST_DIR}/wasapi_sound.cpp"
  "${CMAKE_CURRENT_LIST_DIR}/wasapi_test.cpp")
target_compile_features(wasapi_check PRIVATE cxx_std_17)
target_compile_definitions(wasapi_check PRIVATE NOMINMAX UNICODE _UNICODE
  WINVER=0x0A00 _WIN32_WINNT=0x0A00)
target_compile_options(wasapi_check PRIVATE /utf-8 /W4 /WX /EHsc)
target_link_libraries(wasapi_check PRIVATE ole32 runtimeobject uuid)
