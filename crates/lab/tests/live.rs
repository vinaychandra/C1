//! End-to-end debugger tests against the real loopback HTTP server.
//! Follows compile, step and inspect requests through session revisions, then exercises IRQ return and rewind.

use serde_json::{Value, json};
#[cfg(target_os = "macos")]
#[path = "live/apps.rs"]
mod apps;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
    time::Duration,
};

/// Owns a test server process so it is cleaned up even if an assertion fails.
struct Server(Child);
impl Drop for Server {
    /// Stops and reaps the child before releasing the fixture.
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Launches the Cargo-built binary on an ephemeral port and reads its bound URL from stdout.
fn start_server() -> (Server, String) {
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_c1-lab"))
            .args(["serve", "0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let url = BufReader::new(server.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    (server, url)
}

/// Sends one JSON API request with the supplied origin and parses the body, including error responses.
fn post_api(url: &str, msg: Value, origin: &str) -> Value {
    let addr = url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body = msg.to_string();
    // Request close-delimited replies: this small test client does not decode HTTP/1.1 chunks.
    write!(stream,"POST /api HTTP/1.0\r\nHost: {addr}\r\nOrigin: {origin}\r\nContent-Length: {}\r\nX-C1: 1\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    serde_json::from_str::<Value>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

/// The CLI and loopback server record identical checks from separate machines.
#[test]
fn privacy_cli_matches_http() {
    let output = Command::new(env!("CARGO_BIN_EXE_c1-lab"))
        .args(["privacy", "inspect", "91"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let (_server, url) = start_server();
    let options = json!({"decision":"inspect", "sample":91});
    let report = post_api(&url, json!({"action":"privacy", "options":options}), &url);
    assert_eq!(report["diagnostic"], 91);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        report
    );
}

/// An owner decision changes only the fresh copy, never the scheduler's observations.
#[test]
fn privacy_decision_changes_only_the_new_build() {
    let (_server, url) = start_server();
    let run = |decision: &str, sample: u32| {
        post_api(
            &url,
            json!({"action":"privacy","options":{"decision":decision,"sample":sample}}),
            &url,
        )
    };
    let kept = run("keep", 37);
    let inspected = run("inspect", 37);
    assert_eq!(inspected["diagnostic"], 37, "{inspected}");
    assert_eq!(kept.get("diagnostic"), Some(&Value::Null));
    let events = inspected["events"].as_array().unwrap();
    let keys: Vec<_> = events
        .iter()
        .map(|event| event["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "suspend",
            "stack",
            "redirect",
            "resume",
            "fault",
            "provider",
            "revoke",
            "translator",
            "owner",
            "original"
        ]
    );
    assert_eq!(&events[..8], &kept["events"].as_array().unwrap()[..8]);
    assert_eq!(events[9], kept["events"][9]);
    for i in [1, 2, 4, 5, 6, 7] {
        assert_eq!(events[i]["outcome"], "denied");
    }
    assert!(run("kernel", 37).get("error").is_some());
    assert_eq!(run("inspect", 0)["diagnostic"], 0);
    assert_eq!(run("inspect", u32::MAX)["diagnostic"], u32::MAX);
    assert_eq!(run("keep", 0), kept);
}

/// The system monitor is shipped by the same binary and carries the same browser guards.
#[test]
fn first_boot_page_is_embedded() {
    let (_server, url) = start_server();
    let addr = url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).unwrap();
    write!(
        stream,
        "GET /boot HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.contains("200 OK") && headers.contains("frame-ancestors 'none'"),
        "{headers}"
    );
    assert_eq!(body, include_str!("../../../web/boot.html"));
}

/// Opening a system board must not evict a paused program or grant it OS imports.
#[cfg(target_os = "macos")]
#[test]
fn first_boot_opens_on_a_separate_paused_scheduler() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let editor = post(
        json!({"action":"compile","language":"wat","source":"(module (func (export \"run\") (result i32) i32.const 7))"}),
    );
    let boot = post(json!({"action":"boot"}));
    let state = &boot["state"];
    assert_eq!(state["active"], "scheduler", "{}", boot["error"]);
    assert_eq!(state["boundary"], 0);
    assert_eq!(state["contexts"].as_array().unwrap().len(), 5);
    let scheduler = &boot["images"]["scheduler"];
    assert!(scheduler["isa"].as_array().unwrap().iter().any(|row| {
        let Some(op) = row["op"].as_u64() else {
            return false;
        };
        let line = scheduler["wasm"][op as usize]["line"].as_u64().unwrap();
        line > 0
            && scheduler["source"]
                .as_str()
                .unwrap()
                .lines()
                .nth(line as usize - 1)
                .unwrap()
                .contains("context_switch(a)")
    }));
    assert_ne!(editor["id"], boot["id"]);
    assert_eq!(
        post(
            json!({"action":"step","mode":"run","id":editor["id"],"revision":editor["state"]["revision"]})
        )["results"],
        json!(["7"])
    );
}

/// The IRQ handoff consumes no tick and leaves the interrupted application intact.
#[cfg(target_os = "macos")]
#[test]
fn first_boot_follows_the_scheduler_through_preemption_and_idle() {
    let (_server, url) = start_server();
    let boot = post_api(&url, json!({"action":"boot"}), &url);
    let step = |s: &Value, mode: &str| {
        post_api(
            &url,
            json!({"action":"bootstep","id":boot["id"],"revision":s["revision"],"mode":mode}),
            &url,
        )
    };
    let irq = step(&boot["state"], "irq");
    assert_eq!(irq["active"], "handler", "{}", irq["error"]);
    assert_eq!(irq["tick"], 128);
    assert_eq!(irq["boundary"], 129);
    assert_eq!(irq["ia"], true);
    assert_eq!(irq["last"]["pc"], Value::Null);
    assert!(step(&boot["state"], "run")["error"].is_string());
    let app = |s: &Value, key: &str| {
        s["contexts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["key"] == key)
            .unwrap()
            .clone()
    };
    let saved = app(&irq, "a");
    assert_eq!(saved["status"], "suspended");
    let first = step(&irq, "isa");
    assert_eq!(first["tick"], 129);
    assert_eq!(first["last"]["context"], "handler");
    let mut s = first;
    let mut saw_b = false;
    for _ in 0..30 {
        s = step(&s, "event");
        if s["active"] == "b" {
            saw_b = true;
        }
        if s["active"] == "a" {
            break;
        }
    }
    assert!(saw_b);
    assert_eq!(s["active"], "a");
    for key in ["stack", "frames", "pc", "fp"] {
        assert_eq!(app(&s, "a")[key], saved[key]);
    }
    let end = step(&s, "run");
    assert_eq!(end["done"], true);
    assert_eq!(end["active"], "idle");
    assert_eq!(end["stop"], "idle");
    for (key, result) in [("a", "528"), ("b", "300")] {
        let row = app(&end, key);
        assert_eq!(row["status"], "released");
        assert_eq!(row["stack"], json!([]));
        assert_eq!(row["result"], result);
    }
    let events = end["events"].as_array().unwrap();
    assert_eq!(events.last().unwrap()["kind"], "idle");
    assert_eq!(
        events.iter().filter(|e| e["kind"] == "irq").count() as u64,
        end["interrupts"].as_u64().unwrap()
    );
}

/// Rewind must cross IRQ acceptance even though it shares a tick with the preceding word.
#[cfg(target_os = "macos")]
#[test]
fn first_boot_replay_and_stops_are_context_specific() {
    let (_server, url) = start_server();
    let boot = post_api(&url, json!({"action":"boot"}), &url);
    let send = |s: &Value, mode: &str, target: Option<u64>, bps: Value| {
        post_api(
            &url,
            json!({"action":"bootstep","id":boot["id"],"revision":s["revision"],"mode":mode,"target":target,"breakpoints":bps}),
            &url,
        )
    };
    let step = |s: &Value, mode: &str| send(s, mode, None, json!([]));
    let irq = step(&boot["state"], "irq");
    let before = step(&irq, "back");
    assert_eq!(before["active"], "a", "{}", before["error"]);
    assert_eq!(before["tick"], irq["tick"]);
    assert_eq!(before["interrupts"], 0);
    let replay = step(&before, "isa");
    assert_eq!(replay["events"], irq["events"]);
    assert_eq!(replay["contexts"], irq["contexts"]);
    let reset = step(&replay, "reset");
    assert_eq!(reset["contexts"], boot["state"]["contexts"]);
    assert_eq!(reset["events"], json!([]));
    let wasm = step(&reset, "wasm");
    assert!(wasm["boundary"].as_u64().unwrap() > 0);
    let source = step(&wasm, "source");
    assert!(source["boundary"].as_u64().unwrap() > wasm["boundary"].as_u64().unwrap());
    let context = |s: &Value, key: &str| {
        s["contexts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["key"] == key)
            .unwrap()
            .clone()
    };
    let pc = &context(&reset, "a")["pc"];
    assert_eq!(*pc, context(&reset, "b")["pc"]);
    let bp = json!([{"context":"b","pc":pc}]);
    for invalid in [
        json!([{"context":"x","pc":0}]),
        json!([{"context":"a","pc":1}]),
    ] {
        assert!(send(&source, "run", None, invalid)["error"].is_string());
    }
    let b = send(&source, "run", None, bp.clone());
    assert_eq!(b["stop"], "breakpoint");
    assert_eq!(b["active"], "b");
    assert_eq!(b["interrupts"], 1);
    assert_eq!(*pc, context(&b, "b")["pc"]);
    let end = send(&b, "run", None, bp);
    assert_eq!(end["done"], true);
    assert!(send(&end, "seek", Some(999999), json!([]))["error"].is_string());
    let again = send(&end, "seek", irq["boundary"].as_u64(), json!([]));
    assert_eq!(again["contexts"], irq["contexts"]);
    assert_eq!(again["events"], irq["events"]);
    assert_eq!(step(&again, "run")["events"], end["events"]);
}

/// The external input is admitted once, after boot. Only guest words may publish or run C.
#[cfg(target_os = "macos")]
#[test]
fn first_boot_lifecycle_admits_new_source_and_replays_its_exact_lifetime() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let boot = post(json!({"action":"boot","scenario":"lifecycle"}));
    let command = |s: &Value, mode: &str| {
        post(json!({"action":"bootstep","id":boot["id"],"revision":s["revision"],"mode":mode}))
    };
    let load = |s: &Value, source: &str| {
        post(json!({"action":"bootload","id":boot["id"],"revision":s["revision"],"source":source}))
    };
    let source = "pub fn run()->u32 { 91 }";
    assert!(load(&boot["state"], source)["error"].is_string());
    let waiting = command(&boot["state"], "run");
    assert_eq!(waiting["stop"], "loader", "{}", boot["error"]);
    assert_eq!(waiting["awaitingProgram"], true);
    assert_eq!(waiting["active"], "scheduler");
    assert!(boot["images"].get("replacement").is_none());
    assert!(command(&waiting, "run")["error"].is_string());
    for bad in [
        "pub fn run(",
        "pub fn run()->u64 { 3 }",
        include_str!("../../../examples/domain.rs"),
    ] {
        assert!(load(&waiting, bad)["error"].is_string());
    }
    let reply = load(&waiting, source);
    assert_eq!(reply["id"], boot["id"], "{}", reply["error"]);
    assert_eq!(reply["images"]["replacement"]["source"], source);
    let admitted = &reply["state"];
    assert_eq!(admitted["tick"], waiting["tick"]);
    assert_eq!(admitted["active"], "scheduler");
    assert!(load(&waiting, source)["error"].is_string());
    assert!(load(admitted, source)["error"].is_string());
    let task = |s: &Value, key: &str| {
        s["contexts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["key"] == key)
            .unwrap()
            .clone()
    };
    assert_eq!(task(admitted, "c")["status"], "reserved");
    let created = command(admitted, "event");
    assert_eq!(task(&created, "c")["status"], "suspended");
    assert_eq!(created["last"]["text"], "domain.create");
    let mark = created["reuse"]["offset"]
        .as_u64()
        .expect("faulted B left a marker");
    assert!(mark < 65536);
    assert_eq!(created["reuse"]["before"], "A5A5A5A5");
    assert_eq!(created["reuse"]["after"], "00000000");
    assert_eq!(created["reuse"]["samePage"], true);
    let end = command(&created, "run");
    assert_eq!(end["stop"], "idle");
    for key in ["a", "b", "c"] {
        assert_eq!(task(&end, key)["status"], "released");
    }
    assert_eq!(task(&end, "a")["result"], "528");
    assert!(task(&end, "b")["result"].is_null());
    assert_eq!(task(&end, "c")["result"], "91");
    let reset = command(&end, "reset");
    assert!(reset["reuse"].is_null());
    let replay = command(&reset, "run");
    assert_eq!(replay["events"], end["events"]);
    assert_eq!(replay["contexts"], end["contexts"]);
}

/// A system import needs permission to translate and a live, one-use grant to succeed.
#[test]
fn domain_import_requires_approval_and_live_authority() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let wat = r#"(module
        (import "c1" "domain_create_checked" (func $new (param i64) (result i64 i32)))
        (func (export "run") (param i64) (result i64 i32 i64 i32)
            local.get 0 call $new local.get 0 call $new))"#;
    let mut req = json!({"action":"compile", "language":"wat", "source":wat, "args":["$launch"]});
    assert!(post(req.clone())["error"].is_string());
    req["system"] = json!("domain");
    let listing = post(req.clone());
    let state = &listing["state"];
    assert_eq!(state["system"]["profile"], "domain", "{listing}");
    assert!(state["system"]["launch"].is_string());
    assert!(state["system"]["domain"].is_null());
    let words = listing["isa"].as_array().unwrap();
    let create = words.iter().find(|w| w["word"] == "E0300001").unwrap();
    let step = |mode: &str| post(json!({"action":"step", "mode":mode, "id":listing["id"]}));
    assert_eq!(step("wasm")["pc"], create["pc"]);
    let after = step("isa");
    let domain = &after["system"]["domain"];
    assert!(domain.is_string() && domain != "0", "{after}");
    let back = post(
        json!({"action":"control", "command":"back", "id":listing["id"], "revision":after["revision"]}),
    );
    assert_eq!(back["pc"], create["pc"], "{back}");
    assert!(back["system"]["domain"].is_null());
    let expected = json!([domain, "0", "0", "1"]);
    assert_eq!(step("run")["results"], expected);
    assert!(step("reset")["system"]["domain"].is_null());
    assert_eq!(step("run")["results"], expected);
    assert_eq!(
        post(json!({"action":"verify", "id":listing["id"]}))["status"],
        "unavailable"
    );
    req["system"] = json!("denied");
    let denied = post(req.clone());
    assert_eq!(denied["isa"], listing["isa"]);
    let end = post(json!({"action":"step", "mode":"run", "id":denied["id"]}));
    assert_eq!(end["results"], json!(["0", "1", "0", "1"]));
    assert!(end["system"]["domain"].is_null());
    req["system"] = json!("all");
    assert!(post(req)["error"].is_string());
}

/// Publication, dispatch and root return must be separately observable and replayable.
#[test]
fn dispatch_runs_the_child_in_a_private_instance_and_resumes_the_parent() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let wat = r#"(module
        (import "c1" "domain_create_checked" (func $new (param i64) (result i64 i32)))
        (memory 1)
        (func (export "run") (param i64) (result i32)
            i32.const 0 i32.const 7 i32.store
            local.get 0 call $new drop drop i32.const 0 i32.load)
        (func (export "child") (result i32)
            i32.const 0 i32.const 42 i32.store i32.const 0 i32.load))"#;
    let request = json!({"action":"compile","system":"dispatch","language":"wat","source":wat,"args":["$launch"]});
    let listing = post(request);
    assert_eq!(listing["state"]["system"]["active"], "parent", "{listing}");
    let id = &listing["id"];
    let step = |mode| post(json!({"action":"step","mode":mode,"id":id}));
    let back = |s: &Value| {
        post(json!({"action":"control","command":"back","revision":s["revision"],"id":id}))
    };
    let create = listing["isa"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["word"] == "E0300001")
        .unwrap();
    let run_to =
        |pc: &Value| post(json!({"action":"step","mode":"run","id":id,"breakpoints":[pc]}));
    assert_eq!(run_to(&create["pc"])["stop"], "breakpoint");
    let suspended = step("isa");
    assert_eq!(suspended["system"]["childState"], "suspended");
    assert!(
        suspended["memory"]
            .as_str()
            .unwrap()
            .contains("00000000  07")
    );
    let started = step("isa");
    assert_eq!(started["system"]["active"], "child");
    assert_eq!(started["system"]["childState"], "running");
    assert_eq!(started["steps"], suspended["steps"]);
    assert!(started["memory"].as_str().unwrap().contains("00000000  00"));
    assert_eq!(back(&started)["system"], suspended["system"]);
    assert_eq!(step("wasm")["pc"], started["pc"]);
    let resumed = run_to(&suspended["pc"]);
    assert_eq!(resumed["stop"], "breakpoint");
    assert_eq!(resumed["system"]["childResult"], "42");
    assert_eq!(resumed["system"]["childState"], "terminated");
    assert_eq!(resumed["system"]["active"], "parent");
    assert_eq!(resumed["stack"], suspended["stack"]);
    let returning = back(&resumed);
    assert_eq!(returning["system"]["active"], "child");
    assert!(
        returning["memory"]
            .as_str()
            .unwrap()
            .contains("00000000  2A")
    );
    assert_eq!(step("run")["results"], json!(["7"]));
    assert_eq!(step("reset")["system"], listing["state"]["system"]);
    let paused = run_to(&started["pc"]);
    assert_eq!(paused["system"]["active"], "child");
    let injected = post(
        json!({"action":"control","command":"inject","value":2,"revision":paused["revision"],"id":id}),
    );
    assert_eq!(injected["machine"]["pending"], json!([2]));
    let irq = step("isa");
    assert_eq!(irq["machine"]["active"], "irq");
    assert_eq!(irq["system"]["childState"], "suspended");
    assert_eq!(step("isa_out")["system"], paused["system"]);
    let done = step("run");
    assert_eq!(done["system"]["childResult"], "42");
    assert_eq!(done["machine"]["returned"], 1);
}

/// Page controls and memory budgets must follow the instance, not just its bank number.
#[test]
fn dispatch_separates_page_permissions_and_accounts_for_both_memories() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let mut req = json!({"action":"compile", "system":"dispatch", "language":"wat",
        "source":include_str!("../../../examples/private-memory.wat"), "args":["$launch"],
        "config":{"memoryPages":1}});
    assert!(
        post(req.clone())["error"]
            .as_str()
            .unwrap()
            .contains("memory budget")
    );
    req["config"]["memoryPages"] = json!(2);
    let listing = post(req);
    let id = &listing["id"];
    let step = |mode| post(json!({"action":"step","mode":mode,"id":id}));
    let paused = (0..30)
        .map(|_| step("isa"))
        .find(|s| s["system"]["childState"] == "suspended")
        .unwrap();
    let protected = post(
        json!({"action":"control","id":id,"revision":paused["revision"],"command":"page","index":0,"offset":0,"value":1}),
    );
    assert_eq!(protected["machine"]["pages"][0]["rights"], 1);
    assert_eq!(step("isa")["machine"]["pages"], json!([]));
    let done = step("run");
    assert_eq!(done["machine"]["pages"], protected["machine"]["pages"]);
    assert_eq!(done["system"]["childResult"], "42");
    assert_eq!(done["results"], json!(["7"]));
}

/// Only a successful request can schedule the exact no-argument child export.
#[test]
fn dispatch_rejects_invalid_entries_and_never_schedules_a_refused_launch() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let compile = |child: &str, arg: &str| {
        let source = format!(
            r#"(module
            (import "c1" "domain_create" (func $new (param i64) (result i64)))
            (func (export "run") (param i64) (result i64) local.get 0 call $new)
            {child})"#
        );
        post(
            json!({"action":"compile","system":"dispatch","language":"wat","source":source,"args":[arg]}),
        )
    };
    for bad in [
        "",
        r#"(func (export "child") (param i32) (result i32) local.get 0)"#,
        r#"(func (export "child") (result i64) i64.const 1)"#,
    ] {
        assert!(
            compile(bad, "$launch")["error"]
                .as_str()
                .unwrap()
                .contains("child() -> i32")
        );
    }
    let trap = r#"(func (export "child") (result i32) unreachable)"#;
    let run = |arg| {
        let program = compile(trap, arg);
        post(json!({"action":"step","id":program["id"],"mode":"run"}))
    };
    let refused = run("0");
    assert_eq!(refused["results"], json!(["0"]));
    assert!(refused["system"]["domain"].is_null());
    assert_eq!(refused["machine"]["events"], json!([]));
    let fault = run("$launch");
    assert_eq!(fault["stop"], "fault");
    assert_eq!(fault["system"]["active"], "child");
    assert!(fault["system"]["childResult"].is_null() && fault["results"].is_null());
}

