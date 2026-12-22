cmake_minimum_required(VERSION 3.28)

# Simulator firmware for the original Raspberry Pi Pico, on Consulate's bare-metal backend.
# To use a local Consulate checkout: -DFETCHCONTENT_SOURCE_DIR_CONSULATE=/path/to/consulate

include(FetchContent)
FetchContent_Declare(consulate
  GIT_REPOSITORY https://github.com/guilherme-daros/consulate.git
  GIT_TAG 9ef9faee13fd0a9ac7580960f6f8c7dd14f7fe40
)

if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE MinSizeRel)
endif()
project(xpb-sim-pico LANGUAGES C CXX ASM)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_CXX_SCAN_FOR_MODULES OFF)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

FetchContent_MakeAvailable(consulate)
set(CONSULATE_ROOT "${consulate_SOURCE_DIR}")
include("${CONSULATE_ROOT}/cmake/backend_baremetal.cmake")
set(UF2_OUTPUT_DIR "${CMAKE_CURRENT_BINARY_DIR}")  # keep the .uf2 here instead of in Consulate's tree

add_rp2040_demo(XpbSim SOURCES Main.cpp USB_STDIO)
target_include_directories(XpbSimDemoBareMetal PRIVATE ../core/include)
