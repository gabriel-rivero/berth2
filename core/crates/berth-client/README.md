# berth-client

Typed Rust client for the [Berth](https://github.com/gabriel-rivero/berth2) v1 socket
protocol.

```rust
use berth_client::{default_socket_path, Client};

let mut client = Client::connect(default_socket_path())?;
println!("connected to Berth {}", client.server().version);
for workspace in client.workspaces()? {
    println!("{} {}", workspace.id, workspace.name);
}
```

Run the example against a running window or `berth-headless`:

```sh
cargo run -p berth-client --example list_workspaces -- /path/to/berth.sock
```

The crate depends on `berth-core` and `berth-transport`. See
`docs/03-protocol.md` in the repository for the wire contract and
`docs/schema/berth.schema.json` for the generated schema.