/// The browser catalog comes from the translator. Every probe must reach a real checked refusal.
#[test]
fn import_catalog_executes_without_ambient_authority() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let rows = post(json!({"action":"imports"}));
    let rows = rows.as_array().unwrap_or_else(|| panic!("{rows}"));
    assert_eq!(rows.len(), 27);
    let mut forms = std::collections::BTreeSet::new();
    for row in rows {
        let name = row["name"].as_str().unwrap();
        assert!(row["help"]["summary"].is_string(), "{row}");
        let params = row["params"].as_str().unwrap();
        let results = row["results"].as_str().unwrap();
        let args = params
            .split_whitespace()
            .map(|ty| format!("{ty}.const 0 "))
            .collect::<String>();
        let wat = format!(
            r#"(module (import "c1" "{name}" (func $call (param {params}) (result {results})))
            (func (export "run") (result {results}) {args}call $call))"#
        );
        let listing =
            post(json!({"action":"compile","system":"probe","language":"wat","source":wat}));
        assert_eq!(listing["state"]["system"]["profile"], "probe", "{listing}");
        let word = row["word"].as_str().unwrap();
        assert!(
            listing["isa"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["word"] == word)
        );
        forms.insert(word);
        let done = post(json!({"action":"step","mode":"run","id":listing["id"]}));
        let expected = match results {
            "i64 i32" => json!(["0", "1"]),
            "i32" => json!(["1"]),
            "i64" => json!(["0"]),
            _ => panic!("unknown result: {row}"),
        };
        assert_eq!(done["results"], expected, "{name}: {done}");
    }
    assert_eq!(forms.len(), 26);
}

