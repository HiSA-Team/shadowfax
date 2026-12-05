# Shadowfax launcher for a Linux TVM: create it through CoVE-H, run it until it
# powers off, destroy it and reclaim its memory, with a TIMELINE of each phase
# (see main.c). The default initramfs requests evidence and powers off; the
# Linux experiments pass their own (INITRD=..., EXTRA_QEMU_FLAGS=...).

ROOT                := ../..
LAUNCHER_NAME       := linux-tvm
BUILD_DIR           ?= $(ROOT)/target/$(LAUNCHER_NAME)
LAUNCHER_METADATA   := 1M
# Must match the memory node of guest/linux/linux-tvm.dts.
GUEST_RAM_SIZE      := 268435456

LAUNCHER_DOMAIN     := UNTRUSTED_DOMAIN
LAUNCHER_RAM_REGION := UMEM
GUEST_RAM_REGION    := UMEM_HIGH

# User-provided Linux ELF and base initramfs (static BusyBox).
KERNEL_ELF          ?= $(ROOT)/target/guest/linux/vmlinux
BASE_INITRD         ?= $(ROOT)/target/linux-tvm-initramfs.cpio.gz
TEST_INITRD         := $(BUILD_DIR)/initramfs.cpio.gz
INITRD              ?= $(TEST_INITRD)
TEST_DTB            := $(BUILD_DIR)/linux-tvm.dtb
GUEST_DTB           ?= $(TEST_DTB)
# The attestation channel (ttyS1): the guest DTS always declares it, so QEMU
# always has the pci-serial; the experiments connect it to the verifier.
NET_CHARDEV         ?= -chardev null,id=net0
EXTRA_QEMU_FLAGS    ?=

# Where QEMU's loader puts the guest inputs, in the host region above the
# 256 MiB guest pool (device-tree.dts).
LINUX_SIZES         := 0xd0000000
LINUX_DTB           := 0xd0001000
LINUX_KERNEL        := 0xd0100000
LINUX_INITRD        := 0xd8000000
LAUNCHER_EXTRA_CFLAGS := -DLINUX_SIZES=$(LINUX_SIZES)UL -DLINUX_DTB=$(LINUX_DTB)UL \
	-DLINUX_KERNEL=$(LINUX_KERNEL)UL -DLINUX_INITRD=$(LINUX_INITRD)UL

size = $$(stat -L -c %s $(1))
RUN_QEMU_FLAGS = $(QEMU_FLAGS) -monitor none -no-reboot \
	-device pci-serial,chardev=net0 $(NET_CHARDEV) $(EXTRA_QEMU_FLAGS) \
	-device loader,file=$(KERNEL_ELF),addr=$(LINUX_KERNEL),force-raw=on \
	-device loader,file=$(GUEST_DTB),addr=$(LINUX_DTB),force-raw=on \
	-device loader,file=$(INITRD),addr=$(LINUX_INITRD),force-raw=on \
	-device loader,addr=$(LINUX_SIZES),data=$(call size,$(KERNEL_ELF)),data-len=8 \
	-device loader,addr=$$(( $(LINUX_SIZES) + 8 )),data=$(call size,$(GUEST_DTB)),data-len=8 \
	-device loader,addr=$$(( $(LINUX_SIZES) + 16 )),data=$(call size,$(INITRD)),data-len=8

include $(ROOT)/guest/bare-metal/launcher.mk

# The TSM places the initramfs at this guest physical address.
INITRD_START        := 0x01000000
LINUX_TARGET        := riscv64gc-unknown-linux-musl
CLIENT              := $(ROOT)/target/$(LINUX_TARGET)/release/attestation-client
ROOTFS              := $(BUILD_DIR)/rootfs
ROOTFS_FILES        := $(shell find $(ROOT)/guest/linux/rootfs rootfs -type f)

run: $(GUEST_DTB) $(INITRD)

# cargo decides whether to rebuild; always a stripped release (see e2e-boot).
$(CLIENT): FORCE
	cd $(ROOT) && env -u RUSTFLAGS CARGO_PROFILE_RELEASE_STRIP=true \
		cargo build --release -p attestation-client --target $(LINUX_TARGET)

$(TEST_INITRD): $(BASE_INITRD) $(CLIENT) $(ROOTFS_FILES)
	$(RM) -r $(ROOTFS)
	mkdir -p $(ROOTFS)/usr/bin
	gzip -dc $(BASE_INITRD) | (cd $(ROOTFS) && cpio -idmu --quiet)
	cp -a $(ROOT)/guest/linux/rootfs/. rootfs/. $(ROOTFS)/
	cp $(CLIENT) $(ROOTFS)/usr/bin/attestation-client
	cd $(ROOTFS) && find . -print0 | cpio --null -o --format=newc --quiet | gzip -9 > $(abspath $@)

# Rules only for the test's own inputs: an experiment's INITRD and GUEST_DTB
# are used as given.
$(TEST_DTB): $(ROOT)/guest/linux/linux-tvm.dts $(INITRD)
	@mkdir -p $(@D)
	dtc -I dts -O dtb -o $@ $<
	fdtput -t x $@ /chosen linux,initrd-start 0 $(INITRD_START)
	fdtput -t x $@ /chosen linux,initrd-end 0 \
		$$(printf '0x%x' $$(( $(INITRD_START) + $$(stat -L -c %s $(INITRD)) )))

.PHONY: FORCE
FORCE:
