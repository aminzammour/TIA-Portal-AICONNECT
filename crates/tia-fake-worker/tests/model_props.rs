//! Property tests of the hash / dry-run / snapshot semantics of the fake model (AC-032).

use proptest::prelude::*;
use tia_fake_worker::FakeProject;
use tia_protocol::{ObjectPath, TagInfo};

#[derive(Debug, Clone)]
enum Op {
    Create { name: String, dry_run: bool },
    Delete { name: String, dry_run: bool },
}

fn op() -> impl Strategy<Value = Op> {
    // A small name pool (incl. existing sample tags and a case variant) makes collisions frequent.
    let name = prop::sample::select(vec!["A", "B", "C", "Start", "start", "Stop", "MotorOn", "Z9"])
        .prop_map(str::to_owned);
    (any::<bool>(), name, any::<bool>()).prop_map(|(create, name, dry_run)| {
        if create {
            Op::Create { name, dry_run }
        } else {
            Op::Delete { name, dry_run }
        }
    })
}

fn table() -> ObjectPath {
    ObjectPath::parse("PLC_1/PLC tags/Default tag table").unwrap()
}

fn apply(m: &mut FakeProject, op: &Op) -> bool {
    match op {
        Op::Create { name, dry_run } => {
            let tag = TagInfo::new(name.clone(), "Int", "%MW2");
            m.create_tag(&table(), tag, *dry_run).is_ok()
        }
        Op::Delete { name, dry_run } => m.delete_tag(&table(), name, *dry_run).is_ok(),
    }
}

proptest! {
    #[test]
    fn dry_run_never_changes_hash_and_restore_returns_to_snapshot(ops in prop::collection::vec(op(), 0..40)) {
        let mut m = FakeProject::sample();
        let snapshot = m.clone();
        let snapshot_hash = snapshot.hash();
        for op in &ops {
            let before = m.hash();
            let ok = apply(&mut m, op);
            let after = m.hash();
            match op {
                Op::Create { dry_run: true, .. } | Op::Delete { dry_run: true, .. } => {
                    prop_assert_eq!(&before, &after, "dry_run changed the hash: {:?}", op);
                }
                _ if ok => prop_assert_ne!(&before, &after, "real mutation kept the hash: {:?}", op),
                _ => prop_assert_eq!(&before, &after, "failed op changed the hash: {:?}", op),
            }
        }
        // snapshot.restore is a deep copy back.
        m = snapshot.clone();
        prop_assert_eq!(m.hash(), snapshot_hash);
    }

    #[test]
    fn hash_depends_only_on_content(ops in prop::collection::vec(op(), 0..20)) {
        let mut a = FakeProject::sample();
        let mut b = FakeProject::sample();
        for op in &ops {
            apply(&mut a, op);
            apply(&mut b, op);
        }
        prop_assert_eq!(a.hash(), b.hash());
        prop_assert_eq!(a == b, true);
    }
}

mod through_worker {
    use super::*;
    use serde_json::{Value, json};
    use tia_fake_worker::{Action, FaultConfig, Worker};
    use tia_protocol::{JsonRpcVersion, Request};

    fn call(w: &mut Worker, method: &str, params: Value) -> Result<Value, tia_protocol::RpcError> {
        let req = Request {
            jsonrpc: JsonRpcVersion,
            id: 1,
            method: method.into(),
            params,
        };
        match w.handle(&req) {
            Action::Reply(r) | Action::Exit(r) => r.into_result(),
            Action::Hang => panic!("hang"),
        }
    }

    fn hash(w: &mut Worker) -> Value {
        call(w, "project.hash", json!({})).unwrap()["hash"].clone()
    }

    proptest! {
        #[test]
        fn snapshot_ops_restore_round_trip(ops in prop::collection::vec(op(), 0..30)) {
            let mut w = Worker::new(FaultConfig::default());
            call(&mut w, "worker.hello", json!({"protocol_version":1,"client":"prop/0"})).unwrap();
            call(&mut w, "session.launch", json!({"ui":false})).unwrap();
            call(&mut w, "session.open_project", json!({"path": r"C:\fixtures\Sample.ap21"})).unwrap();
            let snap = call(&mut w, "snapshot.create", json!({"label":"prop"})).unwrap();
            prop_assert_eq!(&snap["hash"], &hash(&mut w));
            let table = "PLC_1/PLC tags/Default tag table";
            for op in &ops {
                let before = hash(&mut w);
                let (dry, _) = match op {
                    Op::Create { name, dry_run } => (*dry_run, call(&mut w, "tags.create_tag",
                        json!({"table":table,"name":name,"datatype":"Int","address":"%MW2","dry_run":dry_run}))),
                    Op::Delete { name, dry_run } => (*dry_run, call(&mut w, "tags.delete_tag",
                        json!({"table":table,"name":name,"dry_run":dry_run}))),
                };
                if dry {
                    prop_assert_eq!(before, hash(&mut w));
                }
            }
            let restored = call(&mut w, "snapshot.restore", json!({"snapshot_id": snap["snapshot_id"]})).unwrap();
            prop_assert_eq!(&restored["hash"], &snap["hash"]);
            prop_assert_eq!(hash(&mut w), snap["hash"].clone());
        }
    }
}
