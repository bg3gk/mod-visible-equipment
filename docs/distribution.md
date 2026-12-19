# GateKit package

## Standalone SDK

Use the [pinned Rust toolchain](../rust-toolchain.toml) on Windows x64 with
the MSVC linker. Extract `GateKit-SDK.zip` into a new `bg3gk-new` directory
beside `visible-equipment`. Keep any GateKit checkout separate. The archive
provides the complete build dependency under `../bg3gk-new`, including
`Cargo.toml`, `sdk/rust`, `crates/binary`, `crates/i18n` and `gatekit-validate.exe`.

Run `cargo fetch --locked` from `visible-equipment` to populate the Cargo cache.
Follow the [build and test guide](../DEV.md) from that directory.

The output is `dist/Gwynerva_VisibleEquipment-1.0.0.zip`. The
[packer](../tools/src/main.rs) uses the workspace version, deterministic
archive order and timestamps, a reproducible release link and an exact
file list. It compares the packed bytes with each input after reading
the ZIP back. It inspects the DLL without loading it. The only exported
function is `GateKitPluginInit`.

## Contents

The single root `Gwynerva_VisibleEquipment/` contains the [manifest](../package/manifest.toml), `Gwynerva_VisibleEquipment.dll`, [icon](../package/icon.webp) and [banner](../package/banner.webp), notices, [fifteen JSON catalogs](../package/Locales), profile defaults, a BeltRules directory, nine scroll effects and their two registration files. GateKit supplies the SDK host, profile storage and the session-specific game view for `Effects/Public`. Do not copy the effects to the primary game installation. Place optional [rule packages](belt.md) beside the client in the same GateKit profile.

If dependencies change, run `cargo run --locked -p ve-tools -- notices` and review the generated [licenses](rust-licenses.txt) before rebuilding. Keep the [source acknowledgements](../NOTICE.md) and [BG3SE terms](bg3se-license.txt) in each package.

## Verification

Packaging validates the finished archive before replacing the previous ZIP.
The native packer and Wasm example use `gatekit-validate.exe` in the SDK
root or its `target/release` directory, in that order. Set
`GATEKIT_VALIDATOR` to an absolute executable path to override both.
An invalid override stops the build.

To check the ZIP and a rule package directly, run the validator from the
same SDK release. If you set `GATEKIT_VALIDATOR`, use that path instead.

```text
../bg3gk-new/gatekit-validate.exe dist/Gwynerva_VisibleEquipment-1.0.0.zip
../bg3gk-new/gatekit-validate.exe examples/belt
```

Rebuild and compare the printed ZIP SHA-256. The validator reports the package content digest. Verify the same content digest against the extracted folder and the managed import.

## Diagnostic builds

Choose a separate output directory for each diagnostic build. Each command uses the same release linker, asset checks, export checks and SDK validator. The packer verifies the requested Cargo feature in the compiler's artifact report.

```text
cargo run --locked --offline -p ve-tools -- pack --fx-trace <camera-output-directory>
cargo run --locked --offline -p ve-tools -- pack --no-graphics <control-output-directory>
```

The `-fx-trace.zip` variant records [per-camera observations](fade.md#checking-a-new-build). The `-no-graphics.zip` variant omits additional graphics work for a renderer control. Choose one variant at a time. Both use the same package identity as the player build. Keep them in isolated test profiles, record their DLL and ZIP SHA-256 digests and exclude them from distribution.

## Reproducing the ZIP

Use the same source revisions, pinned toolchain, Cargo.lock, SDK and target.
Repeat the build in another directory with a fresh Cargo target. Compare the
DLL, package content and ZIP SHA-256 values, then compare the ZIPs byte for byte.

Cargo hashes paths outside the workspace before the compiler can remap
them. For the release DLL the packer supplies a
[workspace-relative manifest](../tools/sdk/Cargo.toml) that points at
the installed SDK source. It verifies that both manifests describe the
same crate and resolve to the same file, then checks Cargo's artifact
report. Normal builds and tests use the SDK's own manifest. The packer
maps standard library paths to the compiler's commit-based prefix so
installing rust-src cannot embed a home directory in diagnostics.
