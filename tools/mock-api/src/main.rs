//! Runs the mock API for manual testing:
//!
//! ```text
//! cargo run -p mock-api -- [--port 8000] [--reply " text"] [--delay-ms 0]
//!     [--output-limit] [--error-status 500]
//! ```
//!
//! Enter the printed URL as the base URL in the settings; no API key is needed.

use mock_api::{MockApi, Reply, Scenario};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let mut port = 0u16;
    let mut text = " world".to_owned();
    let mut delay = 0u64;
    let mut output_limit = false;
    let mut error_status = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .unwrap_or_else(|| usage(&format!("{arg} needs a value")))
        };
        match arg.as_str() {
            "--port" => port = value().parse().unwrap_or_else(|_| usage("bad --port")),
            "--reply" => text = value(),
            "--delay-ms" => delay = value().parse().unwrap_or_else(|_| usage("bad --delay-ms")),
            "--output-limit" => output_limit = true,
            "--error-status" => {
                error_status = Some(
                    value()
                        .parse()
                        .unwrap_or_else(|_| usage("bad --error-status")),
                )
            }
            other => usage(&format!("unknown argument {other}")),
        }
    }
    let reply = match (error_status, output_limit) {
        (Some(status), _) => Reply::Error {
            status,
            message: "mock error".into(),
        },
        (None, true) => Reply::OutputLimit(text),
        (None, false) => Reply::Text(text),
    };
    let api = MockApi::bind(
        &format!("127.0.0.1:{port}"),
        Scenario {
            reply,
            delay: Duration::from_millis(delay),
        },
    )
    .await
    .unwrap_or_else(|error| usage(&error.to_string()));
    println!("{}", api.base_url);
    let _ = tokio::signal::ctrl_c().await;
}

fn usage(message: &str) -> ! {
    eprintln!("{message}\nusage: mock-api [--port N] [--reply TEXT] [--delay-ms N] [--output-limit] [--error-status N]");
    std::process::exit(2)
}
