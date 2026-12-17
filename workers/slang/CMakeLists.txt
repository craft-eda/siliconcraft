# The one build recipe of the slang worker, used by Nix (`default.nix`) and by the release build.
#
# slang comes from `SC_SLANG_SOURCE_DIR` (Nix passes the patched source of `nix/slang-src.nix`).
# When it is not set, the commit and the patch of `nix/slang.json` are fetched and applied, and
# the dependencies of slang (fmt, boost regex, mimalloc, toml++) are fetched at the commits of the
# same file. Everything is linked statically; `SC_STATIC_RUNTIME` also links libstdc++ and
# libgcc statically (glibc stays dynamic).
#
#   cmake -S workers/slang -B build -DCMAKE_BUILD_TYPE=Release -DSC_STATIC_RUNTIME=ON
#   cmake --build build        # build/sc-slang-worker
cmake_minimum_required(VERSION 3.24)

file(READ "${CMAKE_CURRENT_LIST_DIR}/VERSION" SC_WORKER_VERSION)
string(STRIP "${SC_WORKER_VERSION}" SC_WORKER_VERSION)

project(sc_slang_worker LANGUAGES C CXX)

set(SC_SLANG_SOURCE_DIR "" CACHE PATH
    "A patched slang source tree; empty fetches the pin of nix/slang.json")
option(SC_STATIC_RUNTIME "Link libstdc++ and libgcc statically" OFF)
set(SC_SLANG_PIN_FILE "${CMAKE_CURRENT_LIST_DIR}/../../nix/slang.json" CACHE FILEPATH
    "The pin of slang and of its dependencies")

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
# Neither the worker nor slang uses C++ modules. The scan of the sources for them runs
# clang-scan-deps, which does not find the standard headers of the macOS toolchain of Nix.
set(CMAKE_CXX_SCAN_FOR_MODULES OFF)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()
set(CMAKE_CXX_FLAGS_RELEASE "-O2")

# slang: library only.
set(SLANG_INCLUDE_TOOLS OFF CACHE BOOL "" FORCE)
set(SLANG_INCLUDE_TESTS OFF CACHE BOOL "" FORCE)
set(SLANG_INCLUDE_INSTALL OFF CACHE BOOL "" FORCE)
set(SLANG_USE_THREADS ON CACHE BOOL "" FORCE)

if(SC_SLANG_SOURCE_DIR STREQUAL "")
  find_package(Git REQUIRED)
  file(READ "${SC_SLANG_PIN_FILE}" pin_json)
  string(JSON slang_repo GET "${pin_json}" slang repo)
  string(JSON slang_rev GET "${pin_json}" slang rev)
  string(JSON slang_patch GET "${pin_json}" slang patch)
  get_filename_component(pin_dir "${SC_SLANG_PIN_FILE}" DIRECTORY)
  set(slang_patch_file "${pin_dir}/${slang_patch}")

  include(FetchContent)
  # The dependencies of slang at the commits of the pin file. The first declaration of a name
  # wins, so these replace the tags that slang declares. System packages are never used.
  set(FETCHCONTENT_TRY_FIND_PACKAGE_MODE NEVER)
  foreach(dep IN ITEMS fmt boost_regex mimalloc tomlplusplus)
    string(JSON dep_repo GET "${pin_json}" deps ${dep} repo)
    string(JSON dep_rev GET "${pin_json}" deps ${dep} rev)
    if(dep STREQUAL "boost_regex")
      FetchContent_Declare(${dep} GIT_REPOSITORY ${dep_repo} GIT_TAG ${dep_rev}
                           SOURCE_SUBDIR _no_build_)
    else()
      FetchContent_Declare(${dep} GIT_REPOSITORY ${dep_repo} GIT_TAG ${dep_rev}
                           SYSTEM EXCLUDE_FROM_ALL)
    endif()
  endforeach()
  # The patch is applied once, when the source is populated.
  FetchContent_Declare(
    slang
    GIT_REPOSITORY ${slang_repo}
    GIT_TAG ${slang_rev}
    PATCH_COMMAND ${GIT_EXECUTABLE} apply "${slang_patch_file}")
  FetchContent_MakeAvailable(slang)
else()
  # The dependencies are the ones of the system (Nix has no network).
  set(SLANG_USE_SYSTEM_FMT ON CACHE BOOL "" FORCE)
  set(SLANG_USE_SYSTEM_BOOST ON CACHE BOOL "" FORCE)
  set(SLANG_USE_SYSTEM_TOMLPLUSPLUS ON CACHE BOOL "" FORCE)
  add_subdirectory("${SC_SLANG_SOURCE_DIR}" slang EXCLUDE_FROM_ALL)
endif()

find_package(Threads REQUIRED)

# The sandbox is shared with the GHDL worker (`workers/sandbox/`).
set(worker_sources
    src/emit.cpp src/json.cpp src/main.cpp src/request.cpp
    ${CMAKE_CURRENT_SOURCE_DIR}/../sandbox/sandbox.cpp)

# The `--ast-json` mode is `astjson.o`. It must reference no symbol of the worker (namespace
# `sc`): not the emitter, not the exchange writer, not the request reader. It can only reach
# slang. The build fails when it does.
add_library(sc_astjson OBJECT src/astjson.cpp)

add_executable(sc-slang-worker ${worker_sources} $<TARGET_OBJECTS:sc_astjson>)
foreach(t sc-slang-worker sc_astjson)
  target_compile_options(${t} PRIVATE -Wall -Wextra)
  target_compile_definitions(${t} PRIVATE "SC_WORKER_VERSION=\"${SC_WORKER_VERSION}\"")
  target_link_libraries(${t} PRIVATE slang::slang)
endforeach()
target_link_libraries(sc-slang-worker PRIVATE Threads::Threads)
target_include_directories(sc-slang-worker PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../sandbox)
if(SC_STATIC_RUNTIME)
  target_link_options(sc-slang-worker PRIVATE -static-libstdc++ -static-libgcc)
endif()
set_target_properties(sc-slang-worker PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}")

add_custom_command(
  TARGET sc-slang-worker POST_BUILD
  COMMAND ${CMAKE_COMMAND} -DOBJECTS=$<TARGET_OBJECTS:sc_astjson>
          -P "${CMAKE_CURRENT_LIST_DIR}/check-astjson.cmake"
  VERBATIM)

install(TARGETS sc-slang-worker RUNTIME DESTINATION bin)
