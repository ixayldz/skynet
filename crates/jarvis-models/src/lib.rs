//! Model-agnostic layer (`docs/04-MODEL-ADAPTERS.md`): provider strings, capability
//! registry, vendor catalog and adapters. Thin HTTP clients only, no vendor SDKs.

#![warn(clippy::pedantic)]

mod b64;
mod catalog;
mod factory;
mod fake;
mod openai_compat;
mod provider;
mod registry;
mod sse;

pub use catalog::{AdapterKind, Catalog, CatalogError, CatalogModel, DEFAULT_VENDORS_TOML, Vendor};
pub use factory::{create_adapter, key_env_for};
pub use fake::FakeAdapter;
pub use openai_compat::{
    ChunkParser, FIRST_TOKEN_TIMEOUT, OpenAiCompatible, TURN_TIMEOUT, act_tool_schema, list_models,
    status_error,
};
pub use provider::{ProviderError, ProviderString};
pub use registry::{DEFAULT_REGISTRY_TOML, Registry, RegistryError, glob_match};