/// Delegation does not preserve the grantor's power after surrender, even with an unspent plan.
#[test]
fn authority_lesson_checks_real_permissions() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let wat = r#"(module
      (import "c1" "auth_grant" (func $grant (param i64 i32 i64) (result i32)))
      (import "c1" "auth_drop" (func $drop (param i32 i64) (result i32)))
      (import "c1" "domain_create_checked" (func $create (param i64) (result i64 i32)))
      (func (export "run") (param i64 i64) (result i32 i32 i32 i64 i32)
        local.get 1 i32.const 1 local.get 0 call $grant
        i32.const 1 local.get 0 call $drop
        local.get 1 i32.const 1 local.get 0 call $grant
        local.get 0 call $create))"#;
    let mut req = json!({"action":"compile","language":"wat","system":"authority","args":["$launch","$peer"],"source":wat});
    let listing = post(req.clone());
    assert!(listing["state"]["system"]["peer"].is_string(), "{listing}");
    let step = |mode| post(json!({"action":"step","id":listing["id"],"mode":mode}));
    let done = step("run");
    assert_eq!(done["results"], json!(["0", "0", "1", "0", "1"]));
    assert_eq!(done["system"]["dropped"], true);
    assert_eq!(done["system"]["granted"], true);
    assert_eq!(step("reset")["system"], listing["state"]["system"]);
    req["system"] = json!("domain");
    assert!(post(req)["error"].as_str().unwrap().contains("auth_grant"));
}

