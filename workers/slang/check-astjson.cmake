# Fails when the object of `--ast-json` (astjson.cpp) references a symbol of the worker
# (namespace `sc`). Run as `cmake -DOBJECTS=<object> -P check-astjson.cmake`.
find_program(NM nm REQUIRED)
execute_process(
  COMMAND "${NM}" -C --undefined-only ${OBJECTS}
  OUTPUT_VARIABLE undefined
  RESULT_VARIABLE rc)
if(NOT rc EQUAL 0)
  message(FATAL_ERROR "nm failed on ${OBJECTS}")
endif()
string(REGEX MATCHALL "[^\n]* sc::[^\n]*" bad "${undefined}")
if(bad)
  string(REPLACE ";" "\n" bad "${bad}")
  message(FATAL_ERROR
    "astjson.o references the symbols of the worker listed below\n${bad}")
endif()
