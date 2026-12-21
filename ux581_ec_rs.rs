// SPDX-License-Identifier: GPL-2.0
//! ASUS ZenBook Pro Duo UX581GV safe Rust EC GPU-fan control driver.
//!
//! Replaces arbitrary root ACPI execution (`acpi_call-dkms` `/proc/acpi/call`)
//! with a minimal, least-privilege character misc device (`/dev/ux581-ec`) that
//! ONLY reads/toggles EC register `0x37` bit `0x40` (RTX 2060 fan2 boost) via
//! `\_SB.PCI0.LPCB.EC0.RRAM` / `WRAM`, guarded by a kernel `Mutex`,
//! `CAP_SYS_ADMIN`, and immediate readback verification.

use core::ptr;
use kernel::{
    bindings,
    device::Device,
    fs::{File, Kiocb},
    iov::{IovIterDest, IovIterSource},
    miscdevice::{MiscDevice, MiscDeviceOptions, MiscDeviceRegistration},
    new_mutex,
    prelude::*,
    sync::{aref::ARef, Mutex},
};

const EC_RRAM_PATH: &[u8] = b"\\_SB.PCI0.LPCB.EC0.RRAM\0";
const EC_WRAM_PATH: &[u8] = b"\\_SB.PCI0.LPCB.EC0.WRAM\0";
const EC_CMD_READ: u64 = 0xCC;
const EC_CMD_WRITE: u64 = 0xCD;
const EC_REG_GPU_FAN: u64 = 0x37;
const EC_BIT_TURBO: u64 = 0x40;
const ACPI_AE_OK: bindings::acpi_status = 0;

module! {
    type: Ux581EcModule,
    name: "ux581_ec_rs",
    authors: ["BlackJackIQ"],
    description: "ASUS UX581GV safe Rust EC GPU fan2 control driver (/dev/ux581-ec)",
    license: "GPL",
}

fn make_acpi_int(value: u64) -> bindings::acpi_object {
    let mut obj: bindings::acpi_object = pin_init::zeroed();
    obj.type_ = bindings::ACPI_TYPE_INTEGER;
    obj.integer.type_ = bindings::ACPI_TYPE_INTEGER;
    obj.integer.value = value;
    obj
}

fn ec_read_gpu_fan_reg() -> Result<u8> {
    let mut args = [make_acpi_int(EC_CMD_READ), make_acpi_int(EC_REG_GPU_FAN)];
    let mut list = bindings::acpi_object_list {
        count: args.len() as u32,
        pointer: args.as_mut_ptr(),
    };
    let mut val: u64 = 0;
    // SAFETY: `EC_RRAM_PATH` is NUL-terminated static memory; `list` points to
    // valid stack-allocated `acpi_object` entries for the duration of the call;
    // `val` is valid writable storage for the returned ACPI integer.
    let status = unsafe {
        bindings::acpi_evaluate_integer(
            ptr::null_mut(),
            EC_RRAM_PATH.as_ptr() as *mut u8,
            &mut list,
            &mut val,
        )
    };
    if status != ACPI_AE_OK {
        return Err(EIO);
    }
    Ok((val & 0xFF) as u8)
}

fn ec_write_gpu_fan_reg(byte: u8) -> Result<()> {
    let mut args = [
        make_acpi_int(EC_CMD_WRITE),
        make_acpi_int(EC_REG_GPU_FAN),
        make_acpi_int(u64::from(byte)),
    ];
    let mut list = bindings::acpi_object_list {
        count: args.len() as u32,
        pointer: args.as_mut_ptr(),
    };
    // SAFETY: `EC_WRAM_PATH` is NUL-terminated static memory; `list` points to
    // valid stack-allocated `acpi_object` entries; NULL return buffer discards result.
    let status = unsafe {
        bindings::acpi_evaluate_object(
            ptr::null_mut(),
            EC_WRAM_PATH.as_ptr() as *mut u8,
            &mut list,
            ptr::null_mut(),
        )
    };
    if status != ACPI_AE_OK {
        return Err(EIO);
    }
    Ok(())
}

fn format_status(reg: u8, out: &mut [u8; 16]) -> usize {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let turbo = if (reg as u64 & EC_BIT_TURBO) != 0 {
        b'1'
    } else {
        b'0'
    };
    out[0] = turbo;
    out[1] = b' ';
    out[2] = b'0';
    out[3] = b'x';
    out[4] = HEX[(reg >> 4) as usize];
    out[5] = HEX[(reg & 0x0F) as usize];
    out[6] = b'\n';
    7
}

#[pin_data]
struct Ux581EcState {
    #[pin]
    lock: Mutex<()>,
}

#[pin_data]
struct Ux581EcModule {
    #[pin]
    _miscdev: MiscDeviceRegistration<Ux581EcDevice>,
}

