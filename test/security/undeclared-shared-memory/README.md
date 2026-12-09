# Undeclared shared memory

Shadowfax treats every RAM region as exclusive to one domain unless the
administrator marks its memregion node `shadowfax,shared`. Only exclusive RAM
can be converted to confidential memory, so a page donated to a TSM can never
remain in another domain's PMP map.

This device tree adds an `intruder-domain` that maps the host's guest RAM
(`umem-high`) without declaring it shared. Shadowfax must refuse the platform
at boot. The Makefile runs QEMU through `expect-boot-failure.sh`, which bounds
the run and passes only if the boot log contains the rejection reason.

The runtime half of the rule (converting a declared-shared page returns an
error) is checked by `test/security/cross-domain-reclaim`.

Build and run with:

```sh
make -C test/security/undeclared-shared-memory run
```
