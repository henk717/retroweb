# The pinned rust-ape SDK and cosmocc own the compiler/linker flags. Conda
# activation (and other cross-toolchains) can export GNU/Linux-only flags,
# sysroots and tool selectors which are incompatible with Cosmopolitan.
#
# Re-exec only if necessary. env -u also handles hyphenated target variable
# names (for example CFLAGS_x86_64-unknown-linux-musl), which Bash's unset
# cannot reliably remove from the inherited environment. The caller's
# shell, PATH, SDK location and CARGO_BUILD_JOBS remain untouched.
ape_clean_environment() {
    local entry name
    local -a drop=()
    while IFS= read -r -d '' entry; do
        name="${entry%%=*}"
        case "$name" in
            CFLAGS|CFLAGS_*|*_CFLAGS|*_CFLAGS_*|\
            CXXFLAGS|CXXFLAGS_*|*_CXXFLAGS|*_CXXFLAGS_*|\
            CPPFLAGS|CPPFLAGS_*|*_CPPFLAGS|*_CPPFLAGS_*|\
            LDFLAGS|LDFLAGS_*|*_LDFLAGS|*_LDFLAGS_*|\
            ASFLAGS|ASFLAGS_*|*_ASFLAGS|ARFLAGS|ARFLAGS_*|*_ARFLAGS|\
            RUSTFLAGS|RUSTFLAGS_*|*_RUSTFLAGS|CARGO_ENCODED_RUSTFLAGS|\
            CARGO_BUILD_TARGET|CARGO_TARGET_*_LINKER|RUSTC|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|\
            CC|CC_*|*_CC|CXX|CXX_*|*_CXX|CPP|CPP_*|*_CPP|\
            AR|AR_*|*_AR|AS|AS_*|*_AS|LD|LD_GOLD|LD_FOR_*|LD_*linux*|LD_*cosmo*|*_LD|LDSHARED|\
            RANLIB|RANLIB_*|*_RANLIB|NM|NM_*|STRIP|STRIP_*|OBJCOPY|OBJDUMP|CXXFILT|\
            CONDA_BUILD_SYSROOT|CONDA_TOOLCHAIN_*|CHOST|BUILD|HOST|CROSS_COMPILE|\
            build_alias|host_alias|target_alias|CONFIG_SITE|\
            CMAKE_ARGS|CMAKE_*FLAGS*|CMAKE_*_COMPILER*|CMAKE_*_LINKER*|\
            CMAKE_TOOLCHAIN_FILE|CMAKE_SYSROOT*|CMAKE_FIND_ROOT_PATH*|\
            CMAKE_PREFIX_PATH|CMAKE_LIBRARY_PATH|CMAKE_INCLUDE_PATH|\
            PKG_CONFIG_PATH|PKG_CONFIG_LIBDIR|PKG_CONFIG_SYSROOT_DIR|PKG_CONFIG_ALLOW_CROSS|\
            CPATH|C_INCLUDE_PATH|CPLUS_INCLUDE_PATH|OBJC_INCLUDE_PATH|LIBRARY_PATH|\
            COMPILER_PATH|GCC_EXEC_PREFIX|SDKROOT|MACOSX_DEPLOYMENT_TARGET|\
            MAKEFLAGS|MFLAGS|MAKEOVERRIDES|GNUMAKEFLAGS|BASH_ENV|ENV)
                drop+=(-u "$name")
                ;;
        esac
    done < <(env -0)
    if (( ${#drop[@]} )); then
        exec env "${drop[@]}" bash "$@"
    fi
}
