//! Linux lab: replay already encoded bytes, excluding input reads from stage timers.
#[cfg(target_os = "linux")]
#[path = "support/persistence.rs"]
mod lab;
#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        env, fs,
        path::{Path, PathBuf},
    };
    let args: Vec<_> = env::args().skip(1).collect();
    if let [op, dir] = args.as_slice()
        && op == "recover"
    {
        return lab::recover(&PathBuf::from(dir).canonicalize()?);
    }
    let [source, out, mode, batch, count] = args.as_slice() else {
        return Err("SOURCE NEW_DIR blob|files|pipeline BATCH COUNT".into());
    };
    lab::persist(Path::new(out), mode, batch.parse()?, count.parse()?, |id| {
        Ok(fs::read(Path::new(source).join(format!("{id:04}.jpg")))?)
    })
}
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("requires Linux renameat2");
    std::process::exit(1)
}
