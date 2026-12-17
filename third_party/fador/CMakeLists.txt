# RetroWeb's headless static Fador build. Upstream source is MIT licensed;
# third_party/fzip and ymfm have their own included licenses.
cmake_minimum_required(VERSION 3.20)
project(retroweb_fador LANGUAGES CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
file(GLOB_RECURSE FADOR_SOURCE CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/src/*.cpp")
list(REMOVE_ITEM FADOR_SOURCE "${CMAKE_CURRENT_SOURCE_DIR}/src/ui/SDLRenderer.cpp")
file(GLOB FZIP_SOURCE CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/third_party/fzip/*.cpp")
set(YMFM_SOURCE third_party/ymfm/ymfm_opl.cpp third_party/ymfm/ymfm_adpcm.cpp third_party/ymfm/ymfm_pcm.cpp)
add_library(retroweb_fador STATIC ${FADOR_SOURCE} ${FZIP_SOURCE} ${YMFM_SOURCE} retroweb_bridge.cpp)
target_include_directories(retroweb_fador PRIVATE src third_party/fzip third_party/ymfm)
target_compile_definitions(retroweb_fador PRIVATE FADOR_ENABLE_DEBUG_DIAGNOSTICS=0 FADOR_X87_FORCE_SOFT=0)
# Rename the frontend entry point; the Rust executable invokes it via a C ABI
# inside a dedicated child process. Compile this large translation unit at O0
# to keep memory use under control; the actual emulation core uses Release O2.
set_source_files_properties(src/main.cpp PROPERTIES COMPILE_DEFINITIONS "main=retroweb_fador_main" COMPILE_OPTIONS "-O0")
