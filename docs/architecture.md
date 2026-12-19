# Client architecture and game updates

Start with [frame processing](#frame-processing) for the path from inventory input to a rendered model. See [field reservations](#field-reservations), [geometry delivery](#geometry-delivery) and [build verification](#adapting-to-a-game-update) for the checks required at each boundary.

## Runtime boundary

The [Windows x64 provider](../src/engine/plugin.rs) exports only `GateKitPluginInit`. A process lease rejects duplicate clients. Host retains successful plugins until exit. VE checks each ABI event's size and passes owned readiness, key, world and shutdown data to the application. The [architecture tests](../tests/architecture.rs) check that native access stays in `engine`.

The [session](../src/host.rs) keeps the SDK `Client` private after registration. Each operation checks admission before calling the SDK and discards results returned after closure. This applies separately to labels, UI publication and rule enumeration. Rejection, unwinding or shutdown closes admission before cleanup. Existing leases release only their original reservations.

The executable's SHA-256 selects an exact build in [engine/builds/mod.rs](../src/engine/builds/mod.rs). The client also checks the PE image, registration tables and sizes of the components it uses. On an unknown build, the client refuses initialization before attaching game callbacks. The [draw profile](../src/engine/builds/draw.rs) describes the checks for rendering calls.

The [client session](../src/engine/session.rs) submits the full set of physical claims to GateKit. On READY, Wares, consumption, Noesis and draw callbacks register as independent groups. Each group's exact instruction or table entries must pass verification before it can deliver work. A changed target stops delivery. A detaching callback restores only a value it still owns. A forwarding relay that was reachable by another thread stays pinned with the client until process exit.

The [client build](../build.rs) compiles two Windows x64 Rust objects with the pinned compiler, independently of client LTO. All six [forwarding signatures](../src/engine/hooks/forward.rs) must produce the same tail transfer to a packed function slot. [Draw selection](../src/engine/render/clip/caller.rs) unwinds one Windows frame only for candidate models and requires a matching call site. DX11 must also identify deferred packets after the recorder has committed the draw. Before registering any DX11 draws, the [packet consumer](../src/engine/render/clip/dx.rs) verifies the linked [entry](../src/engine/render/clip/packet.rs), its relocation and unwind record. This entry captures the current packet in R13 before either callback can change it. A compiler change that alters these checks requires another ABI review. Neither object is an SDK dependency or a separate package file.

Run `cargo test --release --locked --offline --lib -- engine::render::clip engine::hooks::call --include-ignored --nocapture --test-threads=1` for the ABI checks and two isolated CPU measurements. The first fixture ends at an in-memory receiver. The second stops after the Windows unwind and stack checks. Both exclude game work, graphics and presentation. Measure frame cost separately on each renderer.

DX11 advances [staging reads](../src/engine/render/geometry/dx11.rs) on the game's verified packet preparation callback, only when the pending buffers belong to that immediate context. A client update rearms incomplete transfers. The `Geometry DX11` counters separate requests, submitted copies, completed reads, failures, expired jobs and observations of other contexts. A completed read still needs a successful decode and fit. Vulkan claims the game renderer's [submission and recorder slots](../src/engine/hooks/gpu.rs) while observing work. The provider resolves the current device and recorder array again on transfer. A new lifetime gets a new generation.

### World and visibility

The [observer](../src/engine/session.rs) lends the [world](../src/engine/ecs.rs), loadouts and view readers to one callback on its own thread. Workers and caches may retain copied identities, rows and geometry only.

The [client event provider](../src/engine/client/events.rs) lends the visibility queue only during the callback before the system update. A replacement system directory starts a new generation even when the world address is unchanged. This invalidates actor caches and pending row changes independently of the campaign identity supplied by the Host. The ECS generation advances when the directory appears or disappears. The application counts newly activated clients. Correlate events at the activation boundary. These counters may differ after a reload.

The [visibility provider](../src/engine/client/rows.rs) copies the four weapon slots and hashes the complete table before invoking a resolver. A saved row retains its original flags, actor, slot and item. After a proposal the provider rechecks the actor's generation, equipment, drawn state, displayed visuals and the table. Each edit requires the same directory and all four expected rows after field arbitration. A duplicate weapon slot rejects the observation. If a matching model is loading, a hide waits for a displayed child, a loaded slot or withdrawal of the request. An unknown component remains inconclusive. A request for a different item cannot defer the current item. The provider reserves the current column's dirty bit before each edit. Receipts compare a separate read of the resulting table with the expected rows. Losing the component or its generation leaves the observed result unknown, even after a successful edit. The next valid publication requires a fresh decision.

For the CPU cost of copying four slots, run `cargo test --locked --release -p visible-equipment --lib visibility_snapshot_timings -- --ignored --nocapture`. The fixture alternates validation and hashing alone with validation, hashing and a snapshot. It excludes ECS lookup, Host arbitration and writes.

The provider checks the table's bucket allocation and capacity across callbacks. Moving the ECS component, compacting entries and rebuilding bucket chains can preserve the same table. VE records the directory after its own edits. An unexpected directory change ends the old claim, including when an external resize preserves every visible value. Reuse of the exact allocation with indistinguishable contents can escape this check.

### Field reservations

The [field provider](../src/engine/fields.rs) reserves each shared write through Host in a verified system callback. Cooperating providers use full entity handles including salt and half-open byte ranges within each record.

| Family | Entity | Subkey | Byte intervals | Permitted callbacks after the native update |
| --- | --- | --- | --- | --- |
| `bg3.ecl.equipment.visibility-row` | Displayed actor | Native slot 3 through 6 | [0, 16) | Visibility |
| `bg3.ecl.invisibility-attachment` | Visual part | 0 | [0, 1) | Equipment, Timeline |
| `bg3.ls.visual.attachment` | Child part | Displayed parent | [8, 24), [28, 30), [36, 48) | Equipment, Visual |

The reservation covers a specific ECS world and publication. A temporarily unavailable callback guard suspends edits. When a fitted actor leaves during that gap, the next permitted callback must resolve the original item, visual parts, rigs and socket values again before restoring anything. A replacement cannot inherit the lease even when the game recycles the model address. A new world discards pending work. Provider checks cannot identify an external writer that restores an identical value.

With `fx-trace`, correlate `Field claim`, `Field deny` and `Field release` by family, ECS world and generation. Entity and subkey use hexadecimal. Model and skeleton tokens are local to the process. Each family samples up to 64 reservations with paired releases and eight denials per process. Release records the SDK call. Determining whether the original value returned still requires an independent observation of the same target.

On shutdown, the [client lifetime](../src/runtime/lifecycle.rs) rejects new phases. If an update is in progress, its exit releases the client before the profile journal closes. This also covers a shutdown notification inside the update itself. The Host invalidates reservations when closing the binding registry. `Runtime shutdown` reports local client disposal separately from restoration. No shutdown-time callback grants permission to write to expired game objects.

The [shield provider](../src/engine/client/equipment_types.rs) resolves the live EquipmentTypes bank by key, labels, string table, shield GUID and family. Each blank parent or child name has its own exclusive four-byte claim in the shared `eqShield` storage. The provider checks the same row and exchanges only an expected value. It keeps ownership of the displaced name until restoration or loss of the source. A replacement row or an external write ends that authorization. The [offline checks](#checking-private-models-and-shared-shield-names) distinguish verified restoration from loss of ownership. A renderer binding change may recheck a retained field. The trace records one installation per successful transfer and includes any further verifications as `rechecks` at withdrawal. A duplicate installation on the same generation fails the audit.

## Where to make changes

- [Build profiles](../src/engine/builds/mod.rs), [layouts](../src/engine/layouts), [memory checks](../src/engine/memory.rs), [hooks](../src/engine/hooks) and [temporary component origins](../src/engine/requests.rs) describe the game boundary.
- [Visual access](../src/engine/visuals/access.rs) resolves handles and validates skeletons. [Joints](../src/engine/visuals/joints.rs) checks socket names and indices. [ve-fit](../fit/src/lib.rs) computes motion, placement and occlusion without unsafe code.
- [Preferences](../src/settings.rs) resolve identity and storage. [Noesis controls](../src/engine/ui/noesis.rs) exchange owned values on the game UI thread. For belt glow, see [camera fades](fade.md).

## Frame processing

| Stage | Work | Source |
|---|---|---|
| Client initialization | Locate ECS registrations, read engine-assigned IDs and register for client updates. | `engine/discovery.rs`, `engine/session.rs`, `engine/client/events.rs` |
| Before and after visibility evaluation | Track changed owners, select visibility rules and respect drawn items, forced hiding and camp clothes. | `engine/client/rows.rs`, `runtime.rs`, `visibility.rs`, `speech.rs` |
| Model creation | Identify the owner of a temporary model, fill required slots and choose attachments for the actual skeleton. | `engine/ui/editor.rs`, `equipment/models.rs`, `engine/visuals/props.rs` |
| After the pose update | Recalculate orientation relative to the animated bone, retain state for each attachment and account for the shield surface. | [fit/src/motion.rs](../fit/src/motion.rs), `occlusion.rs`, `engine/render/clip/` |
| Dialogue | Match roles, originals, replacement models and visibility channels. | `engine/ui/timeline.rs`, `engine/ui/fade.rs`, `engine/ui/wardrobe.rs` |
| Inventory and input | Sample the current controls and player on the Noesis thread. Apply edits to the displayed actor and settings revision. | `ui/slots.rs`, `ui/preferences.rs`, `ui/controls.rs`, `engine/ui/pad.rs`, `engine/ui/noesis/preferences.rs` |

A world change clears session state. Never release a game resource that VE does not own. [Placement handlers](api.md) receive copies of bone-local values and opaque tokens.

The visibility callback reads the current storage membership for both visibility rows and standalone inventory owners. Reusing a directory address and count can conceal a new component. A missing world or photo sample withdraws its presentation. The provider retains an unconfirmed row claim until it can establish loss of that component. Preview and cinematic records belong to separate sweeps. The equipment callback rechecks the role, owner and displayed rig before fitting. Animation requires a matching equipment pass for the current visibility update.

Run `cargo test --release --locked -p visible-equipment --lib empty_directory_timings -- --ignored --nocapture` to measure the cost of scanning 4,096 synthetic storages without matching rows. This fixture excludes actor lookup and callbacks.

## Fitting and rendering

A loadout carries the actor identity across prop creation, attachment changes and fitting callbacks. The [actor provider](../src/engine/visuals/actor.rs) resolves the current visual when reading the wardrobe fingerprint, garment measurements or a shield pose. It checks the same resource, scene, rig and bone allocation. A missing actor or owner change cancels publication and clears the pending mesh list. The animation pass uses the pose checked at entry. Movement receives copied positions. After the movement calculation and Host arbitration, the provider resolves the actor, item and both sockets again. A successful update lends this fresh actor to the next part. A failed update discards the borrow.

The [weapon provider](../src/engine/visuals/weapons.rs) snapshots the item, source pose, bounds and available mesh. [Fitting](../src/equipment/models.rs) corrects the shield and other neighbours before building the contact set for both hand crossbows. The second crossbow also sees the first one's corrected pose. Each retry starts with the unadjusted solution. Reuse requires the same attachment, outfit, mesh generation, neighbours and placement revision.

Both the initial snapshot and the installed sockets use the placement revision observed at the start of the pass. A revision change during fitting withdraws the stale weapon bindings. The next pose update checks the revision again before animation. Belt fits track the contributor revision, item and clothing meshes, and recovery pass independently. A later mesh completion cannot cancel out a simultaneous change of recovery pass.

The [identity provider](../src/engine/visuals/targets.rs) issues separate visibility and placement targets. Native keys stay inside the provider. A placement correction must match the issued slot. An observation can describe an item whose visual has yet to appear.

The [slot provider](../src/engine/visuals/slots.rs) compares the inventory owner, parent and every displayed child before the visibility decision. A pending child contributes its handle. A slot without a displayed model reports a zero model token. A slot without a posed child reports a zero skeleton token. Model identity covers the handle, visual, resource and scene. Skeleton identity covers the rig, its asset name, the bone allocation and bone count. A count change can invalidate an index even when the allocation survives.

The visibility decision also depends on the observed weapon set, display modes, role and verified dialogue state. The [actor sample](../src/engine/client.rs) includes the current inventory owner's UUID and a scoped view of the displayed rig. The application selects personal settings and checks the displayed body. When the UUID changes or disappears while the same handle survives, the previous owner's settings no longer apply. Speech can start while the same weapon is still visible. The [client](../src/runtime.rs) checks these inputs independently of the model lifetime. A new animation frame or ambient motion alone leaves this decision intact.

The world table and the [copy provider](../src/engine/ui/visibility.rs) use the same [visibility exchange](../src/visibility/claims.rs). The inventory owner supplies the equipped item. The displayed actor supplies the subject, model and skeleton. A cinematic copy can therefore disagree with the world original. A timeline alone qualifies as cinematic. A dialogue flag requires separate speech evidence.

Only a resolved show can create a preview copy. The [copy lifecycle](../src/equipment/previews/copies.rs) keeps one allocation during streaming and camera motion. Changing its source withdraws the old assignment before requesting a new one. The [preview provider](../src/engine/ui/editor.rs) rechecks the template, equipment row, attachment and destination after allocation. Separate visuals may share one resource. A candidate that aliases either actor or the original weapon cannot receive placement. A detached child with the same handle and model cannot confirm presence. Retirement still requires proof of the private allocation and ECS token.

A resolved hide can mask matching sheathed pieces. An unresolved conflict releases the provider's mask and retires its private copy. Drawn items remain under game control. A scripted hide takes precedence. Retiring a role ends its observations even if its owner survives. Receipts distinguish changes to a native row or mask from the state read back afterwards. The copy provider reports a mask write only after a successful direct hide or clear. A queued creation leaves the mask unknown until publication. Publication triggers a fresh readback even when the game baseline remains visible. A revoked claim cannot authorize a restoration. A new private copy requires its own observation. Camera opacity and final pixels require separate evidence.

Attachments, garment captures, masks and fades use the same [part identity](../src/engine/visuals/actor.rs). Each attachment pairs the displayed actor and inventory owner with the slot, item and child. A fitted preview uses the observed item and part from that slot. It cannot inherit the previous part's frame from a reused visual address. The preview also compares the actual bone and socket label after creating or releasing a model.

The [socket provider](../src/engine/visuals/joints.rs) generates private names and reserves storage before writing either endpoint. A duplicate child or another attachment using the same target index blocks the change. The selected bone must retain its fitted label even when it differs from the original sheath bone. A socket array can move without invalidating the pair. Animation and release recheck the model, both rigs, the original bones and the private endpoints. A different inventory owner or world revokes the restoration. A preview can leave the roster before detaching. In that case only restoration of the exact surviving physical pair is allowed. A refit can inherit its generation only after successful restoration.

Run `cargo test --locked --release -p visible-equipment --lib socket_ownership_timings -- --ignored --nocapture` for five alternating pairs on a parent with sixteen children. The fixture measures the added fitted-bone and exclusive-index checks separately from ECS lookup, Host arbitration and animation.

The [draw reader](../src/engine/client/unsheath.rs) checks the dummy first. Only confirmed absence permits reading the character's state. A missing registration, expired entity, short component or unreadable field leaves the state unknown. The reader treats values 0 and 3 as stowed and keeps the source and exact value for revalidation. Confirmed absence of both components permits a fallback shield when the wardrobe is also absent. It cannot establish a stowed state for adding a native active-set shield row.

The [fallback shield](../src/engine/visuals/weapons/shield.rs) uses a separately registered dummy. An existing visibility table owns the melee off-hand decision. The fallback can reuse that decision only from the current visibility pass for the same actor, item, parent, draw state, mode, weapon set and service revision. It never submits a second receipt. Only confirmed absence of both table and wardrobe permits a private off-hand observation. A changed draw publication or table requires a fresh decision and fit, even if the same allocation survives. If arbitration loses its target, the result stays unknown and the old authorization expires. A drawn weapon or an unresolved choice releases the dummy. Its model token becomes available after attachment. Release follows its allocation until disappearance or replacement, even if the actor leaves the view.

The [outfit snapshot](../src/engine/visuals/weapons/outfit.rs) supplies the selected bone poses, race, armour, bounds and available garment meshes. The solver receives values and shared, immutable triangles. Only the provider borrows native slots, bone storage and model layouts. The [profile query](../src/engine/visuals/actor.rs) keys skeleton classification by the resource, bone storage, bone count and rig and visual names.

### Geometry delivery

The skeleton supplies the initial placement. A change of model or equipment opens a 300 ms window shared by the belt and weapons. The client retains a confirmed local contact if later data for that outfit is incomplete. Each of up to three recovery windows has a fresh bounded deadline. Mesh generations separate a newly completed transfer from an old pose at the same address. The [belt notes](belt.md) describe the timing, cross sections and per-item motion.

The [metrics tool](../tools/examples/metrics.rs) reports the latest cumulative counters for each world. Include the first `Equipment` summary at frame 1. One measured pass covers one actor in one equipment callback and may update several sockets and belt mounts.

| Counter | Scope |
|---|---|
| `initial`, `recovered` | Passes with at least one installed weapon or newly accepted belt mount, completed within the initial or a recovery window respectively. |
| `unchanged` | On-time measurements with no such installation or newly accepted belt mount. |
| `max_fit_us`, `late` | Maximum elapsed microseconds since the active window began, including GPU delivery time, and measurements exceeding its 300 ms deadline. Late measurements are separate from the on-time counts. |
| `fits`, `revoked` | Published weapon layouts and publication failures. The per-slot `installed` result remains separate. A revoked layout stops dependent fitting in that pass. |
| `belt_fits`, `belt_contacts` | Newly accepted belt mounts and the subset with measured `Contact` quality. Partial and estimated poses can be placed without confirmed contact. |

Repeated measurements count separately. Counters can only cover the last reported callback. Use the [trace checks](api.md#measuring-a-ranged-attachment) to verify individual socket transforms and inspect the rendered frames independently.

The provider signals a fitting pass when a current ticket publishes a decoded mesh, a previously missing source becomes usable, a prior producer relinquishes its ticket or the renderer can admit deferred work. Each signal applies to one displayed actor and rig. If the belt uses a publication while shared edits are unavailable, the weapon fit receives that publication when the writer regains authority. The initial deadline remains fixed.

In `fx-trace`, match `Geometry transfer` by actor, part, slot and serial.
The `*_left_us` fields give signed microseconds remaining at each recorded
step. `prepare_us` covers preparation before the request. The interval
from admission to the return of the submission call is `queue_to_submit_us`.
A missing submission stamp cannot establish a GPU stall. A confirmed late
transfer can trigger one fresh capture for a matching recipient. It cannot
extend the expired request or publish its readback. Require `recovery=true`
and `state=ready` on the new ticket before checking the fit and socket.
Ordinary on-time transfers omit this diagnostic.

The [readback queues](../src/engine/render/geometry/mod.rs) admit 32 jobs and 64 MiB of staging per renderer. A full decode queue retains live reads on staging until capacity returns or the delivery deadline expires. DX11 drains submitted copies through nonblocking maps. See [Vulkan resource lifetime](vulkan.md#resource-lifetime) for fence and allocation rules. A returning recipient waits for the outstanding producer on the same model and handle to release its ticket and cannot adopt its result.

The [geometry provider](../src/engine/render/geometry) reads available DX11 and Vulkan buffers. The work queue contains only copied bytes and transforms. It drops expired tasks and tasks that have lost their recipient. Each ticket belongs to a world, displayed actor, inventory owner, slot and item. It also records the visual, resource, rig, bone storage and scene of the recipient and its parent. A belt prop has its own allocation serial. After a missed observation the next pass discards the old ticket, even if a handle and address are reused. Each draw keeps its slot in the original object array even after LOD sorting. The provider checks the static vertex and index buffers, counts, index width, native stride and attribute bytes. Supported crossbows have a 4-byte UV stream and a separate 20-byte position and normal stream. A previously empty vertex or index buffer becoming available invalidates an incomplete sample. Rotating simulation streams do not change the outfit. A decoded garment keeps its capture pose and generation together. The triangle index requires both the same generation and the same mesh. The client limits geometry size and face count for each part. Background decoding runs without ECS access.

### Placement and clipping

The client passes bone poses and clothing meshes to the [back placement solver](../fit/src/back.rs), [triangle index](../fit/src/contact.rs) and [belt solver](../fit/src/belt.rs). [Profiles](../fit/src/profiles.rs) select a support by skeleton ID and validate the bone index. Layering accounts for local cross sections of overlapping models. Each back layer uses the accepted bone-local corrections of inner layers. Positions, projected bounds and mesh samples share the same scale about the authored source socket. Inertial deflection from the back plane is limited to 0.7°.

[Hand crossbows](../fit/src/hip.rs) have their own orientation. The solver starts at the calibrated mount, measures the inward-facing side of the mesh against the clothing and tries lateral and vertical offsets and rotations around three axes. The search direction follows the grip around the torso. The nearest contact aims for a 2.5 mm gap at unit scale. Overlap with neighbouring equipment affects the score. An earlier valid local solution can survive a temporary mesh loss or a crowded fit.

The [stowed model provider](../src/engine/visuals/weapons/stowed.rs) samples successfully animated attachments for the current frame and rechecks both sockets, the item and the pose before use. The [contact solver](../src/occlusion.rs) groups eligible samples by displayed actor and visits the party first. Within each group the shield precedes the main ranged, main melee and off-hand ranged slots. Both contact and clipping consume this order. The solver resets displacement when the outfit, measured meshes or neighbouring attachments change. Each neighbour contributes its current readback generation, including meshes that arrive after the fit window. Only the verified surfaces used in that update can carry displacement forward. A write requires the sampled mount to be unchanged.

The [CPU queues](../src/engine/render/worker.rs) hold up to 12 mesh batches and 16 clipping requests. The ECS caller starts a worker on first demand. The render callback only tries to enqueue a completed readback. It cannot start a thread or wait for capacity. A world change invalidates the tickets and keeps the workers available for new requests. Shutdown disconnects both queues. In-flight CPU work can finish using owned bytes. A disconnected worker cannot accept new work. The `fx-trace` shutdown snapshot distinguishes a disconnected sender from an observed thread exit. Run `cargo test --release --locked --lib queue_admission_timings -- --ignored --nocapture` for five alternating comparisons of a bounded channel and the provider's enqueue operation. This fixture excludes GPU work and thread startup.

Contact and [clipping](../src/occlusion/clipping.rs) derive the shield face from the same mount, parent pose and scale. The application allows 65,536 triangles and 64 draw plans per update. A finished intersection can cover a small pose change only on the frame following a matching pose. Waiting for the worker or missing a frame cannot renew that allowance. An ambiguous draw keeps its original rendering and loses its cached job. A full shield cache can replace one job unused this frame. When all 32 are active, an extra draw keeps its original mesh.

The clipping worker receives a copied layout, transforms, triangle arrays, attributes and source bytes. It returns ranges and interpolated vertices. The client matches the result to both attachment lifetimes, the meshes and relative pose before creating a draw plan. [fit/src/surface.rs](../fit/src/surface.rs) projects the shield, finds intersections and computes the remaining face fragments in barycentric coordinates. [Fragment interpolation](../src/engine/render/clip/fragments.rs) builds new vertices from copies of the original streams. Before filtering, the renderer rechecks the object, buffers and layout. A split-stream material permits new vertices only for the plan and context it selected, once. DX11 also checks the bound index format and offset before consuming a deferred packet. If interpolation is unavailable, the visible ranges retain the original triangles across the cut. The batched path supports one instance. Multi-instance draws and ambiguous passes retain the game's original rendering. The source mesh stays intact.

## Belt, previews and preferences

[belt.md](belt.md) describes item priority, incomplete replication and the rule format. The [ECS subscription](../src/engine/ecs/watch.rs) checks the generation, storage, page and row of each watched inventory member before reading dirty flags. An insertion and a removal can leave the same count. Reordering the dense index alone updates the lookup hint without invalidating the selection.

The [inventory provider](../src/engine/inventory.rs) also tracks unpublished handles, containers, primary bags and item identifiers. The [selection policy](../src/equipment/inventory.rs) keeps owned candidates while a Wares read is unavailable. A new inventory snapshot replaces those candidates. The [UI provider](../src/engine/ui/events.rs) shares the singleton query across owners in the same equipment callback and uses a nonblocking lock for the view models. Leaving the world drops the cached query and all pending selections.

Photo view checks both the dummy's owner and the owner's active dummy. The visual hiding masks for the original and the hidden copy apply per camera. Missing parents invalidate the local prop and effect. Inventory and editor previews retain independent scene ownership.

An attached direct actor can keep a belt while a timeline supplies ordinary motion. The track must target the actor. Controls that hide visuals on the same actor or redirect a role prevent this permission. A tool or other prop in a distinct role can have its own transforms and visibility. The weapon policy still requires native evidence or a verified speech timeline. Template-only cinematic copies stay subject to the original wardrobe rules.

When a player changes weapon sets in **I** or **Tab**, the game can remove a model while leaving its ID in the slot. The [preview rules](../src/equipment/previews.rs) select inactive sheathed items for an inventory mannequin. A load request, attached visual or explicit hide takes priority. The editor can also show a missing active item. The preview provider transfers a pose through the shared back plane or the source bone. It checks bone labels on both rigs, even when they have the same asset ID. Unique items can use the local template cache in `ecl::VisualSystem`.

The [role reader](../src/engine/ui/visibility.rs) collects each published child once for the [slot decision](../src/equipment/previews/visibility.rs). A bound role can offer only the item matching its owner. An unbound template uses its own slot. A fresh Host reply requires a second sample before masking. Changing one item, parent, rig, private allocation or sheathed subset invalidates that target independently. Cached decisions avoid this second scan. A receipt requires a separate read after application. Mixed writes and unreadable observations stay unknown independently.

Each local copy belongs to one owner, displayed actor, view, item, attachment and pair of rigs. The provider checks both ends after allocation and placement. It releases the copy when the game supplies its own model, the identity changes or the view closes. The [private allocation registry](../src/engine/visuals/props.rs) distinguishes a reserved entity awaiting publication, an observed allocation, and a confirmed loss or replacement. It follows withdrawal until disappearance or replacement. An unseen dummy may still be loading when its view closes. A child can take a light channel or an initial transform only in the requested scene or while still unbound. A later registration on the same handle cannot inherit the old claim.

The [cast selection rules](../src/equipment/previews/cast.rs) group nominations by displayed actor. A verified owner takes precedence over a dummy. A gap in registration is usable only when the cast identifies a unique role, a complete preview points to that actor and both the actor and its verified owner lack actor data. An expired entity or unreadable component cannot establish this gap. Only a confirmed absence of the preview component permits direct actor handling. Conflicting nominations of equal priority leave the subject undressed by VE. The provider copies role and instance identifiers before calling any wardrobe code. It reacquires the active cast before acting and again after retiring a previous outfit. No reference into a cast survives a wardrobe change. Run `cargo test --locked --release --features fx-trace --lib cast_selection_timings -- --ignored --nocapture` to compare synthetic lookup and selection with revalidation. This measures eight roles without ECS queries or wardrobe operations.

The [cinematic wardrobe provider](../src/engine/ui/wardrobe.rs) reads the original requests and waits for the displayed outfit. It leaves both native wardrobes intact. A missing inactive weapon requires a matching original request, sheathed source and vacant destination. The preview provider places a private visual in the role's scene and follows that role's fade. Its allocation contributes to the model identity while the baseline remains absent. A change to the source, rig, slot or decision retires only the private visual. The equipment callback checks the mannequin and editor directories on every update. A mannequin can become available between two inventory input events.

A preview slot can refer to a child in another scene, a detached model, an expired entity, an absent component or an incomplete publication. The [reader](../src/engine/ui/visibility.rs) retains these transitions in the slot lifetime without assigning a displayed model to an inactive part. An unreadable secondary part leaves the observed slot outcome unknown. An outstanding publication or ambiguous attachment prevents a private allocation. A detached model cannot receive a new mask. VE can still restore an owned mask on that same model until its generation or field changes. Run `cargo test --locked --release --lib preview_publication_timings -- --ignored --nocapture` for a four-slot comparison of eight active parts. It measures the identity and membership checks independently of ECS lookup, mask writes and rendering.

The [mask provider](../src/engine/ui/masks.rs) tracks submission, publication, clearing and removal separately. When a role leaves before its mask is published, the provider waits for a matching publication and rechecks the visual, scene and bone storage. A native field that was already present only needs its prior value restored. Only a mask made by VE with a matching creation record can be removed. A competing queued command prevents an immediate edit. A changed field location or visual ends the lease. A matching byte alone cannot identify a write by another mod. The [command provider](../src/engine/requests.rs) supports only attachment masks and camera fades.

The [timeline provider](../src/engine/ui/timeline.rs) distinguishes direct actors from copies and tracks a role independently of the current camera. For direct actors it rechecks the component type identity, target role and redirection flag even inside a shot. A change refreshes the [speech and motion classification](../src/speech.rs). The provider resolves controlled roles against the current cast before using that result. At a cut the [preview rules](../src/equipment/previews.rs) can retain the current displayed role. A new or replaced role with weapons enabled must be visible after the cut before dressing. Direct actors follow rig visibility during ambient motion even outside playback. Only verified speech can set the dialogue flag.

### Profile storage

[Settings](../src/settings.rs) binds to GateKit's package profile root. The [profile provider](../src/engine/profile.rs) reads `CAMPAIGN` during `WORLD_ENTER`. GateKit publishes the verified identity before dispatching the event. A guest also requires `CAN_GUEST`. Missing or invalid UUIDs permit temporary personal choices only. The `fx-trace` build compares the client observation against the Host value in `Campaign sample` records. Only GateKit authorizes persistent character edits.

Host generations order enter and leave events independently of the equipment thread. Each accepted transition invalidates the active roster and pending UI input immediately. The next equipment pass consumes a copied campaign identity. Each roster publication checks the local epoch as well as the campaign, including reloads of the same save. The profile stays fixed for the Host session. Rendering reads a shared immutable map for the active campaign. Only explicit choices are stored. A slot uses three bits and the belt uses two, leaving two reserved bits. Zero means inherit.

[Storage](../src/settings/storage.rs) writes an eight-byte format marker with version, one motion byte, two profile mode bytes, a four-byte campaign count and a final CRC-32. UUIDs use the 16 bytes in displayed order. Counts, modes and checksum are little endian. Each campaign adds its UUID and a four-byte count. Each actor adds its UUID and two choice bytes. The 4,096 campaign and 65,536 actor limits allow 1,261,568 bytes of records plus 19 bytes of overhead. Reject files above 2 MiB before allocation.

Campaigns and their rows are ordered oldest first. Opening a campaign, encountering a configured actor and editing a row update recency. Evict an old campaign at the campaign bound, or the oldest eligible row in the least recently used campaign at the actor bound. Protect the active party and current editor. Corrupt files stay untouched.

If every candidate is protected, a new actor's choice stays in the
active world. Saving another row cannot promote it to persistent
storage. A later explicit edit for that actor can acquire an eligible
row. Failed file commits remain visible across world changes and
suppress recency-only writes until an explicit edit succeeds.

The exclusive writer holds the package directory open and checks the marker handle before marking it for deletion on close. This allows a restart with a stale empty marker while preserving unrelated or linked files. Each write gets a fresh staging name, even for a recycled PID. VE flushes the staging file and requests a write-through move in the same directory. A failed move leaves the prior committed version intact. [Profile tests](../src/settings/tests.rs) exercise interrupted writes, concurrent access and profile isolation.

The [Installed tab entry](../src/engine/ui/noesis/installed.rs) uses the same UI callback as the inventory controls. It identifies the last realized package and uses the scrollable region below it, releasing its placement when the row is recycled. An empty list has a separate placement. VE keeps its selection separate from the package view model. It leaves shared XAML files, module registration and package numbering intact. Effects and registrations live in the session view.

## Checking private models and shared shield names

Use the [provider checker](../tools/examples/providers.rs) on observations
from a single renderer, process, profile and set of package revisions.

### Cinematic copy

Install GateKit's `examples/dialogue-bow` package (`example/dialogue-bow`).
It proposes hiding a sheathed ranged main hand in dialogue and cinematics
through `gatekit/equipment.visibility` generation 1. Set VE to **Always show**
for that slot. Choose a cinematic copy (view 4) with a visible sword and
armour, a hidden ranged baseline and no displayed bow. Match the actor,
item and camera in every inspector detail.

Save one fresh detail after each transition. Start with the unresolved
conflict, prefer Dialogue Bow, prefer VE, clear the preference, prefer VE
again, prefer Dialogue Bow again and clear the preference.

~~~text
cargo run --locked -p ve-tools --example providers -- private initial.json hidden.json shown.json released.json reshown.json rehidden.json reset.json
~~~

The baseline stays hidden. The two positive observations require different
model tokens. Release returns to an absent model with a zero skeleton token.
Inspect the corresponding frames for the bow, sword and armour separately.

### Allocation and field restoration

Use the [trace build](distribution.md#diagnostic-builds). For `retirement`,
keep a single such ranged main hand under test. For `shield`, reach a playable
scene with a shield. For `reload`, reload the same save before exiting.
Close the game normally and supply all trace segments in generation order.

~~~text
cargo run --locked -p ve-tools --example providers -- retirement client.log
cargo run --locked -p ve-tools --example providers -- shield client.log
cargo run --locked -p ve-tools --example providers -- reload client.log
~~~

For each private model, require a matching component at withdrawal and
independent confirmation of its absence or handle expiry. A replacement,
a pending request, a missing segment or a world change cannot establish
withdrawal. These checks cannot establish when the renderer frees memory.

Each installed shield name requires verified restoration on the same
field, world and binding generation. A reload requires a new generation
with the same fields. A preconfigured bank needing no writes cannot
exercise restoration. Check [shield clearance](api.md#shield-and-hand-crossbow-experiment)
separately.

## Adapting to a game update

1. Use a reusable private profile. Check the manifests and both executables. Never assign an unknown hash to a previous set of offsets.
2. Use Candlekeep to match the PE image and registrations. Check the client update, visual requests, Noesis, ownership structures and graphics calls. Use Tadpole with a copy of a save to verify sizes, fields and ownership changes during scenes. Keep any unverified operation disabled while reviewing a changed system.
3. Update the matching image digest and bindings in [build profiles](../src/engine/builds/mod.rs). Recheck field and graphics access. Review `engine/hooks/mod.rs` and every module that calls it. With an unsupported executable the client must log a diagnostic and leave the game untouched.
4. Run `cargo test --workspace --locked` and the [image checks and timing fixtures](../DEV.md#image-checks-and-timing-fixtures).
5. Build and verify the [GateKit package](distribution.md). Check conflicts, rollback and removal, then repeat the [game checks](../DEV.md) across map and world changes.
6. Finally, run the packaged builds in clean profiles without research modules. Measure stability from counter differences across 360 frames with no input. The command `cargo run --locked -p ve-tools --example metrics -- --stable <client.log>` checks counters within a single world, the maximum delay and the number of late fits. For button checks on 1920 × 1080 captures, use `cargo run --locked -p ve-tools --example inventory -- --mode 0 <path.png>`. Choose the checked row from 0 to 4. To verify menu dismissal, replace `--mode 0` with `--absent`.
