# Linux TVM under Shadowfax

A host launcher in the untrusted domain creates a Linux TVM through CoVE-H,
runs it until it powers off, destroys it and reclaims its memory. QEMU's loader
places `vmlinux`, the guest DTB and the initramfs in host memory; the launcher
loads them as the standalone TSM does (RAM at GPA `0x200000`, 256 MiB,
initramfs at `0x1000000`), measuring every page with content and mapping the
rest as zero pages, so the whole guest RAM is mapped before `FINALIZE_TVM`.

The default initramfs requests evidence from the TSM and powers off; the guest
prints the PASS line, since `RUN_VCPU` also returns when a TVM faults.

```sh
make -C test/linux-tvm run
```

Both sides print `TIMELINE,<event>,<ticks>` from the shared `time` CSR, and the
launcher sums each CoVE-H call kind as `COVH,<call>,<count>,<ticks>`.
`scripts/run-linux-tvm-lifecycle.sh` passes its own `INITRD`, `GUEST_DTB` and
`NET_CHARDEV` (the verifier socket).
