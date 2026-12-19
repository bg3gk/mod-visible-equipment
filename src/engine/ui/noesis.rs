//! Native UI controls. Only the synchronous predicate callback sees
//! UI objects. The engine lock can change owners between consecutive calls.
mod installed;
mod observe;
mod preferences;
use super::{controls, events, language::labels, pad, stream::Stream};
use crate::{
    engine::hooks::{NOESIS, Point},
    engine::{at, base, build, field, read},
    log,
    settings::{config, uuid},
    ui::slots::{
        QuickAction, QuickMenu, Slots, caption,
        gamepad::{Action, Edges, PanelInput, Row},
        selected,
    },
};
use std::{
    ffi::{CStr, CString},
    mem::transmute,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
};
use windows_sys::Win32::System::{
    SystemInformation::GetTickCount64,
    Threading::{CRITICAL_SECTION, GetCurrentThreadId},
};

use crate::engine::builds::noesis::Layout;
fn layout() -> &'static Layout {
    build().noesis
}
static DISABLED: AtomicBool = AtomicBool::new(false);
static CONTROLLER: AtomicBool = AtomicBool::new(false);
pub(crate) fn controller_active() -> bool {
    CONTROLLER.load(Ordering::Relaxed)
}

type Element = usize;
const SLOTS: [&CStr; 4] = [
    c"VEInventorySlot0",
    c"VEInventorySlot1",
    c"VEInventorySlot2",
    c"VEInventorySlot3",
];
const WEAPONS: [&CStr; 4] = [
    c"EquipmentMeleeMainSlot",
    c"EquipmentMeleeOffSlot",
    c"EquipmentRangedMainSlot",
    c"EquipmentRangedOffSlot",
];
const CHOICES: [&CStr; 5] = [
    c"VEChoice0",
    c"VEChoice1",
    c"VEChoice2",
    c"VEChoice3",
    c"VEChoice4",
];
const LABELS: [&CStr; 4] = [c"VELabel0", c"VELabel1", c"VELabel2", c"VELabel3"];

