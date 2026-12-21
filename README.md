# ux581-ec-rs

Native **Rust-for-Linux** (`CONFIG_RUST=y`, Linux 7.4+) kernel driver for **ASUS ZenBook Pro Duo UX581GV** Embedded Controller GPU fan boost control.

## Why This Exists

Controlling the RTX 2060 secondary chassis fan on the UX581GV normally relies on `acpi_call-dkms` (`/proc/acpi/call`), an out-of-tree C module that lets `root` execute arbitrary raw ACPI methods.

`ux581_ec_rs.ko` replaces it with a strict, memory-safe, least-privilege Rust misc device (`/dev/ux581-ec`):

- Hardcodes **only** `\_SB.PCI0.LPCB.EC0.RRAM (0xCC, 0x37)` and `WRAM (0xCD, 0x37)` bit `0x40`.
- Serializes EC accesses with a kernel `Mutex`, requires `CAP_SYS_ADMIN` on writes, and verifies every write with immediate EC readback (`-EIO` on mismatch).
- Zero arbitrary ACPI execution surface.

## Usage

```bash
# Read current GPU fan boost state ("0 0x.." = auto, "1 0x.." = turbo boost)
cat /dev/ux581-ec

# Enable GPU fan boost (requires root / CAP_SYS_ADMIN)
echo 1 | sudo tee /dev/ux581-ec

# Return GPU fan to EC auto curve
echo 0 | sudo tee /dev/ux581-ec
```

## Building

Requires a Linux 7.4+ kernel built with `CONFIG_RUST=y` and matching `LLVM=1`:

```bash
make LLVM=1
sudo insmod ux581_ec_rs.ko
```

`Makefile` defaults `KRUSTFLAGS ?= -C codegen-units=1` for tighter single-CU optimization while preserving the kernel's mandatory `-mmx,-sse,-avx` Ring-0 FPU ABI safety.

## Related Repositories

- [`BlackJackIQ/ux581-rs`](https://github.com/BlackJackIQ/ux581-rs)
- [`BlackJackIQ/ux581-linux-stack`](https://github.com/BlackJackIQ/ux581-linux-stack)
- [`BlackJackIQ/ux581-efi`](https://github.com/BlackJackIQ/ux581-efi)

## License

GPL-2.0-only — see [LICENSE](LICENSE).
