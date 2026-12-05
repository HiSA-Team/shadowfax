use std::{error::Error, io::BufReader, os::unix::net::UnixListener, path::PathBuf};

use clap::Parser;
use verifier::{Database, handle_client};

#[derive(Parser)]
struct Args {
    /// Unix socket QEMU connects the TVM's second UART to. The default is the
    /// one scripts/boot-linux-tvm.sh uses (NET_SOCK).
    #[arg(short, long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/verifier.sock"))]
    socket_path: PathBuf,

    /// TOML file with the reference measurements and their secrets.
    #[arg(short, long)]
    database_path: PathBuf,

    /// Raw 32-byte Ed25519 key that signs the platform token
    /// (shadowfax/keys/root_of_trust_pub.bin).
    #[arg(short, long)]
    uds_public_key: PathBuf,

    /// Turn debugging information on
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();

    let database: Database = toml::from_str(&std::fs::read_to_string(&args.database_path)?)?;
    let root_key: [u8; 32] = std::fs::read(&args.uds_public_key)?
        .try_into()
        .map_err(|_| "UDS public key must be 32 raw bytes")?;

    match std::fs::remove_file(&args.socket_path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let listener = UnixListener::bind(&args.socket_path)?;

    log::info!("Listening on {}", &args.socket_path.into_os_string().into_string().unwrap());

    // One TVM at a time; a failed session must not stop the verifier.
    for stream in listener.incoming() {
        let session = stream.map_err(Into::into).and_then(|stream| {
            log::debug!("Received connection");
            let mut tx = stream.try_clone()?;
            handle_client(&mut BufReader::new(stream), &mut tx, &database, &root_key)
        });
        match session {
            Ok(entry) => eprintln!("attested '{}', secret released", entry.name),
            Err(e) => eprintln!("session failed: {e}"),
        }
    }
    Ok(())
}
