use super::*;
use std::fs;

const CAMP: &str = "00000001-0091-4000-8000-000000000000";
const OTHER: &str = "00000002-0091-4000-8000-000000000000";
const ID: &str = "fbce382a-8223-413b-a64b-d94834845626";

fn members(c: &mut Config, campaign: &str, party: bool) {
    if c.actors.campaign != campaign {
        assert!(c.world_enter(c.host_generation + 1, Some(campaign.into())));
        c.apply_world();
    }
    c.set_actors(
        c.epoch,
        Actors {
            campaign: campaign.into(),
            names: [(ID.into(), "A".into())].into(),
            party: if party {
                [ID.into()].into()
            } else {
                Default::default()
            },
        },
    );
}

#[test]
fn only_inheritance_drops_manual_values() {
    let mut c = Config::default();
    members(&mut c, CAMP, true);
    let mut p = Preference {
        belt: Some(c.settings.belt),
        ..Default::default()
    };
    p.modes[3] = Some(c.settings.modes[3]);
    assert!(c.edit_actor(ID, p));
    c.settings.belt = false;
    c.settings.modes = [Mode::Hidden; 4];
    c.changed();
    members(&mut c, CAMP, false);
    assert!(c.settings.get(ID).belt);
    assert_eq!(
        c.settings.get(&ID.to_uppercase()).modes,
        [Mode::Hidden, Mode::Hidden, Mode::Hidden, Mode::Visible]
    );
    assert_eq!(c.roster(true), [ID]);
    p.belt = None;
    assert!(c.edit_actor(ID, p));
    assert_eq!(c.settings.personal.len(), 1);
    assert!(!c.settings.get(ID).belt);
    assert!(c.edit_actor(ID, Preference::default()));
    assert!(c.settings.personal.is_empty());
    assert_eq!(c.settings.get(ID).modes, [Mode::Hidden; 4]);
    assert!(!c.edit_actor(OTHER, p));
}

#[test]
fn reconnect_and_profile_isolation_with_partial_write_and_corruption() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-reconnect-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let a = root.join("A");
    let b = root.join("B");
    for dir in [&a, &b] {
        fs::create_dir(dir).unwrap()
    }
    let mut c = Config::default();
    c.load_profile(&a).unwrap();
    assert!(c.persistent());
    members(&mut c, CAMP, true);
    c.settings.motion = false;
    let p = Preference {
        belt: Some(false),
        ..Default::default()
    };
    assert!(c.edit_actor(ID, p) && c.persistent());
    let file = a.join("preferences.bin");
    assert_eq!(fs::metadata(&file).unwrap().len(), 19 + 20 + 18);
    let mut contender = Config::default();
    contender.load_profile(&a).unwrap_err();
    assert!(!contender.persistent());
    members(&mut c, OTHER, true);
    assert_eq!(c.settings.choice(ID), Preference::default());
    assert!(c.settings.get(ID).belt);
    assert!(!c.settings.motion);
    c.load_profile(&b).unwrap();
    members(&mut c, CAMP, true);
    assert!(c.settings.motion && c.settings.get(ID).belt);
    let staging = a.join(format!("preferences.{}.tmp", std::process::id()));
    fs::write(&staging, b"partial").unwrap();
    // Power loss can preserve an empty delete-on-close marker and a
    // partially written staging file whose PID has since been recycled.
    let lock = a.join("preferences.lock");
    fs::write(&lock, []).unwrap();
    c.load_profile(&a).unwrap();
    assert!(c.world_enter(c.host_generation + 1, Some(CAMP.into())));
    c.apply_world();
    assert!(c.persistent());
    assert_eq!(c.roster(true), [ID]);
    assert!(!c.settings.motion && !c.settings.get(ID).belt);
    {
        let last = fs::read(&file).unwrap();
        let reader = crate::engine::profile::blocking_reader(&file).unwrap();
        c.reset_campaign();
        assert!(!c.persistent());
        assert_eq!(fs::read(&file).unwrap(), last);
        drop(reader);
        c.load_profile(&a).unwrap();
        members(&mut c, CAMP, false);
        assert!(c.persistent());
        assert_eq!(c.settings.choice(ID), p);
    }
    c.reset_campaign();
    assert!(c.persistent());
    assert_eq!(fs::read(&staging).unwrap(), b"partial");
    assert_eq!(fs::metadata(&file).unwrap().len(), 19);
    fs::remove_file(staging).unwrap();
    c.load_profile(&a).unwrap();
    members(&mut c, CAMP, false);
    assert_eq!(c.settings.choice(ID), Preference::default());
    assert!(!c.settings.motion);
    drop(c);
    assert!(!lock.exists());
    fs::write(&file, b"damaged").unwrap();
    contender.load_profile(&a).unwrap_err();
    members(&mut contender, CAMP, true);
    assert!(contender.edit_actor(ID, p));
    assert!(!contender.persistent());
    assert_eq!(fs::read(&file).unwrap(), b"damaged");
    drop(contender);
    fs::remove_file(file).unwrap();
    for dir in [a, b, root] {
        fs::remove_dir(dir).unwrap()
    }
}

