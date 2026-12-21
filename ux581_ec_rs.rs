// SPDX-License-Identifier: GPL-2.0
//! ASUS ZenBook Pro Duo UX581GV Rust EC GPU-fan control driver.
//!
//! Replaces arbitrary root ACPI execution (`acpi_call-dkms` `/proc/acpi/call`)
//! with a dedicated character misc device (`/dev/ux581-ec`, mode `0600`) that
//! ONLY reads/toggles EC register `0x37` bit `0x40` (RTX 2060 fan2 boost) via
//! `\_SB.PCI0.LPCB.EC0.RRAM` / `WRAM`, gated by ASUS UX581GV DMI + ACPI probe,
//! `CAP_SYS_ADMIN` at `open()`, a kernel `Mutex`, `Ones` rejection, and
//! immediate readback verification.
//!
//! Note: EC register `0x37` is reset by firmware across S3 suspend/resume;
//! userspace must reapply turbo mode on resume if desired.

use core::ptr;
use kernel::{
    bindings,
    device::Device,
    ffi::c_char,
    fs::{File, Kiocb},
    iov::{IovIterDest, IovIterSource},
    miscdevice::{MiscDevice, MiscDeviceOptions, MiscDeviceRegistration},
    new_mutex,
    prelude::*,
    sync::{aref::ARef, Arc, Mutex},
};

const EC_RRAM_PATH: &CStr = c"\\_SB.PCI0.LPCB.EC0.RRAM";
const EC_WRAM_PATH: &CStr = c"\\_SB.PCI0.LPCB.EC0.WRAM";
const EC_CMD_READ: u64 = 0xCC;
const EC_CMD_WRITE: u64 = 0xCD;
const EC_REG_GPU_FAN: u64 = 0x37;
const EC_BIT_TURBO: u8 = 0x40;
const ACPI_AE_OK: bindings::acpi_status = 0;
const MAX_WRITE_LEN: usize = 16;

// From `include/linux/device-id/dmi.h` (`enum dmi_field`).
const DMI_SYS_VENDOR: u32 = 6;
const DMI_BOARD_NAME: u32 = 14;

unsafe extern "C" {
    fn dmi_match(f: u32, str_: *const c_char) -> bool;
}

module! {
    type: Ux581EcModule,
    name: "ux581_ec_rs",
    authors: ["BlackJackIQ"],
    description: "ASUS UX581GV Rust EC GPU fan2 control driver (/dev/ux581-ec)",
    license: "GPL",
}

fn check_hardware() -> Result<()> {
    // SAFETY: `c"..."` literals are NUL-terminated static strings and `dmi_match`
    // reads immutable boot-time DMI tables.
    let dmi_ok = unsafe {
        dmi_match(DMI_SYS_VENDOR, c"ASUSTeK COMPUTER INC.".as_char_ptr())
            && dmi_match(DMI_BOARD_NAME, c"UX581GV".as_char_ptr())
    };
    if !dmi_ok {
        pr_err!("unsupported hardware (requires ASUS UX581GV)\n");
        return Err(ENODEV);
    }

    for path in [EC_RRAM_PATH, EC_WRAM_PATH] {
        let mut handle: bindings::acpi_handle = ptr::null_mut();
        // SAFETY: `path` is a NUL-terminated static C string and `handle` is valid
        // writable stack storage for `acpi_get_handle`.
        let status = unsafe {
            bindings::acpi_get_handle(
                ptr::null_mut(),
                path.as_char_ptr(),
                &mut handle,
            )
        };
        if status != ACPI_AE_OK || handle.is_null() {
            pr_err!("required ACPI method {} not found\n", path);
            return Err(ENODEV);
        }
    }
    Ok(())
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
    // SAFETY: `EC_RRAM_PATH` is a NUL-terminated static C string; `list` points to
    // valid stack-allocated `acpi_object` entries for the duration of the call;
    // `val` is valid writable storage for the returned ACPI integer.
    let status = unsafe {
        bindings::acpi_evaluate_integer(
            ptr::null_mut(),
            EC_RRAM_PATH.as_char_ptr().cast_mut(),
            &mut list,
            &mut val,
        )
    };
    // ASUS DSDT `RRAM` returns `Ones` (`0xFFFFFFFF` / `u64::MAX`) with `AE_OK`
    // when `!ECAV()`. Reject any out-of-byte value so callers never corrupt reg 0x37.
    if status != ACPI_AE_OK || val > u64::from(u8::MAX) {
        return Err(EIO);
    }
    Ok(val as u8)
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
    let mut ret: u64 = 0;
    // SAFETY: `EC_WRAM_PATH` is a NUL-terminated static C string; `list` points to
    // valid stack-allocated `acpi_object` entries; `ret` receives the ACPI integer.
    let status = unsafe {
        bindings::acpi_evaluate_integer(
            ptr::null_mut(),
            EC_WRAM_PATH.as_char_ptr().cast_mut(),
            &mut list,
            &mut ret,
        )
    };
    // ASUS UX581GV DSDT `WRAM` returns `One` (`1`) on success and `Ones` on `!ECAV()`.
    if status != ACPI_AE_OK || ret != 1 {
        return Err(EIO);
    }
    Ok(())
}

