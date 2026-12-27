use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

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

fn post_api(url: &str, msg: Value, origin: &str) -> Value {
    let addr = url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body = msg.to_string();
    write!(stream,"POST /api HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nContent-Length: {}\r\nX-C1: 1\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    serde_json::from_str::<Value>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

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
