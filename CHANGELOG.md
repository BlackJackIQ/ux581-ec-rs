# Changelog

All notable changes to `ux581-ec-rs` are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [0.2.0] - 2026-12-21

### Security & Safety
- Added hardware gating in `init()`: verifies DMI (`ASUSTeK COMPUTER INC.` / `UX581GV`) via `dmi_match()` and checks both ACPI handles (`\_SB.PCI0.LPCB.EC0.RRAM` & `WRAM`) via `acpi_get_handle()` before registering `/dev/ux581-ec`.
- Replaced unbounded `KVVec` usercopy (`copy_from_iter_vec`) in `write_iter` with length validation (`0` -> `Ok(0)`, `>16` -> `EINVAL`) and stack-bounded `IovIterSource::copy_from_iter(&mut [u8; 16])` returning strict `-EFAULT` on partial fault.
- Guarded both `RRAM` and `WRAM` against ASUS DSDT `Ones` return on `!ECAV()` (`RRAM` rejects `val > 0xFF`; `WRAM` uses `acpi_evaluate_integer` and requires `ret == 1`), plus best-effort rollback to `cur` on EC readback mismatch.
- Replaced raw `*const Ux581EcState` and manual `unsafe impl Send/Sync` with `Arc<Ux581EcState>` (`Arc::pin_init`), eliminating all `unsafe` from `read_iter`/`write_iter`.
- Moved unload auto-curve restore out of `Ux581EcDevice::drop` into a teardown guard dropped strictly after `misc_deregister()`, gated by `enabled_by_us` and verifying write + readback before logging.
- Enforced `CAP_SYS_ADMIN` against file credentials at `open()` via `file_ns_capable()` instead of `capable()` in `write_iter` (paired with `0600 root:root` udev permissions).

### Changed
- Removed redundant `ux581_ec_rs:` log prefixes (`pr_fmt` already prefixes module name) and `ki_pos` reset after write.
- Exported `RUSTUP_TOOLCHAIN ?= nightly` in `Makefile`.
- Added GitHub Actions CI (Rust 2024 syntax parse check, SPDX/safety invariant checks) and Dependabot config.

## [0.1.0] - 2026-12-21

### Added
- Initial Rust-for-Linux (`CONFIG_RUST=y`, Linux 7.4+) misc device driver `/dev/ux581-ec` replacing `acpi_call-dkms` for RTX 2060 GPU fan2 turbo control (`EC 0x37` bit `0x40`).
