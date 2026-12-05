//! QEMU `virt` only: set up a `pci-serial` (16550) so a TVM can use it as its
//! attestation channel (see devices.rs). Nothing else assigns its BAR before
//! TVMs run, so the TSM picks it itself, as platform firmware would at boot.
//! Under Shadowfax the trusted domain reaches only this device's config page
//! and its I/O page (platform device tree).
use core::ptr::{read_volatile, write_volatile};

/* QEMU virt fixed windows */
const ECAM_BASE: usize = 0x3000_0000;
const PCI_IO_BASE: usize = 0x0300_0000;

const PCI_SERIAL_ID: u32 = 0x0002_1b36; // device << 16 | vendor
const CMD_IO_ENABLE: u16 = 1 << 0;

fn cfg(dev: usize, offset: usize) -> usize {
    ECAM_BASE | (dev << 15) | offset // bus 0, function 0
}

/// Assigns I/O offset `io` to BAR0 of the pci-serial at 00:dev.0, enables I/O
/// decoding, and returns the physical address of its registers.
pub fn setup_serial(dev: usize, io: u32) -> Option<usize> {
    unsafe {
        if read_volatile(cfg(dev, 0x00) as *const u32) != PCI_SERIAL_ID {
            return None;
        }
        write_volatile(cfg(dev, 0x10) as *mut u32, io);
        let cmd = cfg(dev, 0x04) as *mut u16;
        write_volatile(cmd, read_volatile(cmd) | CMD_IO_ENABLE);
    }
    Some(PCI_IO_BASE + io as usize)
}
