mod adapters;
mod archive;
pub mod bootstrap;
pub mod cli;
mod ingest;
pub mod mcp;
mod model;
mod query;
pub mod runtime;
pub mod search_service;
pub mod semantic;

pub use archive::{Archive, lock_writer};
pub use model::{CollectionReport, Message, Provider, SearchHit, Session, SessionFilter, Source};

pub mod setup;
pub mod sources;
