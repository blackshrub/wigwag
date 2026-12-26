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
    let host = std::env::var("DOCKER_HOST").ok();
    at(host.as_deref().and_then(|h| h.strip_prefix("unix://")).unwrap_or("/var/run/docker.sock"))
}

fn at(socket: &str) -> Vec<Container> {
    let list = ask(socket, "/containers/json?all=1").unwrap_or_default();
    let ids = list.as_array().into_iter().flatten().filter_map(|c| c["Id"].as_str());
    ids.filter_map(|id| container(&ask(socket, &format!("/containers/{id}/json"))?)).collect()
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
fn ask(socket: &str, path: &str) -> Option<Value> {
    use std::io::{Read, Write};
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
fn ask(_socket: &str, _path: &str) -> Option<Value> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::Path;

    use serde_json::json;

    use super::*;

    /// Asks a Docker made for one test: each path with the whole answer it gives. It hangs up on any other path.
    fn asked(dir: &Path, answers: Vec<(&'static str, String)>) -> Vec<Container> {
        let socket = dir.join("docker.sock");
        let docker = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            for call in docker.incoming() {
                let mut call = BufReader::new(call.unwrap());
                let mut line = String::new();
                while call.read_line(&mut line).unwrap() > 2 {}
                let path = line.split(' ').nth(1).unwrap();
                let answer = answers.iter().find(|a| a.0 == path).map_or("", |a| &a.1);
                call.get_mut().write_all(answer.as_bytes()).unwrap();
            }
        });
        at(socket.to_str().unwrap())
    }

    fn ok(body: &Value) -> String {
        format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}")
    }

    const LIST: &str = "/containers/json?all=1";

    #[test]
    fn a_container_is_found_by_what_it_keeps() {
        let dir = tempfile::tempdir().unwrap();
        let volume = dir.path().join("volume");
        std::fs::create_dir_all(volume.join("storages")).unwrap();
        std::fs::write(volume.join("storages/whatsapp.db"), "").unwrap();
        let about = |name: &str, mounts: Value| {
            let env = json!(["APP_PORT=3000", "APP_BASIC_AUTH=made:up=1", "ALONE"]);
            ok(&json!({"Name": name, "State": {"Running": true}, "Config": {"Env": env}, "Mounts": mounts}))
        };
        let other = dir.path().join("nothing here");
        let answers = vec![
            (LIST, ok(&json!([{"Id": "web"}, {"Id": "gone"}, {"Id": "bare"}, {"Id": "old"}, {"No": "id"}]))),
            ("/containers/web/json", about("/web", json!([{"Source": other}]))),
            ("/containers/bare/json", ok(&json!({"Name": "/bare"}))),
            ("/containers/old/json", about("/my-whatsapp", json!([{"Source": other}, {"Source": volume}]))),
        ];
        let found = asked(dir.path(), answers);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].name.as_str(), found[0].running, &found[0].folder), ("my-whatsapp", true, &volume));
        assert_eq!(found[0].env["APP_BASIC_AUTH"], "made:up=1");
    }

    #[test]
    fn no_answer_worth_reading_is_no_container() {
        let refused = "HTTP/1.0 403 Forbidden\r\n\r\n{\"message\": \"you may not ask\"}";
        let half = "HTTP/1.0 200 OK\r\nContent-Length: 90\r\n\r\n[{\"Id\": \"ol";
        for answer in [&ok(&json!([])), refused, half, "HTTP/1.0 200 OK\r\n\r\n", "HTTP/1.0 200 OK", "hello", ""] {
            let dir = tempfile::tempdir().unwrap();
            let found = asked(dir.path(), vec![(LIST, answer.into())]);
            assert!(found.is_empty(), "{answer:?} gave {found:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(at(dir.path().join("docker.sock").to_str().unwrap()).is_empty(), "nobody listens");
    }
}
