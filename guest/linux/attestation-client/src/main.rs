use std::fs::{File, OpenOptions};
use std::io::{BufReader, Error, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use common::attestation::Evidence;
use common::keys::{EphemeralSecret, PublicKey, xor_secret};
use common::protocol::{Message, receive, send};
use std::os::fd::AsRawFd;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Attest to the verifier over a serial port and print the released secret.
    Attest {
        /// Serial port wired to the verifier (the second UART).
        #[arg(short, long, default_value = "/dev/ttyS1")]
        device: PathBuf,

        #[arg(short, long, default_value_t = String::from("r0"))]
        report_id: String,
    },

    /// Ask the TSM for evidence (fresh nonce and key) and write it out.
    RequestEvidence {
        #[arg(short, long)]
        outfile: Option<PathBuf>,

        #[arg(short, long, default_value_t = String::from("r0"))]
        report_id: String,
    },

    /// Print a CoVE evidence file (CBOR), e.g. the tsm_reports outblob.
    DumpEvidence {
        #[arg(short, long)]
        infile: PathBuf,

        #[arg(long, default_value_t = false)]
        dump_hex: bool,
    },
}

/// Evidence from the TSM through configfs-tsm, binding `public_key` and `nonce`.
fn tsm_evidence(report_id: &str, public_key: &[u8; 32], nonce: &[u8; 32]) -> std::io::Result<Vec<u8>> {
    let report = Path::new("/sys/kernel/config/tsm/report").join(report_id);

    // The report directory stays in configfs; reuse it on later runs.
    match std::fs::create_dir(&report) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }

    // inblob = public key || nonce. It is write-only, and configfs takes the
    // data when the file is closed.
    {
        let mut inblob = OpenOptions::new().write(true).open(report.join("inblob"))?;
        inblob.write_all(&[public_key.as_slice(), nonce].concat())?;
    }

    // Reading outblob is what requests the evidence from the TSM.
    std::fs::read(report.join("outblob"))
}

/// Opens a serial port in raw mode. Protocol frames are binary; the default
/// (cooked) tty would echo them back, buffer until newline, rewrite CR/LF and
/// turn bytes like 0x03 (^C) or 0x13 (^S) into signals and flow control.
fn open_serial(path: &Path) -> std::io::Result<File> {
    let port = OpenOptions::new().read(true).write(true).open(path)?;
    let fd = port.as_raw_fd();
    // SAFETY: `termios` is plain data that tcgetattr fills in; `fd` is open.
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut termios) != 0 {
            return Err(Error::last_os_error());
        }
        libc::cfmakeraw(&mut termios);
        if libc::tcsetattr(fd, libc::TCSANOW, &termios) != 0 {
            return Err(Error::last_os_error());
        }
    }
    Ok(port)
}

/// TVM side of the attestation; returns the secret the verifier released.
///
///   TVM -> Hello, verifier -> Nonce, TVM -> Evidence,
///   verifier -> Result { verifier_pub, secret } | Error(code)
fn attest(port: File, report_id: &str) -> std::io::Result<Vec<u8>> {
    let mut tx = port.try_clone()?;
    let mut rx = BufReader::new(port);

    send(&mut tx, &Message::Hello)?;
    let Message::Nonce(nonce) = receive(&mut rx)? else {
        return Err(Error::other("expected Nonce"));
    };

    // Fresh key for this session: used for one key agreement, then dropped
    // (and zeroized). The TSM puts the public half in the signed evidence.
    let tvm_secret = EphemeralSecret::random();
    let tvm_public = PublicKey::from(&tvm_secret);
    let evidence = tsm_evidence(report_id, tvm_public.as_bytes(), &nonce)?;
    send(&mut tx, &Message::Evidence(evidence))?;

    match receive(&mut rx)? {
        Message::Result { verifier_pub, mut secret } => {
            let shared = tvm_secret.diffie_hellman(&PublicKey::from(verifier_pub));
            xor_secret(&shared, &nonce, &mut secret).map_err(Error::other)?;
            Ok(secret)
        }
        Message::Error(code) => Err(Error::other(format!("verifier rejected the evidence (code {code})"))),
        other => Err(Error::other(format!("expected Result, got {other:?}"))),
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Attest { device, report_id } => {
            let secret = attest(open_serial(&device)?, &report_id)?;
            std::io::stdout().write_all(&secret)?;
            Ok(())
        }
        Commands::RequestEvidence { outfile, report_id } => {
            // A throwaway key: nobody will encrypt to it.
            let public = PublicKey::from(&EphemeralSecret::random());
            let mut nonce = [0u8; 32];
            File::open("/dev/urandom")?.read_exact(&mut nonce)?;

            let evidence = tsm_evidence(&report_id, public.as_bytes(), &nonce)?;
            match outfile {
                Some(path) => std::fs::write(path, &evidence)?,
                None => std::io::stdout().write_all(&evidence)?,
            }
            Ok(())
        }
        Commands::DumpEvidence { infile, dump_hex } => {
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
        }
    }
}