/// A live suspended target cannot be released; only its authorized lifetime can be retired.
#[test]
fn lifecycle_lesson_pins_the_target_and_rewinds_release() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let wat = r#"(module
      (import "c1" "domain_retire" (func $end (param i64) (result i32)))
      (import "c1" "context_release" (func $free (param i64) (result i32)))
      (func (export "run") (param i64 i64) (result i32 i32 i32)
        local.get 1 call $free local.get 0 call $end local.get 1 call $free))"#;
    let mut req = json!({"action":"compile","language":"wat","system":"lifecycle","args":["$target","$context"],"source":wat});
    let listing = post(req.clone());
    assert_eq!(
        listing["state"]["system"]["targetState"], "suspended",
        "{listing}"
    );
    let step = |mode| post(json!({"action":"step","id":listing["id"],"mode":mode}));
    for _ in 0..5 {
        step("wasm");
    }
    let released = step("wasm");
    assert_eq!(released["system"]["targetState"], "released");
    let back = post(
        json!({"action":"control","command":"back","id":listing["id"],"revision":released["revision"]}),
    );
    assert_eq!(back["system"]["targetState"], "terminated", "{back}");
    let done = step("run");
    assert_eq!(done["system"]["targetState"], "released");
    assert_eq!(done["results"], json!(["1", "0", "0"]));
    req["args"] = json!(["1", "$context"]);
    let other = post(req.clone());
    let denied = post(json!({"action":"step","id":other["id"],"mode":"run"}));
    assert_eq!(denied["results"], json!(["1", "1", "1"]));
    assert_eq!(denied["system"]["targetState"], "suspended");
    req["args"] = json!(["$launch", "$context"]);
    assert!(post(req)["error"].is_string());
}

