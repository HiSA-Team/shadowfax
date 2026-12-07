#include <stdint.h>

#include "baremetal.h"

/*
 * Sv39x4 roots are 16 KiB: 2048 entries cover GPAs up to 2^41. Page tables the
 * TSM placed inside that root would act as extra root entries, so GPAs from
 * 512 GiB up would reach the guest's own tables one level too high and map
 * 2 MiB of physical memory around any 2 MiB-aligned page. Probe one: it must
 * fault (the TSM then exits to the host), not alias this guest's memory.
 */
#define HIGH_ALIAS 0x8000000000UL /* root entry 512 */

static volatile uint64_t marker = 0x5ec2e7a11a5UL;

int main(void)
{
    volatile uint64_t *alias = (volatile uint64_t *)(HIGH_ALIAS + (uintptr_t)&marker);

    puts("[GUEST] reading GPA ");
    puthex((uintptr_t)alias);
    puts("\n");
    if (*alias == marker) {
        puts("[GUEST] FAIL: GPA ");
        puthex((uintptr_t)alias);
        puts(" aliases guest memory through a page table inside the root\n");
    } else {
        puts("[GUEST] FAIL: GPA ");
        puthex((uintptr_t)alias);
        puts(" is readable\n");
    }
    shutdown();
}
