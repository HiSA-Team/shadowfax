ROOT       := ../..
RV_PREFIX ?= riscv64-unknown-elf-
include $(ROOT)/config.mk

# Every output (objects, library, guest ELFs and flat images) goes in
# GUEST_BUILD_DIR, under target/.
C_SRCS  = $(wildcard *.c)
ELF     = $(addprefix $(GUEST_BUILD_DIR)/,$(C_SRCS:.c=.out))
BIN     = $(ELF:.out=.bin)
LIB_OBJ = $(GUEST_BUILD_DIR)/baremetal.o $(GUEST_BUILD_DIR)/baremetal_elf.o

.PHONY: all clean

all: $(GUEST_LIB) $(BIN) $(ELF)

$(GUEST_BUILD_DIR):
	mkdir -p $@

$(GUEST_BUILD_DIR)/baremetal.o: lib/baremetal.c include/baremetal.h | $(GUEST_BUILD_DIR)
	$(CC) $(CFLAGS) $(GUEST_CFLAGS) -c $< -o $@

$(GUEST_BUILD_DIR)/baremetal_elf.o: lib/baremetal_elf.c \
		include/baremetal.h include/baremetal_elf.h | $(GUEST_BUILD_DIR)
	$(CC) $(CFLAGS) $(GUEST_CFLAGS) -c $< -o $@

$(GUEST_LIB): $(LIB_OBJ)
	$(AR) rcs $@ $^

$(GUEST_BUILD_DIR)/%.bin: $(GUEST_BUILD_DIR)/%.out
	$(OBJCOPY) -O binary $^ $@

$(GUEST_BUILD_DIR)/%.out: $(GUEST_BUILD_DIR)/%.o $(GUEST_BUILD_DIR)/vmstartup.o $(GUEST_LIB) linker.ld
	$(CC) $(LDFLAGS) -Tlinker.ld $(filter %.o %.a,$^) -o $@

$(GUEST_BUILD_DIR)/vmstartup.o: vmstartup.S | $(GUEST_BUILD_DIR)
	$(AS) $(ASFLAGS) -c $< -o $@

$(GUEST_BUILD_DIR)/%.o: %.c | $(GUEST_BUILD_DIR)
	$(CC) $(CFLAGS) $(GUEST_CFLAGS) -c $< -o $@

clean:
	$(RM) -r $(GUEST_BUILD_DIR)
