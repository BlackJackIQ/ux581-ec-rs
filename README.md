# ux581-ec-rs

[![CI](https://github.com/BlackJackIQ/ux581-ec-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/BlackJackIQ/ux581-ec-rs/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/BlackJackIQ/ux581-ec-rs)](https://github.com/BlackJackIQ/ux581-ec-rs/releases)
[![License: GPL-2.0](https://img.shields.io/badge/license-GPL--2.0-blue.svg)](LICENSE)

Native **Rust-for-Linux** (`CONFIG_RUST=y`, Linux 7.4+) out-of-tree kernel driver for **ASUS ZenBook Pro Duo UX581GV** Embedded Controller GPU fan boost control. See [CHANGELOG.md](CHANGELOG.md) for release history.

## Why This Exists

Controlling the RTX 2060 secondary chassis fan on the UX581GV normally relies on `acpi_call-dkms` (`/proc/acpi/call`), an out-of-tree C module that lets `root` execute arbitrary raw ACPI methods.

`ux581_ec_rs.ko` replaces it with a scoped, memory-safe Rust misc device (`/dev/ux581-ec`, mode `0600`):

- Probes DMI (`ASUSTeK COMPUTER INC.` / `UX581GV`) and ACPI handles (`\_SB.PCI0.LPCB.EC0.RRAM` & `WRAM`) before registering.
- Hardcodes **only** EC register `0x37` bit `0x40`, rejecting ACPI `Ones` (`!ECAV()`) on both `RRAM` and `WRAM`.
- Enforces `CAP_SYS_ADMIN` via `file_ns_capable()` at `open()`, uses stack-bounded `IovIterSource::copy_from_iter()` (zero heap allocation, strict `-EFAULT`/`-EINVAL`), serializes accesses via `Arc<Ux581EcState>` (`Mutex<bool>`, zero raw pointers), verifies writes with EC readback + best-effort rollback on mismatch, and restores the auto curve on unload if this module enabled turbo.
- Note: EC firmware resets register `0x37` across S3 suspend/resume; userspace reapplies turbo mode on resume if needed.

## Usage

```bash
# Read current GPU fan boost state ("0 0x.." = auto, "1 0x.." = turbo boost)
sudo cat /dev/ux581-ec

# Enable GPU fan boost (requires root / CAP_SYS_ADMIN)
echo 1 | sudo tee /dev/ux581-ec

# Return GPU fan to EC auto curve
echo 0 | sudo tee /dev/ux581-ec
```

## Building

Requires a Linux 7.4+ kernel built with `CONFIG_RUST=y` and matching `LLVM=1` + Rust toolchain:

```bash
make LLVM=1
sudo make install
sudo modprobe ux581_ec_rs
```

`Makefile` defaults `KRUSTFLAGS ?= -C codegen-units=1` and `RUSTUP_TOOLCHAIN ?= nightly` for single-CU optimization while preserving the kernel's mandatory `-mmx,-sse,-avx` Ring-0 FPU ABI safety.

## Related Repositories

- [`BlackJackIQ/ux581-rs`](https://github.com/BlackJackIQ/ux581-rs)
- [`BlackJackIQ/ux581-linux-stack`](https://github.com/BlackJackIQ/ux581-linux-stack)
- [`BlackJackIQ/ux581-efi`](https://github.com/BlackJackIQ/ux581-efi)

## License

GPL-2.0-only — see [LICENSE](LICENSE).
