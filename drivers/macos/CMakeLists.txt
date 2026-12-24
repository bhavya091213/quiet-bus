cmake_minimum_required(VERSION 3.28)

# Apple silicon is the only Mac target. See docs/MACOS.md.
set(CMAKE_OSX_ARCHITECTURES arm64 CACHE STRING "")
set(CMAKE_OSX_DEPLOYMENT_TARGET 14.4 CACHE STRING "")
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "" FORCE)
endif()

project(QuietbusMic VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_CXX_VISIBILITY_PRESET hidden)
set(CMAKE_VISIBILITY_INLINES_HIDDEN ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON) # libASPL's build copies this file

include(FetchContent)
FetchContent_Declare(libaspl
  GIT_REPOSITORY https://github.com/gavv/libASPL.git
  GIT_TAG 47f688ed6bb637ab8b7f4b36864734b2b1f69b6b # v3.1.2
  EXCLUDE_FROM_ALL
  SYSTEM)
FetchContent_MakeAvailable(libaspl)

set(WARNINGS -Wall -Wextra -Wpedantic -Wshadow -Werror)

option(QUIETBUS_TRACE "Write every driver call to the system log, for debugging" OFF)

add_library(QuietbusMic MODULE
  src/DriverInterface.cpp src/EntryPoint.cpp src/QuietbusDevice.cpp)
target_compile_definitions(QuietbusMic PRIVATE $<$<BOOL:${QUIETBUS_TRACE}>:QUIETBUS_TRACE>)
target_compile_options(QuietbusMic PRIVATE ${WARNINGS})
target_link_libraries(QuietbusMic PRIVATE libASPL)
target_sources(QuietbusMic PRIVATE THIRD_PARTY.md)
set_source_files_properties(THIRD_PARTY.md PROPERTIES MACOSX_PACKAGE_LOCATION Resources)
set_target_properties(QuietbusMic PROPERTIES
  BUNDLE ON
  BUNDLE_EXTENSION driver
  MACOSX_BUNDLE_INFO_PLIST ${CMAKE_CURRENT_SOURCE_DIR}/Info.plist.in)

enable_testing()
foreach(test ring clock bundle)
  add_executable(${test}_test tests/${test}_test.cpp)
  target_compile_options(${test}_test PRIVATE ${WARNINGS})
  target_include_directories(${test}_test PRIVATE src)
endforeach()
add_library(probe SHARED tests/probe.cpp)
target_compile_options(probe PRIVATE ${WARNINGS})
set_target_properties(probe PROPERTIES CXX_VISIBILITY_PRESET default)
target_link_libraries(bundle_test PRIVATE probe
  "-framework CoreFoundation" "-framework CoreAudio")
add_dependencies(bundle_test QuietbusMic)

add_test(NAME ring COMMAND ring_test)
add_test(NAME clock COMMAND clock_test)
add_test(NAME bundle COMMAND bundle_test $<TARGET_BUNDLE_DIR:QuietbusMic>)
set_tests_properties(bundle PROPERTIES TIMEOUT 60)
