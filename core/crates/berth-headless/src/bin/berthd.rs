//! `berthd`: owns the PTYs and the screen, so terminals survive the app.
//!
//! ```text
//! berthd --socket <runtime>/berthd.sock --mode local
//! ```
//!
//! The shell attaches over the socket; see docs/16-durability.md.

use std::env;
use std::path::PathBuf;
use std::process;

use berth_headless::daemon::{self, Options};
use berth_server::SocketMode;

fn main() {
    if let Err(error) = run() {
        eprintln!("berthd: {error}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut socket = berth_core::paths::daemon_socket_path();
    let mut mode = SocketMode::Local;
    let mut token = None;
    let mut scrollback = berth_headless::DEFAULT_SCROLLBACK;
    let mut graphics = true;
    let mut backend = berth_headless::engine::Backend::Builtin;
    let mut save_screens = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = PathBuf::from(args.next().ok_or("--socket needs a path")?),
            "--backend" => {
                backend = berth_headless::attach::backend_from_name(Some(
                    args.next().ok_or("--backend needs a name")?.as_str(),
                ));
            }
            "--mode" => {
                mode = match args
                    .next()
                    .ok_or("--mode needs off|local|trusted")?
                    .as_str()
                {
                    "off" => SocketMode::Off,
                    "trusted" => SocketMode::Trusted,
                    "local" => SocketMode::Local,
                    other => return Err(format!("unknown mode {other}").into()),
                }
            }
            "--token" => token = args.next(),
            "--scrollback" => {
                scrollback = args
                    .next()
                    .ok_or("--scrollback needs a line count")?
                    .parse()?
            }
            "--no-graphics" => graphics = false,
            "--save-screens" => save_screens = true,
            "--help" | "-h" => {
                println!("berthd [--socket PATH] [--mode off|local|trusted] [--token T]");
                println!(
                    "       [--scrollback N] [--backend NAME] [--no-graphics] [--save-screens]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }

    if mode == SocketMode::Off {
        return Err("off disables the only channel the daemon serves".into());
    }
    if mode == SocketMode::Local && token.is_none() {
        token = Some(berth_server::auth::load_or_create_token(
            &berth_core::paths::token_path(),
        )?);
    }

    println!("berthd {}", env!("CARGO_PKG_VERSION"));
    daemon::run(Options {
        socket,
        mode,
        token,
        scrollback,
        graphics,
        backend,
        save_screens,
    })?;
    Ok(())
}
