use common::sbi::PAGE_SIZE;

pub const PTE_SIZE: usize = 8;
const PTE_V: u64 = 1 << 0;
pub const PTE_R: u64 = 1 << 1;
pub const PTE_W: u64 = 1 << 2;
pub const PTE_X: u64 = 1 << 3;
const PTE_U: u64 = 1 << 4;
pub const PTE_A: u64 = 1 << 6;
pub const PTE_D: u64 = 1 << 7;

#[derive(Clone, Copy, Debug)]
pub struct MemoryRegion {
    pub guest_gpa_base: usize,
    pub num_pages: usize,
}

/// Sv39x4 (G-stage): the root table has 2048 entries (16 KiB) and GPAs have
/// 41 bits. Every other table must lie outside the root: a table inside it
/// would act as extra root entries, mapping the guest's own tables one level
/// too high (test/security/high-gpa-alias).
pub const ROOT_SIZE: usize = 4 * PAGE_SIZE;
pub const GPA_LIMIT: usize = 1 << 41;
const BLOCK_SHIFT: usize = 21; // one L0 table maps 2 MiB

/// [VPN[2], VPN[1], VPN[0]] of a Sv39x4 GPA (VPN[2] has 11 bits).
#[inline(always)]
fn vpn(gpa: usize) -> [usize; 3] {
    [(gpa >> 30) & 0x7FF, (gpa >> 21) & 0x1FF, (gpa >> 12) & 0x1FF]
}

#[inline(always)]
fn pa_to_ppn(pa: usize) -> u64 {
    (pa as u64) >> 12
}

#[inline(always)]
fn ppn_to_pa(ppn: u64) -> usize {
    ((ppn & 0x003F_FFFF_FFFF_FFFF) << 12) as usize
}

#[inline(always)]
fn read_pte(addr: usize) -> u64 {
    unsafe { core::ptr::read_volatile(addr as *const u64) }
}

/// The next-level table a PTE points to; None if it is invalid or a leaf.
#[inline(always)]
fn next_table(pte: u64) -> Option<usize> {
    (pte & PTE_V != 0 && pte & (PTE_R | PTE_W | PTE_X) == 0).then(|| ppn_to_pa(pte >> 10))
}

/// A TVM's G-stage tables, in the zeroed area the host donated: the 16 KiB
/// root first, then L1 and L0 tables in the order mappings need them. Only
/// 4 KiB leaves are created, so the guest never gets a superpage.
#[derive(Debug)]
pub struct GuestPageTable {
    root: usize,
    size: usize,
    used: usize,
}

impl GuestPageTable {
    /// `root` must be 16 KiB aligned and the `size` bytes from it zeroed.
    pub fn new(root: usize, size: usize) -> Self {
        Self { root, size, used: ROOT_SIZE }
    }

    pub fn root(&self) -> usize {
        self.root
    }

    /// Maps `num_pages` pages from `gpa` to `pa`, or nothing: the tables the
    /// range needs are counted against the donated area before any write.
    pub fn map_region(
        &mut self,
        gpa: usize,
        pa: usize,
        num_pages: usize,
        perms: u64,
    ) -> anyhow::Result<()> {
        if gpa % PAGE_SIZE != 0 || pa % PAGE_SIZE != 0 || num_pages == 0 {
            return Err(anyhow::anyhow!("mapping must be page aligned and non-empty"));
        }
        let end = num_pages
            .checked_mul(PAGE_SIZE)
            .and_then(|bytes| gpa.checked_add(bytes))
            .filter(|&end| end <= GPA_LIMIT)
            .ok_or_else(|| anyhow::anyhow!("GPA range beyond the Sv39x4 limit"))?;
        pa.checked_add(num_pages * PAGE_SIZE)
            .ok_or_else(|| anyhow::anyhow!("PA range overflow"))?;
        if self.tables_needed(gpa, end) * PAGE_SIZE > self.size - self.used {
            return Err(anyhow::anyhow!("not enough page-table pages for the mapping"));
        }
        for page in 0..num_pages {
            self.map_4k(gpa + page * PAGE_SIZE, pa + page * PAGE_SIZE, perms);
        }
        Ok(())
    }