fn format_status(reg: u8, out: &mut [u8; 16]) -> usize {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let turbo = if (reg & EC_BIT_TURBO) != 0 {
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
    enabled_by_us: Mutex<bool>,
}

struct Ux581EcTeardownGuard {
    state: Arc<Ux581EcState>,
}

impl Drop for Ux581EcTeardownGuard {
    fn drop(&mut self) {
        // Declared after `_miscdev` in `Ux581EcModule`, so this runs strictly after
        // `misc_deregister()` and ONLY when module `init()` succeeded.
        let mut enabled_by_us = self.state.enabled_by_us.lock();
        if !*enabled_by_us {
            return;
        }
        match ec_read_gpu_fan_reg() {
            Ok(cur) if (cur & EC_BIT_TURBO) != 0 => {
                let nxt = cur & !EC_BIT_TURBO;
                match ec_write_gpu_fan_reg(nxt).and_then(|()| ec_read_gpu_fan_reg()) {
                    Ok(rb) if (rb & EC_BIT_TURBO) == 0 => {
                        *enabled_by_us = false;
                        pr_info!("restored EC GPU fan2 auto curve on module unload\n");
                    }
                    Ok(rb) => {
                        pr_warn!(
                            "EC auto-curve restore readback mismatch on unload (got {:#x})\n",
                            rb
                        );
                    }
                    Err(_) => {
                        pr_warn!("failed to restore EC GPU fan2 auto curve on unload\n");
                    }
                }
            }
            Ok(_) => {
                *enabled_by_us = false;
            }
            Err(_) => {
                pr_warn!("failed to read EC register 0x37 during module unload\n");
            }
        }
    }
}

#[pin_data]
struct Ux581EcModule {
    #[pin]
    _miscdev: MiscDeviceRegistration<Ux581EcDevice>,
    _teardown: Ux581EcTeardownGuard,
}

impl kernel::InPlaceModule for Ux581EcModule {
    fn init(_module: &'static ThisModule) -> impl PinInit<Self, Error> {
        try_pin_init! {
            Self {
                _miscdev <- {
                    check_hardware()?;
                    let state = Arc::pin_init(
                        try_pin_init!(Ux581EcState {
                            enabled_by_us <- new_mutex!(false),
                        }),
                        GFP_KERNEL,
                    )?;
                    pr_info!("registering /dev/ux581-ec (ASUS UX581GV EC GPU-fan control)\n");
                    let options = MiscDeviceOptions {
                        name: c"ux581-ec",
                    };
                    // SAFETY: `_miscdev` lives inside `Ux581EcModule` and is unregistered on unload.
                    unsafe {
                        MiscDeviceRegistration::register(
                            options,
                            Ok(Ux581EcDevice { state }),
                        )
                    }
                },
                _teardown: Ux581EcTeardownGuard {
                    state: Arc::clone(&_miscdev.state),
                },
            }
        }
    }
}

struct Ux581EcDevice {
    state: Arc<Ux581EcState>,
}

struct Ux581EcFile {
    dev: ARef<Device>,
    state: Arc<Ux581EcState>,
}

#[vtable]
impl MiscDevice for Ux581EcDevice {
    type File = KBox<Ux581EcFile>;

    fn open(file: &File, misc: &MiscDeviceRegistration<Self>) -> Result<Self::File> {
        // Check capabilities against the opening file's credentials (not `current` in
        // read/write) to prevent confused-deputy attacks and unprivileged EC bus DoS.
        // SAFETY: `file.as_ptr()` is a valid `struct file *` and `init_user_ns` is a static kernel global.
        let allowed = unsafe {
            bindings::file_ns_capable(
                file.as_ptr(),
                &raw mut bindings::init_user_ns,
                bindings::CAP_SYS_ADMIN as i32,
            )
        };
        if !allowed {
            return Err(EPERM);
        }
        let dev = ARef::from(misc.device());
        let state = Arc::clone(&misc.state);
        Ok(KBox::new(Ux581EcFile { dev, state }, GFP_KERNEL)?)
    }

    fn read_iter(mut kiocb: Kiocb<'_, Self::File>, iov: &mut IovIterDest<'_>) -> Result<usize> {
        let me = kiocb.file();
        let _guard = me.state.enabled_by_us.lock();
        let reg = ec_read_gpu_fan_reg()?;
        let mut buf = [0u8; 16];
        let len = format_status(reg, &mut buf);
        iov.simple_read_from_buffer(kiocb.ki_pos_mut(), &buf[..len])
    }

    fn write_iter(kiocb: Kiocb<'_, Self::File>, iov: &mut IovIterSource<'_>) -> Result<usize> {
        let me = kiocb.file();
        let total = iov.len();
        if total == 0 {
            return Ok(0);
        }
        if total > MAX_WRITE_LEN {
            return Err(EINVAL);
        }

        let mut kbuf = [0u8; MAX_WRITE_LEN];
        let copied = iov.copy_from_iter(&mut kbuf[..total]);
        if copied != total {
            return Err(EFAULT);
        }

        let want_turbo = match kbuf[..copied].trim_ascii() {
            b"1" => true,
            b"0" => false,
            _ => return Err(EINVAL),
        };

        let mut enabled_by_us = me.state.enabled_by_us.lock();
        let cur = ec_read_gpu_fan_reg()?;
        let nxt = if want_turbo {
            cur | EC_BIT_TURBO
        } else {
            cur & !EC_BIT_TURBO
        };
        if nxt != cur {
            ec_write_gpu_fan_reg(nxt)?;
            let rb = match ec_read_gpu_fan_reg() {
                Ok(v) => v,
                Err(e) => {
                    let rolled_back = ec_write_gpu_fan_reg(cur).is_ok();
                    if want_turbo && !rolled_back {
                        *enabled_by_us = true;
                    }
                    return Err(e);
                }
            };
            if (rb & EC_BIT_TURBO) != (nxt & EC_BIT_TURBO) {
                let rolled_back = ec_write_gpu_fan_reg(cur).is_ok();
                if want_turbo && !rolled_back {
                    *enabled_by_us = true;
                }
                dev_err!(
                    me.dev,
                    "EC readback mismatch (expected bit6={:#x}, got {:#x})\n",
                    nxt & EC_BIT_TURBO,
                    rb
                );
                return Err(EIO);
            }
            // Track ownership strictly on transitions we performed (0 -> 1 vs 1 -> 0).
            *enabled_by_us = want_turbo;
        } else if !want_turbo {
            *enabled_by_us = false;
        }
        Ok(copied)
    }
}