/// Rejects foreign origins and replaced session IDs, then checks when a breakpoint is eligible to fire again.
#[test]
fn loopback_api_rejects_foreign_requests_and_preserves_state() {
    let (_server, url) = start_server();
    let post = |msg, origin| post_api(&url, msg, origin);
    let req = json!({"action":"compile","language":"wat","source":"(module (func (export \"run\") (result i32) i32.const 7))","entry":"run","args":[]});
    assert!(post(req.clone(), "https://example.org")["error"].is_string());
    let image = post(req.clone(), &url);
    assert_eq!(image["isa"][0]["word"], "04000007", "{image}");
    let step = json!({"action":"step","id":image["id"],"mode":"isa","breakpoints":[]});
    assert_eq!(post(step.clone(), &url)["pc"], 4);
    assert_eq!(post(step.clone(), &url)["results"][0], "7");
    let other = post(req, &url);
    assert_ne!(image["id"], other["id"]);
    assert!(post(step, &url)["error"].is_string());

    let advance = |id: &Value, mode: &str, pc: u64| {
        post(
            json!({"action":"step", "id":id, "mode":mode, "breakpoints":[pc]}),
            &url,
        )
    };
    let id = &other["id"];
    let first = advance(id, "run", 0);
    assert_eq!(first["stop"], "breakpoint");
    assert_eq!(first["steps"], 0);
    assert_eq!(advance(id, "run", 0)["results"][0], "7");
    assert_eq!(advance(id, "reset", 0)["stop"], "ready");
    assert_eq!(advance(id, "run", 0)["steps"], 0);
    assert_eq!(advance(id, "isa", 0)["pc"], 4);
    let new_hit = advance(id, "run", 4);
    assert_eq!(new_hit["stop"], "breakpoint");
    assert_eq!(new_hit["steps"], 1);

    let looped = post(
        json!({"action":"compile", "language":"wat", "source":"(module (func (export \"run\") (loop br 0)))"}),
        &url,
    );
    let id = &looped["id"];
    assert_eq!(advance(id, "run", 0)["steps"], 0);
    let again = advance(id, "run", 0);
    assert_eq!(again["stop"], "breakpoint");
    assert_eq!(again["steps"], 1);
}

