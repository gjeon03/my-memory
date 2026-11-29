mod adapters;
mod archive;
pub mod cli;
mod ingest;
pub mod mcp;
mod model;
pub mod pinloom;
mod query;
pub mod runtime;
pub mod search_service;
pub mod semantic;

pub use archive::{Archive, lock_writer};
pub use model::{CollectionReport, Message, Provider, SearchHit, Session, SessionFilter, Source};
