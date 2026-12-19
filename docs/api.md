# Bone-local placement corrections

Visible Equipment publishes `gwynerva/visible-equipment/placement.adjust`
generation 1 in the client fit phase. The [service declaration](../placement/src/lib.rs)
defines the request, response and units. The [Weapon Position consumer](../examples/weapon-position/src/lib.rs)
uses the same declaration through `gatekit_sdk::wasm_handler!`. GateKit
reads its dependency from the compiled module before loading it.

## Applying a correction

Each handler receives the original bone-local position in metres, XYZW
rotation, scale, owner UUID (36 ASCII bytes), bone index and slot. Slots
0–1 are melee, 2–3 ranged, main hand first, and 4–7 belt items. World,
entity, item, model, skeleton, generation and pass are opaque. Use them
only within the current pass. No engine pointers cross the service.

Return `Correction::SKIP` to abstain or set `apply = 1`. The example adds
5 mm along local Z for slot 2. [VE](../src/api.rs) adds translations,
right-multiplies and normalizes rotations, and multiplies scales in reply
order. Each cumulative result must stay within 5 cm, 15° and 75–125% of
the original scale. Invalid quaternions, non-finite results and limit
violations reject the entire proposal. Earlier accepted changes remain.

Each refit starts from the unadjusted solution. VE corrects melee weapons,
then ranged weapons, then the shield. Each outer layer sees the adjusted
inner layers. The hip solver uses the corrected shield for hand crossbow
clearance.

## Building and exercising the guest