impl kernel::InPlaceModule for Ux581EcModule {
    fn init(_module: &'static ThisModule) -> impl PinInit<Self, Error> {
        pr_info!("ux581_ec_rs: registering /dev/ux581-ec (ASUS UX581GV EC GPU-fan control)\n");
        let options = MiscDeviceOptions {
            name: c"ux581-ec",
        };
        try_pin_init!(Self {
            // SAFETY: `_miscdev` lives inside `Ux581EcModule` and is unregistered on unload.
            _miscdev <- unsafe {
                MiscDeviceRegistration::register(
                    options,
                    try_pin_init!(Ux581EcDevice {
                        state <- try_pin_init!(Ux581EcState {
                            lock <- new_mutex!(()),
                        }),
                    }),
                )
            },
        })
    }
}

#[pin_data(PinnedDrop)]
struct Ux581EcDevice {
    #[pin]
    state: Ux581EcState,
}

#[pinned_drop]
impl PinnedDrop for Ux581EcDevice {
    fn drop(self: Pin<&mut Self>) {
        // Fail-safe: return GPU fan2 to BIOS/EC auto curve if turbo bit is still set on unload.
        let _guard = self.state.lock.lock();
        if let Ok(cur) = ec_read_gpu_fan_reg() {
            if (cur as u64 & EC_BIT_TURBO) != 0 {
                let nxt = cur & !(EC_BIT_TURBO as u8);
                let _ = ec_write_gpu_fan_reg(nxt);
                pr_info!("ux581_ec_rs: restored EC GPU fan2 auto curve on module unload\n");
            }
        }
    }
}

struct Ux581EcFile {
    dev: ARef<Device>,
    // Pointer to parent device state, valid while the miscdev file is open
    // because the kernel holds a module/device reference for open file descriptors.
    state: *const Ux581EcState,
}

// SAFETY: `state` points to `Ux581EcState` containing only a `Mutex<()>`, which is `Sync`.
unsafe impl Send for Ux581EcFile {}
// SAFETY: `Ux581EcFile` only accesses `Ux581EcState` through its `Mutex<()>`.
unsafe impl Sync for Ux581EcFile {}

#[vtable]
impl MiscDevice for Ux581EcDevice {
    type File = KBox<Ux581EcFile>;

    fn open(_file: &File, misc: &MiscDeviceRegistration<Self>) -> Result<Self::File> {
        let dev = ARef::from(misc.device());
        let state: *const Ux581EcState = &misc.state;
        Ok(KBox::new(Ux581EcFile { dev, state }, GFP_KERNEL)?)
    }

    fn read_iter(mut kiocb: Kiocb<'_, Self::File>, iov: &mut IovIterDest<'_>) -> Result<usize> {
        let me = kiocb.file();
        // SAFETY: `me.state` remains valid while the file descriptor is open.
        let _guard = unsafe { (*me.state).lock.lock() };
        let reg = ec_read_gpu_fan_reg()?;
        let mut buf = [0u8; 16];
        let len = format_status(reg, &mut buf);
        iov.simple_read_from_buffer(kiocb.ki_pos_mut(), &buf[..len])
    }

    fn write_iter(mut kiocb: Kiocb<'_, Self::File>, iov: &mut IovIterSource<'_>) -> Result<usize> {
        let me = kiocb.file();
        // SAFETY: `capable()` is a standard kernel capability check.
        if !unsafe { bindings::capable(bindings::CAP_SYS_ADMIN as i32) } {
            return Err(EPERM);
        }

        let mut kbuf = KVVec::new();
        let written = iov.copy_from_iter_vec(&mut kbuf, GFP_KERNEL)?;
        if kbuf.is_empty() || kbuf.len() > 16 {
            return Err(EINVAL);
        }

        let trimmed = kbuf.trim_ascii();
        let want_turbo = match trimmed {
            b"1" => true,
            b"0" => false,
            _ => return Err(EINVAL),
        };

        // SAFETY: `me.state` remains valid while the file descriptor is open.
        let _guard = unsafe { (*me.state).lock.lock() };
        let cur = ec_read_gpu_fan_reg()?;
        let nxt = if want_turbo {
            cur | (EC_BIT_TURBO as u8)
        } else {
            cur & !(EC_BIT_TURBO as u8)
        };
        if nxt != cur {
            ec_write_gpu_fan_reg(nxt)?;
            let rb = ec_read_gpu_fan_reg()?;
            if (rb & (EC_BIT_TURBO as u8)) != (nxt & (EC_BIT_TURBO as u8)) {
                dev_err!(
                    me.dev,
                    "ux581_ec_rs: EC readback mismatch (expected bit6={:#x}, got {:#x})\n",
                    nxt & (EC_BIT_TURBO as u8),
                    rb
                );
                return Err(EIO);
            }
        }
        *kiocb.ki_pos_mut() = 0;
        Ok(written)
    }
}
