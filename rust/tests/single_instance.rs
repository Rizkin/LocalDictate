//! Launches the real tray app twice and checks that only one instance runs.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ALREADY_RUNNING: i32 = 3;

fn launch(name: &str, cfg: &std::path::Path, smoke_ms: u64) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_localdictate-tray"))
        .args(["--config", cfg.to_str().unwrap(), "--run", "--smoke-exit-ms"])
        .arg(smoke_ms.to_string())
        .env("LOCALDICTATE_INSTANCE_NAME", name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn localdictate-tray")
}

fn wait_with_timeout(child: &mut std::process::Child, timeout: Duration) -> Option<i32> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

#[test]
fn second_launch_is_refused_while_first_runs() {
    let name = format!("LocalDictateIT.{}", std::process::id());
    let dir = std::env::temp_dir().join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("config.json");

    let mut first = launch(&name, &cfg, 15_000);
    std::thread::sleep(Duration::from_secs(3));
    assert!(first.try_wait().unwrap().is_none(), "first instance should still be running");

    let mut second = launch(&name, &cfg, 15_000);
    let code = wait_with_timeout(&mut second, Duration::from_secs(5));
    assert_eq!(code, Some(ALREADY_RUNNING), "second instance must exit immediately");
    assert!(first.try_wait().unwrap().is_none(), "first instance must survive the second launch");

    let _ = first.kill();
    let _ = first.wait();

    // Once the first is gone, a new launch is allowed again.
    let mut third = launch(&name, &cfg, 1_500);
    let code = wait_with_timeout(&mut third, Duration::from_secs(20));
    let _ = third.kill();
    assert_eq!(code, Some(0), "launch after exit must start normally");

    let _ = std::fs::remove_dir_all(&dir);
}
