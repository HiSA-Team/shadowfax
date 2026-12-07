use std::fs::{File, OpenOptions};
use std::io::{BufReader, Error, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use common::attestation::Evidence;
use common::keys::TvmKey;
use common::protocol::{KeyAlgorithm, Message, challenge, receive, send};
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

        /// Session key: x25519 or mlkem (ML-KEM-768, post-quantum).
        #[arg(short, long, default_value_t = KeyAlgorithm::X25519)]
        key_algorithm: KeyAlgorithm,

        /// Print a TIMELINE mark after each protocol step, and the message
        /// sizes, on stderr (stdout carries the secret).
        #[arg(long, default_value_t = false)]
        timeline: bool,
    },

    /// For testing: evidence for a local random challenge (no key, no verifier).
    RequestEvidence {
        #[arg(short, long)]
        outfile: Option<PathBuf>,

        #[arg(short, long, default_value_t = String::from("r0"))]
        report_id: String,
    },

    /// Print `TIMELINE,<event>,<ticks>`: the RISC-V `time` counter, which the
    /// TVM shares with its host, so guest and host events form one timeline.
    Mark { event: String },

    /// Print a CoVE evidence file (CBOR), e.g. the tsm_reports outblob.
    DumpEvidence {
        #[arg(short, long)]
        infile: PathBuf,

        #[arg(long, default_value_t = false)]
        hexdump: bool,
    },
}

/// Evidence from the TSM through configfs-tsm, binding the 64-byte `challenge`.
fn tsm_evidence(report_id: &str, challenge: &[u8; 64]) -> std::io::Result<Vec<u8>> {
    let report = Path::new("/sys/kernel/config/tsm/report").join(report_id);

    // The report directory stays in configfs; reuse it on later runs.
    match std::fs::create_dir(&report) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }

    // inblob = challenge. It is write-only, and configfs takes the data when
    // the file is closed.
    {
        let mut inblob = OpenOptions::new().write(true).open(report.join("inblob"))?;
        inblob.write_all(challenge)?;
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
///   TVM -> Hello, verifier -> Nonce,
///   TVM -> Evidence { evidence, public_key, key_algorithm },
///   verifier -> Result { key_share, secret } | Error(code), TVM -> Finish
///
/// With `timeline`, prints `TIMELINE,attest_<step>,<ticks>` after each step
/// and `ATTEST_SIZES,<evidence>,<public key>,<key share>,<sealed secret>` on
/// stderr (scripts/run-attestation-latency.sh).
fn attest(port: File, report_id: &str, key_algorithm: KeyAlgorithm, timeline: bool) -> std::io::Result<Vec<u8>> {
    let mark = |step: &str| {
        if timeline {
            eprintln!("TIMELINE,attest_{step},{}", time());
        }
    };
    let mut tx = port.try_clone()?;
    let mut rx = BufReader::new(port);

    send(&mut tx, &Message::Hello)?;
    let Message::Nonce(nonce) = receive(&mut rx)? else {
        return Err(Error::other("expected Nonce"));
    };
    mark("nonce");

    // Fresh key for this session: used once, then dropped (and zeroized).
    // The signed evidence binds its hash, through the challenge; the key
    // itself travels next to the evidence.
    let (tvm_key, public_key) = TvmKey::generate(key_algorithm);
    mark("keygen");
    let evidence = tsm_evidence(report_id, &challenge(&nonce, &public_key))?;
    mark("evidence");
    let evidence_size = evidence.len();
    send(&mut tx, &Message::Evidence { evidence, public_key: public_key.clone(), key_algorithm })?;
    mark("sent");

    // Let the verifier close only once the reply is in.
    let reply = receive(&mut rx)?;
    mark("reply");
    send(&mut tx, &Message::Finish)?;
    match reply {
        Message::Result { key_share, secret } => {
            if timeline {
                eprintln!("ATTEST_SIZES,{evidence_size},{},{},{}", public_key.len(), key_share.len(), secret.len());
            }
            let secret = tvm_key.open(&public_key, &nonce, &key_share, &secret).map_err(Error::other);
            mark("unsealed");
            secret
        }
        Message::Error(code) => Err(Error::other(format!("verifier rejected the evidence (code {code})"))),
        other => Err(Error::other(format!("expected Result, got {other:?}"))),
    }
}

/// The `time` CSR (10 MHz on QEMU virt).
#[inline(always)]
fn time() -> u64 {
    let ticks: u64;
    // SAFETY: rdtime only reads a counter.
    unsafe { core::arch::asm!("rdtime {}", out(reg) ticks) };
    ticks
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
        Commands::Attest { device, report_id, key_algorithm, timeline } => {
            let secret = attest(open_serial(&device)?, &report_id, key_algorithm, timeline)?;
            std::io::stdout().write_all(&secret)?;
            Ok(())
        }
        Commands::RequestEvidence { outfile, report_id } => {
            // For testing: a local random challenge, no key, no verifier.
            let mut challenge = [0u8; 64];
            File::open("/dev/urandom")?.read_exact(&mut challenge)?;

            let evidence = tsm_evidence(&report_id, &challenge)?;
            match outfile {
                Some(path) => std::fs::write(path, &evidence)?,
                None => std::io::stdout().write_all(&evidence)?,
            }
            Ok(())
        }
        Commands::Mark { event } => {
            println!("TIMELINE,{event},{}", time());
            Ok(())
        }
        Commands::DumpEvidence { infile, hexdump } => {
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

            if hexdump {
                print!("    Raw hex:\n        ");
                print_hex(&bytes);
            }

            Ok(())
        }
    }
}