#[test]
fn explicit_modes_survive_reconnect_and_each_reset_has_one_scope() {
    const SECOND: &str = "ebfc8c5f-aaad-48b7-9989-000000000002";
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-choices-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut c = Config::default();
    c.load_profile(&root).unwrap();
    members(&mut c, CAMP, true);
    let manual = Preference {
        modes: c.settings.modes.map(Some),
        belt: Some(c.settings.belt),
    };
    let independent = Preference {
        modes: Mode::ALL.map(Some),
        belt: Some(false),
    };
    c.actors.names.insert(SECOND.into(), "B".into());
    assert!(c.edit_actor(ID, manual));
    assert!(c.edit_actor(SECOND, independent));
    c.settings.modes = [Mode::Hidden; 4];
    c.settings.belt = false;
    c.changed();
    members(&mut c, OTHER, true);
    assert_eq!(c.settings.choice(ID), Preference::default());
    assert!(c.edit_actor(ID, independent));

    c.load_profile(&root).unwrap();
    members(&mut c, CAMP, false);
    assert_eq!(c.settings.choice(ID), manual);
    assert_eq!(c.settings.get(ID).modes, [Mode::Visible; 4]);
    assert!(c.settings.get(ID).belt);
    assert_eq!(c.settings.choice(SECOND), independent);
    assert!(c.edit_actor(ID, Preference::default()));
    assert_eq!(c.settings.get(ID).modes, [Mode::Hidden; 4]);
    assert!(!c.settings.get(ID).belt);
    assert_eq!(c.settings.choice(SECOND), independent);
    c.reset_defaults();
    assert_eq!(c.settings.choice(SECOND), independent);
    assert!(c.settings.get(ID).belt);
    c.reset_campaign();

    c.load_profile(&root).unwrap();
    members(&mut c, CAMP, true);
    assert_eq!(c.settings.choice(SECOND), Preference::default());
    members(&mut c, OTHER, true);
    assert_eq!(c.settings.choice(ID), independent);
    c.settings.motion = false;
    c.changed();
    assert!(c.world_enter(c.host_generation + 1, None));
    c.apply_world();
    c.reset_all();
    c.load_profile(&root).unwrap();
    members(&mut c, OTHER, true);
    assert!(!c.settings.motion);
    assert_eq!(c.settings.choice(ID), Preference::default());
    c.unload();
    fs::remove_file(root.join("preferences.bin")).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn oversized_preferences_are_never_replaced_with_defaults() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-oversized-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let file = root.join("preferences.bin");
    let bytes = vec![0xa5; (2 << 20) + 1];
    fs::write(&file, &bytes).unwrap();
    let mut c = Config::default();
    assert!(c.load_profile(&root).is_err());
    assert!(!c.persistent());
    c.reset_defaults();
    c.reset_all();
    c.unload();
    assert_eq!(fs::read(&file).unwrap(), bytes);
    fs::remove_file(file).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn failed_profile_write_stays_temporary_across_world_events() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-profile-status-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut c = Config::default();
    c.load_profile(&root).unwrap();
    members(&mut c, CAMP, true);
    let pref = Preference {
        belt: Some(true),
        ..Default::default()
    };
    assert!(c.edit_actor(ID, pref));
    members(&mut c, OTHER, true);
    assert!(c.edit_actor(ID, pref));
    members(&mut c, CAMP, true);
    assert!(c.book.touched);
    let file = root.join("preferences.bin");
    let before = fs::read(&file).unwrap();
    let reader = crate::engine::profile::blocking_reader(&file).unwrap();
    c.settings.motion = false;
    c.changed();
    assert!(!c.persistent());
    drop(reader);
    c.world_leave(c.host_generation);
    let left = c.persistent();
    c.detach_world();
    members(&mut c, CAMP, true);
    let entered = c.persistent();
    let after = fs::read(&file).unwrap();
    c.changed();
    assert!(c.persistent());
    c.load_profile(&root).unwrap();
    assert!(!c.settings.motion);
    drop(c);
    fs::remove_file(file).unwrap();
    fs::remove_dir(root).unwrap();
    assert!(
        !left && !entered,
        "World events cannot confirm a failed commit"
    );
    assert_eq!(
        after, before,
        "Roster recency cannot retry a rejected change"
    );
}

