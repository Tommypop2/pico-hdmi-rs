//! Core 1 housekeeping.

use core::cell::UnsafeCell;

use rp235x_hal::pac;

/// Hold core 1 in reset, then release it. **Call first in `main`.**
///
/// A debugger reset restarts only core 0. Core 1 keeps running the old scanout
/// loop while core 0 reinitialises its RAM, and then corrupts memory. Harmless
/// on a cold boot.
pub fn force_core1_off(psm: &mut pac::PSM) {
    psm.frce_off().modify(|_, w| w.proc1().set_bit());
    while !psm.frce_off().read().proc1().bit_is_set() {
        core::hint::spin_loop();
    }
    psm.frce_off().modify(|_, w| w.proc1().clear_bit());
}

/// Vectors: 16 for the Cortex-M33, then 52 for the RP2350.
const VECTOR_COUNT: usize = 16 + 52;

/// VTOR needs 512-byte alignment for this many vectors.
#[repr(C, align(512))]
struct VectorTable(UnsafeCell<[u32; VECTOR_COUNT]>);

// SAFETY: only written by `use_ram_vectors`, on core 1.
unsafe impl Sync for VectorTable {}

static VECTORS: VectorTable = VectorTable(UnsafeCell::new([0; VECTOR_COUNT]));

/// Position of the SysTick handler in the table.
const SYSTICK: usize = 15;

/// Move this core's vector table to RAM, with its own SysTick handler.
pub(crate) fn use_ram_vectors(systick: extern "C" fn()) {
    let table = VECTORS.0.get().cast::<u32>();
    // SAFETY: VTOR points to a full table, and the copy matches it before use.
    unsafe {
        let scb = &*cortex_m::peripheral::SCB::PTR;
        let current = scb.vtor.read() as *const u32;
        for i in 0..VECTOR_COUNT {
            table.add(i).write_volatile(current.add(i).read_volatile());
        }
        table.add(SYSTICK).write_volatile(systick as usize as u32);
        cortex_m::asm::dsb();
        scb.vtor.write(table as u32);
        cortex_m::asm::dsb();
        cortex_m::asm::isb();
    }
}

/// Sleep between interrupts, from RAM: a pending flash fetch would delay them.
#[inline(never)]
#[unsafe(link_section = ".data.pico_hdmi_rs_idle")]
pub(crate) fn idle() -> ! {
    loop {
        // `cortex_m::asm::wfi` may be a call into flash.
        // SAFETY: only waits.
        unsafe { core::arch::asm!("wfi", options(nomem, nostack, preserves_flags)) };
    }
}
