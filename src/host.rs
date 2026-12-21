//! Only initialization receives a Client. Runtime callers get one operation
//! at a time. They cannot retain the process-lifetime table or copy its key.
#![forbid(unsafe_code)]
use crate::{engine, equipment, log, profile, runtime};
use gatekit_sdk::{
    AFTER_SAVE, BEFORE_SAVE, CAMPAIGN, CAN_SAVE, CAN_WORLD, Client, KEY_DOWN, PACKAGE_ROOT,
    PROFILE_ROOT, READY, SHUTDOWN, WORLD_ENTER, WORLD_LEAVE,
    bindings::{Binding, Instance},
    fields::{FieldLease, FieldSet, FieldToken, PhaseGuard},
    services::{Record, Service},
    storage::{Error, Publication, Schema, Scope},
    ui::{self, observe::Control},
};
use std::{
    io,
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

static SESSION: Connection<Client> = Connection::new(runtime::shutdown);

struct Connection<T> {
    owner: OnceLock<T>,
    closed: AtomicBool,
    finish: fn(),
}

impl<T: Copy> Connection<T> {
    const fn new(finish: fn()) -> Self {
        Self {
            owner: OnceLock::new(),
            closed: AtomicBool::new(false),
            finish,
        }
    }

    fn activate(&self, owner: T, start: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        self.owner
            .set(owner)
            .map_err(|_| io::Error::other("Client already initialized"))?;
        let mut activation = Activation(Some(self));
        if !self.active() {
            return Err(io::Error::other("Client already closed"));
        }
        start()?;
        if !self.active() {
            return Err(io::Error::other("Session closed during initialization"));
        }
        activation.0 = None;
        Ok(())
    }

    fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            (self.finish)();
        }
    }

    fn active(&self) -> bool {
        self.owner.get().is_some() && !self.closed.load(Ordering::Acquire)
    }

    // Admission is the last step before entering the SDK. Shutdown can be
    // nested in an operation or on a different thread. Never wait for the
    // caller during close. Drop late results, including any returned leases.
    fn call<O>(&self, operation: impl FnOnce(T) -> Option<O>) -> Option<O> {
        let owner = *self.owner.get()?;
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        let result = operation(owner)?;
        (!self.closed.load(Ordering::Acquire)).then_some(result)
    }
}

struct Activation<'a, T: Copy>(Option<&'a Connection<T>>);

impl<T: Copy> Drop for Activation<'_, T> {
    fn drop(&mut self) {
        if let Some(connection) = self.0 {
            // Preserve the original failure even when unwinding the initializer.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| connection.close()));
        }
    }
}

pub(crate) fn boot(host: Client) -> io::Result<()> {
    if host.build() != 27290467
        || !host.supports(gatekit_sdk::CAN_LOCALIZE)
        || host
            .i18n("mod.title")
            .is_none_or(|s| s.is_empty() || s == "mod.title")
        || !host
            .path(PACKAGE_ROOT)
            .is_some_and(|p| p.is_absolute() && p.is_dir())
    {
        return Err(io::Error::other(
            "Unsupported build or missing package context",
        ));
    }
    engine::plugin::initialize(host)
}

