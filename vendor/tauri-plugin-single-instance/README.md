# Windows single-instance plugin

This is the Windows subset of [tauri-plugin-single-instance 2.5.5](https://static.crates.io/crates/tauri-plugin-single-instance/tauri-plugin-single-instance-2.5.5.crate), distributed under Apache-2.0 OR MIT. The upstream archive SHA-256 is `726b6da0dd5bd1344f84f4108a622c07d01923baacb5c803a605189672c5352f`.

The Rust files and licenses are byte-for-byte copies of the archive. Only the manifest is maintained here. The desktop application uses this plugin exclusively under `cfg(windows)`. Its upstream package requires zbus 5 for Linux even when the application has no Linux target. That requirement cannot resolve to the patched major version for RUSTSEC-2026-0724. This subset excludes both unused backends and the Linux dependency. The repository continues to check the complete Cargo lockfile.

Return to the registry dependency when upstream supports the patched zbus version or makes that backend optional. Compare the resolved package versions and features for both macOS architectures and Windows, and run Windows single-instance checks before switching.
