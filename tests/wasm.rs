//! Loads the built `.wasm` under the host's documented limits (wasmi, one
//! 16 MiB memory, 50 M fuel per hook) and drives a few hooks.
//!
//! Build first: `cargo build --release --target wasm32-unknown-unknown` (or
//! `./build.sh`). Skipped without the module unless `EDITHISTORY_EXPECT_WASM=1`
//! (CI sets it).

use std::collections::HashMap;
use std::path::PathBuf;

use ferrocord_plugin_sdk::abi::{
    self, DecorateReq, Event, KeyReq, KvSetReq, LoadInfo, MessageInfo, SettingValue, hook, op,
};
use wasmi::{Caller, Config, Engine, Extern, Linker, Memory, Module, Store, TypedFunc};

const FUEL: u64 = 50_000_000;

#[derive(Default)]
struct Host {
    pending: Vec<u8>,
    ops: Vec<(i32, Vec<u8>)>,
    kv: HashMap<String, Vec<u8>>,
    limits: Option<wasmi::StoreLimits>,
}

fn wasm_path() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
    target.join("wasm32-unknown-unknown/release/ferrocord_plugin_edithistory.wasm")
}

struct Guest {
    store: Store<Host>,
    alloc: TypedFunc<i32, i32>,
    call: TypedFunc<(i32, i32, i32), i64>,
    memory: Memory,
}

impl Guest {
    fn new(wasm: &[u8]) -> Self {
        let mut c = Config::default();
        c.consume_fuel(true);
        let engine = Engine::new(&c);
        let module = Module::new(&engine, wasm).expect("valid module");
        let mut store = Store::new(&engine, Host::default());
        store.data_mut().limits = Some(
            wasmi::StoreLimitsBuilder::new()
                .memory_size(16 * 1024 * 1024)
                .memories(1)
                .instances(1)
                .build(),
        );
        store.limiter(|h: &mut Host| h.limits.as_mut().unwrap());
        store.set_fuel(FUEL).unwrap();
        let mut l = Linker::<Host>::new(&engine);
        l.func_wrap(
            abi::IMPORT_MODULE,
            "host_call",
            |mut caller: Caller<'_, Host>, op: i32, ptr: i32, len: i32| -> i32 {
                let mem = caller
                    .get_export("memory")
                    .and_then(Extern::into_memory)
                    .unwrap();
                let (data, h) = mem.data_and_store_mut(&mut caller);
                let input = data[ptr as usize..(ptr + len) as usize].to_vec();
                h.ops.push((op, input.clone()));
                h.pending = match op {
                    op::GET_SETTING => abi::encode(&None::<SettingValue>).unwrap(),
                    op::KV_GET => {
                        let k: KeyReq = abi::decode(&input).unwrap();
                        let v = h.kv.get(&k.key).map(|v| serde_bytes_buf(v));
                        abi::encode(&v).unwrap()
                    }
                    op::KV_SET => {
                        let r: KvSetReq = abi::decode(&input).unwrap();
                        assert!(r.value.len() <= 64 * 1024, "kv value over the host limit");
                        h.kv.insert(r.key, r.value);
                        Vec::new()
                    }
                    op::KV_DELETE => {
                        let k: KeyReq = abi::decode(&input).unwrap();
                        h.kv.remove(&k.key);
                        Vec::new()
                    }
                    _ => Vec::new(),
                };
                h.pending.len() as i32
            },
        )
        .unwrap();
        l.func_wrap(
            abi::IMPORT_MODULE,
            "host_take",
            |mut caller: Caller<'_, Host>, ptr: i32, len: i32| -> i32 {
                let mem = caller
                    .get_export("memory")
                    .and_then(Extern::into_memory)
                    .unwrap();
                let (data, h) = mem.data_and_store_mut(&mut caller);
                let n = (len as usize).min(h.pending.len());
                data[ptr as usize..ptr as usize + n].copy_from_slice(&h.pending[..n]);
                h.pending.clear();
                n as i32
            },
        )
        .unwrap();
        let inst = l
            .instantiate_and_start(&mut store, &module)
            .expect("instantiates");
        let version: TypedFunc<(), i32> = inst.get_typed_func(&store, "fc_abi_version").unwrap();
        assert_eq!(
            version.call(&mut store, ()).unwrap(),
            abi::ABI_VERSION as i32
        );
        Self {
            alloc: inst.get_typed_func(&store, "fc_alloc").unwrap(),
            call: inst.get_typed_func(&store, "fc_call").unwrap(),
            memory: inst.get_memory(&store, "memory").unwrap(),
            store,
        }
    }

    /// Runs one hook; returns the fuel it used.
    fn hook<T: serde::Serialize>(&mut self, id: i32, payload: &T) -> u64 {
        let b = abi::encode(payload).unwrap();
        self.store.set_fuel(FUEL).unwrap();
        let ptr = self.alloc.call(&mut self.store, b.len() as i32).unwrap();
        self.memory.data_mut(&mut self.store)[ptr as usize..ptr as usize + b.len()]
            .copy_from_slice(&b);
        let r = self
            .call
            .call(&mut self.store, (id, ptr, b.len() as i32))
            .unwrap();
        assert_eq!(r, 0, "hook {id} should give no output");
        FUEL - self.store.get_fuel().unwrap()
    }
}

