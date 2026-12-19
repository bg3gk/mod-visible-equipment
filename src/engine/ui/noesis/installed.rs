//! The stock panel virtualizes and recycles package containers. Only its
//! current last logical item can host a footer. All references are reacquired
//! under the UI lock, including after a layout or a collection replacement.
use super::{
    Element, attach, cast, checked, children, controls::installed as markup, direct, find, labels,
    layout, log, named, set_checked, set_label, text, visible,
};
use std::ffi::CStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Keyboard,
    Controller,
}
struct Hosts {
    root: Element,
    list: Element,
}

impl Page {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "ModBrowserInstalled" => Some(Self::Keyboard),
            "ModBrowserInstalled_c" => Some(Self::Controller),
            _ => None,
        }
    }

    fn hosts(self, page: Element) -> Option<Hosts> {
        let grid = match self {
            Self::Keyboard => c"InstalledGrid",
            Self::Controller => c"root",
        };
        let root = first(page, 256, |node| {
            cast(node, layout().grid) != 0 && named(node, grid)
        })?;
        let parent = match self {
            Self::Keyboard
                if direct(root, c"AvailableModsLabel") != 0
                    && direct(root, c"EnableAllModsPanel") != 0
                    && direct(root, c"ModInfoSidePanel") != 0 =>
            {
                root
            }
            Self::Keyboard => return None,
            Self::Controller => direct(root, c"ModListRoot"),
        };
        let list = direct(parent, c"ModList");
        (list != 0).then_some(Hosts { root, list })
    }

    fn row_grid(self, node: Element) -> bool {
        if cast(node, layout().grid) == 0 {
            return false;
        }
        match self {
            Self::Keyboard => {
                direct(node, c"rootBorder") != 0
                    && direct(node, c"modListBG") != 0
                    && direct(node, c"modPreviewPanel") != 0
            }
            Self::Controller => {
                named(node, c"modPreviewPanel") && direct(node, c"contentHolder") != 0
            }
        }
    }
}

fn first(root: Element, limit: usize, matches: impl Fn(Element) -> bool) -> Option<Element> {
    let mut pending = vec![root];
    for i in 0..limit {
        let &node = pending.get(i)?;
        if matches(node) {
            return Some(node);
        }
        pending.extend(children(node).take(limit - pending.len()));
    }
    None
}
fn mount(parent: Element, name: &CStr, markup: impl FnOnce() -> String) -> Option<Element> {
    let node = direct(parent, name);
    let node = if node == 0 {
        attach(parent, &markup())
    } else {
        node
    };
    (node != 0).then_some(node)
}

fn guard_controller(root: Element, count: usize) -> Option<()> {
    let buttons = first(direct(root, c"InstalledButtons"), 16, |node| {
        cast(node, layout().stack) != 0
            && [
                c"toggleButton",
                c"unsubscribeButton",
                c"detailsButton",
                c"enableAllButton",
            ]
            .into_iter()
            .all(|name| direct(node, name) != 0)
    })?;
    mount(buttons, c"VEGuard", || markup::guard(true))?;
    let panel = direct(root, c"SingleModInfoControl");
    if panel == 0 {
        return None;
    }
    if count != 0 && visible(panel) {
        let content = first(panel, 16, |node| {
            cast(node, layout().grid) != 0
                && direct(node, c"modScreenshot") != 0
                && direct(node, c"imageSpinner") != 0
        })?;
        mount(content, c"VEGuard", || markup::guard(false))?;
    }
    Some(())
}

fn last_index(index: &str, bound: &str, total: usize) -> bool {
    total != 0 && bound.parse::<usize>() == Ok(total) && index.parse::<usize>() == Ok(total - 1)
}

fn candidates(list: Element, page: Page, total: usize) -> Vec<(Element, bool)> {
    const LIMIT: usize = 512;
    let mut pending = vec![list];
    let mut rows = vec![];
    let mut i = 0;
    while let Some(&node) = pending.get(i) {
        i += 1;
        if !page.row_grid(node) {
            pending.extend(children(node).take(LIMIT - pending.len()));
            continue;
        }
        // Do not walk the subtrees of the package controls or their images.
        let last = mount(node, c"VEPosition", markup::index).is_some_and(|probe| {
            last_index(&text(probe, c"VEIndex"), &text(probe, c"VECount"), total)
        });
        rows.push((node, last));
    }
    rows
}

