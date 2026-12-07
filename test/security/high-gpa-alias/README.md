# High-GPA alias test

Sv39x4 G-stage roots are 16 KiB: 2048 entries cover guest physical addresses
up to 2^41. If the TSM places other page tables inside those 16 KiB, they act
as extra root entries for GPAs from 512 GiB up. The hardware then reads the
guest's own L1 and L0 tables one level too high, and every 2 MiB-aligned leaf
becomes a 2 MiB megapage over physical memory the TVM may not own.

The guest writes a marker and reads it back at `0x80_0000_0000 + &marker`
(root entry 512). The read must fault: the TSM reports a guest page fault
outside the TVM's memory regions and exits to the host.

```sh
make -C test/security/high-gpa-alias run
```

Expected:

```text
[GUEST] reading GPA 0x...
[OLORIN] Guest page fault outside TVM memory regions: GPA=0x...
[HOST] PASS: the TVM exited without aliasing memory through high GPAs
```
