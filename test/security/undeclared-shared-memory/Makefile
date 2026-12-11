ROOT          := ../../..
LAUNCHER_NAME := undeclared-shared-memory
BUILD_DIR     ?= $(ROOT)/target/security/undeclared-shared-memory

# The platform must not boot, so run QEMU through a wrapper that expects the
# boot-time rejection instead of a launcher PASS line.
QEMU                := $(CURDIR)/expect-boot-failure.sh

LAUNCHER_DOMAIN     := UNTRUSTED_DOMAIN
LAUNCHER_RAM_REGION := UMEM
GUEST_RAM_REGION    := UMEM_HIGH

include $(ROOT)/guest/bare-metal/launcher.mk
