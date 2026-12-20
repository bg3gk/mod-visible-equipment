use super::{
    Result, digest,
    project::{Layout, State},
};
use gatekit_packages::{WASM_SCRATCH_BYTES, WASM_TABLES, wasm_limits};
use gatekit_session::packages::{Package, Pinned, pin};
use wasmi::{
    Config, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc,
};

const OPERATION: &str = "gwynerva/visible-equipment/placement.adjust";
const FUEL: u64 = 1_000_000;
type Placement = [u8; 132];
type Correction = [u8; 36];

pub(super) struct Guest {
    pub package: Package,
    pub sha256: String,
    source: Pinned,
    store: Store<StoreLimits>,
    memory: Memory,
    offset: usize,
    handle: TypedFunc<i32, i32>,
}

impl Guest {
    pub fn load(package: Package, previous: Option<&Self>) -> Result<Self> {
        let [handler] = package.manifest.contracts.imports.as_slice() else {
            return Err("expected one placement callback".into());
        };
        if handler.operation != OPERATION || handler.generation != 1 || handler.optional {
            return Err("expected a required placement.adjust v1 callback".into());
        }
        let mut source = if let Some(prior) = previous {
            let (staged, handles) = prior
                .source
                .stage_code(&prior.package.manifest, &package.root)?;
            if staged.sha256 != package.sha256 {
                return Err("package changed during staging".into());
            }
            handles
        } else {
            pin(&package)?
        };
        let bytes = source.wasm(&package.manifest)?;
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes.as_slice())?;
        let (capacity, elements) = wasm_limits(1)?;
        let limits = StoreLimitsBuilder::new()
            .instances(1)
            .memories(1)
            .tables(WASM_TABLES)
            .memory_size(capacity)
            .table_elements(elements)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|limits| limits);
        store.set_fuel(FUEL)?;
        let instance = Linker::new(&engine).instantiate_and_start(&mut store, &module)?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or("missing guest memory")?;
        let offset = instance
            .get_typed_func::<(), i32>(&store, "gatekit_buffer")?
            .call(&mut store, ())? as u32 as usize;
        if offset
            .checked_add(WASM_SCRATCH_BYTES)
            .is_none_or(|end| end > memory.data_size(&store))
        {
            return Err("guest buffer outside memory".into());
        }
        let handle =
            instance.get_typed_func::<i32, i32>(&store, &format!("gatekit:{OPERATION}@1"))?;
        Ok(Self {
            package,
            sha256: digest(&bytes),
            source,
            store,
            memory,
            offset,
            handle,
        })
    }

    fn call(&mut self, request: &Placement) -> Result<Correction> {
        self.store.set_fuel(FUEL)?;
        self.memory.write(&mut self.store, self.offset, request)?;
        let mut bytes = [0; 36];
        if self.handle.call(&mut self.store, request.len() as i32)? != bytes.len() as i32 {
            return Err("unexpected correction size".into());
        }
        self.memory.read(&self.store, self.offset, &mut bytes)?;
        Ok(bytes)
    }
}

// Encode independent wire vectors for placement.adjust v1. The guest derives
// its decoder and encoder from the selected VE source tree.
fn request(slot: u32, owner: Option<usize>) -> Placement {
    let owner = owner.map_or_else(
        || "01234567-89ab-4cde-8123-456789abcdef".to_owned(),
        |id| format!("00000000-0000-4000-8000-{id:012}"),
    );
    let mut mount = [0; 132];
    mount[..4].copy_from_slice(&slot.to_le_bytes());
    for (i, bytes) in mount[8..64].as_chunks_mut::<8>().0.iter_mut().enumerate() {
        bytes.copy_from_slice(&(i as u64 + 1).to_le_bytes());
    }
    mount[64..100].copy_from_slice(owner.as_bytes());
    mount[124..128].copy_from_slice(&1f32.to_le_bytes());
    mount[128..].copy_from_slice(&1f32.to_le_bytes());
    mount
}

fn expected(mm: usize) -> Correction {
    let mut bytes = [0; 36];
    bytes[0] = u8::from(mm != 0);
    bytes[12..16].copy_from_slice(&(mm as f32 / 1000.).to_le_bytes());
    bytes[28..32].copy_from_slice(&1f32.to_le_bytes());
    bytes[32..].copy_from_slice(&1f32.to_le_bytes());
    bytes
}

impl Layout {
    pub fn check(
        &self,
        guests: &mut [Guest],
        state: State,
        slot: u32,
        owner: Option<usize>,
    ) -> Result<Vec<Correction>> {
        let mount = request(slot, owner);
        let id = owner.unwrap_or(0);
        let selected = id / (self.files / self.parts);
        let mut replies = Vec::with_capacity(self.parts);
        for (part, guest) in guests.iter_mut().enumerate() {
            let reply = guest.call(&mount)?;
            let mm = if slot == 1 && selected == part && state.enabled(id) {
                40 - id % 40
            } else {
                0
            };
            if reply != expected(mm) {
                return Err(format!("unexpected reply for owner {owner:?} slot {slot} part {part}, expected {mm} mm, got {reply:?}").into());
            }
            replies.push(reply);
        }
        Ok(replies)
    }
}

#[test]
#[ignore = "set GATEKIT_SHIELD_PROBE to the neutral and offset package parent"]
fn shield_probe_only_changes_the_melee_off_hand() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var_os("GATEKIT_SHIELD_PROBE").unwrap());
    for name in ["neutral", "offset", "neutral"] {
        let package =
            gatekit_session::packages::verify(&root.join(name).join("Example_ShieldProbe"))?;
        assert_eq!(package.manifest.id, "example/shield-probe");
        let mm = if name == "offset" { 40 } else { 0 };
        check_batch(package, 1, mm)?;
    }
    Ok(())
}

#[test]
#[ignore = "set GATEKIT_WASM_PACKAGE to the built Weapon Position package"]
fn ranged_main_hand_batch() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var_os("GATEKIT_WASM_PACKAGE").unwrap());
    let package = gatekit_session::packages::verify(&root)?;
    assert_eq!(package.manifest.id, "example/weapon-position");
    check_batch(package, 2, 5)
}

#[cfg(test)]
fn check_batch(package: Package, shifted: usize, mm: usize) -> Result<()> {
    let mut guest = Guest::load(package, None)?;
    for _ in 0..10 {
        guest.store.set_fuel(FUEL)?;
        for slot in 0..8 {
            guest.memory.write(
                &mut guest.store,
                guest.offset + slot * 132,
                &request(slot as u32, None),
            )?;
        }
        assert_eq!(guest.handle.call(&mut guest.store, 8 * 132)?, 8 * 36);
        let mut bytes = [0; 8 * 36];
        guest.memory.read(&guest.store, guest.offset, &mut bytes)?;
        for (slot, row) in bytes.chunks_exact(36).enumerate() {
            assert_eq!(row, expected(if slot == shifted { mm } else { 0 }));
        }
    }
    Ok(())
}
