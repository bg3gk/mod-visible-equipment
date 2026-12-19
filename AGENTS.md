# Visible Equipment engineering rules

## Write for the current architecture

Read this section before starting or resuming work, including after context
compaction. It applies equally to the lead and every subagent.

Leave the Visible Equipment settings window and Shift+F11 untouched,
including during testing. Their GPUI implementation belongs to the
future GateKit Mod Configuration Menu.

Design each change as if this were the first implementation of the agreed
architecture. Choose the clearest names, types and boundaries for today's
requirements. Keep code, tests, fixtures, documentation and generated
output focused on the current behavior. Remove obsolete branches, adapters,
historical comparisons and checks that exist only because an earlier
implementation existed. Test the invariants a new implementation needs.

Preserve user data and verified knowledge of BG3, including machine code,
build identities, access conditions, limitations and supporting evidence.
Reconcile that evidence before retiring any source.

## BG3 research

Check Candlekeep first. When inspecting BG3 functions, use Tadpole's
C-like pseudocode with Candlekeep names and comments alongside disassembly.
Match the image SHA-256, RVA and catalog revision. If annotations are
missing, consult the matching records directly and report the gap.
Confirm relevant branches and fields against instructions and runtime
observations before relying on reconstructed behavior.
