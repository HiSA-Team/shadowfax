//! Devices the TSM maps into every TVM at FINALIZE_TVM (QEMU `virt`): a debug
//! console and an attestation channel to the verifier. Both are untrusted
//! (the host owns them); attestation does not rely on the channel, the secret
//! is sealed to the TVM's attested key. The provider decides which devices a
//! TVM gets, the host cannot choose the physical address, so nothing but
//! these device pages can be mapped this way.
//!
//! The devices live in a GPA window above 1 GiB that guest RAM may not use
//! (ADD_TVM_MEMORY_REGION rejects overlaps). Guests find them in their device
//! tree (guest/linux/linux-tvm.dts).
use common::sbi::PAGE_SIZE;

use crate::hyper::HypervisorState;

/// Reserved GPA window: one 2 MiB block, so the devices cost one L0 table.
pub const DEVICE_WINDOW_GPA: usize = 0x4000_0000;
pub const DEVICE_WINDOW_SIZE: usize = 2 * 1024 * 1024;

/// Debug console: the platform UART (16550). It is shared with the host.
const CONSOLE_GPA: usize = DEVICE_WINDOW_GPA;
const CONSOLE_HPA: usize = 0x1000_0000;

/// Attestation channel: a QEMU pci-serial (16550) at 00:01.0, I/O BAR at
/// offset 0x1000 of the PCI I/O window. The platform device tree gives the
/// trusted domain its config page and its I/O page (and nothing else of PCI).
const CHANNEL_GPA: usize = DEVICE_WINDOW_GPA + PAGE_SIZE;
const CHANNEL_PCI_DEV: usize = 1;
const CHANNEL_PCI_IO: u32 = 0x1000;

/// True if [start, end) overlaps the reserved device window.
pub fn overlaps_window(start: usize, end: usize) -> bool {
    start < DEVICE_WINDOW_GPA + DEVICE_WINDOW_SIZE && DEVICE_WINDOW_GPA < end
}

/// Maps the console and, if QEMU has a pci-serial, the attestation channel.
/// Called while the TVM is still initializing: MMIO is refused afterwards.
pub fn map_default_devices(hypervisor: &mut HypervisorState, tvmid: usize) -> anyhow::Result<()> {
    hypervisor.add_tvm_mmio_region(tvmid, CONSOLE_GPA, CONSOLE_HPA, PAGE_SIZE)?;
    match crate::pci::setup_serial(CHANNEL_PCI_DEV, CHANNEL_PCI_IO) {
        Some(hpa) => hypervisor.add_tvm_mmio_region(tvmid, CHANNEL_GPA, hpa, PAGE_SIZE),
        None => Ok(()), // no pci-serial on this QEMU command line
    }
}
