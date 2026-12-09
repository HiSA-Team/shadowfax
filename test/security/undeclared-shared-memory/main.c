#include "baremetal.h"

/* Never runs: Shadowfax must reject this device tree before any domain boots. */
int main(void)
{
    puts("[HOST] FAIL: the platform booted with undeclared RAM sharing\n");
    shutdown();
}
