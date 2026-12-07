//! Shared test support for light mode (spec 2026-12-07).

/// A node server and a wallet server two ports above it, as hsd serves its
/// wallet plugin (light mode, spec 2026-12-07).
pub(crate) async fn node_and_wallet_servers() -> (mockito::Server, mockito::Server) {
    let opts = |port| mockito::ServerOpts {
        host: "127.0.0.1",
        port,
        ..Default::default()
    };
    // Below macOS's ephemeral range (49152+), which hands ports out in
    // sequence: a port two above a fresh one is usually taken already.
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    for i in 0..200u32 {
        let port = 20_000 + ((seed.wrapping_add(i * 7919)) % 20_000) as u16;
        let free = |p: u16| std::net::TcpListener::bind(("127.0.0.1", p)).is_ok();
        if !(free(port) && free(port + 2)) {
            continue;
        }
        let node = mockito::Server::new_with_opts_async(opts(port)).await;
        let wallet = mockito::Server::new_with_opts_async(opts(port + 2)).await;
        return (node, wallet);
    }
    panic!("no free port pair for a node and its wallet plugin");
}