fn serde_bytes_buf(v: &[u8]) -> ferrocord_plugin_sdk::serde_bytes::ByteBuf {
    ferrocord_plugin_sdk::serde_bytes::ByteBuf::from(v.to_vec())
}

fn msg(id: u64, content: &str) -> MessageInfo {
    MessageInfo {
        id,
        channel_id: 1,
        guild_id: Some(2),
        author_id: 3,
        author_name: "someone".into(),
        content: content.into(),
        timestamp_ms: 1,
        mine: false,
    }
}

fn load() -> Option<Guest> {
    let path = wasm_path();
    let Ok(wasm) = std::fs::read(&path) else {
        assert!(
            std::env::var_os("EDITHISTORY_EXPECT_WASM").is_none(),
            "{} is not built",
            path.display()
        );
        eprintln!("skipping: {} not built", path.display());
        return None;
    };
    assert!(wasm.len() < 8 * 1024 * 1024);
    Some(Guest::new(&wasm))
}

#[test]
fn instantiates_and_decorates_an_edit_within_the_fuel_budget() {
    let Some(mut g) = load() else { return };
    let mut info = LoadInfo {
        api_version: 1,
        plugin_id: "edithistory".into(),
        ..Default::default()
    };
    info.settings
        .insert("remember".into(), SettingValue::Bool(true));
    g.hook(hook::LOAD, &info);
    g.hook(
        hook::EVENT,
        &Event::MessageCreate {
            message: msg(10, "before"),
        },
    );
    g.store.data_mut().ops.clear();
    let used = g.hook(
        hook::EVENT,
        &Event::MessageUpdate {
            id: 10,
            channel_id: 1,
            content: Some("after".into()),
            old_content: None,
            author_id: None,
            author_name: None,
            guild_id: None,
            mine: false,
        },
    );
    assert!(used < FUEL / 10, "update used {used} fuel");
    let ops = &g.store.data().ops;
    let dec: DecorateReq = abi::decode(
        &ops.iter()
            .find(|(o, _)| *o == op::DECORATE)
            .expect("decorated")
            .1,
    )
    .unwrap();
    assert_eq!(dec.message_id, 10);
    assert_eq!(dec.decorations[0].text, "Before: before");
    assert!(dec.persist, "remember is on: decorations are persisted");
    // remember is on: the shard was written.
    assert!(ops.iter().any(|(o, _)| *o == op::KV_SET));
}

#[test]
fn a_full_history_page_and_a_clear_stay_in_budget() {
    let Some(mut g) = load() else { return };
    let mut info = LoadInfo {
        api_version: 1,
        plugin_id: "edithistory".into(),
        ..Default::default()
    };
    info.settings
        .insert("remember".into(), SettingValue::Bool(true));
    g.hook(hook::LOAD, &info);
    let messages: Vec<MessageInfo> = (1..=50).map(|i| msg(i, &"x".repeat(1500))).collect();
    let used = g.hook(
        hook::EVENT,
        &Event::History {
            channel_id: 1,
            messages,
        },
    );
    assert!(used < FUEL / 2, "history used {used} fuel");
    let calls = g.store.data().ops.len();
    assert!(calls < 256, "{calls} host calls");
    assert!(!g.store.data().kv.is_empty());
    g.hook(
        hook::COMMAND,
        &abi::CommandInput {
            name: "edithistory".into(),
            args: "clear".into(),
            ..Default::default()
        },
    );
    assert!(
        g.store.data().kv.is_empty(),
        "clear must wipe the persisted copy"
    );
}

#[test]
fn persisted_data_survives_a_reload() {
    let Some(mut g) = load() else { return };
    let mut info = LoadInfo {
        api_version: 1,
        plugin_id: "edithistory".into(),
        ..Default::default()
    };
    info.settings
        .insert("remember".into(), SettingValue::Bool(true));
    g.hook(hook::LOAD, &info);
    g.hook(
        hook::EVENT,
        &Event::MessageCreate {
            message: msg(77, "old"),
        },
    );
    let kv = g.store.data().kv.clone();
    // A fresh instance sharing the kv, as after a restart.
    let mut h = Guest::new(&std::fs::read(wasm_path()).unwrap());
    h.store.data_mut().kv = kv;
    h.hook(hook::LOAD, &info);
    h.store.data_mut().ops.clear();
    h.hook(
        hook::EVENT,
        &Event::MessageUpdate {
            id: 77,
            channel_id: 1,
            content: Some("new".into()),
            old_content: None,
            author_id: None,
            author_name: None,
            guild_id: None,
            mine: false,
        },
    );
    let ops = &h.store.data().ops;
    let dec: DecorateReq = abi::decode(
        &ops.iter()
            .find(|(o, _)| *o == op::DECORATE)
            .expect("decorated")
            .1,
    )
    .unwrap();
    assert_eq!(dec.decorations[0].text, "Before: old");
}
