cmake_minimum_required(VERSION 3.28)
project(xpb-sim LANGUAGES CXX)

# Simulator core, the PC version (a virtual serial port) and the tests. The Pico firmware is built from pico/.

set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_CXX_SCAN_FOR_MODULES OFF)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE RelWithDebInfo)
endif()
add_compile_options(-Wall -Wextra -Wpedantic -Werror)

option(XPB_SANITIZE "Build with the address and undefined-behaviour sanitizers" OFF)
if(XPB_SANITIZE)
  add_compile_options(-fsanitize=address,undefined -fno-sanitize-recover=all)
  add_link_options(-fsanitize=address,undefined)
endif()

add_library(xpb-core INTERFACE)
target_include_directories(xpb-core INTERFACE core/include)

add_executable(xpb-sim host/Main.cpp)
target_link_libraries(xpb-sim PRIVATE xpb-core)

enable_testing()
find_package(Python3 REQUIRED COMPONENTS Interpreter)
add_executable(core-tests tests/TestCore.cpp)
target_link_libraries(core-tests PRIVATE xpb-core)
add_test(NAME core COMMAND core-tests)

# Each scenario talks to its own simulator through a real pseudo-terminal, so they can run side by side.
foreach(scenario clean failed-reads noisy-link lost-handshake reboot extremes reconnect)
  add_test(NAME host-${scenario}
           COMMAND Python3::Interpreter ${CMAKE_CURRENT_SOURCE_DIR}/tests/test_host.py $<TARGET_FILE:xpb-sim> ${scenario})
  set_tests_properties(host-${scenario} PROPERTIES TIMEOUT 40)
endforeach()
