/*
 * Shadowfax host launcher for a Linux TVM: creates it through CoVE-H, runs it
 * until it powers off, then destroys it and reclaims its memory.
 *
 * QEMU's loader places the kernel ELF, its DTB and initramfs, and their sizes
 * in host memory (LINUX_* addresses, see the Makefile). The launcher loads
 * them like the standalone TSM does (tsm/src/standalone.rs): RAM at
 * GUEST_GPA, kernel PT_LOAD segments relative to their lowest physical
 * address, initramfs at INITRD_GPA, DTB in the last page that fits; entry at
 * the ELF entry, a1 = DTB.
 *
 * Every phase boundary prints `TIMELINE,<event>,<ticks>` from the `time` CSR,
 * which the TVM shares: the guest prints its own events in the same format
 * (attestation-client mark), so both form one timeline. `COVH,<call>,<count>,
 * <ticks>` sums each CoVE-H call kind.
 */
#include <stddef.h>
#include <stdint.h>

#include "baremetal.h"
#include "baremetal_elf.h"

#define PAGE_SIZE   4096UL
#define GUEST_GPA   0x200000UL
#define INITRD_GPA  0x1000000UL

/* G-stage tables (tsm/src/gpt.rs): 16 KiB root, one L1 per GiB, one L0 per
 * 2 MiB of RAM (+1 when RAM is not 2 MiB aligned), an L1 and an L0 for the
 * device window above 1 GiB. */
#define PAGE_DIRECTORY_SIZE \
    ((4UL + 1UL + GUEST_RAM_SIZE / (2UL << 20) + 1UL + 2UL) * PAGE_SIZE)
#define STAGING_SIZE (2UL << 20)

struct linux_sizes {
    uint64_t kernel;
    uint64_t dtb;
    uint64_t initrd;
};

extern unsigned char __confidential_metadata_start[], __confidential_metadata_end[];
extern unsigned char __confidential_guest_start[], __confidential_guest_end[];

static unsigned char staging[STAGING_SIZE] __attribute__((aligned(PAGE_SIZE)));

static uint64_t ticks(void)
{
    uint64_t value;
    asm volatile("rdtime %0" : "=r"(value));
    return value;
}

static void timeline(const char *event)
{
    uint64_t now = ticks();
    puts("TIMELINE,");
    puts(event);
    putchar(',');
    putdec(now);
    putchar('\n');
}

/* Per call kind: count and total ticks. */
enum { CONVERT, CREATE, REGION, MEASURED, ZERO, VCPU, FINALIZE, RUN, DESTROY, RECLAIM, KINDS };
static const char *const kind_names[KINDS] = {
    "CONVERT_PAGES", "CREATE_TVM", "ADD_MEMORY_REGION", "ADD_MEASURED_PAGES", "ADD_ZERO_PAGES",
    "CREATE_VCPU", "FINALIZE_TVM", "RUN_VCPU", "DESTROY_TVM", "RECLAIM_PAGES",
};
static uint64_t kind_count[KINDS], kind_ticks[KINDS];

static struct sbiret covh(int kind, uintptr_t fid, uintptr_t a0, uintptr_t a1, uintptr_t a2,
                          uintptr_t a3, uintptr_t a4, uintptr_t a5)
{
    uint64_t start = ticks();
    struct sbiret ret = covh_call(fid, a0, a1, a2, a3, a4, a5);
    kind_ticks[kind] += ticks() - start;
    kind_count[kind]++;
    if (ret.error != 0)
        fail(kind_names[kind], ret.error);
    return ret;
}

/* Copies the part of [source, source + size) placed at GPA `at` that falls in
 * the page at `page`. */
static void copy_overlap(unsigned char *dst, uintptr_t page, uintptr_t at,
                        const unsigned char *source, size_t size)
{
    uintptr_t start = page > at ? page : at;
    uintptr_t end = page + PAGE_SIZE < at + size ? page + PAGE_SIZE : at + size;

    if (start < end)
        copy_bytes(dst + (start - page), source + (start - at), end - start);
}

struct guest_image {
    const unsigned char *kernel;
    const Elf64_Ehdr *ehdr;
    uint64_t paddr_base;
    const unsigned char *dtb;
    size_t dtb_size;
    uintptr_t dtb_gpa;
    const unsigned char *initrd;
    size_t initrd_size;
};

