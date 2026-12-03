ROOT          := ../..
LAUNCHER_NAME := standalone-tvm-launcher
GUEST_ELF     ?= $(GUEST_BUILD_DIR)/attestation.out
GUEST_DTB     ?=

LAUNCHER_DOMAIN     := RUNNER
LAUNCHER_RAM_REGION := RUNNER_RAM
GUEST_RAM_REGION    := GUEST_POOL

include $(ROOT)/guest/bare-metal/launcher.mk
