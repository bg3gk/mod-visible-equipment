# Belt glow during camera cuts

The belt prop and emitter are separate entities. VE applies each camera's opacity to both the prop and the override fields in `ls::EffectComponent`. This prevents a hidden original from glowing beside its cinematic copy. Camera changes preserve playback. VE suppresses both cameras before queuing destruction.

## Ownership and opacity

The provider samples the displayed actor. An inventory owner can have a separate world model, cinematic role, inventory paper doll and photo dummy. Only the displayed actor supplies the two fade components. A photo dummy requires reciprocal links with the owner. An absent hiding component leaves both cameras eligible. A confirmed mask suppresses only its own camera. Losing both camera permissions or the view retires the attachment. Two zero opacity values on an otherwise eligible actor preserve the attachment and request zero for both cameras.

An absent actor fade component means full opacity for that camera. An unreadable sample or invalid opacity requests zero. Outside a native timeline override VE preserves a lower opacity on the child, even at full actor opacity. Each temporary write retains its prior value. Release rechecks the allocation, model, resource, rig and scene and restores a field only if it still contains the last value VE wrote. Changing a model on the same handle invalidates the old claim.

Only the current placement can start or update a halo. The provider checks the parent, child and registration after engine attachment. Each halo follows one child model. Playback and opacity are independent. The effect component and its renderer object can be published on different updates. A ready effect can receive both camera values before its first renderer object appears. An unreadable component postpones the update. An expired handle or the confirmed loss of a previously published component ends playback. A new skeleton or bone allocation invalidates the previous fade claim even at the same model address. A queued destruction still needs an observation of disappearance or replacement. While a matching effect awaits destruction, VE suppresses it again if it only just became ready. A prop cannot acquire a second emitter until the first lease ends. Other registrations can proceed independently. Only confirmed playback clears the limit on consecutive failed launches. A reserved handle or pending destruction does not replenish that budget.

## Checking a new build

Use a fresh copy of a campaign save in a disposable profile. Verify that Astarion is controllable, Volo is present, surgery is still offered and four selected scrolls are visible before entering dialogue `ba7c506d-c743-5dc9-7d98-eeea7b4ef2a2` as the local player. Save metadata alone cannot establish these conditions. Record the world original and cutscene copy, the shot with Volo's arms folded, subsequent camera changes and the return to the world on both renderers.