pub(crate) fn activate(host: Client, digest: &str) -> io::Result<()> {
    let home = host
        .path(PROFILE_ROOT)
        .filter(|p| profile::directory(p))
        .ok_or_else(|| io::Error::other("Missing GateKit profile directory"))?;
    if !crate::api::exports().all(|service| host.provide(service)) {
        return Err(io::Error::other(
            "Unable to register Visible Equipment services",
        ));
    }
    SESSION.activate(host, || {
        if !host.subscribe(READY, engine::plugin::ready)
            || !host.subscribe(gatekit_sdk::RESOURCES_CHANGED, engine::profile::resources)
        {
            return Err(io::Error::other("Package discovery unavailable"));
        }
        profile::activate(home);
        if !host.supports(CAN_WORLD)
            || !host.subscribe(WORLD_LEAVE, engine::profile::world)
            || !host.subscribe(WORLD_ENTER, engine::profile::world)
        {
            log("World identity unavailable. Personal settings are temporary.");
        }
        #[cfg(feature = "fx-trace")]
        if host.supports(gatekit_sdk::CAN_RESEARCH | CAN_WORLD)
            && !host.subscribe(gatekit_sdk::RESEARCH, engine::profile::world)
        {
            log("Owner research operations unavailable");
        }
        if !host.supports(CAN_SAVE)
            || !host.subscribe(AFTER_SAVE, engine::profile::world)
            || !host.subscribe(BEFORE_SAVE, engine::profile::world)
        {
            log("Save transactions unavailable. Character edits are temporary.");
        }
        if !host.subscribe(KEY_DOWN, engine::ui::key_down)
            && let Some(warning) = host.format(
                "installed.shortcutUnavailable",
                &[("key", "Shift+F11".into())],
            )
        {
            host.log(&warning);
        }
        if !runtime::start() {
            return Err(io::Error::other("Cannot register game client updates"));
        }
        // Registration only stages bindings. No callback can run during init.
        if !host.subscribe(SHUTDOWN, engine::plugin::shutdown) {
            return Err(io::Error::other("Missing shutdown callback"));
        }
        log(format!(
            "Visible Equipment {} / {} / {digest} / pid={}",
            env!("CARGO_PKG_VERSION"),
            engine::renderer(),
            std::process::id(),
        ));
        Ok(())
    })
}

pub(crate) fn shutdown() {
    SESSION.close();
}

pub(crate) fn active() -> bool {
    SESSION.active()
}

// Dependent packages become visible only after GateKit accepts their initializers.
pub(crate) fn ready() {
    if !active() {
        return;
    }
    resources(None);
    if active() && std::panic::catch_unwind(runtime::ready).is_err() {
        SESSION.call(|host| {
            host.log("Unable to initialize the client interface and graphics observers");
            Some(())
        });
    }
}

pub(crate) fn package() -> Option<PathBuf> {
    SESSION.call(|host| host.path(PACKAGE_ROOT))
}

pub(crate) fn resources(event: Option<&gatekit_sdk::Event>) {
    let generation = event.map_or(0, |event| event.generation);
    let result = SESSION.call(|host| {
        let result = equipment::resolved(event, || {
            host.resolved(equipment::BELT_SCHEMA)
                .map_err(|e| format!("{e:?}"))
        });
        if result.is_ok()
            && let Some(event) = event
            && event.value != gatekit_sdk::RESOURCE_ABORT
            && !host.acknowledge_resources(event)
        {
            return Some(Err("Host rejected resource acknowledgement".into()));
        }
        Some(result)
    });
    if let Some(Err(e)) = result {
        log(format!(
            "Belt resource generation {generation} rejected: {e}"
        ));
    }
}

pub(crate) fn campaign(role: u64) -> Option<Vec<u8>> {
    SESSION.call(|host| {
        if role == 1 {
            host.read(CAMPAIGN, "", 0)
        } else {
            None
        }
    })
}

pub(crate) fn load(scope: Scope, schema: Schema<'_>) -> Result<Option<Vec<u8>>, Error> {
    SESSION
        .call(|host| Some(host.load(scope, schema)))
        .ok_or(Error::Unavailable)?
}
pub(crate) fn store(scope: Scope, schema: Schema<'_>, bytes: Option<&[u8]>) -> Result<u32, Error> {
    SESSION
        .call(|host| Some(host.store(scope, schema, bytes)))
        .ok_or(Error::Unavailable)?
}
pub(crate) fn publication(ticket: u32) -> Option<Publication> {
    SESSION.call(|host| host.publication(ticket).ok())
}

pub(crate) fn locale() -> Option<String> {
    SESSION.call(Client::locale)
}

#[cfg(not(test))]
pub(crate) fn text(key: &str) -> Option<String> {
    SESSION.call(|host| host.i18n(key))
}

#[cfg(not(test))]
pub(crate) fn format<const N: usize>(key: &str, args: [(&str, &str); N]) -> Option<String> {
    let args = args.map(|(name, value)| (name, value.into()));
    SESSION.call(|host| host.format(key, &args))
}

pub(crate) fn requested(previous: u64) -> Option<u64> {
    SESSION.call(|host| ui::requested(host, previous))
}

pub(crate) fn publish(rows: &[Control]) -> bool {
    SESSION.call(|host| Some(ui::publish(host, rows))) == Some(true)
}

