# Shadowfax

> [!WARNING]
> Shadowfax is an early-stage research project. Interfaces and memory layouts may change.

Shadowfax is an open-source RISC-V confidential-computing firmware stack based on the
Application-TEE (CoVE) specification. It combines an M-mode TSM driver, OpenSBI, and a trusted
security monitor (TSM) capable of creating and running trusted virtual machines (TVMs).

The firmware and TSM are tested with the `riscv64imac` target, RISC-V Privileged ISA v1.12,
OpenSBI v1.7, and QEMU's `virt` machine. The experimental Linux TVM guest additionally exposes
the F and D extensions to its userspace.

## Documentation index

- [Run the attestation example](#run-the-attestation-example): go from a clone to a bare-metal
  host and TVM demonstration.
- [Setup](SETUP.md): detailed host dependencies, toolchains, keys, Linux, initramfs, Docker, and
  musl instructions.
- [Linux TVM and remote attestation](LINUX_TVM.md): boot Linux inside a confidential VM, attest
  it to the verifier and release a secret to it.
- [Verifier](verifier/README.md): the attestation protocol, the evidence chain and the database.
- [Linux host](#boot-linux-as-the-untrusted-host): boot Linux in the untrusted supervisor domain.
- [Multiple TSMs](MULTIPLE_TSMS.md): configure built-in and externally staged relocatable TSMs
  in separate trusted supervisor domains.
- [DEBUG.md](DEBUG.md): QEMU/GDB startup, synthetic CoVE-H scenarios, and debugger commands.
- [Status](#status): what is implemented and what is not.

## Run the attestation example

The shortest working path launches a bare-metal CoVE host, creates a bare-metal TVM, and prints
the layered attestation evidence. Clone with submodules and install the dependencies in
[SETUP.md](SETUP.md):

```sh
git clone --recurse-submodules https://github.com/HiSA-Team/shadowfax
cd shadowfax
```

If this is a linked Git worktree, initialize its submodules before building:

```sh
git submodule update --init --recursive
```

Generate development keys once, build the guest workload, stage the firmware artifacts, then run
the launcher:

```sh
uv venv && uv pip install -r requirements.txt && source .venv/bin/activate
make generate-keys
make guests
make PLATFORM=generic firmware
make -C test/standalone-tvm-launcher run
```

The last command starts QEMU. It prints the TVM attestation evidence and finishes with
`[HOST] Program completed. Halting`; stop QEMU with <kbd>Ctrl</kbd>+<kbd>C</kbd> afterwards.
`firmware` deliberately stages the TSM, firmware, signature, DICE input, and
`target/platform/generic/device-tree.dtb` before the launcher is built. Test launchers consume those
artifacts instead of rebuilding them implicitly.

Every platform address is written once, in the device tree source. `scripts/layout.py` compiles
that tree, fills in the size of the signed TSM image, checks the memory map, and exports the
addresses as `layout.mk`, `layout.sh`, `layout.h` and `layout.json` beside the blob. Makefiles,
linker scripts, C headers and QEMU flags read those instead of re-deriving anything with
`fdtget`. See [BUILD.md](BUILD.md).

## Repository structure

- `shadowfax/`: M-mode firmware, static domain setup, and the OpenSBI submodule.
- `tsm/`: trusted security monitor and TVM lifecycle implementation.
- `common/`: SBI definitions and attestation structures shared by firmware and TSM, plus the
  TVM–verifier protocol and session keys (Linux userspace only).
- `verifier/`: host-side remote attestation verifier, and a two-thread reference example.
- `guest/bare-metal/`: freestanding TVM workloads, including the attestation guest.
- `guest/linux/`: Linux TVM kernel, BusyBox, and device-tree source configurations, the CoVE guest
  driver patch, the shared TVM init, and `attestation-client`.
- `experiments/`: benchmark results (rv8, CoreMark, embench, TVM creation latency, Linux TVM lifecycle).
- `test/`: standalone launchers, functional tests, GDB scripts, and security scenarios.
- `scripts/`: host setup, DICE tooling, `layout.py`, the Linux/QEMU launchers, and benchmark runners.
- `target/`: all generated output. `target/artifacts/` holds the firmware, TSM image and
  signature, and DICE input; `target/platform/<name>/` holds the compiled device tree and the
  `layout.{mk,sh,h,json}` exports generated from it by `scripts/layout.py`.

## Architecture

The default platform configures three static OpenSBI domains:

- **Root domain:** owns resources not assigned to another domain and is not used as a workload.
- **Untrusted domain:** runs the host OS, VMM, or bare-metal CoVE-H client.
- **Trusted domain:** runs the TSM and owns confidential TVM memory.

The implementation currently covers parts of SUPD, CoVE-H, and CoVE-G. CoVE-I and hardware-assisted
interrupt virtualization are not implemented.

Use `make build-info` to check the detected toolchain and platform. Pass `RV_PREFIX` explicitly if
the RISC-V tools are not available under the default prefix. Shared compiler, assembler, linker,
architecture, and QEMU defaults live in `config.mk`; see [SETUP.md](SETUP.md#shared-make-configuration)
for supported overrides and debug behavior.

## How the attestation example works

The most complete standalone demonstration runs a bare-metal CoVE host, creates a bare-metal TVM,
and retrieves the layered attestation evidence containing the platform certificate:

```sh
make -C test/standalone-tvm-launcher/ run
```

The standalone launcher embeds the selected guest and creates the bare-metal host image. When
`run` starts QEMU:

1. The complete `target/bare-metal/attestation.out` ELF is embedded in the host executable's
   `.guest_elf` section.
2. QEMU loads the existing firmware, device tree, DICE input, and bare-metal host.
3. The host uses SUPD to discover the TSM, then CoVE-H calls to donate confidential pages, create
   the TVM, map measured ELF segments, create a vCPU, finalize the measurement, and enter the TVM.
4. The guest invokes CoVE-G `GET_EVIDENCE`; the TSM returns the platform, TSM, and TVM evidence,
   which the guest prints to the QEMU console.

Use `GUEST_ELF=/path/to/guest.out` to embed another RISC-V ELF or `DTB=/path/to/tree.dtb` when
running with another prebuilt device tree. Missing staged inputs report the command needed to build
them instead of being built implicitly.

## Boot Linux as a TVM guest

The standalone TSM can boot a Linux kernel as a confidential VS-mode TVM. Inside it,
`attestation-client` gets evidence from the TSM through the kernel's configfs-tsm interface. It
attests to the host-side verifier over the TVM's second UART and receives a secret, sealed to an
ephemeral X25519 or ML-KEM-768 key. [LINUX_TVM.md](LINUX_TVM.md) walks through it, from the kernel
build to the first registration in the verifier's database:

```sh
cargo run -p verifier -- -d database.toml -u shadowfax/keys/root_of_trust_pub.bin   # terminal 1
KERNEL_ELF=/path/to/vmlinux BASE_INITRD=/path/to/initramfs.cpio.gz \
    scripts/boot-linux-tvm.sh                                                     # terminal 2
```

The `standalone` feature is needed because, normally, the TSM behaves like a `trap-handler`
cooperating with the untrusted domain through the firmware. A standalone TSM embeds the guest and
the platform DICE package at build time, so its evidence carries the full chain.

This is intentionally separate from the Linux host workflow below. The Linux TVM guest runs inside
the TSM's confidential 256 MiB guest-physical address space; the Linux host runs as Shadowfax's
untrusted supervisor domain.

## Boot Linux as the untrusted host

Prepare these local artifacts as described in [SETUP.md](SETUP.md#linux-untrusted-host):

- `linux/host/arch/riscv/boot/Image`
- `bin/linux-host-initramfs.cpio.gz`

Then run:

```sh
./scripts/run-linux.sh
```

The script validates the kernel, initramfs, and DTB address ranges, rebuilds the firmware, starts
QEMU user networking, obtains the guest address through DHCP, and forwards host port 2222 to SSH:

```sh
ssh -p 2222 root@127.0.0.1
```

## Status

Implemented:

- M-mode TSM driver on OpenSBI with static root, untrusted and trusted domains; signed and
  measured TSM images; one or several TSMs.
- TSM: parts of SUPD, CoVE-H (confidential memory, TVM creation, measured loading, vCPUs) and
  CoVE-G `GET_EVIDENCE`.
- DICE layered attestation: platform, TSM and TVM tokens (COSE_Sign1, Ed25519) in one CBOR
  evidence.
- Bare-metal TVMs launched by a bare-metal CoVE host, including the attestation guest.
- Linux 7.1 as a TVM on the standalone TSM, with a configfs-tsm provider for `GET_EVIDENCE`.
- Remote attestation with secret release: `attestation-client` in the TVM, `verifier` on the host,
  serial transport. The key is bound by hash in the 64-byte challenge, the session key is X25519 or
  ML-KEM-768, and the secret is sealed with AES-256-GCM.
- Benchmarks: rv8, CoreMark, embench, riscv-tests, TVM creation latency, end-to-end Linux TVM
  lifecycle (creation, boot, attestation, workload, teardown).

Not implemented, or limited:

- Linux TVMs run only on the standalone TSM. A Linux host creating a Linux TVM through Shadowfax
  (CoVE-H from the untrusted domain) is not wired up, so the TSM itself is not measured in that
  setup (`tsm` measurement all zeros).
- CoVE-I and interrupt virtualization: the Linux TVM has no PLIC and polls its UARTs.
- No virtio or network in TVMs: the verifier is reached over a second UART only.
- Evidence signatures are Ed25519; only the session key exchange is post-quantum (ML-KEM).
- The verifier serves one TVM at a time and compares measurements by exact match; there is no
  policy language and no read timeout.
- The Linux guest driver is an out-of-tree patch for Linux 7.1.

## Common commands

```sh
make help                                   # list supported targets
make build-info                             # show detected build settings
make firmware                               # stage firmware, TSM, DICE input and the platform DTB
make test                                   # run every QEMU test (scripts/run-tests.sh)
make -C test/standalone-tvm-launcher run    # boot the platform through a launcher
```

The root Makefile stages artifacts; it does not run them. Every QEMU invocation lives under
`test/`, which reads the addresses it needs from the generated `layout.mk`.

### Further reading

- [BUILD.md](BUILD.md): how the device tree, `scripts/layout.py` and the generated
  `layout.{mk,sh,h,json}` exports fit together, plus the platform memory map and the rules it
  must satisfy.
- [DEBUG.md](DEBUG.md):  the two-terminal QEMU + GDB workflow.
- [test/debug/README.md](test/debug/README.md): the GDB CoVE scenarios: how a scenario is
  built from `Domain`/`Step`/`Runner`, which addresses they need, and how to write your own.
- [MULTIPLE_TSMS.md](MULTIPLE_TSMS.md): running a separate TSM per trusted supervisor domain.

`make test` builds the firmware and runs every scenario that boots QEMU and shuts itself down,
including the functional boot test; `scripts/run-tests.sh <pattern>` runs a subset. Logs land in
`target/test-logs/`.

## Contributing and references

Keep changes focused and run `make test` before submitting firmware modifications. Install the
repository's pre-commit hooks when preparing a contribution. Keep unsafe code small and document
hardware, address-layout, and SBI assumptions near the implementation.

Shadowfax builds on the RISC-V
[AP-TEE specification](https://github.com/riscv-non-isa/riscv-ap-tee),
[OpenSBI](https://github.com/riscv-software-src/opensbi), and selected H-CSR code from
[Hikami](https://github.com/Alignof/hikami). RV8 and RISC-V test workloads remain in their
respective vendored directories.
