//! Finds another gateway that runs in Docker, so nobody has to know where its volume is.

use std::path::PathBuf;

use serde_json::Value;

use super::postgres::Address;
use super::{Place, files, is_gateway, pairs, servers};

/// Asks Docker for the gateways we can read. Empty when there is no Docker or this user may not ask.
pub fn containers() -> Vec<Place> {
    let host = std::env::var("DOCKER_HOST").ok();
    at(host.as_deref().and_then(|h| h.strip_prefix("unix://")).unwrap_or("/var/run/docker.sock"))
}

fn at(socket: &str) -> Vec<Place> {
    let list = ask(socket, "/containers/json?all=1").unwrap_or_default();
    let ids = list.as_array().into_iter().flatten().filter_map(|c| c["Id"].as_str());
    let all: Vec<Value> = ids.filter_map(|id| ask(socket, &format!("/containers/{id}/json"))).collect();
    all.iter().filter_map(|about| container(about, &all)).collect()
}

fn container(about: &Value, all: &[Value]) -> Option<Place> {
    let mounts = about["Mounts"].as_array()?;
    let env = pairs(about["Config"]["Env"].as_array().into_iter().flatten().filter_map(Value::as_str));
    // By what it keeps and not by the name of the image, because many people build their own.
    let mut folders = mounts.iter().filter_map(|m| m["Source"].as_str()).map(PathBuf::from);
    let folder = folders.find(|f| !files(f).is_empty());
    let named = if folder.is_some() || is_gateway(&env) { servers(&env).unwrap_or_default() } else { Vec::new() };
    if folder.is_none() && named.is_empty() {
        return None;
    }
    let servers = named.into_iter().map(|(address, _)| reach(address, about, all)).collect();
    let running = about["State"]["Running"].as_bool().unwrap_or_default();
    let name = about["Name"].as_str()?.trim_start_matches('/').to_owned();
    Some(Place { folder, servers, env, container: Some((name, running)) })
}

/// The same server from outside Docker, where the names of containers mean nothing.
fn reach(mut address: Address, from: &Value, all: &[Value]) -> Address {
    if address.host == "host.docker.internal" {
        address.host = "127.0.0.1".into();
    }
    let networks = |about: &Value| about["NetworkSettings"]["Networks"].as_object().cloned().unwrap_or_default();
    let ours = networks(from);
    for other in all {
        let shared = networks(other).into_iter().find(|(name, there)| {
            let aliases = ["Aliases", "DNSNames"].map(|list| there[list].as_array().cloned().unwrap_or_default());
            let own = other["Name"].as_str().unwrap_or_default().trim_start_matches('/');
            ours.contains_key(name) && (own == address.host || aliases.concat().iter().any(|a| *a == address.host))
        });
        let Some((_, there)) = shared else { continue };
        // A port it opened on this machine works everywhere. Its own address works only on Linux.
        let open = &other["NetworkSettings"]["Ports"][format!("{}/tcp", address.port)][0];
        let port = open["HostPort"].as_str().and_then(|p| p.parse().ok());
        let own = there["IPAddress"].as_str().filter(|ip| !ip.is_empty());
        if let Some(port) = port {
            (address.host, address.port) = ("127.0.0.1".into(), port);
        } else if let Some(own) = own {
            address.host = own.into();
        }
        break;
    }
    address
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
    fn asked(dir: &Path, answers: Vec<(&'static str, String)>) -> Vec<Place> {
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
        assert_eq!(found[0].container, Some(("my-whatsapp".into(), true)));
        assert_eq!(found[0].folder.as_deref(), Some(&*volume));
        assert_eq!(found[0].env["APP_BASIC_AUTH"], "made:up=1");
    }

    #[test]
    fn a_database_in_another_container_is_reached() {
        let dir = tempfile::tempdir().unwrap();
        let about = |name: &str, env: Value, network: &str, there: Value, ports: Value| {
            let settings = json!({"Ports": ports, "Networks": {network: there}});
            ok(&json!({"Name": name, "State": {"Running": false}, "Config": {"Env": env}, "Mounts": [],
                "NetworkSettings": settings}))
        };
        let env = |uri: &str, mark: &str| json!([format!("DB_URI={uri}"), format!("{mark}=1")]);
        let own = json!({"Aliases": ["gateway"], "IPAddress": ""});
        let base = |ip: &str| json!({"Aliases": ["db"], "IPAddress": ip});
        let uri = "postgres://a:b@db:5432/x";
        let open = json!({"5432/tcp": [{"HostIp": "127.0.0.1", "HostPort": "6543"}]});
        let answers = vec![
            (LIST, ok(&json!([{"Id": "one"}, {"Id": "two"}, {"Id": "web"}, {"Id": "db1"}, {"Id": "db2"}]))),
            ("/containers/one/json", about("/one", env(uri, "WHATSAPP_WEBHOOK"), "first", own.clone(), json!({}))),
            ("/containers/two/json", about("/two", env(uri, "WHATSAPP_WEBHOOK"), "second", own.clone(), json!({}))),
            // Any program can have a DB_URI.
            ("/containers/web/json", about("/web", env(uri, "SHOP"), "first", own, json!({}))),
            ("/containers/db1/json", about("/db1", json!([]), "first", base("172.18.0.9"), json!({"5432/tcp": null}))),
            ("/containers/db2/json", about("/db2", json!([]), "second", base("172.19.0.9"), open)),
        ];
        let found = asked(dir.path(), answers);
        let at: Vec<_> = found.iter().map(|place| (place.servers[0].host.as_str(), place.servers[0].port)).collect();
        assert_eq!(at, [("172.18.0.9", 5432), ("127.0.0.1", 6543)], "{found:?}");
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
