# Exercise the real worker, queue and film handoff without the system's
# devices, settings directories, player or Flutter.
set(common "${CMAKE_CURRENT_SOURCE_DIR}/../../../app/linux/runner")
add_executable(runner_check "${common}/voice_runner_test.cc"
  "${common}/voice_runner.cc")
add_executable(settings_check "${common}/voice_settings_test.cc"
  "${common}/voice_devices.cc")
add_executable(rules_check "${common}/voice_rules_test.cc"
  "${common}/made_sound.cc" "${common}/voice_worker.cc"
  "${common}/voice_devices.cc" "${common}/media_bus.cc")
foreach(check runner_check settings_check rules_check)
  target_include_directories(${check} PRIVATE "${voice}")
  target_link_libraries(${check} PRIVATE Threads::Threads)
  if(MSVC)
    target_compile_options(${check} PRIVATE /utf-8 /EHsc)
  endif()
endforeach()
# The real noise processor can occur in the engine archive too.
foreach(operation create destroy turn state slowest)
  target_compile_definitions(rules_check PRIVATE
    lalia_noise_${operation}=made_noise_${operation})
endforeach()
target_link_libraries(rules_check PRIVATE engine)
