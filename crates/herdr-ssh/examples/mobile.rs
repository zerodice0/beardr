//! Read-only host helper probe, reusing one authenticated SSH connection.
use herdr_ssh::{mobile::MobileClient, HostKeyCheck, SshConfig};
use std::io::{Read, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 5 {
        return Err("usage: cargo run -p herdr-ssh --example mobile -- HOST USER PRIVATE_KEY KNOWN_HOSTS ABSOLUTE_HELPER".into());
    }
    let config = SshConfig {
        host: args[0].clone(),
        port: 22,
        user: args[1].clone(),
        private_key_openssh: std::fs::read_to_string(&args[2])?,
        passphrase: None,
        host_key: HostKeyCheck::KnownHostsFile(args[3].clone().into()),
    };
    // No gen-1 client is started: cat demonstrates channel isolation without
    // subscribing to or modifying any herdr surface or workspace.
    let primary = herdr_ssh::exec(&config, "exec cat")?;
    let (mut reader, mut writer, control) = primary.split();
    reader.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let mut helper = MobileClient::open(&control, &args[4])?;
        println!(
            "{}",
            serde_json::json!({"method":"hello","result":helper.hello()?})
        );
        println!(
            "{}",
            serde_json::json!({"method":"ham.status","result":helper.ham_status()?})
        );
        helper.close()?;
        writer.write_all(b"primary-channel-alive\n")?;
        let mut echo = [0; 22];
        reader.read_exact(&mut echo)?;
        if &echo != b"primary-channel-alive\n" {
            return Err("primary channel echo mismatch".into());
        }
        println!(
            "{}",
            serde_json::json!({"shared_connection_alive_after_helper_close":true})
        );
        Ok(())
    })();
    control.close()?;
    result
}