/// Resolve an ambiguous handover between two recycled containers by waiting
/// for the next layout callback. Never display two local entries.
fn unique(rows: &[(Element, bool)]) -> Option<Element> {
    let mut matches = rows.iter().filter(|(_, last)| *last);
    let &(node, _) = matches.next()?;
    matches.next().is_none().then_some(node)
}

// Only a selected footer whose details are already visible can request
// scrolling. A request is not proof of the final scroll position.
fn reveal_step(
    current: &str,
    selected: bool,
    ready: impl FnOnce() -> bool,
) -> Option<&'static str> {
    match (current, selected) {
        ("Idle", true) if ready() => Some("Requested"),
        ("Requested", false) => Some("Idle"),
        _ => None,
    }
}

fn update_reveal(
    info: Element,
    host: Element,
    row: Element,
    button: Element,
    total: usize,
    selected: bool,
) {
    let current = text(row, c"VEReveal");
    let next = reveal_step(&current, selected, || {
        let body = find(info, c"VEBody");
        let probe = direct(host, c"VEPosition");
        body != 0
            && visible(body)
            && text(info, c"VESelected") == "VEInstalled"
            && visible(row)
            && visible(button)
            && text(row, c"VEPlacement") == "Last"
            && text(info, c"VEAvailable").parse::<usize>() == Ok(total)
            && last_index(&text(probe, c"VEIndex"), &text(probe, c"VECount"), total)
    });
    if let Some(next) = next {
        set_label(row, c"VEReveal", next);
    }
}

#[derive(Default)]
pub(super) struct Card {
    waiting_since: Option<u64>,
    warned: bool,
    reported: Option<(Page, usize, bool)>,
    #[cfg(feature = "fx-trace")]
    trace: Option<(Page, usize, usize, bool)>,
    #[cfg(feature = "fx-trace")]
    next_report: u64,
}