/// Checks that each wire mode, including legacy aliases, reaches the same caller state by stepping over or out.
#[test]
fn loopback_api_accepts_each_step_mode() {
    let (_server, url) = start_server();
    let image = post_api(
        &url,
        json!({"action":"compile", "language":"wat", "source":
            "(module (func $callee (result i32) i32.const 2)
             (func (export \"run\") (result i32) call $callee i32.const 3 i32.add))"}),
        &url,
    );
    let step = |mode: &str| {
        let s = post_api(
            &url,
            json!({"action":"step", "id":image["id"], "mode":mode, "breakpoints":[]}),
            &url,
        );
        assert!(s.get("error").is_none(), "{mode}: {s}");
        s
    };
    for (into, over, out) in [
        ("isa", "isa_over", "isa_out"),
        ("wasm", "wasm_over", "wasm_out"),
        ("source", "source_over", "source_out"),
        ("source", "over", "out"),
    ] {
        assert_eq!(step("reset")["stop"], "ready");
        assert_eq!(step(into)["depth"], 1);
        let mut caller = step(out);
        assert_eq!(caller["depth"], 0);
        assert_eq!(caller["stop"], "step");
        step("reset");
        let mut over = step(over);
        assert_ne!(over["revision"], caller["revision"]);
        over.as_object_mut().unwrap().remove("revision");
        caller.as_object_mut().unwrap().remove("revision");
        assert_eq!(over, caller);
        assert_eq!(step("run")["results"][0], "5");
    }
}

/// Checks that `run` returns from the handler and stops at the worker breakpoint before any worker word executes.
#[test]
fn run_from_handler_honors_worker_breakpoint_once_before_fetch() {
    let (_server, url) = start_server();
    let send = |req| post_api(&url, req, &url);
    let p = send(json!({"action":"compile", "language":"wat", "source":
        "(module (func (export \"run\") (result i32) i32.const 9))"}));
    let id = &p["id"];
    let pc = &p["state"]["pc"];
    send(json!({"action":"control", "command":"inject", "value":1,
        "id":id, "revision":p["state"]["revision"]}));
    let handler = send(json!({"action":"step", "mode":"isa", "id":id}));
    assert_eq!(handler["stop"], "interrupt");
    let run = json!({"action":"step", "mode":"run", "breakpoints":[pc], "id":id});
    let resumed = send(run.clone());
    assert_eq!(resumed["stop"], "breakpoint");
    assert_eq!(resumed["machine"]["returned"], 1);
    assert_eq!(resumed["steps"], 0);
    assert_eq!(send(run)["results"], json!(["9"]));
}

/// Separates handler and worker PCs and checks that rewinding IRQ boundaries retains earlier worker edits.
#[test]
fn interrupt_workbench_steps_both_contexts_and_rewinds_without_losing_data() {
    let (_server, url) = start_server();
    let send = |req| post_api(&url, req, &url);
    let p = send(json!({"action":"compile", "language":"wat", "source":
        "(module (memory 1) (func (result i32) i32.const 0 i32.load) (func (export \"run\") (result i32) call 0))",
        "config":{"timer":2, "features":0}}));
    let mut state = p["state"].clone();
    assert_eq!(state["machine"]["timer"], 2, "{state}");
    assert_eq!(state["machine"]["features"], 0);
    let act = |s: &Value, mut req: Value| {
        req["id"] = p["id"].clone();
        req["revision"] = s["revision"].clone();
        send(req)
    };
    let step = json!({"action":"step", "mode":"isa"});
    let back = json!({"action":"control", "command":"back"});
    state = act(&state, step.clone());
    let caller = p["state"]["pc"].as_u64().unwrap();
    assert_eq!(state["machine"]["frames"][0]["pc"], caller + 4);
    assert_eq!(
        state["machine"]["frames"][0]["function"],
        p["state"]["function"]
    );
    state = act(
        &state,
        json!({"action":"edit","target":"memory","index":0,"offset":0,"value":"2a"}),
    );
    state = act(
        &state,
        json!({"action":"control","command":"inject","value":2}),
    );
    let interrupted = act(&state, step.clone());
    assert_eq!(interrupted["machine"]["source"], 2, "{interrupted}");
    assert_eq!(interrupted["machine"]["active"], "irq");
    for row in interrupted["machine"]["irq"]["code"].as_array().unwrap() {
        assert!(row["help"]["stack"].is_string(), "{row}");
    }
    assert_eq!(interrupted["steps"], 1);
    assert_eq!(interrupted["pc"], state["pc"]);
    assert!(
        act(
            &interrupted,
            json!({"action":"edit","target":"memory","index":0,"offset":0,"value":"ff"})
        )["error"]
            .is_string()
    );
    state = act(&interrupted, step.clone());
    assert_ne!(
        state["machine"]["irq"]["pc"],
        interrupted["machine"]["irq"]["pc"]
    );
    state = act(&state, back.clone());
    assert_eq!(state["machine"], interrupted["machine"]);
    state = act(&state, json!({"action":"step","mode":"isa_out"}));
    assert_eq!(state["stop"], "return");
    assert_eq!(state["pc"], interrupted["pc"]);
    state = act(&state, json!({"action":"step","mode":"run"}));
    assert_eq!(state["results"], json!(["42"]), "{state}");
    assert!(state["machine"]["returned"].as_u64().unwrap() >= 2);
    state = act(&state, back);
    // Timer 0 fired after the callee returned, just before the root return.
    assert_eq!(state["stop"], "return");
    assert_eq!(state["pc"], caller + 4);
    assert_eq!(state["machine"]["active"], "worker");
    assert_eq!(state["edited"], true);
    assert_eq!(
        state["stack"].as_array().unwrap().last().unwrap(),
        "0x000000000000002A"
    );
    state = act(&state, json!({"action":"step","mode":"reset"}));
    assert_eq!(state["machine"], p["state"]["machine"]);
}

/// Rejects invalid limits and rights, then checks that a denied store and injected fetch fault do not survive reset.
#[test]
fn machine_permissions_injected_faults_and_profile_limits_are_checked() {
    let (_server, url) = start_server();
    let send = |req| post_api(&url, req, &url);
    let mut compile = json!({"action":"compile","language":"wat", "source":
        "(module (memory 1) (func (export \"run\") i32.const 8 i32.const 3 i32.store))"});
    for config in [
        json!({"features":1}),
        json!({"operandBytes":9}),
        json!({"memoryPages":0}),
        json!({"timer":1000001}),
    ] {
        compile["config"] = config;
        assert!(send(compile.clone())["error"].is_string());
    }
    compile["config"] = json!({"timer":0});
    let p = send(compile);
    let run = |s: &Value, mode: &str| {
        send(json!({"action":"step","mode":mode,"id":p["id"],"revision":s["revision"]}))
    };
    let control = |s: &Value, cmd: &str, v: u32| {
        send(
            json!({"action":"control","command":cmd,"index":0,"offset":0,"value":v,"id":p["id"],"revision":s["revision"]}),
        )
    };
    let s = &p["state"];
    assert!(control(s, "page", 7)["error"].is_string());
    let denied = control(s, "page", 1);
    assert_eq!(denied["machine"]["pages"][0]["rights"], 1);
    assert!(control(s, "inject", 1)["error"].is_string());
    let fault = run(&denied, "run");
    assert_eq!(fault["stop"], "fault");
    let reset = run(&fault, "reset");
    let armed = control(&reset, "fault", 1);
    let failure = run(&armed, "isa");
    assert_eq!(failure["stop"], "fault");
    assert_eq!(failure["steps"], 0);
    assert_eq!(run(&run(&failure, "reset"), "run")["stop"], "done");
}

/// Rejects a foreign session and stale step or verify requests, then confirms the original operand survived.
#[test]
fn stale_clients_cannot_edit_another_server_or_advance_unseen_state() {
    let (_first, a) = start_server();
    let (_second, b) = start_server();
    let compile = json!({"action":"compile", "language":"wat", "source":
        "(module (func (export \"run\") (param i32) (result i32) local.get 0))", "args":["3"]});
    let old = post_api(&a, compile.clone(), &a);
    let current = post_api(&b, compile, &b);
    let post = |data| post_api(&b, data, &b);
    let id = &current["id"];
    let revision = &current["state"]["revision"];
    assert!(id.is_string());
    assert!(
        post(
            json!({"action":"edit", "id":old["id"], "revision":old["state"]["revision"],
        "target":"stack", "index":0, "offset":0, "value":"99"})
        )["error"]
            .is_string()
    );
    let step = json!({"action":"step", "id":id, "revision":revision, "mode":"isa"});
    let advanced = post(step.clone());
    assert_eq!(advanced["steps"], 1);
    assert!(post(step)["error"].is_string());
    assert!(post(json!({"action":"verify", "id":id, "revision":revision}))["error"].is_string());
    let result =
        post(json!({"action":"step", "id":id, "revision":advanced["revision"], "mode":"run"}));
    assert_eq!(result["results"], json!(["3"]));
}

/// Rejects stale edits and inspections, and checks that valid edits preserve the pause but block verification until reset.
#[test]
fn live_edits_are_revision_checked_and_reset_restores_verification() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let image = post(json!({"action":"compile", "language":"wat", "source":
        "(module (memory 1) (data (i32.const 300) \"\\02\") (global (mut i32) (i32.const 3))
         (func (export \"run\") (param i32) (result i32)
           local.get 0 global.get 0 i32.add i32.const 300 i32.load8_u i32.add))",
        "args":["1"]}));
    let id = &image["id"];
    let initial = &image["state"];
    assert!(initial["revision"].is_string(), "{image}");
    assert_eq!(initial["edited"], false);
    assert_eq!(initial["memorySizes"], json!([65536]));
    assert_eq!(initial["globalCount"], 1);
    let step =
        |mode, pc: &Value| post(json!({"action":"step", "id":id,"mode":mode,"breakpoints":[pc]}));
    let edit = |s: &Value, target, index: Value, offset: Value, value| {
        post(
            json!({"action":"edit","id":id,"revision":s["revision"],"target":target,"index":index,"offset":offset,"value":value}),
        )
    };
    let inspect = |s: &Value, target, index, offset| {
        post(
            json!({"action":"inspect","id":id,"revision":s["revision"],"target":target,"index":index,"offset":offset}),
        )
    };
    let verify = || post(json!({"action":"verify","id":id}));
    let paused = step("run", &initial["pc"]);
    assert_ne!(paused["revision"], initial["revision"]);
    assert_eq!(paused["stop"], "breakpoint");
    assert_eq!(paused["steps"], 0);
    assert!(edit(initial, "stack", json!(0), json!(0), "50")["error"].is_string());
    assert!(inspect(initial, "stack", 0, 0)["error"].is_string());
    for (target, index, offset, value) in [
        ("stack", json!(-1), json!(0), "3"),
        ("global", json!(0), json!(1), "3"),
        ("global", json!(0), json!(0), "18446744073709551616"),
        ("memory", json!(0), json!(65535), "AA BB"),
        ("memory", json!(0), json!(18446744073709551615u64), "FF"),
        ("memory", json!(0), json!(300), "AB X1"),
        ("register", json!(0), json!(0), "0"),
    ] {
        assert!(edit(&paused, target, index, offset, value)["error"].is_string());
    }
    assert_eq!(
        inspect(&paused, "stack", 0, 0)["values"],
        json!(["0x0000000000000001"])
    );
    assert_eq!(
        inspect(&paused, "global", 0, 0)["values"],
        json!(["0x0000000000000003"])
    );
    assert_eq!(
        inspect(&paused, "memory", 0, 65535)["values"],
        json!(["00"])
    );
    let page = inspect(&paused, "memory", 0, 300);
    assert_eq!(page["values"].as_array().unwrap().len(), 256);
    assert_eq!(page["values"][0], "02");
    let stack = edit(&paused, "stack", json!(0), json!(0), "-1");
    assert_eq!(stack["stack"], json!(["0xFFFFFFFFFFFFFFFF"]));
    let same_stack = edit(&stack, "stack", json!(0), json!(0), "0xffffffffffffffff");
    assert_eq!(stack["stack"], same_stack["stack"]);
    assert_ne!(stack["revision"], same_stack["revision"]);
    let global = edit(&same_stack, "global", json!(0), json!(0), "0xA");
    assert_eq!(global["globals"], json!(["0x000000000000000A"]));
    let memory = edit(&global, "memory", json!(0), json!(300), "32 A0ff");
    assert_eq!(memory["edited"], true);
    for key in ["pc", "steps", "stop", "sp", "fp", "csp"] {
        assert_eq!(memory[key], paused[key], "{key}");
    }
    assert_ne!(memory["revision"], global["revision"]);
    assert_eq!(
        &inspect(&memory, "memory", 0, 300)["values"]
            .as_array()
            .unwrap()[..3],
        json!(["32", "A0", "FF"]).as_array().unwrap()
    );
    assert!(verify()["error"].is_string());
    let done = step("run", &paused["pc"]);
    assert_eq!(done["results"], json!(["59"]));
    assert_eq!(done["edited"], true);
    assert!(edit(&done, "memory", json!(0), json!(300), "00")["error"].is_string());
    assert_eq!(inspect(&done, "memory", 0, 300)["values"][0], "32");
    let same = step("run", &paused["pc"]);
    assert_eq!(same["steps"], done["steps"]);
    assert_ne!(same["revision"], done["revision"]);
    let reset = step("reset", &paused["pc"]);
    let reset_again = step("reset", &paused["pc"]);
    assert_eq!(reset["edited"], false);
    assert_ne!(reset["revision"], reset_again["revision"]);
    assert_eq!(inspect(&reset_again, "memory", 0, 300)["values"][0], "02");
    assert_eq!(
        step("run", &json!(18446744073709551615u64))["results"],
        json!(["6"])
    );
    let verified = verify();
    assert_eq!(verified["status"], "match", "{verified}");
}
/// A posted reply is not yet accepted. Replaying that boundary must restore the original loan.
#[cfg(target_os = "macos")]
#[test]
fn ipc_keeps_the_clients_result_separate_from_the_service_return() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    let boot =
        post(json!({"action":"boot","scenario":"ipc","ipc":{"mode":"stale","left":12,"right":5}}));
    let step = |s: &Value, mode: &str, target: Option<u64>| {
        post(
            json!({"action":"bootstep","id":boot["id"],"revision":s["revision"],"mode":mode,"target":target}),
        )
    };
    let end = step(&boot["state"], "run", None);
    assert_eq!(end["stop"], "idle", "{} {}", boot["error"], end["error"]);
    let view = &end["ipc"];
    assert_eq!(view["accepted"], json!([60, 65]));
    assert_eq!(view["stale"], 1);
    assert!(view["early"].as_u64().unwrap() > 0);
    assert_eq!(view["revoked"], 4);
    assert_eq!(view["requestAccess"], false);
    assert_eq!(view["replyAccess"], false);
    assert_eq!(end["contexts"][1]["result"], "65");
    assert_eq!(end["contexts"][2]["result"], "2");
    let events = end["events"].as_array().unwrap();
    let stale = events
        .iter()
        .filter(|e| e["kind"] == "reply")
        .nth(1)
        .unwrap();
    let pause = step(&end, "seek", stale["boundary"].as_u64());
    assert_eq!(pause["ipc"]["request"], 2);
    assert_eq!(pause["ipc"]["replyId"], 1);
    assert_eq!(pause["ipc"]["reply"], 60);
    assert_eq!(pause["ipc"]["accepted"], json!([60]));
    assert_eq!(pause["ipc"]["replyAccess"], true);
    assert_eq!(pause["ipc"]["replyMapped"], true);
    assert_eq!(pause["ipc"]["requestMapped"], true);
    assert_eq!(view["requestMapped"], false);
    assert_eq!(view["replyMapped"], false);
    assert_eq!(pause["active"], "b");
    assert!(step(&end, "reset", None)["error"].is_string());
    assert!(post(json!({"action":"bootload","source":"pub fn run() -> u32 { 8 }","id":boot["id"],"revision":pause["revision"]}))["error"].is_string());
    let again = step(&pause, "run", None);
    assert_eq!(again["events"], end["events"]);
    assert_eq!(again["ipc"], end["ipc"]);
}
/// Stop on the semantic exchange, without stepping through timer maintenance every time.
#[cfg(target_os = "macos")]
#[test]
fn ipc_message_step_stops_at_publication_rejection_and_consumption() {
    let (_server, url) = start_server();
    let boot = post_api(
        &url,
        json!({"action":"boot","scenario":"ipc","ipc":{"mode":"stale"}}),
        &url,
    );
    let mut state = boot["state"].clone();
    for kind in [
        "request", "early", "reply", "accept", "request", "reply", "stale", "reply", "accept",
        "idle",
    ] {
        state = post_api(
            &url,
            json!({"action":"bootstep","mode":"message","id":boot["id"],"revision":state["revision"]}),
            &url,
        );
        assert_eq!(
            state["events"]
                .as_array()
                .and_then(|events| events.last())
                .map(|event| &event["kind"]),
            Some(&json!(kind)),
            "{}",
            state["error"]
        );
    }
}
/// Cancellation and service loss have different causes; neither delivers a second product.
#[cfg(target_os = "macos")]
#[test]
fn ipc_cancellation_and_service_loss_are_explicit_terminal_outcomes() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    for (mode, status, cause) in [
        ("revoke", "Cancelled", "0x24"),
        ("failure", "Timed out", "0x2 "),
    ] {
        let boot = post(json!({"action":"boot","scenario":"ipc","ipc":{"mode":mode}}));
        let end = post(
            json!({"action":"bootstep","id":boot["id"],"revision":boot["state"]["revision"],"mode":"run"}),
        );
        assert_eq!(end["stop"], "idle");
        let ipc = &end["ipc"];
        assert_eq!(ipc["accepted"], json!([42]));
        assert!(ipc["reply"].is_null());
        assert_eq!(ipc["status"], status);
        assert_eq!(
            ipc["fault"],
            if mode == "revoke" {
                "Late reply store blocked"
            } else {
                "Service trapped"
            }
        );
        assert_eq!(ipc["revoked"], 4);
        assert_eq!(ipc["requestAccess"], false);
        assert_eq!(ipc["replyAccess"], false);
        let events = end["events"].as_array().unwrap();
        let fault = events
            .iter()
            .position(|e| {
                e["kind"] == "fault"
                    && e["context"] == "b"
                    && e["text"].as_str().unwrap().contains(cause)
            })
            .unwrap();
        let last_revoke = events.iter().rposition(|e| e["kind"] == "revoke").unwrap();
        assert_eq!(last_revoke < fault, mode == "revoke");
        let a = &end["contexts"][1];
        assert_eq!(a["outcome"], status);
        assert_eq!(a["retired"], true);
        assert_eq!(end["contexts"][2]["faulted"], true);
        assert_eq!(end["contexts"][2]["retired"], true);
        assert!(events.iter().all(|e| e["kind"] != "refused"));
    }
}
/// A zero product is a valid reply, and neither an invalid setting nor a stale request replaces it.
#[cfg(target_os = "macos")]
#[test]
fn ipc_wraps_operands_and_distinguishes_zero_from_no_reply() {
    let (_server, url) = start_server();
    let post = |msg| post_api(&url, msg, &url);
    for (x, y, mode) in [
        (0u32, 0u32, "stale"),
        (u32::MAX, u32::MAX, "normal"),
        (1 << 31, 9, "stale"),
    ] {
        let boot =
            post(json!({"action":"boot","scenario":"ipc","ipc":{"mode":mode,"left":x,"right":y}}));
        for invalid in [
            json!({"left":-1}),
            json!({"mode":"untrusted"}),
            json!({"right":4294967296u64}),
            json!({"recipient":1}),
        ] {
            assert!(
                post(json!({"action":"boot","scenario":"ipc","ipc":invalid}))["error"].is_string()
            );
        }
        let end = post(
            json!({"action":"bootstep","id":boot["id"],"revision":boot["state"]["revision"],"mode":"run"}),
        );
        assert_eq!(
            end["ipc"]["accepted"],
            json!([x.wrapping_mul(y), x.wrapping_add(1).wrapping_mul(y)])
        );
        assert_eq!(end["ipc"]["stale"], u32::from(mode == "stale"));
        assert_eq!(end["stop"], "idle");
    }
}
