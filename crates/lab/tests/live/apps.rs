//! The editable workspace uses the same scheduler and revision checks as First Boot.
use super::*;

/// Produce a tiny portable worker with an exported memory for observation.
fn wat(body: &str, arg: i32) -> Value {
    json!({"language":"wat", "args":[arg.to_string()],"source":format!(r#"(module
        (memory (export "memory") 1 1)
        (func (export "run") (param i32) (result i32) {body}))"#)})
}

/// Select a worker by lifetime label, never by a position in the UI roster.
fn task<'a>(state: &'a Value, key: &str) -> &'a Value {
    state["contexts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == key)
        .unwrap()
}

/// A broken submission leaves the old board live. A guest fault leaves its peers live.
#[test]
fn three_apps_keep_independent_code_and_survive_a_fault() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let mut request = json!({"action":"boot", "scenario":"apps", "apps":{
    "profile":"base","shared":false,"programs":[
        wat("i32.const 0 local.get 0 i32.store local.get 0", 37),
        wat("i32.const 0 local.get 0 i32.store unreachable", 3),
        wat("i32.const 0 i32.load local.get 0 i32.add", 72)
    ]}});
    let boot = post(request.clone());
    assert_eq!(boot["state"]["apps"]["count"], 3, "{}", boot["error"]);
    let step = |state: &Value, mode: &str| {
        post(json!({"action":"bootstep","id":boot["id"],"revision":state["revision"],"mode":mode}))
    };
    let invalid = &mut request["apps"]["programs"][1];
    invalid["source"] = json!(
        "(module (import \"c1\" \"context_yield\" (func (result i32))) (func (export \"run\") (param i32) (result i32) i32.const 0))"
    );
    assert!(post(request)["error"].as_str().unwrap().contains("App B"));
    let done = step(&boot["state"], "run");
    assert_eq!(done["stop"], "idle", "{}", done["events"]);
    assert_eq!(task(&done, "a")["result"], "37");
    assert_eq!(task(&done, "b")["trap"], 2);
    assert_eq!(task(&done, "b")["delta"]["count"], 1);
    assert_eq!(task(&done, "b")["delta"]["offset"], 0);
    assert_eq!(task(&done, "c")["delta"]["count"], 0);
    assert!(task(&done, "b")["result"].is_null());
    assert_eq!(task(&done, "c")["result"], "72");
    for key in ["a", "b", "c"] {
        assert_eq!(task(&done, key)["status"], "released");
    }
    let replay = step(&step(&done, "reset"), "run");
    assert_eq!(replay["events"], done["events"]);
}

/// The exact sources offered by the UI must work in both CPU profiles and Node.
#[test]
fn starter_programs_run_and_compare_without_moving_the_board() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let catalog = post(json!({"action":"appexamples"}));
    let mut programs = catalog["examples"].as_array().expect("missing examples")[..3].to_vec();
    for p in &mut programs {
        p.as_object_mut()
            .unwrap()
            .retain(|k, _| matches!(k.as_str(), "source" | "language" | "args"));
    }
    for profile in ["base", "extended"] {
        let boot = post(
            json!({"action":"boot","scenario":"apps","apps":{"profile":profile,"shared":false,"programs":programs}}),
        );
        assert_eq!(
            boot["state"]["apps"]["profile"], profile,
            "{}",
            boot["error"]
        );
        let compare =
            json!({"action":"appcompare","id":boot["id"],"revision":boot["state"]["revision"]});
        let check = post(compare.clone());
        assert_eq!(check["reports"].as_array().unwrap().len(), 3);
        for report in check["reports"].as_array().unwrap() {
            assert_eq!(report["status"], "match", "{report}");
        }
        let done = post(
            json!({"action":"bootstep","id":boot["id"],"revision":boot["state"]["revision"],"mode":"run"}),
        );
        assert_eq!(done["stop"], "idle", "{}", done["error"]);
        assert!(done["interrupts"].as_u64().unwrap() > 0);
        for (key, result) in [("a", "20"), ("b", "10"), ("c", "25")] {
            assert_eq!(task(&done, key)["result"], result);
            assert!(task(&done, key)["delta"]["count"].as_u64().unwrap() > 0);
        }
        assert!(post(compare)["error"].is_string());
    }
}

/// A peer's changed instruction must change the actual value the other guest reads.
#[test]
fn shared_pair_communicates_through_one_page() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let mut pair = post(json!({"action":"appexamples"}))["shared"].clone();
    let original = pair[1]["source"]
        .as_str()
        .expect("missing shared program")
        .to_owned();
    // Even when A writes a private value, B must still read zero at that address.
    pair[0]["source"] = json!(pair[0]["source"].as_str().unwrap().replacen(
        "(i32.store ",
        "(i32.store (i32.const 0) (i32.const 99)) (i32.store ",
        1
    ));
    for (op, answer) in [("i32.mul", "42"), ("i32.add", "13")] {
        pair[1]["source"] = json!(original.replace("i32.mul", op));
        pair[1]["source"] = json!(pair[1]["source"].as_str().unwrap().replace(
            "(i32.load (i32.const 65536))",
            "(i32.add (i32.load (i32.const 0)) (i32.load (i32.const 65536)))"
        ));
        let boot = post(
            json!({"action":"boot","scenario":"apps","apps":{"profile":"base","shared":true,"programs":pair}}),
        );
        assert_eq!(
            boot["state"]["apps"]["mailbox"],
            "00".repeat(32),
            "{}",
            boot["error"]
        );
        let cmd = |s: &Value, mode: &str| {
            post(json!({"action":"bootstep","id":boot["id"],"revision":s["revision"],"mode":mode}))
        };
        let done = cmd(&boot["state"], "run");
        assert_eq!(done["stop"], "idle", "{}", done["events"]);
        assert_eq!(task(&done, "a")["result"], answer);
        assert_eq!(task(&done, "b")["result"], "1");
        assert_ne!(done["apps"]["mailbox"], boot["state"]["apps"]["mailbox"]);
        assert!(post(json!({"action":"appcompare","id":boot["id"],"revision":done["revision"]}))["error"].is_string());
        let reset = cmd(&done, "reset");
        assert_eq!(reset["apps"], boot["state"]["apps"]);
        assert_eq!(cmd(&reset, "run")["events"], done["events"]);
    }
}

/// One app can use up its turns without preventing a peer from finishing.
#[test]
fn busy_worker_is_preempted_and_retired() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let boot = post(
        json!({"action":"boot","scenario":"apps","apps":{"profile":"base","shared":false,
        "programs":[wat("(loop br 0) unreachable", 0),wat("local.get 0", 88)]}}),
    );
    let done = post(
        json!({"action":"bootstep","id":boot["id"],"revision":boot["state"]["revision"],"mode":"run"}),
    );
    assert_eq!(done["stop"], "idle", "{} {}", boot["error"], done["error"]);
    assert_eq!(task(&done, "b")["result"], "88");
    assert_eq!(task(&done, "a")["status"], "released");
    assert!(done["events"].to_string().contains("turn lease expired"));
}