#[test]
fn unconfirmed_campaign_does_not_make_profile_defaults_temporary() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-unknown-status-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut c = Config::default();
    c.load_profile(&root).unwrap();
    assert!(c.world_enter(1, None));
    c.apply_world();
    members(&mut c, "", true);
    let pref = Preference {
        belt: Some(c.settings.belt),
        ..Default::default()
    };
    assert!(c.edit_actor(ID, pref));
    let defaults_saved = c.persistent();
    assert_eq!(c.settings.choice(ID), pref);
    assert!(!c.personal_persistent(ID));
    c.reset_campaign();
    assert_eq!(c.settings.choice(ID), Preference::default());
    drop(c);
    let file = root.join("preferences.bin");
    let written = file.try_exists().unwrap();
    if written {
        fs::remove_file(file).unwrap();
    }
    fs::remove_dir(root).unwrap();
    assert!(
        defaults_saved,
        "Character identity cannot revoke profile storage"
    );
    assert!(!written, "A temporary campaign reset must stay local");
}

#[test]
fn a_blocked_final_commit_cannot_contaminate_the_next_profile_load() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-switch-writer-{}", std::process::id()));
    let a = root.join("old");
    let b = root.join("new");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let mut c = Config::default();
    c.load_profile(&a).unwrap();
    c.changed();
    let old = a.join("preferences.bin");
    let bytes = fs::read(&old).unwrap();
    let reader = crate::engine::profile::blocking_reader(&old).unwrap();
    c.settings.belt = false;
    c.book.touched = true;
    c.load_profile(&b).unwrap();
    assert!(c.persistent() && c.settings.belt && !c.book.touched);
    assert!(!b.join("preferences.bin").exists());
    assert!(!a.join("preferences.lock").exists());
    assert_eq!(fs::read(&old).unwrap(), bytes);
    drop(reader);
    c.unload();
    fs::remove_file(old).unwrap();
    fs::remove_dir(a).unwrap();
    fs::remove_dir(b).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn a_live_or_unrecognized_marker_cannot_be_reclaimed() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-lock-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let lock = root.join("preferences.lock");
    let user = root.join("other");
    let mut c = Config::default();
    let active = crate::engine::profile::exclusive_writer(&lock).unwrap();
    c.load_profile(&root).unwrap_err();
    assert!(!c.persistent());
    drop(active);
    fs::hard_link(&lock, &user).unwrap();
    c.load_profile(&root).unwrap_err();
    assert!(!c.persistent());
    assert!(lock.exists() && user.exists());
    fs::remove_file(&user).unwrap();
    fs::write(&lock, b"unrelated").unwrap();
    c.load_profile(&root).unwrap_err();
    assert!(!c.persistent());
    assert_eq!(fs::read(&lock).unwrap(), b"unrelated");
    fs::remove_file(&lock).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn host_generation_and_roster_epoch_are_independent() {
    let mut c = Config::default();
    assert!(!c.world_enter(0, Some(CAMP.into())));
    members(&mut c, "", true);
    let stale = c.actors.clone();
    let epoch = c.epoch;
    assert!(c.world_enter(11, Some(CAMP.into())));
    assert!(!c.has_actors());
    c.set_actors(c.epoch, stale.clone());
    assert!(!c.has_actors());
    c.detach_world();
    c.apply_world();
    assert_eq!(c.actors.campaign, CAMP);
    c.set_actors(epoch, stale);
    assert!(!c.has_actors());
    members(&mut c, CAMP, true);
    let old_epoch = c.epoch;
    let old = c.actors.clone();
    assert!(!c.world_enter(11, Some(OTHER.into())));
    c.world_leave(10);
    assert_eq!(c.epoch, old_epoch);
    assert!(c.known(ID));
    assert!(c.world_enter(12, Some(CAMP.into())));
    c.world_leave(11);
    c.apply_world();
    c.set_actors(old_epoch, old.clone());
    assert!(!c.has_actors());
    c.set_actors(c.epoch, old);
    assert!(c.known(ID));
    c.world_leave(12);
    assert!(!c.has_actors());
    let ended = c.epoch;
    c.world_leave(12);
    assert_eq!(c.epoch, ended);
    assert!(!c.world_enter(12, Some(CAMP.into())));
    assert!(c.world_enter(13, Some(OTHER.into())));
    c.world_leave(13);
    c.apply_world();
    assert!(c.actors.campaign.is_empty());
    assert!(c.world_enter(14, Some(OTHER.into())));
    c.unload();
    c.apply_world();
    assert!(c.actors.campaign.is_empty());
    assert!(!c.world_enter(14, Some(OTHER.into())));
}