static const Elf64_Phdr *phdr(const struct guest_image *image, unsigned i)
{
    return (const Elf64_Phdr *)(image->kernel + image->ehdr->e_phoff +
                                i * image->ehdr->e_phentsize);
}

static int overlaps(uintptr_t page, uintptr_t at, size_t size)
{
    return page < at + size && at < page + PAGE_SIZE;
}

/* 1 if the kernel, DTB or initramfs has bytes in the page at `gpa`. */
static int covered(const struct guest_image *image, uintptr_t gpa)
{
    for (unsigned i = 0; i < image->ehdr->e_phnum; ++i) {
        const Elf64_Phdr *ph = phdr(image, i);
        if (ph->p_type == PT_LOAD &&
            overlaps(gpa, GUEST_GPA + (ph->p_paddr - image->paddr_base), ph->p_filesz))
            return 1;
    }
    return overlaps(gpa, image->dtb_gpa, image->dtb_size) ||
           overlaps(gpa, INITRD_GPA, image->initrd_size);
}

/* Fills the page at `gpa` from the kernel, DTB and initramfs. */
static void fill_page(const struct guest_image *image, uintptr_t gpa, unsigned char *dst)
{
    clear_bytes(dst, PAGE_SIZE);
    for (unsigned i = 0; i < image->ehdr->e_phnum; ++i) {
        const Elf64_Phdr *ph = phdr(image, i);
        if (ph->p_type == PT_LOAD && ph->p_filesz != 0)
            copy_overlap(dst, gpa, GUEST_GPA + (ph->p_paddr - image->paddr_base),
                         image->kernel + ph->p_offset, ph->p_filesz);
    }
    copy_overlap(dst, gpa, image->dtb_gpa, image->dtb, image->dtb_size);
    copy_overlap(dst, gpa, INITRD_GPA, image->initrd, image->initrd_size);
}

/* Measures pages with content in runs of up to STAGING_SIZE and maps the
 * rest as zero pages, consuming the guest pool in order. */
static void load_guest(uintptr_t tvm_id, const struct guest_image *image, uintptr_t pool)
{
    uintptr_t gpa = GUEST_GPA, end = GUEST_GPA + GUEST_RAM_SIZE;

    while (gpa < end) {
        uintptr_t run = gpa;
        size_t pages = 0;

        if (covered(image, gpa)) {
            do {
                fill_page(image, gpa, staging + pages * PAGE_SIZE);
                ++pages;
                gpa += PAGE_SIZE;
            } while (gpa < end && pages * PAGE_SIZE < STAGING_SIZE && covered(image, gpa));
            covh(MEASURED, COVH_ADD_MEASURED_PAGES, tvm_id, (uintptr_t)staging, pool, 0, pages,
                 run);
        } else {
            do {
                ++pages;
                gpa += PAGE_SIZE;
            } while (gpa < end && !covered(image, gpa));
            covh(ZERO, COVH_ADD_ZERO_PAGES, tvm_id, pool, 0, pages, run, 0);
        }
        pool += pages * PAGE_SIZE;
    }
}

/* The ELF entry, translated to a GPA through its PT_LOAD segment. */
static uintptr_t entry_gpa(const struct guest_image *image)
{
    uint64_t entry = image->ehdr->e_entry;

    for (unsigned i = 0; i < image->ehdr->e_phnum; ++i) {
        const Elf64_Phdr *ph = phdr(image, i);
        if (ph->p_type == PT_LOAD && entry >= ph->p_vaddr && entry < ph->p_vaddr + ph->p_memsz)
            return GUEST_GPA + (ph->p_paddr - image->paddr_base) + (entry - ph->p_vaddr);
    }
    fail("kernel entry outside its PT_LOAD segments", -1);
}

static struct guest_image parse_inputs(void)
{
    const struct linux_sizes *sizes = (const struct linux_sizes *)LINUX_SIZES;
    struct guest_image image = {
        .kernel = (const unsigned char *)LINUX_KERNEL,
        .ehdr = (const Elf64_Ehdr *)LINUX_KERNEL,
        .paddr_base = UINT64_MAX,
        .dtb = (const unsigned char *)LINUX_DTB,
        .dtb_size = sizes->dtb,
        .initrd = (const unsigned char *)LINUX_INITRD,
        .initrd_size = sizes->initrd,
    };
    const unsigned char *ident = image.ehdr->e_ident;

