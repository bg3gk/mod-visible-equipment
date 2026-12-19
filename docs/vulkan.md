# Vulkan resource lifetime and startup checks

## Device loss

The client logs its PID and the start of geometry processing. On `ERROR_DEVICE_LOST`, the [Vulkan handler](../src/engine/render/geometry/vulkan.rs) logs once and stops VE graphics work. If BG3 detects device loss first, VE might never receive the error. VE cannot restore a lost device or prevent shader compilation failures.

## Resource lifetime

The [staging queue](../src/engine/render/geometry/vulkan/staging.rs) enforces the [renderer limits](architecture.md#geometry-delivery) and a 32 MiB aligned payload per job. Several jobs can share a frame. VE checks the driver's required allocation before allocating and rechecks capacity before publishing. Staging excludes game cloth streams, command pools, CPU copies and clipping pages.

[Clipping](../src/engine/render/geometry/vulkan/fragments.rs) uses up to 32 vertex buffers of 512 KiB per device, keyed by command buffer. Its separate 16 MiB limit includes driver padding. Without a page, draws keep the original visible indexed ranges.

The fit deadline ends interest in a readback. Only a signalled fence establishes completion of a successful submission. An uncertain submission, including loss of the device during submission, retains the allocation without publishing the result. Neither a failed fence query nor session shutdown proves that the renderer has finished using a resource.

With `fx-trace`, `Geometry Vulkan shutdown` reports the remaining jobs, submitted jobs awaiting confirmation, uncertain jobs, staging allocation bytes and the retained clipping page count and allocation bytes. `queue_full` counts capacity refusals. A busy queue or page lock yields `unknown`. This snapshot uses local bookkeeping only. It does not establish driver-side cleanup or identify the cause of a device loss.

## Compare startup conditions

Use separate disposable profiles for VE disabled, the [no-graphics control](distribution.md#diagnostic-builds) and the player package. Verify DLL digests. Keep the game build, other packages, graphics settings, driver, shared caches and Windows timeout settings fixed.

Before launch, run the [startup checker](../tools/examples/vulkan.rs) on the isolated home. Use `cold` for absent tracked caches or `warm` for a present cache index. Either may involve driver caches. After exit, provide the actual exit code and private `bin` directory with only this session's logs and dumps.

~~~text
cargo run --locked -p ve-tools --example vulkan -- cold <home>
cargo run --locked -p ve-tools --example vulkan -- warm <home>
cargo run --locked -p ve-tools --example vulkan -- exit <bin> <code>
~~~

Compare the `StopLoading` to `Menu` transition under each cache condition.
If the device is lost, correlate the first failing Vulkan call with the game
log, the start of VE geometry processing and any driver event for that session.
A later crash dump may describe a different fault. Reaching the menu does
not exercise equipment readback or clipping.
