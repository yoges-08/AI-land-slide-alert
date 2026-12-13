use anyhow::Context;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn resolve_workspace_root() -> anyhow::Result<PathBuf> {
    let cwd = std::env::current_dir().context("resolve current working directory")?;
    if cwd.join("landsafe-rs").is_dir() && cwd.join("frontend").is_dir() {
        return Ok(cwd);
    }
    if cwd.file_name().and_then(|s| s.to_str()) == Some("landsafe-rs") {
        if let Some(parent) = cwd.parent() {
            if parent.join("frontend").is_dir() {
                return Ok(parent.to_path_buf());
            }
        }
    }
    anyhow::bail!(
        "Could not locate workspace root containing both `landsafe-rs/` and `frontend/` from `{}`",
        cwd.display()
    )
}

fn spawn_backend(root: &Path) -> anyhow::Result<Child> {
    let rs_dir = root.join("landsafe-rs");
    let exe_name = if cfg!(windows) {
        "landsafe-rs.exe"
    } else {
        "landsafe-rs"
    };
    let release_bin = rs_dir.join("target").join("release").join(exe_name);

    let mut cmd = if release_bin.is_file() {
        println!(
            "[1/2] Starting Rust Backend ({}) ...",
            release_bin.display()
        );
        Command::new(&release_bin)
    } else {
        println!("[1/2] Starting Rust Backend via cargo run --release ...");
        let mut c = Command::new("cargo");
        c.args(["run", "--release", "--bin", "landsafe-rs"]);
        c
    };

    cmd.current_dir(&rs_dir)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .context("failed to start Rust backend process")
}

fn spawn_frontend(root: &Path) -> anyhow::Result<Child> {
    let fe_dir = root.join("frontend");
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    println!("[2/2] Starting Vite React Frontend on http://localhost:5173 ...");
    Command::new(npm)
        .args(["run", "dev"])
        .current_dir(&fe_dir)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .context("failed to start Vite frontend process")
}

fn stop_child(label: &str, child: &mut Child) {
    match child.try_wait() {
        Ok(Some(_)) => {}
        Ok(None) | Err(_) => {
            if let Err(err) = child.kill() {
                eprintln!("Warning: could not terminate {label}: {err}");
            }
            let _ = child.wait();
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    println!("{}", "=".repeat(70));
    println!("   LANDSAFE-NER: Landslide & Multi-Hazard Risk Monitoring System");
    println!("   Rust Backend (Axum/Tokio) + Vite React Frontend");
    println!("{}", "=".repeat(70));
    println!("DISCLAIMER: LANDSAFE-NER is an academic prototype for demonstration");
    println!("purposes only. Not an official government disaster warning system.\n");

    let root = resolve_workspace_root()?;
    let mut backend = spawn_backend(&root)?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut frontend = match spawn_frontend(&root) {
        Ok(child) => child,
        Err(err) => {
            stop_child("backend", &mut backend);
            return Err(err);
        }
    };

    println!("\n[OK] System running!");
    println!("   * Frontend Dashboard: http://localhost:5173");
    println!("   * Backend API Health: http://127.0.0.1:8000/health");
    println!("\nPress Ctrl+C to stop both services...\n");

    tokio::select! {
        res = tokio::signal::ctrl_c() => {
            if let Err(err) = res {
                eprintln!("Signal listener error: {err}");
            }
            println!("\nStopping services...");
        }
        _ = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if matches!(backend.try_wait(), Ok(Some(_))) || matches!(frontend.try_wait(), Ok(Some(_))) {
                    break;
                }
            }
        } => {
            eprintln!("\nOne of the child services exited; shutting down remaining processes...");
        }
    }

    stop_child("backend", &mut backend);
    stop_child("frontend", &mut frontend);
    println!("Done. All services stopped.");
    Ok(())
}