Install the pinned Rust toolchain and the `wasm32-unknown-unknown` target.
Use the [adjacent SDK or an explicit validator path](distribution.md#verification).
With the locked dependencies available locally, run this from the
Visible Equipment root. Choose a new output directory.

~~~text
cargo run --locked --offline -p ve-tools --example placement -- weapon
~~~

Enable `weapon/Example_WeaponPosition` alongside VE. The
[builder](../tools/examples/placement.rs) uses the [manifest](../examples/weapon-position/package/manifest.toml)
to name the Wasm entry and prints the required operation and digest.
The guest runs without WASI.

Build replacement probes separately for a developer profile.

~~~text
cargo run --locked --offline -p ve-tools --example placement -- probes --checks
~~~

Each variant below has a complete package at
`probes/<variant>/Reload/example/weapon-position`. Use the inspector's
`staging.code` path. Stage one complete package at a time under
`staging.code/example/weapon-position`. Submit
`{"op":"action","name":"reload","args":["example/weapon-position"]}`
and check the completion event for that ticket.

| Variant | Expected result |
| --- | --- |
| `base` | A main-hand ranged fit moves 5 mm on local Z. |
| `control` | The same placement import stays active and the handler abstains on every slot. Expect zero correction. |
| `changed-import` | The visibility import prevents activation. The previous digest, revision and correction remain active. |
| `short-reply` | The guest activates. A main-hand ranged call returns one byte too few. Host discards that guest's entire batch. |
| `fault` | The guest activates and traps on a main-hand ranged call. |
| `exhaust` | The guest activates and exhausts its execution budget on a main-hand ranged call. |

Alternate `base` and [`control`](../examples/weapon-position/fixtures/shield-neutral.rs)
to compare offsets with the same import. Check each committed digest.
After a call failure, verify the faulty guest stops contributing while the
fit and independent visibility rule survive. A replacement prepared before
the fault must fail as stale. Reload a fresh `base` and confirm 5 mm again.

For a synthetic Host check use absolute paths. Set `GATEKIT_WEAPON_VARIANTS`
to `probes`, `GATEKIT_WASM_PACKAGE` to the complete `base` package,
`GATEKIT_VE_PACKAGE` to the VE folder or ZIP, `GATEKIT_VISIBILITY_PACKAGE`
to the GateKit `examples/dialogue-bow` package and
`GATEKIT_INVALID_RECEIPT` to the `invalid_receipt.wasm` test guest.
Build that guest from the GateKit workspace before running the test.

~~~text
cargo build --locked --offline --release --target wasm32-unknown-unknown --manifest-path examples/dialogue-bow/Cargo.toml --example invalid_receipt
cargo test --locked --offline -p gatekit-host --lib -- --ignored installed_placement_recovery
~~~

Host uses the installed contracts and real Wasm guests with a simulated
native provider. This checks ten repeated adjustments after each recovery.
Measure the displayed equipment separately in the game.

## Measuring a ranged attachment

In an isolated profile with a [trace build](distribution.md#diagnostic-builds),
compare Weapon Position disabled and enabled as the only contributor.
Confirm the owner and item in the equipment inspector. All `clearance`
ranges below use one-based inclusive line numbers from one `client.log`
segment. Replace the examples with complete layouts from `index=0`
through `index=total-1`.

~~~text
cargo run --locked --offline -p ve-tools --example clearance -- client.log --ranged-control 14:16 --require-socket
cargo run --locked --offline -p ve-tools --example clearance -- client.log --ranged-fit 33:35 --require-socket
~~~

For one installed ranged main hand, expect zero translation in the control,
then +5 mm on local Z with unchanged rotation and scale. Compare
`translation_mm` (service), `rest_shift_mm` (fitting),
`socket_shift_mm` and `socket_turn_from_output_deg` (initial socket
request). Positions in `frame=back` use the shared clothing frame.

`--require-socket` requires a subsequent `VE socket` record from the
first animation callback before the pose update. The grant, actor, child,
skeletons and endpoints must still match. The checker matches revision,
identities, bone and slot, then compares position, XYZW rotation and all
three scale components to the request. `socket_readback` gives the frame
and line. Omit the flag to inspect requests alone. A null readback leaves
the held pose unknown. Check package activation and displayed pixels
independently.

## Checking repeated placement in the game

Enable Weapon Position as the only placement contributor. Equip both hand
crossbows, draw them, switch to the melee set and sheathe the weapons. Use a
[trace build](distribution.md) and select an uninterrupted range with at
least ten confirmed world fits per hand on the same attachments. A replaced
model, socket or skeleton starts a separate lifetime. Keep the actor,
items, clothing and contributor revision fixed within the range.

~~~text
cargo run --locked --offline -p ve-tools --example clearance -- client.log --weapon-position 51:900
~~~

Replace the example bounds with one-based inclusive line numbers. The
[checker](../tools/examples/clearance.rs) compares each selected contact
pose before service corrections with the final joint-local fit. It expects
+5 mm on local Z for the main hand, no change for the other hand and unit
scale for both. Tolerances are 0.001 mm and 0.001 degrees. Estimates, reused
poses and crowded candidates count separately from confirmed contacts.

Each `VE fit` row identifies its layout, row index and total row count.
`installed` records the result of the socket operation. `published` records
the loadout and contributor check after all socket operations. The checker
rejects partial layouts, a failed installation on a measured slot or a
revoked publication. The report preserves opaque 64-bit identities as
decimal strings. A resource shared by two items cannot identify either
attachment. Check the displayed poses separately in the same session.

### Match a placement to its contributors

For a shield or hand row in an `fx-trace` build, match `request_sha256`
to a Host inspector `fit` event for the same session, world, placement
service and revision. The request includes a unique pass number. Verify
`replies` against the number of recorded responses plus the inspector's
`omitted` count. Match each `response_N_sha256` to the corresponding
zero-based reply in order. The first eight replies have digests.
`exchange=unavailable` provides no evidence of delivery.

A matching response identifies the handler that supplied a proposal.
Use the bone-local input and output to check the aggregate adjustment.
A skipped or rejected correction can leave the pose unchanged. Inspect
the published layout and socket readback separately.

## Shield and hand crossbow experiment

The `--checks` command also prepares `probes/neutral/Example_ShieldProbe`
and `probes/offset/Example_ShieldProbe`. Both use the same
[probe manifest](../examples/weapon-position/fixtures/shield/manifest.toml)
for the separate developer package `example/shield-probe`.
The [control](../examples/weapon-position/fixtures/shield-neutral.rs)
skips every placement. The [offset](../examples/weapon-position/fixtures/shield-offset.rs)
adds 40 mm on local Z for slot 1. The service identifies the slot. Confirm
that the melee off-hand item is a shield independently. The test would also
move a dagger in that slot.

To verify the compiled guests in Host, set `GATEKIT_SHIELD_PROBE` to the
absolute parent of `neutral` and `offset`. From the GateKit workspace run

~~~text
cargo test --locked --offline -p gatekit-host --lib -- --ignored shield_probe_only_changes_the_melee_off_hand
~~~

For each renderer, use a private developer profile, a copied save and a
[trace build](distribution.md#diagnostic-builds). Enable only the neutral
placement probe. Keep the same actor, camera, outfit, stance, shield and
two sheathed hand crossbows. Verify item instances in the inventory and
inspector. Do not save.

1. Record the neutral fit, item tokens, screenshots and log range.
2. Stage `probes/offset/Example_ShieldProbe` at `staging.code/example/shield-probe`.
   Submit `{"op":"action","name":"reload","args":["example/shield-probe"]}`.
   Check the ticket and committed revision, then repeat the observations.
3. Reload the neutral package the same way and record the final control.

Compare all three stages in one journal segment.

~~~text
cargo run --locked --offline -p ve-tools --example clearance -- client.log 30:90 91:105 106:120 --require-socket
~~~

Use a distinct committed revision per stage. Require a matching socket
readback per attachment and layout. Compare `placements` with the animated
sockets. Only the middle shield proposal should add 40 mm along local Z.
Readback establishes installation at that frame, leaving contact unverified.

Keep the same actor, world, items, display and skeleton tokens and
attachment generations. The checker verifies sheath and crossbow roles.
`same_measured_meshes = false` indicates a changed readback generation or
missing mesh.

The report compares the last complete world fit in each range. It projects
the local Z shift into the fitted back frame using the recorded bone
orientation. With the shield alone on the back and its neutral centre
aligned to the socket in the plane, use `shield_relative_to_anchor_xy`
to check every complete pass against both neutral controls. It subtracts
the moving socket in X and Y. Depth comes from the fitted shield surface,
so the report retains Z in the back frame. Other back layers or a custom
mount can change this baseline.
For each crossbow the report gives distances and angular differences
from both neutral fits, plus the drift between those controls. Read the
solver rows for mesh availability, overlap, support and reuse. A missing
measurement, a changed owner or an unmatched item lifetime leaves the
comparison inconclusive. Idle animation and cloth motion can move the
mounts even when inputs are unchanged. A changed position alone cannot
establish the cause. The [fixed-geometry test](../src/equipment/matrix.rs)
isolates the shield contribution by changing only its mount and checking
both clearance decisions.

### Isolating the shield at one instant

Use the same three stages with the paired diagnostic enabled by `fx-trace`.
Select the first complete publication after each contributor change. Retain
the following `VE paired` and `VE socket` rows when running `clearance`.
The `paired` field is null without a matching record. A failed check reports
a reason and no measurements. Require `status = ok` and `verified = true`.

The diagnostic replays both hips on the sampled body after the ordinary
equipment pass. The offset replay must reproduce both live poses, support
counts, gaps and overlaps. The neutral replay changes only the shield
obstacle. Each branch passes its own main-hand solution to the offhand.
Neither branch writes a socket or calls a contributor. A 3 ms limit and
the remaining fit budget bound the comparison. A partial search provides
no evidence even when it has already found a candidate.

Within that comparison the solver reuses garment intersections only for
identical finite ray arguments. The result applies to the captured pose.
Compare `shift_mm` for each hand and separate the shield, other neighbours
and main-hand contributions to the maximum overlap. A zero correction can
still leave an intersection. Check the rendered mesh after animation and
clipping independently.

### Verify the proposing handler in a running game

Use the neutral, offset and neutral stages above. Retain the UTF-8 JSONL
output of one `gatekit-dev` connection, including its opening identity.
In a fresh console submit `:on fit obs` before the first reload. Check
the subscription reply and wait for a committed revision, published fit,
delivery and socket observations at each stage. Finish with `:off fit`.
Run the checker on the client log and console transcript together.

~~~text
cargo run --locked --offline -p ve-tools --example clearance -- client.log 30:90 91:105 106:120 --require-socket --receipts fit.jsonl
~~~

Replace the ranges with the current complete layouts. The
`shield_deliveries` report matches one response per shield request. It
requires one session, epoch, provider and handler package. The handler
generation must advance between stages. Check the session against the
launch identity and the phase against the placement service contract.

Reject a missing, conflicting or omitted response. Delivery identifies
the proposer. Verify the accepted translation and socket separately.

### Checking joint rotation and translation

The hip solver tests up to four corrections after the 19 ordinary poses.
Each projected exit covers all measured penetrating points on the limiting
obstacle. A proposal marked `joint` predicts a rotation that brings a second
clothing sample into contact, then solves for translation. Its `status`
records the result of measuring the proposed pose. A prediction alone
cannot authorize a replacement. The actual garment and neighbouring
meshes must pass the clearance checks within budget.

When the first projection still intersects the same obstacle, the solver
can refine the second attempt from the measured interval. It can recover
a second support and roll about the hip normal when translation is limited.
A projected replacement needs at least two clothing supports and no more
than 6 mm of overlap at unit scale. The winner survives an incomplete
recheck. A `crowded` result means that this fit still exceeds the limit.

In the [paired trace](../src/equipment/models/paired.rs), `prediction_bits`
encodes relative inputs as IEEE 754 single-precision bit patterns. Distances
use metres and angles use radians. Probe indices are integers. A `witness`
identifies the limiting probe and reports the predicted and measured
movement in millimetres. Check both the axial and transverse motion.
A different probe or obstacle can limit the new pose. The outermost ray
intersections can span a gap between surfaces. These data reproduce the
prediction alone. Testing a new pose requires the actual surfaces.

## Native shield response

GateKit's `crates/host/DEVELOPER.md` describes the independent native
shield responder and its `reloadResponder` command. Use it as the sole
contributor. Switch to `adjust` and back to `installed` before the first
neutral measurement. Apply `adjust` for the 40 mm stage. Reject the
incompatible candidate and reapply the active digest. Neither should
advance the revision. Restore `installed` and compare the three stages
with `--require-socket --receipts fit.jsonl`.
