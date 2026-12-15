//! Model-agnostic layer (`docs/04-MODEL-ADAPTERS.md`): provider strings, capability
//! registry, vendor catalog and adapters. Thin HTTP clients only, no vendor SDKs.

#![warn(clippy::pedantic)]

mod catalog;
mod fake;
mod provider;
mod registry;

pub use catalog::{AdapterKind, Catalog, CatalogError, CatalogModel, DEFAULT_VENDORS_TOML, Vendor};
pub use fake::FakeAdapter;
pub use provider::{ProviderError, ProviderString};
pub use registry::{DEFAULT_REGISTRY_TOML, Registry, RegistryError, glob_match};
