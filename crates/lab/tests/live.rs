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
        let caller = step(out);
        assert_eq!(caller["depth"], 0);
        assert_eq!(caller["stop"], "step");
        step("reset");
        assert_eq!(step(over), caller);
        assert_eq!(step("run")["results"][0], "5");
    }
}
