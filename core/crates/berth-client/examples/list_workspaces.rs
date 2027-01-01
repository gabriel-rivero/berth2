use berth_client::{Client, default_socket_path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| default_socket_path().display().to_string());
    let mut client = Client::connect(path)?;
    let server = client.server();
    println!(
        "Berth {} (protocol {}, auth {})",
        server.version, server.protocol, server.auth
    );
    for workspace in client.workspaces()? {
        println!("{}  {}", workspace.id, workspace.name);
    }
    Ok(())
}
