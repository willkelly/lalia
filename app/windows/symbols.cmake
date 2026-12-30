# Put source locations in the objects, including the static libraries.
# Keep the Release linker's optimizations when writing the final PDB.
function(lalia_symbols image)
  if(DEFINED ENV{LALIA_WINDOWS_SYMBOLS})
    foreach(part IN LISTS ARGV)
      if(TARGET ${part})
        target_compile_options(${part} PRIVATE "$<$<AND:$<CONFIG:Release>,$<COMPILE_LANGUAGE:C,CXX>>:/Z7>")
      endif()
    endforeach()
    # As in rustc's /PDBALTPATH:%_PDB%, without passing % through MSBuild.
    target_link_options(${image} PRIVATE
      "$<$<CONFIG:Release>:/DEBUG:FULL;/OPT:REF;/OPT:ICF;/PDBALTPATH:$<TARGET_PDB_FILE_NAME:${image}>>")
    set_target_properties(${image} PROPERTIES PDB_OUTPUT_DIRECTORY_RELEASE "$ENV{LALIA_WINDOWS_SYMBOLS}")
  endif()
endfunction()
