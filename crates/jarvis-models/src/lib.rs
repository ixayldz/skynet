//! Model-agnostic layer (`docs/04-MODEL-ADAPTERS.md`): provider strings, capability
//! registry, vendor catalog and adapters. Thin HTTP clients only, no vendor SDKs.

#![warn(clippy::pedantic)]

mod anthropic;
mod b64;
mod catalog;
mod computer_use;
mod factory;
mod fake;
mod fallback;
mod gemini;
mod live_models;
mod openai_compat;
mod provider;
mod realtime;
mod registry;
mod responses;
mod sse;
mod transport;

pub use anthropic::{ANTHROPIC_VERSION, AnthropicMessages, MessagesParser};
pub use catalog::{AdapterKind, Catalog, CatalogError, CatalogModel, DEFAULT_VENDORS_TOML, Vendor};
pub use computer_use::{
    ANTHROPIC_COMPUTER_TOOLSET, COMPUTER_TOOLSET_NAME, GEMINI_ENVIRONMENT, OPENAI_COMPUTER_TOOL,
    translate as translate_computer_call, translate_gemini, translate_gemini_lines,
    translate_lines as translate_computer_lines, translate_openai, translate_openai_lines,
};
pub use factory::{create_adapter, key_env_for};
pub use fake::FakeAdapter;
pub use fallback::FallbackAdapter;
pub use gemini::{Gemini, GeminiParser};
pub use live_models::list_vendor_models;
pub use openai_compat::{ChunkParser, OpenAiCompatible, act_tool_schema, list_models};
pub use provider::{ProviderError, ProviderString};
pub use realtime::{
    GEMINI_LIVE_MODEL, OPENAI_REALTIME_MODEL, RealtimeConfig, RealtimeError, RealtimeEvent,
    RealtimeInput, RealtimeSession, RealtimeVendor, ToolDecl, connect as connect_realtime,
    connect_url as connect_realtime_url,
};
pub use registry::{DEFAULT_REGISTRY_TOML, Registry, RegistryError, glob_match};
pub use responses::{OpenAiResponses, ResponsesParser};
pub use transport::{FIRST_TOKEN_TIMEOUT, TURN_TIMEOUT, status_error};
