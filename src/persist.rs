//! Optional persistence in the plugin's private key-value store.
//!
//! The store is split in [`SHARDS`] shards by message id so a change rewrites
//! one small value, not everything. Each shard stays under [`SHARD_CAP`]
//! bytes (the host allows 64 KiB per value and 1 MiB per plugin), keeping the
//! most recently used entries when it would not fit.

use serde::{Deserialize, Serialize};

use ferrocord_plugin_sdk::abi::{decode, encode};

use crate::store::{Entry, Store};

pub const SHARDS: u64 = 16;
/// Hard cap of one encoded shard (< 64 KiB; 16 × 60 000 < 1 MiB).
pub const SHARD_CAP: usize = 60_000;

pub fn shard_of(id: u64) -> u64 {
    id % SHARDS
}

pub fn key(shard: u64) -> String {
    format!("s{shard}")
}

#[derive(Serialize, Deserialize)]
struct Rec {
    i: u64,
    c: String,
    #[serde(default)]
    v: Vec<String>,
    #[serde(default)]
    e: u32,
    #[serde(default)]
    d: bool,
    #[serde(default)]
    m: bool,
    /// Recency rank (store order), to merge shards on load.
    #[serde(default)]
    t: u64,
}

/// Encodes one shard of `store`, newest entries first until it is full.
pub fn encode_shard(store: &Store, shard: u64, cap: usize) -> Vec<u8> {
    let mut recs: Vec<Rec> = store
        .iter_oldest_first()
        .enumerate()
        .filter(|(_, (id, _))| shard_of(*id) == shard)
        .map(|(rank, (id, e))| Rec {
            i: id,
            c: e.content.clone(),
            v: e.versions.clone(),
            e: e.edits,
            d: e.dm,
            m: e.mine,
            t: rank as u64,
        })
        .collect();
    // Drop the oldest until the estimate fits, then verify the real size.
    let est = |r: &Rec| 40 + r.c.len() + r.v.iter().map(|v| v.len() + 4).sum::<usize>();
    let mut total: usize = recs.iter().map(est).sum();
    let mut drop = 0;
    while total > cap && drop < recs.len() {
        total -= est(&recs[drop]);
        drop += 1;
    }
    recs.drain(..drop);
    loop {
        match encode(&recs) {
            Ok(b) if b.len() <= cap => return b,
            Ok(_) if !recs.is_empty() => {
                recs.remove(0);
            }
            _ => return Vec::new(),
        }
    }
}

/// Decodes one shard; garbage gives nothing.
fn decode_shard(bytes: &[u8]) -> Vec<(u64, u64, Entry)> {
    decode::<Vec<Rec>>(bytes)
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let mut versions = r.v;
            let extra = versions.len().saturating_sub(crate::store::MAX_VERSIONS);
            versions.drain(..extra);
            (
                r.t,
                r.i,
                Entry {
                    content: r.c,
                    versions,
                    edits: r.e,
                    dm: r.d,
                    mine: r.m,
                },
            )
        })
        .collect()
}

/// Loads shards (as read from the kv store) into `store`, oldest first.
pub fn load_into(store: &mut Store, shards: &[Vec<u8>]) {
    let mut all: Vec<(u64, u64, Entry)> = shards.iter().flat_map(|b| decode_shard(b)).collect();
    all.sort_by_key(|(t, id, _)| (*t, *id));
    for (_, id, e) in all {
        store.restore(id, e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(n: u64) -> Store {
        let mut s = Store::default();
        for id in 1..=n {
            s.observe(id, &format!("message {id}"), id % 2 == 0, false, true);
        }
        s.observe(3, "message 3 edited", true, false, true);
        s
    }

    #[test]
    fn roundtrip_keeps_versions_flags_and_order() {
        let s = filled(40);
        let shards: Vec<Vec<u8>> = (0..SHARDS)
            .map(|i| encode_shard(&s, i, SHARD_CAP))
            .collect();
        let mut back = Store::default();
        load_into(&mut back, &shards);
        assert_eq!(back.len(), 40);
        let e = back.get(3).unwrap();
        assert_eq!(e.content, "message 3 edited");
        assert_eq!(e.versions, ["message 3"]);
        assert_eq!(e.edits, 1);
        assert!(e.dm);
        let a: Vec<u64> = s.iter_oldest_first().map(|(i, _)| i).collect();
        let b: Vec<u64> = back.iter_oldest_first().map(|(i, _)| i).collect();
        assert_eq!(a, b);
    }

    #[test]
    fn shards_hold_only_their_ids() {
        let s = filled(40);
        let mut back = Store::default();
        load_into(&mut back, &[encode_shard(&s, 5, SHARD_CAP)]);
        assert!(!back.is_empty());
        assert!(back.iter_oldest_first().all(|(id, _)| shard_of(id) == 5));
    }

    #[test]
    fn shard_cap_keeps_the_newest() {
        let mut s = Store::default();
        for n in 0..200u64 {
            s.observe(n * SHARDS, &"z".repeat(1000), false, false, true);
        }
        let b = encode_shard(&s, 0, 10_000);
        assert!(b.len() <= 10_000);
        let mut back = Store::default();
        load_into(&mut back, &[b]);
        assert!(back.len() >= 5 && back.len() < 200);
        assert!(back.get(199 * SHARDS).is_some());
        assert!(back.get(0).is_none());
    }

    #[test]
    fn deleted_messages_are_not_in_the_shard() {
        let mut s = filled(10);
        s.remove(4);
        let b = encode_shard(&s, shard_of(4), SHARD_CAP);
        let mut back = Store::default();
        load_into(&mut back, &[b]);
        assert!(back.get(4).is_none());
    }

    #[test]
    fn garbage_loads_nothing() {
        let mut s = Store::default();
        load_into(&mut s, &[vec![1, 2, 3], vec![]]);
        assert!(s.is_empty());
    }
}