Build the [diagnostic package](distribution.md#diagnostic-builds) with `--fx-trace`. For one process and run, pass [journal segments](ui.md#storage) in order from segment 1, for example `previous.log client.log`. Save completed segments before rotation. The checker requires the first pose of each placement and rejects gaps, mixed runs, dropped or oversized records. Check the last observed frame.

```text
cargo test --locked -p visible-equipment --lib --features fx-trace -- engine::visuals::effects:: engine::belt:: equipment::effects:: visibility::fade:: engine::ui::fade:: equipment::belt::
cargo test --locked -p ve-tools --example fades
cargo run --locked -p ve-tools --example fades -- [mode] <client.log> [<next-segment> ...]
```

Choose one [checker mode](../tools/examples/fades.rs) per run.

| Mode | Required observation |
| --- | --- |
| Omit mode | Confirm effect playback and a hidden camera sample. |
| `--steady` | Verify movement, opacity, publication and sample counts without requiring a hidden camera. |
| `--publication` | Observe at least one pending request reach playback on the same placement and effect. All waits must resolve. Replacement, lost publication or incorrect overrides on ready components fail. |
| `--photo` | Verify retirement and fresh registrations when hiding and showing a Photo Mode subject. |
| [`--timeline`](#comparing-a-role-with-its-world-original) | Compare cinematic roles with their originals and inspect missing coverage. |
| [`--scrolls <story.json>`](#comparing-all-nine-scroll-effects) | Match server inventory and client effects. |

### Reading the trace

Read the segments in journal order. A pose after an observed world change, campaign leave or retirement of its prop or emitter cannot confirm playback, even in the same frame. A new client world may reuse handles and registration serials. Retirement matches the world, actor, owner, slot, registration, object kind and handle across changes of view or model. Both `Gone` and `Replaced` end the corresponding lease. Only `Gone` confirms removal.

`issued=true` means the command returned a valid handle in this update. A first request can precede readable ECS storage. The checker counts `publication=Unknown` as `issued_without_readback` only on the issuing pose with no observed renderer position, salt, playback or override. The checker rejects any other unknown publication. A command alone cannot establish visibility.

Compare `qpc_100ns` on a pose with `source_qpc_100ns` on the same process's captured frames. Both are Windows performance counter values in 100 ns units. The pose timestamp records the client observation. Presentation may follow later. Compare frames on both sides of each event and report missing intervals. The journal prefix is a coarser uptime value in milliseconds. `max_publish_us` uses the performance counter only and remains unavailable for traces without those timestamps.

`publication=Absent` means no effect component was observed. `Loading` means the component exists but its readiness flags are incomplete. `Ready` checks those flags independently of the renderer. `ready_without_playback` counts ready samples still waiting for playback. During startup, `unconfirmed_fade` counts reduced opacity requests without confirmed playback, including the `unconfirmed_hidden` subset at zero opacity. These samples provide no visual confirmation. Only confirmed playback contributes to `fading` and `hidden`. Check the frames around each gap and run the default check separately for camera acceptance.

For `--photo`, isolate one character with a visible belt and a playing effect. Enter Photo Mode, hide the subject until all props and effects disappear, show it again and return to the world. Keep the same items. World-wide counters must show matching playback and registration serials, closed traces, no pending retirement and fresh registrations on reappearance and return. A zero override during release cannot prove a camera fade.

`FX scene` records changes in phase, role, model identity and visibility. An unchanged role does not emit a row every frame. Each `FX pose` sample records one placement. Match world, actor, owner, view, slot, registration serial, model generation and prop. Compare the frame with the cinematic role and the corresponding capture. The checker distinguishes `Absent`, `Value` and `Unknown`. It rejects unknown samples and requests above the actor or camera limit. A missing model component during a fade must publish the requested value by that same target's next sample. The `before` pair records the readback of the deferred write before the new pose changes opacity. Compare it with the prior request and compare `prop_alpha` with the current request. A replacement cannot confirm it. A camera with an already published component is checked independently.

The [trace sampler](../src/equipment/belt/trace.rs) checks every placement. First observations, camera gates, opacity changes, attachment and effect changes, and the next sample after missing publication bypass the motion budget. A movement-only sample requires at least 10 mm from the last retained target and at least 30 frames since that observation. Movement rows share a 96 KiB process budget. `target` is the prop position. `emitter` is the requested effect position on the prop's surface, and `actual` is the observed effect position. Use `drift_mm` to inspect the model's motion relative to the attachment. A logging threshold does not change the animation or fade calculation.

`seq` counts observations for this placement. `quiet`, `throttled` and `limited` separate small displacements, movement inside the frame interval and movement beyond the byte budget. `peak_mm` measures the largest world-space displacement among omitted samples from the last retained pose. The sampler uses the requested emitter when available and the prop position otherwise. Movement of the whole character contributes to this distance. Each row accounts for omissions since the previous row. `FX count` flushes 600 omitted observations and `FX end` closes the sampled placement. Closing a trace does not prove destruction. Check the separate retirement records. Counts cover only the interval through the last emitted row. A missed sequence or skipped publication check fails validation.

`playing` records the result of the current update. `override` reads back the two effect override fields. The default, movement and photo checks require both during a fade. `unpublished` counts retained pose rows without confirmed playback. `published` counts waits resolved on the same placement and effect. `max_publish_frames` measures the longest observed frame difference from the first pending row to confirmation. `unresolved_playback` includes waits still open at the end and those interrupted by release or replacement. Skipped observations do not contribute to the row count. The checker also reports changes in the effect handle or observed salt. Investigate any effect change on a camera cut against the placement and retirement records. The independent native `fx_alpha` fields and the overrides alone cannot establish whether particles appeared. Inspect images of both cameras, including a fully hidden view and a partially faded actor. Match removal to the [belt lifetime records](belt.md).

## Comparing a role with its world original

Use `--timeline` on a diagnostic trace. The JSON report can contain missing actors, incomplete playback or no overlap. Check coverage and run the default and `--publication` checks separately.

* `timeline_events` keeps changes to the role and belt in journal order. Match the world, owner and displayed actor before comparing rows. `visible` and `attached` describe the actor. `weapons` controls whether its cinematic wardrobe permits the belt. A copy can prepare the models while hidden and lose permission before it becomes visible. `prepared_without_pose` names such candidates, including removal frames where available. Preparation alone establishes neither attachment nor playback.
* `placements` records each observed effect placement, the first playing frame and independent retirement evidence for the prop and last effect. `ended` closes observation only. `resumes` counts fresh sequences of the same placement, for example after a direct role. A new sequence cannot answer a phase request from an earlier sequence. `prop_gone` and `last_effect_gone` require a matching retirement by world, actors, slot, serial, object kind and handle. A null frame leaves retirement unconfirmed. The original state rows include the client timestamps around camera cuts.
* `resources` checks every pair of simultaneous world and Timeline placements, including different slots. The same registration, model token, prop or effect handle cannot belong to both. A registration may outlast a trace. These checks cover the recorded poses and continuous intervals only. The object totals count distinct identities per world. Inspect `placements_without_model` before relying on the model check. A placement model token includes the actor and slot. It cannot prove distinct renderer objects.
* `visual_pairs` counts playing rows with both `prop_visual` and `fx_visual`. These optional process-local tokens identify renderer objects independently of item, entity and slot. The checker rejects a repeated token among retained poses in the same world and frame. An allocation can be reused, so a token cannot establish continuity across frames. `concurrent_visual_frames` and `largest_visual_group` describe the coverage of simultaneous pairs. Missing or zero tokens give no identity evidence.
* `located_rows` counts playing observations with a finite effect position from the renderer object. `matches_emitter` counts exact matches with the requested emitter position. `concurrent_frames` counts frames with at least two such position samples in one world and `coincident_frames` counts those with an equal pair. `largest_separated_group` takes the largest frame with all positions distinct. This comparison uses only retained poses, since skipped movement can change the positions. Overlapping coordinates can be legitimate. Distinct positions and handles cannot establish separate GPU draws or visible particles.
* `pairs` joins an original and a distinct copy in the same world, owner and slot. Where the two model records exist, the source item handle, root and effect key must match. The two placements must have separate model identities, prop and effect handles. Inspect `without_overlap`, `pairs_without_source`, `model_log_limited` and `belt_log_limited` for gaps. A direct Timeline actor is not a second copy.
* `direct_samples` counts pairs with a pose from each actor on that frame. `inferred_samples` requires one direct pose and a continuous sequence on the other placement. Every omitted observation must be accounted for and the frame difference must equal the sequence difference. A count, next pose or end bounds the inference. Only the retained pose has a timestamp. The report lists the first overlap and changes of state for each pair.
* `camera` separates eligibility, explicit actor and prop samples, native effect fields and override readback. For each null field, check `actor_absent`, `prop_absent` or `native_fx_absent`. Only confirmed absence of an actor or prop fade component means full opacity. An unreadable actor requires a zero request. Unknown actor or prop values exclude that camera from matched evidence. `frames.unknown_publications` counts pending writes with an unreadable follow-up. The strict checks reject these gaps. The matched zero and fractional counts require verified sources, both effects playing and both prop and override values matching their requests. A zero request can arise from a camera mask or a fade. Inspect the separate values to identify the cause. Two writable override fields alone cannot establish that two cameras displayed the scene.

For a Timeline copy, `preview_word` records the unsigned 32-bit value read at offset `0xa8` of `ecl::TLPreviewDummy`. VE permits the wardrobe only if the read succeeds and mask `0x2` is set. The journal writes `unknown` for an unavailable read. The Timeline report preserves this as JSON `null`. A numeric zero confirms a readable word with the bit clear. An omitted field means there is no measurement. Direct actors have no preview word. The value explains VE's decision and cannot establish BG3's intent or visible pixels.

### Measuring a camera cut

A change of Timeline phase or role instance requests one fresh observation of each active world effect on the same owner. The request belongs to the current placement, world and registration. A replacement cannot answer it. This uses the next normal visual update. The sampler runs no additional playback or pose update. A phase request bypasses the motion limit and consumes the same observation as a simultaneous state change. For an already displayed copy with weapons permitted on the same model, the same cut also requests its playing lanes. The original has priority. The two views share a limit of 32 groups of up to four slots per process. A later request before the next observation supersedes the earlier one. The earlier group stays incomplete.

Match `phase_request` on an `FX scene` row to `FX pose` rows in the same run. `phase_slots` lists requested slots from left to right. Zero request with nonzero lanes means the group budget is exhausted. In the JSON report, inspect `phase_budget_hits`, then `phase_snapshots`. Each group identifies the phase, instance, role and owner. Check the requested lanes, `complete`, each sample's `age_frames` relative to the event, and its actual pose timestamp. The checker accepts a response only from the requested placement. When `copy_request` is nonzero, `copy_slots` identifies the requested copy lanes. Match both `view` rows on `world_request` and inspect the frame of each corresponding pair. A common request can produce different response frames. Missing responses stay null. A complete group means that each requested lane was sampled. Confirm playback, model readback and both overrides separately.

To align the report with a direct capture, keep the client log, the series manifest and the numbered PNGs together. Verify the launch, profile, process creation time, PID, renderer, executable digest and package pins against the launch record. Match the journal header to this run. Require increasing presentation IDs from one surface generation. If developer observations are available, use GateKit Lab's `correlate` command with `--pixels` on those observations and the manifest. Keep the VE samples separate.

1. Select a phase group by world, view, owner, role and instance. Different dialogue instances can use the same phase number. Compare the recorded slot mask with the expected equipment and require all relevant lanes. Keep each slot's reading and frame age.
2. Take the earliest and latest `pose.qpc_100ns` in that group. Find the last PNG with `color.source_qpc_100ns` strictly before the first reading and the first PNG strictly after the last reading. Include any intervening images. Subtract the adjacent reading from each timestamp and divide by 10,000 for signed milliseconds. Equal counter values have no ordering. Missing bounds leave the cut unbracketed.
3. Inspect both angles. The same VE update can contain several readings at different counter times. PNGs bracket a sampling interval. The camera, animation, dialogue text and menu need not update together. A gap in presentation IDs can contain unseen changes. Neither the nearest PNG nor the update number identifies the first affected presentation.

The independent `fx_alpha` sample reads `ls::FadingView0Component` and `ls::FadingView1Component` on the emitter. For each camera the actor, prop and native effect counters separate `_absent` (verified missing component), `_unknown` (unavailable reading) and `_zero` (explicit zero opacity). A zero override can also be a precaution when the source is unreadable. `playing_hidden` counts a matching zero request, known actor and matching prop and override during playback. These fields cannot establish that a camera displayed the scene. Check the captured view when the emitter is visible, a matching shot when the original is hidden, and a control without the effect. Compare the same camera, character, nearby lighting and effect location. To test independent cameras use two simultaneous views with different opacity requests and inspect each view separately.

## Comparing all nine scroll effects

Follow **Scroll sets** in the GateKit workspace's `sdk/examples/story-probe/README.md`. Use only `--features scrolls` with an unchanged `Basic_Level_A` copy, the `fixtures/scroll-belt` rules and a diagnostic VE build. Run each selector in a separate process per renderer. Record the original Revivify halo, all selected halos together and Revivify alone after quickloading without saving.

Verify the story log against the launch record. Pass the JSON output of `story-catalog scrolls` and the complete matching journal to the [scroll checker](../tools/examples/fades/scrolls.rs).

~~~text
cargo run --locked --offline -p ve-tools --example fades -- --scrolls <verified-story-report.json> <client.log>
~~~

| Selector | Effects required alongside Revivify |
| --- | --- |
| 1 | Evocation, Necromancy, Transmutation |
| 2 | Abjuration, Conjuration, Divination |
| 3 | Enchantment, Illusion |

The report identifies each group by selector, image, process and session. The checker compares the journal PID and renderer digest and rejects journal starts before process creation. Keep the external launch record because the VE log lacks the Host session token. The story report establishes server-side instance UUIDs. The client reports inventory handles separately. Correlate the two by the single controlled actor, distinct root templates and the two confirmed campaign observations.

The checker joins `Belt model`, `FX pose` and `Belt state` by world, actor, slot, source, registration and model generation. It requires each scroll to have the expected key and its own live effect with a published renderer position, playing state and full-opacity requests for both cameras. It checks individual ends, confirmed removal of the original props and effects, zero pending retirements and the return of Revivify alone in the next world. Use `ready_qpc_100ns` to compare each readiness observation with captures. The report establishes client state. It cannot establish pixel output, GPU reclamation or a successful Volo camera cut.

The `alignment` measurements cover retained playing poses across both worlds. They cannot bound movement between observations.

* `matched_playing_rows` counts poses where the renderer's effect position (`actual`) exactly matches the requested `emitter` coordinates on all three axes. A missing or mismatched position fails this control.
* `max_target_to_actual_mm` is the largest straight-line distance from the requested prop origin (`target`) to `actual`. Both coordinates are in world metres. The conversion to millimetres includes the intentional offset to the scroll's surface.
* `max_support_drift_mm` is the largest length of `drift_mm`, already in millimetres. The vector measures the current support pivot relative to its initial mount on the moving parent bone, in the parent frame. Cloth following and swing can displace the pivot.

## Custom belt rules

Use the [potion rule](belt.md#writing-a-rule) to assign the Abjuration halo
to a non-scroll. Confirm the selected template and effect key in the world
and on an eligible cinematic copy. Repeat with `effect = "none"` and
with an empty belt. Check that displaced props and effects retire and
that no particles remain at their previous locations. Use the default
checker for an active effect with a confirmed hidden sample. A session
without effects cannot pass that check. For negative controls, inspect
the [belt state and retirements](belt.md#checking-the-active-belt) and
the rendered frames. The scroll checker requires the built-in school
assignments.

For a third-party effect, inspect the particle simulation space. An emitter
can track the belt while particles remain in world space. Check the moving
character, the first visible frame after a cut and the return to the world
on each renderer.
