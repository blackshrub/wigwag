//! The same TLS 1.3 work with each crypto provider, in memory, on one thread. Only the client side is timed, because
//! the gateway is always the client.

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::crypto::CryptoProvider;
use rustls::pki_types::{PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};

struct Pair {
    client: ClientConnection,
    server: ServerConnection,
}

/// One full handshake and the time the client worked for it.
fn shake(client: &Arc<ClientConfig>, server: &Arc<ServerConfig>) -> (Pair, Duration) {
    let mut spent = Duration::ZERO;
    let start = Instant::now();
    let mut c = ClientConnection::new(client.clone(), ServerName::try_from("localhost").unwrap()).unwrap();
    spent += start.elapsed();
    let mut s = ServerConnection::new(server.clone()).unwrap();
    while c.is_handshaking() || s.is_handshaking() {
        let mut wire = Vec::new();
        let start = Instant::now();
        while c.wants_write() {
            c.write_tls(&mut wire).unwrap();
        }
        spent += start.elapsed();
        s.read_tls(&mut &wire[..]).unwrap();
        s.process_new_packets().unwrap();
        wire.clear();
        while s.wants_write() {
            s.write_tls(&mut wire).unwrap();
        }
        let start = Instant::now();
        let mut rest = &wire[..];
        while !rest.is_empty() {
            c.read_tls(&mut rest).unwrap();
            c.process_new_packets().unwrap();
        }
        spent += start.elapsed();
    }
    (Pair { client: c, server: s }, spent)
}

/// Client time to encrypt and send `total` bytes in pieces of `size`.
fn upload(pair: &mut Pair, size: usize, total: usize) -> f64 {
    let piece = vec![7u8; size];
    let (mut spent, mut wire, mut got) = (Duration::ZERO, Vec::with_capacity(size * 2), vec![0u8; size]);
    for _ in 0..total / size {
        wire.clear();
        let start = Instant::now();
        pair.client.writer().write_all(&piece).unwrap();
        while pair.client.wants_write() {
            pair.client.write_tls(&mut wire).unwrap();
        }
        spent += start.elapsed();
        let mut rest = &wire[..];
        while !rest.is_empty() {
            pair.server.read_tls(&mut rest).unwrap();
            pair.server.process_new_packets().unwrap();
        }
        pair.server.reader().read_exact(&mut got).unwrap();
    }
    total as f64 / 1e6 / spent.as_secs_f64()
}

fn main() {
    let made = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let cert = made.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
    let providers: [(&str, CryptoProvider); 3] = [
        ("ring", rustls::crypto::ring::default_provider()),
        ("aws-lc-rs", rustls::crypto::aws_lc_rs::default_provider()),
        ("graviola", rustls_graviola::default_provider()),
    ];
    for round in 1..=3 {
        for (name, provider) in &providers {
            let provider = Arc::new(provider.clone());
            let mut roots = RootCertStore::empty();
            roots.add(cert.clone()).unwrap();
            let mut client = ClientConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
            client.resumption = rustls::client::Resumption::disabled();
            let server = ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.clone()], key.clone_key())
                .unwrap();
            let (client, server) = (Arc::new(client), Arc::new(server));
            let mut times: Vec<Duration> = (0..800).map(|_| shake(&client, &server).1).collect();
            times.sort();
            let (mut pair, _) = shake(&client, &server);
            let small = upload(&mut pair, 1024, 32 << 20);
            let large = upload(&mut pair, 16 * 1024, 128 << 20);
            println!(
                "round {round} {name:<10} handshake {:>4} us middle {:>4} us slowest 1%  1 KB {small:>5.0} MB/s  16 KB {large:>5.0} MB/s",
                times[400].as_micros(),
                times[792].as_micros()
            );
        }
    }
}