fn cast(node: Element, class: u32) -> Element {
    if node == 0 {
        return 0;
    }
    unsafe {
        let ty: unsafe extern "C" fn(usize) -> usize = transmute(at(class));
        let cast: unsafe extern "C" fn(usize, Element) -> Element = transmute(at(layout().cast));
        let t = ty(0);
        if t == 0 { 0 } else { cast(t, node) }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VisualMethods {
    count: Option<unsafe extern "C" fn(Element) -> u32>,
    child: Option<unsafe extern "C" fn(Element, u32) -> Element>,
}
fn children(node: Element) -> impl Iterator<Item = Element> {
    // The callback owns the UI lock. Every node comes from a live Noesis
    // FindName, class cast, or GetVisualChild in this traversal. Read the
    // Visual interface once per node, without a kernel query for every slot.
    let table = if node == 0 {
        0
    } else {
        unsafe { (node as *const usize).read_unaligned() }
    };
    const END: usize = 0x70 + size_of::<VisualMethods>();
    let methods = if table.wrapping_sub(base()) <= (build().strings as usize).saturating_sub(END) {
        unsafe { ((table + 0x70) as *const VisualMethods).read_unaligned() }
    } else {
        // A separate UI implementation may supply its own vtable.
        unsafe { field::<VisualMethods>(table, 0x70) }
    };
    let n = methods.count.map_or(0, |f| unsafe { f(node) });
    (0..if n <= 1024 { n } else { 0 })
        .filter_map(move |i| unsafe { Some((methods.child?)(node, i)) })
        .filter(|&v| v != 0)
}
fn find(node: Element, key: &CStr) -> Element {
    if node == 0 {
        return 0;
    }
    let f: unsafe extern "C" fn(Element, *const i8) -> Element =
        unsafe { transmute(at(layout().find)) };
    unsafe { f(node, key.as_ptr()) }
}
fn visible(node: Element) -> bool {
    let f: unsafe extern "C" fn(Element) -> u8 = unsafe { transmute(at(layout().visible)) };
    unsafe { f(node) != 0 }
}
fn string(node: Element, access: u32) -> String {
    if node == 0 {
        return String::new();
    }
    let f: unsafe extern "C" fn(Element) -> *const i8 = unsafe { transmute(at(access)) };
    let value = unsafe { f(node) };
    if value.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned()
}
fn text(root: Element, key: &CStr) -> String {
    string(find(root, key), layout().text)
}
fn named(node: Element, key: &CStr) -> bool {
    if node == 0 {
        return false;
    }
    let name: unsafe extern "C" fn(Element) -> *const i8 = unsafe { transmute(at(layout().name)) };
    let value = unsafe { name(node) };
    !value.is_null() && unsafe { CStr::from_ptr(value) } == key
}
fn direct(root: Element, key: &CStr) -> Element {
    children(root)
        .map(|child| cast(child, layout().framework))
        .find(|&child| named(child, key))
        .unwrap_or(0)
}
fn attach(panel: Element, controls: &str) -> Element {
    let Some(mut stream) = Stream::new(controls) else {
        return 0;
    };
    // LoadStream returns Ptr<BaseComponent>. Collection::Add takes its own
    // reference, then we drop the parser's reference on either outcome.
    unsafe {
        let l = layout();
        let collection: unsafe extern "C" fn(Element) -> usize = transmute(at(l.children));
        let target = collection(panel);
        if target == 0 {
            return 0;
        }
        let init: unsafe extern "C" fn(*mut u64) -> usize = transmute(at(l.uri));
        let load: unsafe extern "C" fn(*mut Element, *mut Stream<'_>, *const u64) -> usize =
            transmute(at(l.load));
        let add: unsafe extern "C" fn(usize, Element) -> i32 = transmute(at(l.add));
        let mut uri = [0u64; 0x210 / 8];
        init(uri.as_mut_ptr());
        let mut result = 0;
        load(&mut result, &mut stream, uri.as_ptr());
        if result == 0 {
            return 0;
        }
        let mounted =
            stream.is_closed() && cast(result, l.framework) == result && add(target, result) >= 0;
        if (&*((result + 8) as *const AtomicI32)).fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(release) =
                field::<Option<unsafe extern "C" fn(Element)>>(field::<usize>(result, 0), 0x20)
            {
                release(result);
            }
            return 0;
        }
        if mounted { result } else { 0 }
    }
}
fn checked(button: Element) -> bool {
    unsafe {
        let get: unsafe extern "C" fn(Element) -> *const [u8; 2] = transmute(at(layout().checked));
        get(button).as_ref() == Some(&[1, 1])
    }
}
fn set_checked(button: Element, on: bool) {
    unsafe {
        let set: unsafe extern "C" fn(Element, *const [u8; 2]) =
            transmute(at(layout().set_checked));
        set(button, &[1, on as u8]);
    }
}
fn consume(button: Element) -> bool {
    if !checked(button) {
        return false;
    }
    set_checked(button, false);
    true
}
fn actor_id(value: &str) -> Option<String> {
    let id = value
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(value);
    let id = id.rsplit('_').next()?;
    uuid(id).then(|| id.to_ascii_lowercase())
}

fn set_label(root: Element, key: &CStr, value: &str) {
    let label = find(root, key);
    if label != 0
        && value != string(label, layout().text)
        && let Ok(buffer) = CString::new(value)
    {
        let set: unsafe extern "C" fn(Element, *const i8) =
            unsafe { transmute(at(layout().set_text)) };
        unsafe { set(label, buffer.as_ptr()) }
    }
}

#[derive(Default, Clone, Copy)]
struct Candidate(Option<Element>);

impl Candidate {
    fn add(&mut self, node: Element) {
        self.0 = Some(if self.0.is_none() { node } else { 0 });
    }

    fn resolve(self, direct: Element) -> Element {
        if direct != 0 {
            direct
        } else {
            self.0.unwrap_or_default()
        }
    }
}

/// A modded panel can move a button into another namescope. Keep exact
/// matches and accept a fallback only after checking for duplicate names.
fn slot_grids(panel: Element) -> [Element; 4] {
    let l = layout();
    let mut slots = WEAPONS.map(|name| find(panel, name));
    if slots.contains(&0) {
        const LIMIT: usize = 256;
        let mut fallback = [Candidate::default(); 4];
        let mut pending = vec![panel];
        for next in 0..=LIMIT {
            let Some(&node) = pending.get(next) else {
                slots = std::array::from_fn(|i| fallback[i].resolve(slots[i]));
                break;
            };
            if cast(node, l.framework) == 0 {
                continue;
            }
            if let Some(index) = WEAPONS.iter().position(|name| named(node, name)) {
                fallback[index].add(node);
            } else if node != panel && named(node, c"EquipmentSlots") {
                continue;
            } else if cast(node, l.grid) != 0 || cast(node, l.stack) != 0 || node == panel {
                pending.extend(children(node).take(LIMIT + 1 - pending.len()));
                if pending.len() > LIMIT {
                    break;
                }
            }
        }
    }
    slots.map(|button| {
        let mut grids = children(button)
            .map(|child| cast(child, l.grid))
            .filter(|&child| child != 0);
        match (grids.next(), grids.next()) {
            (Some(grid), None) => grid,
            _ => 0,
        }
    })
}

fn refresh_slot(root: Element, slot: usize, choices: &Slots<'_>, menu: &mut preferences::Menu) {
    let button = find(root, c"VEOpen");
    if button == 0 {
        return;
    }
    let target = choices.target(slot);
    let current = choices.current(slot);
    let extra = find(root, c"VEChoice5");
    let requested = extra != 0 && consume(extra);
    let changed = text(root, c"VETarget") != target;
    let open = checked(button);
    let rows = CHOICES.map(|key| find(root, key));
    let valid = current.is_some() && visible(root) && !rows.contains(&0);
    let checked_rows = rows.map(|row| row != 0 && checked(row));
    let synced =
        current.is_some_and(|(_, m)| text(root, c"VEState") == controls::STATES[m as usize]);
    let mut state = current;
    if changed {
        set_label(root, c"VETarget", &target);
    }
    if open {
        static FIRST_MENU: OnceLock<()> = OnceLock::new();
        FIRST_MENU.get_or_init(|| log(format!("Inventory menu slot {slot}, ready={valid}")));
        let options = QuickMenu {
            current_target: !changed && valid && synced && !menu.active(),
            settings: requested,
            rows: checked_rows,
        };
        match choices.quick_action(slot, options) {
            QuickAction::KeepOpen => {}
            QuickAction::Close => {
                consume(button);
            }
            QuickAction::Settings => {
                menu.request = Some(choices.request());
                consume(button);
            }
            QuickAction::Choose(index) => {
                state = choices.choose(&mut config(), slot, index);
                consume(button);
            }
        }
    }
    for (i, row) in rows.into_iter().enumerate() {
        let active = selected(state, i);
        if row != 0 && checked_rows[i] != active {
            set_checked(row, active);
        }
    }
    set_label(
        root,
        c"VEState",
        state.map_or("Pending", |(_, m)| controls::STATES[m as usize]),
    );
}

#[derive(Default)]
struct Update {
    reported: bool,
    observation: observe::History,
    pads: Option<Edges>,
    installed: installed::Card,
    menu: preferences::Menu,
}

impl Update {
    fn keyboard(&mut self, panel: Element) {
        let mut owner = direct(panel, c"VEOwnerInfo");
        if owner == 0 {
            owner = attach(panel, controls::OWNER);
            if owner == 0 {
                return;
            }
        }
        let actor = actor_id(&text(owner, c"VESelected"))
            .or_else(|| actor_id(&text(owner, c"VEOwner")))
            .unwrap_or_default();
        // Do not hold the config mutex while traversing or updating Noesis.
        let slots = Slots::capture(&config(), &actor);
        let mut added = false;
        let mut ready = 0;
        for (slot, grid) in slot_grids(panel).into_iter().enumerate() {
            if grid == 0 {
                continue;
            }
            let mut root = direct(grid, c"VEVisibility");
            if root == 0 {
                root = attach(grid, &controls::keyboard(slot, labels()));
                if root == 0 {
                    continue;
                }
                added = true;
            }
            ready += 1;
            refresh_slot(root, slot, &slots, &mut self.menu);
        }
        if added && ready == 4 {
            log("Mounted inventory controls");
        }
    }
    fn controller(
        panel: Element,
        page: Element,
        edges: &mut Edges,
        input: &mut PanelInput,
        targets: &mut [Option<(Element, Element)>; 2],
        menu_open: bool,
    ) {
        for (slot, key) in SLOTS
            .iter()
            .copied()
            .chain([c"VEInventorySlot4"])
            .enumerate()
        {
            let mut root = direct(panel, key);
            if root == 0 {
                root = attach(panel, &controls::controller(slot));
                if root == 0 {
                    return;
                }
                log(format!("Mounted controller slot {slot}"));
            }
            let actor = actor_id(&text(root, c"VEOwner")).unwrap_or_default();
            let focused = matches!(text(root, c"VEFocused").as_str(), "True" | "true" | "1");
            let slots = Slots::capture(&config(), &actor);
            let user = text(root, c"VEUser");
            let target = slots.controller_target(slot, &user);
            let same = text(root, c"VETarget") == target;
            if !same {
                set_label(root, c"VETarget", &target);
            }
            let toggled = consume(root);
            if !menu_open
                && let Some(p) = input.observe(
                    edges,
                    &slots,
                    Row {
                        user: &user,
                        slot,
                        focused,
                        visible: visible(root),
                        same_target: same,
                        toggled,
                    },
                )
            {
                targets[p] = Some((page, root));
            }
            if slot == SLOTS.len() {
                set_label(root, c"VELabel4", &labels().text("settings.title"));
            } else {
                set_label(root, LABELS[slot], &caption(slot, slots.current(slot)));
            }
        }
    }
    fn visit(page: Element, pad: bool, mut visit: impl FnMut(Element)) {
        const LIMIT: usize = 16384;
        let mut pending = vec![page];
        let mut next = 0;
        while let Some(&node) = pending.get(next) {
            next += 1;
            let panel = if pad {
                cast(node, layout().stack) != 0
                    && direct(node, c"WeaponSetOption") != 0
                    && direct(node, c"DualWieldOption") != 0
            } else {
                cast(node, layout().framework) != 0
                    && named(node, c"EquipmentSlots")
                    && cast(node, layout().grid) != 0
            };
            if panel {
                visit(node);
            } else {
                pending.extend(children(node).take(LIMIT - pending.len()));
            }
        }
    }
    fn scan(&mut self, ui: usize) {
        let mut request = observe::Request::begin(&mut self.observation);
        let content = find(unsafe { field(ui, 0x120) }, c"ContentRoot");
        if content == 0 {
            if let Some(request) = request {
                self.observation = request.finish();
            }
            if self.menu.active() {
                self.menu.finish(false);
            }
            return;
        }
        if !self.reported {
            log("Noesis ContentRoot ready");
            self.reported = true;
        }
        if let Some(request) = &mut request {
            request.root(content);
        }
        let (mut keyboard, mut controller, mut party) = (false, false, 0);
        let mut panels = Vec::new();
        let mut hosts = Vec::new();
        for child in children(content) {
            let page = cast(child, layout().framework);
            if page == 0 {
                continue;
            }
            let name = string(page, layout().name);
            if visible(page) {
                if let Some(request) = &mut request {
                    request.page(page, &name);
                }
                if matches!(
                    name.as_str(),
                    "HotBar"
                        | "PartyLine_c"
                        | "CharacterPanel"
                        | "PartyPanel"
                        | "CharacterPanel_c"
                        | "ModBrowserInstalled"
                        | "ModBrowserInstalled_c"
                ) {
                    let foreground = !matches!(name.as_str(), "HotBar" | "PartyLine_c");
                    hosts.push((foreground, page));
                }
                if let Some(layout) = installed::Page::from_name(&name) {
                    self.installed
                        .refresh(page, layout, unsafe { GetTickCount64() });
                    continue;
                }
                controller |= matches!(name.as_str(), "PartyLine_c" | "CharacterPanel_c");
                keyboard |= matches!(name.as_str(), "HotBar" | "CharacterPanel");
                if name == "PartyLine_c" {
                    party += 1
                }
                if name == "CharacterPanel_c" {
                    panels.push(page)
                }
            }
            // A hidden page may still own a checked button. Reconcile it
            // before the same template can be shown again.
            if matches!(name.as_str(), "CharacterPanel" | "PartyPanel") {
                Self::visit(page, false, |panel| self.keyboard(panel));
                if self.menu.request.is_some() && visible(page) {
                    self.menu.visit(page, None, None);
                }
            }
        }
        if let Some(request) = request {
            self.observation = request.finish();
        }
        // A key can change the active input device and rebuild ContentRoot.
        // Wait for the first eligible host in this world before consuming it.
        let waiting = crate::ui::shortcut_pending();
        if !self.menu.active() && (waiting || self.menu.awaiting_hud()) {
            hosts.retain(|&(_, page)| preferences::parent_grid(page).is_some());
        }
        let mut shortcut = crate::ui::take_shortcut(waiting && !hosts.is_empty());
        if !hosts.is_empty() {
            let keyboard_hud = keyboard && !controller && hosts.len() == 1 && !hosts[0].0;
            let pending = self.menu.resume_shortcut(keyboard_hud);
            shortcut = shortcut.or(pending);
        }
        if let Some(key) = shortcut.as_mut() {
            key.split = panels.len() > 1 || party > 1;
            if !key.current(config().epoch) {
                log("Settings shortcut discarded after a world change");
                shortcut = None;
            }
        }
        let controller_menu = self.menu.active()
            && hosts
                .iter()
                .any(|&(_, page)| string(page, layout().name).ends_with("_c"));
        if panels.is_empty() && !controller_menu {
            self.pads = None;
        } else {
            let edges = self.pads.get_or_insert_with(Edges::default);
            edges.apply(pad::sample(panels.len() > 1 || party > 1));
            let mut input = PanelInput::default();
            let mut targets = [None; 2];
            // Only visible CharacterPanel_c pages supply these bindings.
            // No Noesis references cross the synchronous scan.
            for page in panels {
                Self::visit(page, true, |panel| {
                    Self::controller(
                        panel,
                        page,
                        edges,
                        &mut input,
                        &mut targets,
                        self.menu.active(),
                    );
                });
            }
            if input.pending() {
                let actions = input.apply(&mut config());
                let mut open = None;
                for (target, action) in targets.into_iter().zip(actions) {
                    let (Some((page, root)), Some(action)) = (target, action) else {
                        continue;
                    };
                    match action {
                        Action::Cycle { slot, choice } => {
                            set_label(root, LABELS[slot], &caption(slot, Some(choice)));
                        }
                        Action::Settings(actor, epoch) => {
                            open = Some((page, actor, epoch));
                        }
                    }
                }
                if let Some((page, actor, epoch)) = open {
                    self.menu.request = Some((actor, epoch));
                    self.menu.visit(page, None, Some(edges));
                }
            }
        }
        if shortcut.is_some() {
            hosts.sort_by_key(|&(foreground, _)| foreground);
        }
        for (_, page) in hosts.into_iter().rev() {
            self.menu.visit(page, shortcut, self.pads.as_mut());
        }
        self.menu.finish(shortcut.is_some());
        if keyboard != controller {
            CONTROLLER.store(controller, Ordering::Relaxed);
        }
    }
}
fn predicate_ui(predicate: usize) -> Option<usize> {
    unsafe {
        let manager = field::<usize>(at(build().resources), 0);
        if manager == 0 {
            return None;
        }
        let ui = field::<usize>(manager, 0x130);
        if ui == 0
            || !read(ui, 0x258 + size_of::<CRITICAL_SECTION>())
            || field::<usize>(ui, 0x160) != predicate
        {
            return None;
        }
        let lock = &*((ui + 0x258) as *const CRITICAL_SECTION);
        (lock.RecursionCount > 0 && lock.OwningThread as usize == GetCurrentThreadId() as usize)
            .then_some(ui)
    }
}
unsafe extern "C" fn callback(predicate: usize) {
    let original: unsafe extern "C" fn(usize) = unsafe { transmute(at(layout().update)) };
    unsafe {
        original(predicate);
    }
    if !NOESIS.active() || predicate == 0 || DISABLED.load(Ordering::Relaxed) {
        return;
    }
    static STATE: OnceLock<Mutex<Update>> = OnceLock::new();
    let result = std::panic::catch_unwind(|| {
        if let Some(ui) = predicate_ui(predicate)
            && let Ok(mut update) = STATE
                .get_or_init(|| Mutex::new(Update::default()))
                .try_lock()
        {
            update.scan(ui);
        }
    });
    if result.is_err() {
        DISABLED.store(true, Ordering::Release);
        log("Inventory controls disabled after UI failure");
    }
}
pub(super) fn install() {
    let l = layout();
    let site = at(l.call);
    if events::matches(site - 7, &[0x49, 0x8b, 0x8e, 0xa0, 0, 0, 0, 0xe8])
        && events::matches(site + 5, &[0x90, 0x48, 0x8b, 0xcb, 0xff, 0x15])
        && NOESIS.register(vec![Point::call(
            "inventory.ui.update",
            l.call,
            l.update,
            callback as *const () as usize,
        )])
    {
        log("Inventory controls registered");
    } else {
        log("Noesis caller unavailable or modified");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_namescopes_only_fill_missing_slots_with_unique_buttons() {
        let mut candidate = Candidate::default();
        assert_eq!(candidate.resolve(0), 0);
        candidate.add(11);
        assert_eq!(candidate.resolve(0), 11);
        assert_eq!(candidate.resolve(12), 12);
        for button in [13, 14] {
            candidate.add(button);
            assert_eq!(candidate.resolve(0), 0);
            assert_eq!(candidate.resolve(12), 12);
        }
    }

    #[test]
    fn only_valid_owner_uuids() {
        assert_eq!(
            actor_id("{C7C13742-BACD-460A-8F65-F864FE41F255}"),
            actor_id("Astarion_c7c13742-bacd-460a-8f65-f864fe41f255")
        );
        assert!(!actor_id("00000000-0000-0000-0000-000000000000").is_some());
        assert!(actor_id("unknown").is_none());
    }
}
