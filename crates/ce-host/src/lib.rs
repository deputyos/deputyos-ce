// SPDX-License-Identifier: Apache-2.0
//! deputyOS CE on this computer.
//!
//! - [`library`]: images imported and checked (signature or sha256), kept
//!   by sha256.
//! - [`instance`] and [`runtime`]: the agents here, their ports and folders,
//!   and creating, starting, stopping and deleting them.
//! - [`driver`] and [`drivers`]: QEMU with KVM (Linux) or HVF (macOS), and
//!   WSL2 (Windows). deputyOS CE never bundles a hypervisor.
//! - [`grant`]: the one-time sign-in grant written into an agent through the
//!   hypervisor's private channel, so its pages open signed in.
//! - [`agent_chat`] and [`local_ai`]: talking to an agent and pointing it
//!   at an AI service, through its own pages on this computer's loopback.
//!
//! Nothing here contacts any service: no account, no default address. The
//! network is used only for an address the user passes to an import.

pub mod agent_chat;
pub mod browser;
pub mod config;
pub mod doctor;
pub mod driver;
pub mod drivers;
pub mod grant;
pub mod host;
pub mod host_setup;
pub mod image_state;
pub mod instance;
pub mod library;
pub mod local_ai;
pub mod netstat;
pub mod profiles;
pub mod runtime;
pub mod ssh;
pub mod storage;
pub mod target;
pub mod wsl_host_link;

pub use driver::{current_driver, Driver, DriverCapabilities, VmHandle, VmStatus};
pub use instance::{Instance, InstanceConfig, Registry, ResourceSpec};
pub use library::{ImportOptions, ImportTrust, Library, LibraryImage, Trust};
pub use runtime::{CreateRequest, InstanceOps, Precondition};
