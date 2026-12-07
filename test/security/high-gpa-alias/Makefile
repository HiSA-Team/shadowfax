ROOT                := ../../..
LAUNCHER_NAME       := high-gpa-alias
BUILD_DIR           ?= $(ROOT)/target/security/high-gpa-alias
GUEST_RAM_SIZE      ?= 2097152
PAYLOAD_SRC         := guest.c

LAUNCHER_DOMAIN     := UNTRUSTED_DOMAIN
LAUNCHER_RAM_REGION := UMEM
GUEST_RAM_REGION    := UMEM_HIGH

include $(ROOT)/guest/bare-metal/launcher.mk
