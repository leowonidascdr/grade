use crate::{engine, rpc};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

fn parse_session_dir<I>(mut args: I) -> Result<(PathBuf, bool), String>
where
    I: Iterator<Item = String>,
{
    let mut economic = false;
    let _program = args.next();
    let mut session_dir: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--economic" => economic = true,
            "--session-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --session-dir".to_string())?;
                session_dir = Some(PathBuf::from(value));
            }
            other => {
                return Err(format!("unrecognized argument: {other}"));
            }
        }
    }

    let dir =
        session_dir.ok_or_else(|| "required argument --session-dir not provided".to_string())?;
    let meta = fs::metadata(&dir).map_err(|e| format!("unable to access --session-dir: {e}"))?;
    if !meta.is_dir() {
        return Err("--session-dir must point to an existing directory".to_string());
    }
    fs::canonicalize(&dir)
        .map(|p| (p, economic))
        .map_err(|e| format!("unable to canonicalize --session-dir: {e}"))
}

pub fn run() -> ExitCode {
    let (session_dir, economic) = match parse_session_dir(env::args()) {
        Ok(dir) => dir,
        Err(msg) => {
            eprintln!("grade-connector-tracedraw: {msg}");
            return ExitCode::FAILURE;
        }
    };

    engine::init_engine();

    if let Err(msg) = rpc::run_stdio_loop(session_dir, economic) {
        eprintln!("grade-connector-tracedraw: {msg}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
