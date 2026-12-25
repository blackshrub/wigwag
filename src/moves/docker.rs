//! Finds another gateway that runs in Docker, so nobody has to know where its volume is.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

/// A container with a gateway we can read.
#[derive(Debug)]
pub struct Container {
    pub name: String,
    pub running: bool,
    /// Where its data is on this machine.
    pub folder: PathBuf,
    pub env: HashMap<String, String>,
}

/// Asks Docker. Empty when there is no Docker or this user may not ask.
pub fn containers() -> Vec<Container> {
    let list = ask("/containers/json?all=1").unwrap_or_default();
    let ids = list.as_array().into_iter().flatten().filter_map(|c| c["Id"].as_str());
    ids.filter_map(|id| container(&ask(&format!("/containers/{id}/json"))?)).collect()
}

fn container(about: &Value) -> Option<Container> {
    let mounts = about["Mounts"].as_array()?;
    // By what it keeps and not by the name of the image, because many people build their own.
    let folder = mounts.iter().filter_map(|m| m["Source"].as_str()).map(PathBuf::from);
    let folder = folder.into_iter().find(|f| !super::gowa::files(f).is_empty())?;
    let lines = about["Config"]["Env"].as_array().into_iter().flatten().filter_map(Value::as_str);
    Some(Container {
        name: about["Name"].as_str()?.trim_start_matches('/').into(),
        running: about["State"]["Running"].as_bool().unwrap_or_default(),
        folder,
        env: super::gowa::pairs(lines),
    })
}

#[cfg(unix)]
fn ask(path: &str) -> Option<Value> {
    use std::io::{Read, Write};
    let socket = std::env::var("DOCKER_HOST").ok();
    let socket = socket.as_deref().and_then(|h| h.strip_prefix("unix://")).unwrap_or("/var/run/docker.sock");
    let mut docker = std::os::unix::net::UnixStream::connect(socket).ok()?;
    let wait = Some(std::time::Duration::from_secs(5));
    docker.set_read_timeout(wait).ok()?;
    // The old version of HTTP, because Docker then sends the answer in one piece and closes.
    docker.write_all(format!("GET {path} HTTP/1.0\r\n\r\n").as_bytes()).ok()?;
    let mut answer = Vec::new();
    docker.read_to_end(&mut answer).ok()?;
    let start = answer.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    serde_json::from_slice(&answer[start..]).ok()
}

#[cfg(not(unix))]
fn ask(_path: &str) -> Option<Value> {
    None
}
