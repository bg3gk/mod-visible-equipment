# GateKit package

See [additional dependencies and references](../THIRD_PARTY.md). Run `gatekit setup` once, then `gatekit package` from the project root.
GateKit resolves SDK 0.1.0-alpha.2 pinned in [gatekit.toml](../gatekit.toml), checks
the DLL exports and writes `dist/Gwynerva_VisibleEquipment-1.0.0-alpha.2.gkm`.
For an offline SDK supply `--sdk-archive PATH --sha256 HASH` on the first
build. Cargo dependencies must already be cached for offline work.

## Contents

GateKit compiles the [belt rules](../BeltRules/rules.toml) and their schema into `index.cbor` and generates `manifest.toml`. The GKM contains `Gwynerva_VisibleEquipment.dll`, [icon](../package/icon.webp) and [banner](../package/banner.webp), [LICENSE](../LICENSE), [fifteen JSON catalogs](../package/Locales), factory defaults, nine scroll effects and their two registration files. GateKit supplies the SDK host, profile storage and the session-specific game view for `Effects/Public`. Do not copy the effects to the primary game installation. Place optional [rule packages](belt.md) beside the client in the same GateKit profile.

## Verification

```text
gatekit validate dist/Gwynerva_VisibleEquipment-1.0.0-alpha.2.gkm
gatekit validate examples/belt/gatekit.toml --schema gatekit.toml
gatekit validate examples/halo/gatekit.toml --schema gatekit.toml
```

## Diagnostic builds

```text
gatekit package --feature fx-trace
gatekit package --feature no-graphics
```

The `-fx-trace.gkm` variant records [per-camera observations](fade.md#checking-a-new-build). The `-no-graphics.gkm` variant omits additional graphics work for a renderer control. Choose one variant at a time. Both use the same package identity as the player build. Keep them in isolated test profiles, record their DLL and GKM SHA-256 digests and exclude them from distribution.

## Reproducing the GKM

Use the same source revisions, pinned toolchain, Cargo.lock, SDK and target.
Repeat the build in another directory with a fresh Cargo target. Compare the
DLL, package content and GKM SHA-256 values, then compare the GKMs byte for byte.

The workspace and release packer use the same SDK manifest through
`.gatekit` so Cargo sees a consistent workspace-relative path. The packer
checks the SDK manifest in Cargo's artifact report and maps standard
library paths to the compiler's commit-based prefix.