    if (sizes->kernel < sizeof(Elf64_Ehdr) || ident[0] != 0x7f || ident[1] != 'E' ||
        ident[2] != 'L' || ident[3] != 'F' || ident[4] != ELFCLASS64 ||
        image.ehdr->e_machine != EM_RISCV)
        fail("kernel is not a RISC-V ELF64 (load vmlinux, not Image)", -1);
    if (sizes->dtb == 0 || sizes->initrd == 0)
        fail("missing DTB or initramfs", -1);
    for (unsigned i = 0; i < image.ehdr->e_phnum; ++i) {
        const Elf64_Phdr *ph = phdr(&image, i);
        if (ph->p_type == PT_LOAD && ph->p_paddr < image.paddr_base)
            image.paddr_base = ph->p_paddr;
    }
    if (image.paddr_base == UINT64_MAX)
        fail("kernel has no PT_LOAD segment", -1);
    image.dtb_gpa = GUEST_GPA + ((GUEST_RAM_SIZE - sizes->dtb - 1) & ~(PAGE_SIZE - 1));
    return image;
}

int main(void)
{
    uintptr_t meta = (uintptr_t)__confidential_metadata_start;
    uintptr_t meta_end = (uintptr_t)__confidential_metadata_end;
    uintptr_t pool = (uintptr_t)__confidential_guest_start;
    uintptr_t pool_end = (uintptr_t)__confidential_guest_end;
    uintptr_t page_table = meta, state = meta + PAGE_DIRECTORY_SIZE;
    uintptr_t params[2] __attribute__((aligned(16))) = {page_table, state};

    timeline("host_start");
    struct guest_image image = parse_inputs();
    if (pool_end - pool != GUEST_RAM_SIZE || state + PAGE_SIZE > meta_end)
        fail("launcher memory layout", -1);

    timeline("create_start");
    covh(CONVERT, COVH_CONVERT_PAGES, meta, (meta_end - meta) / PAGE_SIZE, 0, 0, 0, 0);
    covh(CONVERT, COVH_CONVERT_PAGES, pool, GUEST_RAM_SIZE / PAGE_SIZE, 0, 0, 0, 0);
    uintptr_t tvm_id =
        (uintptr_t)covh(CREATE, COVH_CREATE_TVM, (uintptr_t)params, sizeof(params), 0, 0, 0, 0)
            .value;
    covh(REGION, COVH_ADD_MEMORY_REGION, tvm_id, GUEST_GPA, GUEST_RAM_SIZE, 0, 0, 0);
    load_guest(tvm_id, &image, pool);
    covh(VCPU, COVH_CREATE_VCPU, tvm_id, 0, 0, 0, 0, 0);
    covh(FINALIZE, COVH_FINALIZE_TVM, tvm_id, entry_gpa(&image), image.dtb_gpa, 0, 0, 0);
    timeline("create_end");

    /* The TVM runs until it powers off (or faults); the TSM then stops it. */
    timeline("run_start");
    covh(RUN, COVH_RUN_VCPU, tvm_id, 0, 0, 0, 0, 0);
    timeline("run_end");

    covh(DESTROY, COVH_DESTROY_TVM, tvm_id, 0, 0, 0, 0, 0);
    timeline("destroy_end");
    covh(RECLAIM, COVH_RECLAIM_PAGES, meta, (meta_end - meta) / PAGE_SIZE, 0, 0, 0, 0);
    covh(RECLAIM, COVH_RECLAIM_PAGES, pool, GUEST_RAM_SIZE / PAGE_SIZE, 0, 0, 0, 0);
    timeline("reclaim_end");

    for (int kind = 0; kind < KINDS; ++kind) {
        puts("COVH,");
        puts(kind_names[kind]);
        putchar(',');
        putdec(kind_count[kind]);
        putchar(',');
        putdec(kind_ticks[kind]);
        putchar('\n');
    }
    /* The guest prints PASS: RUN_VCPU also returns when the TVM faults. */
    puts("[HOST] TVM destroyed and reclaimed\n");
    shutdown();
}
