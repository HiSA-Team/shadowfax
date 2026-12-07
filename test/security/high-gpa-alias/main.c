#include <stddef.h>
#include <stdint.h>

#include "baremetal.h"
#include "baremetal_elf.h"

#define PAGE_SIZE       4096UL
#define PAGE_TABLE_SIZE (16UL * PAGE_SIZE)

extern const unsigned char __guest_elf[];
extern const char __guest_elf_size[];
extern unsigned char __confidential_metadata_start[], __confidential_metadata_end[];
extern unsigned char __confidential_guest_start[], __confidential_guest_end[];
static unsigned char staging[64UL * 1024UL] __attribute__((aligned(PAGE_SIZE)));

int main(void)
{
    uintptr_t meta = (uintptr_t)__confidential_metadata_start;
    uintptr_t meta_end = (uintptr_t)__confidential_metadata_end;
    uintptr_t guest = (uintptr_t)__confidential_guest_start;
    uintptr_t guest_end = (uintptr_t)__confidential_guest_end;
    uintptr_t pt = meta, state = pt + PAGE_TABLE_SIZE;

    if (guest + GUEST_RAM_SIZE > guest_end || state + PAGE_SIZE > meta_end)
        fail("layout", -1);
    require_ok("GET_ACTIVE", sbi_call(SBI_EXT_SUPD, SBI_SUPD_GET_ACTIVE, 0, 0, 0, 0, 0, 0));
    clear_bytes((void *)meta, meta_end - meta);
    clear_bytes((void *)guest, guest_end - guest);
    require_ok("CONVERT_META_PAGES",
               covh_call(COVH_CONVERT_PAGES, meta, (meta_end - meta) / PAGE_SIZE, 0, 0, 0, 0));
    require_ok("CONVERT_GUEST_PAGES",
               covh_call(COVH_CONVERT_PAGES, guest, GUEST_RAM_SIZE / PAGE_SIZE, 0, 0, 0, 0));

    uintptr_t params[2] __attribute__((aligned(16))) = {pt, state};
    uintptr_t id = (uintptr_t)require_ok(
        "CREATE_TVM", covh_call(COVH_CREATE_TVM, (uintptr_t)params, sizeof(params), 0, 0, 0, 0));
    require_ok("ADD_MEMORY_REGION",
               covh_call(COVH_ADD_MEMORY_REGION, id, 0, GUEST_RAM_SIZE, 0, 0, 0));
    const struct baremetal_elf_loader loader = {
        .elf = __guest_elf,
        .elf_size = (size_t)__guest_elf_size,
        .staging = staging,
        .staging_size = sizeof(staging),
        .physical_start = guest,
        .physical_end = guest_end,
        .guest_ram_size = GUEST_RAM_SIZE,
        .premapped = 1,
        .require_ok = require_ok,
        .fail = fail,
    };
    uintptr_t entry = baremetal_load_guest_elf(id, &loader);
    require_ok("CREATE_VCPU", covh_call(COVH_CREATE_VCPU, id, 0, 0, 0, 0, 0));
    require_ok("FINALIZE_TVM", covh_call(COVH_FINALIZE_TVM, id, entry, 0, 0, 0, 0));

    puts("[HOST] running TVM\n");
    require_ok("RUN_TVM", covh_call(COVH_RUN_VCPU, id, 0, 0, 0, 0, 0));
    /* Reached when the TVM exits: the guest prints FAIL if its probe was not trapped. */
    puts("[HOST] PASS: the TVM exited without aliasing memory through high GPAs\n");
    shutdown();
}
