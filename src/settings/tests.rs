use super::*;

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
