// SPDX-License-Identifier: Apache-2.0
//! The drivers, each built only for its own host (see
//! [`crate::driver::current_driver`]). The WSL2 driver's argument builders are
//! also built for tests everywhere.

/// QEMU with KVM (Linux) or Hypervisor.framework (macOS).
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod qemu;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod qemu_control;

/// WSL2 (Windows).
#[cfg(any(target_os = "windows", test))]
pub mod windows;
