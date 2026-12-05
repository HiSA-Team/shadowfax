# Standalone TSM booting a Linux TVM that requests evidence and powers off.
# A second UART (QEMU pci-serial, 00:01.0) is exposed on a Unix socket:
# socat - UNIX-CONNECT:$(NET_SOCK)

ROOT      := ../..
include $(ROOT)/config.mk

BUILD_DIR ?= $(ROOT)/target/e2e-boot

# User-provided Linux ELF and base initramfs (static BusyBox).
KERNEL_ELF  ?= $(ROOT)/target/guest/linux/vmlinux
BASE_INITRD ?= $(ROOT)/target/linux-tvm-initramfs.cpio.gz

# Base + shared TVM init (guest/linux/rootfs) + attestation-client + this test's init.
ROOTFS    := $(BUILD_DIR)/rootfs
INITRD    := $(BUILD_DIR)/initramfs.cpio.gz
GUEST_DTB := $(BUILD_DIR)/linux-tvm.dtb
NET_SOCK  ?= $(abspath $(BUILD_DIR))/net.sock
ROOTFS_FILES := $(shell find $(ROOT)/guest/linux/rootfs rootfs -type f)

# The TSM places the initramfs at this guest physical address.
INITRD_START := 0x01000000

TSM := $(ROOT)/target/standalone/$(TARGET_TRIPLET)/$(PROFILE)/tsm

LINUX_TARGET := riscv64gc-unknown-linux-musl
# Always stripped release, whatever PROFILE (which is the TSM's): a debug build
# is ~40 MB and the initramfs must fit in the standalone TSM image.
CLIENT       := $(ROOT)/target/$(LINUX_TARGET)/release/attestation-client

.PHONY: all tsm run clean FORCE

all: tsm

# cargo decides whether to rebuild; an unchanged binary keeps its timestamp.
# From the root, without RUSTFLAGS: .cargo/config.toml makes it a static binary.
$(CLIENT): FORCE
	cd $(ROOT) && env -u RUSTFLAGS CARGO_PROFILE_RELEASE_STRIP=true \
		cargo build --release -p attestation-client --target $(LINUX_TARGET)

$(INITRD): $(BASE_INITRD) $(CLIENT) $(ROOTFS_FILES)
	$(RM) -r $(ROOTFS)
	mkdir -p $(ROOTFS)/usr/bin
	gzip -dc $(BASE_INITRD) | (cd $(ROOTFS) && cpio -idmu --quiet)
	cp -a $(ROOT)/guest/linux/rootfs/. rootfs/. $(ROOTFS)/
	cp $(CLIENT) $(ROOTFS)/usr/bin/attestation-client
	cd $(ROOTFS) && find . -print0 | cpio --null -o --format=newc --quiet | gzip -9 > $(abspath $@)

$(GUEST_DTB): linux-tvm.dts $(INITRD)
	dtc -I dts -O dtb -o $@ $<
	fdtput -t x $@ /chosen linux,initrd-start 0 $(INITRD_START)
	fdtput -t x $@ /chosen linux,initrd-end 0 \
		$$(printf '0x%x' $$(( $(INITRD_START) + $$(stat -c %s $(INITRD)) )))

tsm: $(GUEST_DTB)
	$(MAKE) -C $(ROOT) tsm-standalone \
		TSM_GUEST_ELF=$(abspath $(KERNEL_ELF)) \
		TSM_GUEST_DTB=$(abspath $(GUEST_DTB)) \
		TSM_GUEST_INITRD=$(abspath $(INITRD))

run: tsm
	$(QEMU) -M virt -m 1G -smp 1 -nographic -no-reboot -kernel $(TSM) \
		-device pci-serial,chardev=net0 \
		-chardev socket,id=net0,path=$(NET_SOCK),server=on,wait=off

clean:
	$(RM) -r $(BUILD_DIR)
