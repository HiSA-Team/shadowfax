use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use common::attestation::Evidence;


#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands
}

#[derive(Subcommand)]
enum Commands {
    RequestEvidence {
        #[arg(short, long)]
        outfile: Option<PathBuf>,

        #[arg(short, long, default_value_t = String::from("r0"))]
        report_id: String
    },

    /// Print a CoVE evidence file (CBOR), e.g. the tsm_reports outblob.
    DumpEvidence {
        #[arg(short, long)]
        infile: PathBuf,

        #[arg(long, default_value_t = false)]
        dump_hex: bool
    }
}

/// Hex bytes, 16 per line, continuation lines indented like the C tool.
fn print_hex(bytes: &[u8]) {
    for (i, line) in bytes.chunks(16).enumerate() {
        if i > 0 {
            print!("\n        ");
        }
        let hex: Vec<String> = line.iter().map(|b| format!("{b:02X}")).collect();
        print!("{}", hex.join(" "));
    }
    println!();
}

fn main() -> Result<(), Box<dyn std::error::Error>>{
    let cli = Cli::parse();

    match cli.command {
        Commands::RequestEvidence { outfile, report_id } => {
            let report = PathBuf::from("/sys/kernel/config/tsm/report").join(report_id);

            // The report directory stays in configfs; reuse it on later runs.
            match std::fs::create_dir(&report) {
                Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
                _ => {}
            }

            // TODO: the TVM's X25519 public key; zero until the key exchange exists.
            let public = [0u8; 32];

            let mut nonce = [0u8; 32];
            File::open("/dev/urandom")?.read_exact(&mut nonce)?;

            // inblob is write-only, and configfs takes the data when it is closed.
            {
                let mut content = [0u8; 64];
                content[0..32].copy_from_slice(&public);
                content[32..].copy_from_slice(&nonce);
                let mut inblob = OpenOptions::new().write(true).open(report.join("inblob"))?;
                inblob.write_all(&content)?;
            }

            // Reading outblob is what requests the evidence from the TSM.
            let evidence = std::fs::read(report.join("outblob"))?;

            match outfile {
                Some(path) => std::fs::write(path, &evidence)?,
                None => std::io::stdout().write_all(&evidence)?,
            }

            Ok(())
        },
        Commands::DumpEvidence {infile, dump_hex} => {
            let bytes = std::fs::read(infile)?;
            let evidence = Evidence::from_cbor(&bytes).map_err(|e| format!("invalid evidence: {e}"))?;

            println!("Total Size: {} bytes.", bytes.len());
            for (name, token) in [
                ("platform", &evidence.platform),
                ("tsm", &evidence.tsm),
                ("tvm", &evidence.tvm),
            ] {
                println!("  --------------------------------------------------");
                println!("  Layer: {name}");
                match &token.payload {
                    None => println!("    Payload: [NULL] (Detached content)"),
                    Some(payload) => {
                        println!("    Payload: {} bytes", payload.len());
                        if name == "tvm" && !payload.is_empty() {
                            print!("    Preview: ");
                            print_hex(&payload[..payload.len().min(16)]);
                        }
                    }
                }
                println!("    Signature: {} bytes", token.signature.len());
            }

            println!("  --------------------------------------------------");

            if dump_hex {
                print!("    Raw hex:\n        ");
                print_hex(&bytes);
            }

            Ok(())

        },
    }
}