#[test]
fn leave_without_enter_invalidates_the_roster_and_rejects_a_delayed_enter() {
    let mut c = Config::default();
    members(&mut c, CAMP, true);
    let old = c.epoch;
    let generation = c.host_generation + 1;
    c.world_leave(generation);
    assert_ne!(c.epoch, old);
    assert!(!c.known(ID));
    assert!(c.actors.campaign.is_empty());
    assert!(!c.world_enter(generation, Some(OTHER.into())));
    assert!(c.world_enter(generation + 1, Some(CAMP.into())));
    c.world_leave(generation + 2);
    c.apply_world();
    assert!(c.actors.campaign.is_empty());
}

#[test]
fn late_campaign_confirmation_replaces_temporary_edits_before_publishing_the_roster() {
    let mut cfg = Config::default();
    members(&mut cfg, CAMP, true);
    let saved = Preference {
        belt: Some(false),
        ..Default::default()
    };
    assert!(cfg.edit_actor(ID, saved));
    cfg.world_leave(cfg.host_generation);
    members(&mut cfg, "", true);
    let old = cfg.actors.clone();
    let epoch = cfg.epoch;
    let edit = Preference {
        belt: Some(true),
        ..Default::default()
    };
    assert!(cfg.edit_actor(ID, edit));
    assert_eq!(cfg.settings.choice(ID), edit);
    let revision = cfg.revision;
    assert!(cfg.world_enter(cfg.host_generation + 1, Some(CAMP.to_owned())));
    assert_ne!(cfg.revision, revision);
    assert_ne!(cfg.epoch, epoch);
    assert!(!cfg.edit_actor(ID, edit));
    cfg.apply_world();
    cfg.set_actors(epoch, old);
    assert!(cfg.roster(false).is_empty());
    assert!(cfg.actors.names.is_empty());
    assert_eq!(cfg.roster(true), [ID]);
    assert_eq!(cfg.settings.choice(ID), saved);
    members(&mut cfg, CAMP, true);
    assert_eq!(cfg.roster(false), [ID]);
    assert_eq!(cfg.settings.choice(ID), saved);
}

#[test]
fn an_unknown_campaign_cannot_overwrite_an_explicit_choice() {
    let mut c = Config::default();
    members(&mut c, CAMP, true);
    let chosen = Preference {
        belt: Some(false),
        ..Default::default()
    };
    assert!(c.edit_actor(ID, chosen));
    for candidate in [
        None,
        Some("00000000-0000-0000-0000-000000000000"),
        Some("invalid"),
    ] {
        assert!(c.world_enter(c.host_generation + 1, candidate.map(String::from)));
        c.apply_world();
        // A stale actor record must never be able to declare a campaign.
        c.set_actors(
            c.epoch,
            Actors {
                campaign: CAMP.into(),
                names: [(ID.into(), "A".into())].into(),
                ..Default::default()
            },
        );
        assert!(c.actors.campaign.is_empty());
        assert!(!c.known(ID));
        members(&mut c, "", true);
        assert!(c.edit_actor(
            ID,
            Preference {
                belt: Some(true),
                ..Default::default()
            }
        ));
        assert!(!c.personal_persistent(ID) && c.settings.get(ID).belt);
        c.reset_campaign();
        members(&mut c, CAMP, true);
        assert_eq!(c.settings.choice(ID), chosen);
    }
}

#[test]
fn profile_writer_rejects_linked_storage_before_load_and_before_commit() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("VE-links-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("preferences.bin");
    let other = root.join("other.bin");
    let mut c = Config::default();
    c.load_profile(&root).unwrap();
    assert!(c.persistent());
    c.changed();
    let initial = fs::read(&path).unwrap();
    fs::hard_link(&path, &other).unwrap();
    c.settings.belt = false;
    c.changed();
    assert!(!c.persistent());
    c.load_profile(&root).unwrap_err();
    assert!(!c.persistent());
    assert_eq!(fs::read(&path).unwrap(), initial);
    assert_eq!(fs::read(&other).unwrap(), initial);
    drop(c);
    fs::remove_file(other).unwrap();
    fs::remove_file(path).unwrap();
    fs::remove_dir(root).unwrap();
}