    /// New L1 and L0 tables a mapping of [gpa, end) would allocate.
    fn tables_needed(&self, gpa: usize, end: usize) -> usize {
        let mut needed = 0;
        let mut new_l1 = None;
        for block in (gpa >> BLOCK_SHIFT)..=((end - 1) >> BLOCK_SHIFT) {
            let [vpn2, vpn1, _] = vpn(block << BLOCK_SHIFT);
            match next_table(read_pte(self.root + vpn2 * PTE_SIZE)) {
                Some(l1) => needed += (next_table(read_pte(l1 + vpn1 * PTE_SIZE)).is_none()) as usize,
                None => {
                    // A new L1 table, counted once, and a new L0 per block under it.
                    needed += (new_l1 != Some(vpn2)) as usize + 1;
                    new_l1 = Some(vpn2);
                }
            }
        }
        needed
    }

    /// The table `pte_addr` points to, allocating it if absent. map_region
    /// has checked there is room.
    fn table(&mut self, pte_addr: usize) -> usize {
        if let Some(table) = next_table(read_pte(pte_addr)) {
            return table;
        }
        let table = self.root + self.used;
        self.used += PAGE_SIZE;
        unsafe { core::ptr::write_volatile(pte_addr as *mut u64, (pa_to_ppn(table) << 10) | PTE_V) };
        table
    }

    fn map_4k(&mut self, gpa: usize, pa: usize, perms: u64) {
        let [vpn2, vpn1, vpn0] = vpn(gpa);
        let l1 = self.table(self.root + vpn2 * PTE_SIZE);
        let l0 = self.table(l1 + vpn1 * PTE_SIZE);
        let leaf = (pa_to_ppn(pa) << 10) | perms | PTE_V | PTE_U;
        unsafe { core::ptr::write_volatile((l0 + vpn0 * PTE_SIZE) as *mut u64, leaf) };
    }
}

/// Translates a GPA to a host physical address by walking the tables at
/// `root_pt`. Only the 4 KiB leaves GuestPageTable creates are accepted.
pub fn translate_gpa_to_pa(root_pt: usize, gpa: usize) -> Option<usize> {
    if gpa >= GPA_LIMIT {
        return None;
    }
    let [vpn2, vpn1, vpn0] = vpn(gpa);
    let l1 = next_table(read_pte(root_pt + vpn2 * PTE_SIZE))?;
    let l0 = next_table(read_pte(l1 + vpn1 * PTE_SIZE))?;
    let leaf = read_pte(l0 + vpn0 * PTE_SIZE);
    if leaf & PTE_V == 0 || leaf & (PTE_R | PTE_W | PTE_X) == 0 {
        return None;
    }
    Some(ppn_to_pa(leaf >> 10) | (gpa & (PAGE_SIZE - 1)))
}

/// Reads `len` bytes from Guest Physical Address `gpa` into `buf`.
/// Returns error if translation fails or crosses page boundary.
pub fn read_guest_memory(root_pt: usize, gpa: usize, buf: &mut [u8]) -> Result<(), ()> {
    // 1. Check for page crossing (Simplified: fail if it crosses)
    if (gpa & 0xFFF) + buf.len() > 4096 {
        return Err(());
    }

    // 2. Translate
    let host_pa = translate_gpa_to_pa(root_pt, gpa).ok_or(())?;

    // 3. Copy
    unsafe {
        let src = host_pa as *const u8;
        core::ptr::copy_nonoverlapping(src, buf.as_mut_ptr(), buf.len());
    }
    Ok(())
}

/// Writes `data` to Guest Physical Address `gpa`.
pub fn write_guest_memory(root_pt: usize, gpa: usize, data: &[u8]) -> Result<(), ()> {
    if (gpa & 0xFFF) + data.len() > 4096 {
        return Err(());
    }

    let host_pa = translate_gpa_to_pa(root_pt, gpa).ok_or(())?;

    unsafe {
        let dst = host_pa as *mut u8;
        core::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
    }
    Ok(())
}
