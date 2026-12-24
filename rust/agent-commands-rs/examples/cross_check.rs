//! Answers the requests of a JSON file (`[{method, target, headers, body}]`) in one run, for
//! `record/cross-check.ts`: boots on $HOME like the server does, then prints one JSON array
//! with `null` for a request the original has to answer.
use db_rs::paths::ProcessEnv;
use serde_json::{Value, json};

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let requests: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let first_run = agent_rs::boot::boot(&ProcessEnv).expect("the boot is handed back");
    let ctx = agent_rs::Ctx {
        token: "ht-replay-token",
        port: 7474,
        version: &args[2],
        first_run,
        state: &Default::default(),
        env: &ProcessEnv,
    };
    let answers: Vec<Value> = requests
        .iter()
        .map(|r| {
            let request = agent_rs::Request {
                method: text(&r["method"]),
                target: text(&r["target"]),
                headers: r["headers"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), text(v)))
                    .collect(),
                body: text(&r["body"]).into_bytes(),
            };
            let answer = agent_commands_rs::handle(&request, &ctx);
            // The server runs an accepted switch once it has answered.
            if request.target == "/v1/switch" && answer.as_ref().is_some_and(|a| a.status == 202) {
                agent_rs::switch::run_pending(&ctx);
            }
            answer.map_or(Value::Null, |response| {
                json!({
                    "status": response.status,
                    "body": String::from_utf8_lossy(&response.body),
                })
            })
        })
        .collect();
    println!("{}", Value::Array(answers));
}
