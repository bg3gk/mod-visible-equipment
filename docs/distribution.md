# GateKit package

Run `gatekit setup` once, then `gatekit package` from the project root.
GateKit resolves the pinned SDK in [gatekit.toml](../gatekit.toml), checks
the DLL exports and publishes `dist/Gwynerva_VisibleEquipment-1.0.0.zip`.
For an offline SDK supply `--sdk-archive PATH --sha256 HASH` on the first
build. Cargo dependencies must already be cached for offline work.

## Contents

The single root `Gwynerva_VisibleEquipment/` contains the [manifest](../package/manifest.toml), `Gwynerva_VisibleEquipment.dll`, [icon](../package/icon.webp) and [banner](../package/banner.webp), [LICENSE](../LICENSE), [third-party notices](../package/Notices.txt), [fifteen JSON catalogs](../package/Locales), profile defaults, a BeltRules directory, nine scroll effects and their two registration files. GateKit supplies the SDK host, profile storage and the session-specific game view for `Effects/Public`. Do not copy the effects to the primary game installation. Place optional [rule packages](belt.md) beside the client in the same GateKit profile.

## Verification

```text
gatekit validate dist/Gwynerva_VisibleEquipment-1.0.0.zip
gatekit validate examples/belt
```

## Diagnostic builds

```text
gatekit package --feature fx-trace
gatekit package --feature no-graphics
```

The `-fx-trace.zip` variant records [per-camera observations](fade.md#checking-a-new-build). The `-no-graphics.zip` variant omits additional graphics work for a renderer control. Choose one variant at a time. Both use the same package identity as the player build. Keep them in isolated test profiles, record their DLL and ZIP SHA-256 digests and exclude them from distribution.

## Reproducing the ZIP

Use the same source revisions, pinned toolchain, Cargo.lock, SDK and target.
Repeat the build in another directory with a fresh Cargo target. Compare the
DLL, package content and ZIP SHA-256 values, then compare the ZIPs byte for byte.

The workspace and release packer use the same SDK manifest through
`.gatekit` so Cargo sees a consistent workspace-relative path. The packer
checks the SDK manifest in Cargo's artifact report and maps standard
library paths to the compiler's commit-based prefix.