impl Card {
    pub(super) fn refresh(&mut self, page: Element, kind: Page, now: u64) {
        if self.visit(page, kind).is_some() {
            self.waiting_since = None;
        } else {
            let start = *self.waiting_since.get_or_insert(now);
            if !self.warned && now.saturating_sub(start) >= 1500 {
                self.warned = true;
                log(format!(
                    "Installed list template or bindings unavailable ({kind:?})"
                ));
            }
        }
    }
    fn visit(&mut self, page: Element, kind: Page) -> Option<()> {
        let Hosts { root, list } = kind.hosts(page)?;
        if !visible(root) {
            return Some(());
        }
        let pad = kind == Page::Controller;
        let info = mount(root, c"VEInfo", || markup::details(pad, labels()))?;
        let total = text(info, c"VEAvailable").parse::<usize>().ok()?;
        if pad {
            guard_controller(root, total)?;
        }
        let mut rows = candidates(list, kind, total);
        #[cfg(feature = "fx-trace")]
        {
            let tail = unique(&rows).is_some();
            let state = (kind, total, rows.len(), tail);
            if self.trace != Some(state) {
                self.trace = Some(state);
                let first = rows
                    .first()
                    .map_or(0, |&(host, _)| direct(host, c"VEPosition"));
                log(format!(
                    "Installed list {kind:?} packages={total} realized={} tail={tail} first={}/{}",
                    rows.len(),
                    text(first, c"VEIndex"),
                    text(first, c"VECount")
                ));
            }
        }
        // An empty collection has no item container. The local row takes
        // the same column and top position as the first real package.
        rows.push((root, total == 0));
        let last = unique(&rows);
        let mut selected = false;
        #[cfg(feature = "fx-trace")]
        let mut mounted = 0;
        for (host, _) in rows {
            if Some(host) != last {
                let old = direct(host, c"VEInstalled");
                if old != 0 && text(old, c"VEPlacement") == "Last" {
                    set_label(old, c"VEPlacement", "Released");
                }
                continue;
            }
            let row = mount(host, c"VEInstalled", || {
                markup::row(pad, host == root, labels())
            })?;
            let button = find(row, c"VESelect");
            if button == 0 {
                return None;
            }
            if text(row, c"VEPlacement") != "Last" {
                // Recycled containers can return as the last item without
                // being present in the intervening callback.
                if !pad {
                    if checked(button) {
                        set_checked(button, false);
                    }
                    if host != root {
                        set_label(row, c"VEReveal", "Idle");
                    }
                }
                set_label(row, c"VEPlacement", "Last");
            }
            #[cfg(feature = "fx-trace")]
            {
                mounted = row;
            }
            selected = if pad {
                text(info, c"VEFocus") == "VEInstalled"
            } else {
                if !visible(row) && checked(button) {
                    set_checked(button, false);
                }
                let selected = checked(button);
                if host != root {
                    update_reveal(info, host, row, button, total, selected);
                }
                selected
            };
        }
        if !pad {
            set_label(
                info,
                c"VESelected",
                if selected { "VEInstalled" } else { "Package" },
            );
        }
        let changed = self.reported != Some((kind, total, selected));
        #[cfg(feature = "fx-trace")]
        {
            let now = unsafe { super::GetTickCount64() };
            if (changed && last.is_some()) || now >= self.next_report {
                self.next_report = now.saturating_add(3000);
                let shown = |node| node != 0 && visible(node);
                let button = find(mounted, c"VESelect");
                log(format!(
                    "Installed controls {kind:?} row={} entry={} button={} checked={} placement={} info={} body={} selection={} focus={}",
                    shown(mounted),
                    shown(find(mounted, c"VEEntry")),
                    shown(button),
                    button != 0 && checked(button),
                    text(mounted, c"VEPlacement"),
                    shown(info),
                    shown(find(info, c"VEBody")),
                    text(info, c"VESelected"),
                    text(info, c"VEFocus")
                ));
            }
        }
        if last.is_some() && changed {
            log(format!(
                "Installed tab ({kind:?}) packages={total} VE selected={selected}"
            ));
            self.reported = Some((kind, total, selected));
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_installed_pages_can_host_the_entry() {
        assert_eq!(Page::from_name("ModBrowserInstalled"), Some(Page::Keyboard));
        assert_eq!(
            Page::from_name("ModBrowserInstalled_c"),
            Some(Page::Controller)
        );
        for page in [
            "",
            "ModBrowser",
            "ModBrowser_c",
            "ModBrowserHome",
            "ModVerification",
            "ModBrowserInstalledDetails",
        ] {
            assert_eq!(Page::from_name(page), None);
        }
    }

    #[test]
    fn reveal_only_with_visible_details_and_never_replay_after_manual_scroll() {
        assert_eq!(reveal_step("Idle", false, || unreachable!()), None);
        for _ in 0..100 {
            assert_eq!(reveal_step("Idle", true, || false), None);
        }
        assert_eq!(reveal_step("Idle", true, || true), Some("Requested"));
        assert_eq!(reveal_step("Requested", true, || unreachable!()), None);
        assert_eq!(
            reveal_step("Requested", false, || unreachable!()),
            Some("Idle")
        );
        assert_eq!(reveal_step("", true, || unreachable!()), None);
        assert_eq!(reveal_step("Idle", true, || last_index("1", "3", 3)), None);
        assert_eq!(
            reveal_step("Idle", true, || last_index("2", "3", 3)),
            Some("Requested")
        );
    }

    #[test]
    fn recycling_and_collection_replacement() {
        assert!(last_index("0", "1", 1));
        assert!(last_index("2999", "3000", 3000));
        assert!(!last_index("2998", "3000", 3000));
        assert!(!last_index("0", "0", 0));
        assert!(!last_index("2999", "2999", 3000));
        assert!(!last_index("", "1", 1));
        assert_eq!(unique(&[(33, true), (41, false)]), Some(33));
        assert_eq!(unique(&[(33, true), (41, true)]), None);
        assert_eq!(unique(&[(33, false), (41, false)]), None);
        assert_eq!(unique(&[(33, false), (41, true)]), Some(41));
    }
}
