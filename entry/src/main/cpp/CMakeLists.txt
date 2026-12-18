cmake_minimum_required(VERSION 3.18)
project(qybit_harmony LANGUAGES C CXX)

if(NOT OHOS_ARCH STREQUAL "arm64-v8a")
    message(FATAL_ERROR "QyBit HarmonyOS requires arm64-v8a")
endif()

find_program(CARGO_EXECUTABLE cargo REQUIRED)
set(RUST_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../../../../native")
set(RUST_TARGET "aarch64-unknown-linux-ohos")
set(RUST_BUILD "${CMAKE_CURRENT_BINARY_DIR}/rust")
set(RUST_LIB "${RUST_BUILD}/${RUST_TARGET}/release/libqy_harmony.a")
file(GLOB_RECURSE RUST_SOURCES CONFIGURE_DEPENDS "${RUST_ROOT}/src/*.rs")

add_custom_command(
    OUTPUT "${RUST_LIB}"
    COMMAND "${CARGO_EXECUTABLE}" build --locked --release --features ohos --target "${RUST_TARGET}"
            --manifest-path "${RUST_ROOT}/Cargo.toml" --target-dir "${RUST_BUILD}"
    DEPENDS ${RUST_SOURCES} "${RUST_ROOT}/Cargo.toml" "${RUST_ROOT}/Cargo.lock"
    WORKING_DIRECTORY "${RUST_ROOT}"
    VERBATIM
)
add_custom_target(qy_rust DEPENDS "${RUST_LIB}")

# Gate source releases on the host before generating the distributable library.
# Debug runs on a phone must not pull in the host-only test toolchain.
if(CMAKE_BUILD_TYPE MATCHES "^(Release|RelWithDebInfo|MinSizeRel)$")
    find_program(HOST_PYTHON NAMES python3 python REQUIRED NO_CMAKE_FIND_ROOT_PATH)
    add_custom_target(qy_fidelity
        COMMAND "${HOST_PYTHON}" tools/fidelity.py
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/../../../.."
        COMMENT "Verifying PCM fidelity on the host"
        VERBATIM
    )
    add_dependencies(qy_rust qy_fidelity)
endif()

set(CMAKE_C_STANDARD 11)
add_library(qy SHARED module.cpp audio.c)
add_dependencies(qy qy_rust)
target_compile_features(qy PRIVATE cxx_std_20)
set_target_properties(qy PROPERTIES SKIP_BUILD_RPATH TRUE)
target_link_libraries(qy PRIVATE "${RUST_LIB}" libace_napi.z.so libohaudio.so unwind m)
target_link_options(qy PRIVATE "-Wl,--no-undefined")
