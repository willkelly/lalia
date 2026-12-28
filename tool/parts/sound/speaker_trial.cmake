# Never part of a normal build or install. Only the negative control uses
# the changed worker. Both targets use the same render hooks and judge.
find_package(Python3 REQUIRED COMPONENTS Interpreter)
set(windows "${CMAKE_CURRENT_LIST_DIR}/../../../app/windows/runner")
add_custom_target(trial_copies
  COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_LIST_DIR}/speaker_trial.py"
          "${CMAKE_CURRENT_BINARY_DIR}"
  BYPRODUCTS "${CMAKE_CURRENT_BINARY_DIR}/wait_for_output.cc"
             "${CMAKE_CURRENT_BINARY_DIR}/trial_output.cpp"
  VERBATIM)
foreach(trial speaker_trial speaker_fault)
  add_executable(${trial} EXCLUDE_FROM_ALL "${CMAKE_CURRENT_LIST_DIR}/speaker_trial.cc"
    "${common}/voice_runner.cc" "${common}/voice_devices.cc"
    "${common}/media_bus.cc" "${common}/made_sound.cc")
  if(trial STREQUAL "speaker_fault")
    add_dependencies(${trial} trial_copies)
    target_sources(${trial} PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/wait_for_output.cc")
  else()
    target_sources(${trial} PRIVATE "${common}/voice_worker.cc")
  endif()
  target_include_directories(${trial} PRIVATE "${voice}" "${common}")
  target_link_libraries(${trial} PRIVATE apm engine)
  if(WIN32)
    add_dependencies(${trial} trial_copies)
    target_sources(${trial} PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/trial_output.cpp")
    target_include_directories(${trial} PRIVATE "${windows}")
    target_compile_definitions(${trial} PRIVATE UNICODE _UNICODE NOMINMAX
      WINVER=0x0A00 _WIN32_WINNT=0x0A00)
    target_compile_options(${trial} PRIVATE /utf-8 /EHsc)
    target_link_libraries(${trial} PRIVATE ole32 runtimeobject uuid)
  endif()
endforeach()
add_custom_target(speaker_trials DEPENDS speaker_trial speaker_fault)
