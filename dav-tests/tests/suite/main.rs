//! The etesync-dav DAV suite: a single test binary (one shared server pair) with many modules.

mod auth;
mod cli;
mod clients;
mod collections;
mod common;
mod concurrency;
mod configuration;
mod discovery;
mod filters;
mod interop;
mod items;
mod persistence;
mod recurrence;
mod reports;
mod security;
mod smoke;
mod sync;
mod upgrade;
mod vcard;
mod webui;