pub(crate) fn revision(service: Service) -> Option<u64> {
    SESSION.call(|host| host.revision(service))
}

pub(crate) fn transform<I: Record, O: Record>(service: Service, rows: &[I]) -> Option<Vec<O>> {
    SESSION.call(|host| host.transform(service, rows))
}

pub(crate) fn replace_bindings(revision: u64, bindings: &[Binding<'_>]) -> Option<u64> {
    SESSION.call(|host| host.replace_bindings(revision, bindings))
}

pub(crate) fn notify(key: u64, revision: u64, phase: u32, epoch: u64) {
    SESSION.call(|host| Some(host.notify(key, revision, phase, epoch)));
}

pub(crate) fn enter(key: u64, revision: u64, phase: u32, epoch: u64) -> Option<PhaseGuard> {
    SESSION.call(|host| host.enter_binding(key, revision, phase, epoch))
}

pub(crate) fn claim(set: FieldSet<'_>) -> Option<FieldLease> {
    SESSION.call(|host| host.claim_fields(set))
}

pub(crate) fn current(token: FieldToken, instance: Instance) -> bool {
    SESSION.call(|host| Some(host.fields_current(token, instance))) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, atomic::AtomicUsize};

    #[test]
    fn rejected_and_panicking_initializers_close_before_invoking_cleanup() {
        static REJECTED: Connection<u8> = Connection::new(|| {
            assert_eq!(REJECTED.call(Some), None);
            STOPPED.fetch_add(1, Ordering::Relaxed);
        });
        static PANICKED: Connection<u8> = Connection::new(|| {
            assert_eq!(PANICKED.call(Some), None);
            STOPPED.fetch_add(1, Ordering::Relaxed);
        });
        static STOPPED: AtomicUsize = AtomicUsize::new(0);
        assert_eq!(REJECTED.call(Some), None);
        let err = REJECTED.activate(1, || {
            assert_eq!(REJECTED.call(Some), Some(1));
            Err(io::Error::other("registration rejected"))
        });
        assert!(err.is_err());
        assert_eq!(REJECTED.call(Some), None);
        assert!(
            std::panic::catch_unwind(|| {
                let _ = PANICKED.activate(2, || panic!("initializer panic"));
            })
            .is_err()
        );
        assert_eq!(PANICKED.call(Some), None);
        PANICKED.close();
        REJECTED.close();
        assert_eq!(STOPPED.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn duplicate_initialization_cannot_invalidate_a_live_registration() {
        let connection = Connection::new(|| {});
        connection.activate(1u8, || Ok(())).unwrap();
        assert!(connection.activate(2, || panic!()).is_err());
        assert_eq!(connection.call(Some), Some(1));
        connection.close();
        assert!(connection.activate(3, || panic!()).is_err());
        assert_eq!(connection.call(Some), None);
    }

    #[test]
    fn shutdown_inside_a_call_discards_the_result_and_disallows_follow_up_work() {
        let connection = Connection::new(|| {});
        connection.activate(1u8, || Ok(())).unwrap();
        let result = connection.call(|n| {
            connection.close();
            assert_eq!(connection.call::<()>(|_| panic!()), None);
            Some(n)
        });
        assert_eq!(result, None);
    }

    #[test]
    fn shutdown_racing_an_operation_releases_late_results_without_new_access() {
        struct Lease<'a>(&'a Connection<u8>, &'a AtomicBool);
        impl Drop for Lease<'_> {
            fn drop(&mut self) {
                assert_eq!(self.0.call::<()>(|_| panic!()), None);
                self.1.store(true, Ordering::Release);
            }
        }
        let connection = Connection::new(|| {});
        connection.activate(1u8, || Ok(())).unwrap();
        let rendezvous = Barrier::new(2);
        let released = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                connection.call(|_| {
                    rendezvous.wait();
                    rendezvous.wait();
                    Some(Lease(&connection, &released))
                })
            });
            rendezvous.wait();
            connection.close();
            let denied = connection.call(Some);
            rendezvous.wait();
            assert_eq!(denied, None);
            assert!(worker.join().unwrap().is_none());
        });
        assert!(released.load(Ordering::Acquire));
    }
}
