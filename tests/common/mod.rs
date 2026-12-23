/// A cross-compiled test's Cargo binary path points into the build host.
/// Native runs can explicitly supply the installed artifact instead.
pub fn binary() -> std::ffi::OsString {
    std::env::var_os("HOSTS_MANAGER_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_hosts-manager").into())
}
