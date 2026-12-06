cmake_minimum_required(VERSION 3.16)
project(rawka_core VERSION 0.1.0 LANGUAGES CXX)

# Lõi C++ của Rawka: giải mã RAW (LibRaw), quản lý màu (LittleCMS),
# sửa lỗi ống kính (Lensfun). Xuất một C API nhỏ trong include/rawka_core.h.
# Thư viện được build tĩnh và Cargo (crates/rawka-sys/build.rs) gọi CMake.

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

option(RAWKA_WITH_LENSFUN "Bật sửa lỗi ống kính bằng Lensfun" ON)

find_package(PkgConfig QUIET)

# Tìm một thư viện: ưu tiên pkg-config (Linux/macOS), sau đó find_path/find_library
# (hoạt động với vcpkg toolchain trên Windows).
function(rawka_find_dep VAR PKG HEADER)
  set(names ${ARGN})
  if(PKG_CONFIG_FOUND)
    pkg_check_modules(${VAR}_PC QUIET ${PKG})
  endif()
  if(${VAR}_PC_FOUND)
    set(${VAR}_INCLUDE_DIRS ${${VAR}_PC_INCLUDE_DIRS} PARENT_SCOPE)
    set(${VAR}_FOUND TRUE PARENT_SCOPE)
    return()
  endif()
  find_path(${VAR}_INC ${HEADER})
  find_library(${VAR}_LIB NAMES ${names})
  if(${VAR}_INC AND ${VAR}_LIB)
    # Header được include không kèm thư mục con (vd. "libraw.h"), nên thêm cả thư mục con.
    get_filename_component(sub ${HEADER} DIRECTORY)
    set(${VAR}_INCLUDE_DIRS ${${VAR}_INC} ${${VAR}_INC}/${sub} PARENT_SCOPE)
    set(${VAR}_FOUND TRUE PARENT_SCOPE)
  else()
    set(${VAR}_FOUND FALSE PARENT_SCOPE)
  endif()
endfunction()

rawka_find_dep(LIBRAW libraw libraw/libraw.h raw libraw)
rawka_find_dep(LCMS2 lcms2 lcms2.h lcms2 liblcms2)
if(NOT LIBRAW_FOUND)
  message(FATAL_ERROR "Không tìm thấy LibRaw (libraw/libraw.h). Xem README phần cài đặt phụ thuộc.")
endif()
if(NOT LCMS2_FOUND)
  message(FATAL_ERROR "Không tìm thấy LittleCMS 2 (lcms2.h). Xem README phần cài đặt phụ thuộc.")
endif()

set(RAWKA_SOURCES
  src/decode.cpp
  src/highlights.cpp
  src/demosaic_rcd.cpp
  src/color.cpp
  src/lens.cpp
  src/util.cpp
  src/thumb.cpp
)

add_library(rawka_core STATIC ${RAWKA_SOURCES})
find_package(Threads REQUIRED)
target_link_libraries(rawka_core PRIVATE Threads::Threads)
target_include_directories(rawka_core PUBLIC include PRIVATE ${LIBRAW_INCLUDE_DIRS} ${LCMS2_INCLUDE_DIRS})

if(RAWKA_WITH_LENSFUN)
  rawka_find_dep(LENSFUN lensfun lensfun/lensfun.h lensfun)
  if(LENSFUN_FOUND)
    target_include_directories(rawka_core PRIVATE ${LENSFUN_INCLUDE_DIRS})
    target_compile_definitions(rawka_core PRIVATE RAWKA_HAVE_LENSFUN=1)
  else()
    message(WARNING "Không tìm thấy Lensfun, build không có sửa lỗi ống kính.")
  endif()
endif()

if(WIN32)
  # vcpkg triplet x64-windows-static-md: các thư viện được link tĩnh.
  target_compile_definitions(rawka_core PRIVATE LIBRAW_NODLL CONF_LENSFUN_STATIC)
endif()

if(MSVC)
  target_compile_options(rawka_core PRIVATE /W3 /utf-8 /EHsc)
  target_compile_definitions(rawka_core PRIVATE NOMINMAX _CRT_SECURE_NO_WARNINGS)
else()
  target_compile_options(rawka_core PRIVATE -Wall -Wextra -O2)
endif()

install(TARGETS rawka_core ARCHIVE DESTINATION lib)
install(FILES include/rawka_core.h DESTINATION include)
